//! Separable Nonlinear Least-Squares Variable Projection solver (`VarPro`).
//!
//! Uses Golub–Pereyra / Kaufman projection to eliminate all linear parameters
//! (tagged [`ParamLinearity::Linear`](crate::component::ParamLinearity::Linear),
//! e.g., peak amplitudes, step heights, and polynomial baseline coefficients)
//! analytically at every step via thin SVD, optimizing only the reduced
//! nonlinear subspace with column-equilibrated Nielsen-damped LM.
//!
//! Automatically falls back to [`TrustRegionLm`] when the model is non-additive,
//! has no linear/nonlinear split, or uses a non-quadratic robust loss.

use nalgebra::{DMatrix, DVector};

use crate::error::{FitError, Result};
use crate::objective::Objective;
use crate::params::{BoundTransform, ParamRole};
use crate::report::{FitReport, TerminationReason};
use crate::solver::{FitProblem, Solver};
use crate::solvers::TrustRegionLm;
use crate::solvers::common::{build_report, eval_scalar_cost};
use crate::tape::{CompiledModel, EvalScratch};

/// Golub–Pereyra / Kaufman Variable Projection solver.
#[derive(Debug, Clone)]
pub struct VarPro {
    pub max_iter: usize,
    pub ftol: f64,
    pub xtol: f64,
    pub gtol: f64,
    pub initial_lambda: f64,
    pub max_lambda: f64,
}

impl Default for VarPro {
    fn default() -> Self {
        Self {
            max_iter: 250,
            ftol: 1e-10,
            xtol: 1e-10,
            gtol: 1e-10,
            initial_lambda: 1e-3,
            max_lambda: 1e16,
        }
    }
}

impl VarPro {
    pub const fn with_max_iter(mut self, max_iter: usize) -> Self {
        self.max_iter = max_iter;
        self
    }

    pub const fn with_tolerances(mut self, ftol: f64, xtol: f64, gtol: f64) -> Self {
        self.ftol = ftol;
        self.xtol = xtol;
        self.gtol = gtol;
        self
    }
}

struct LinearSlot {
    free_idx: usize,
    param_idx: usize,
    transform: BoundTransform,
}

impl<X: Copy + Send + Sync + 'static> Solver<X> for VarPro {
    fn solve(
        &self,
        compiled: &CompiledModel<X>,
        problem: &FitProblem<'_, X>,
        scratch: &mut EvalScratch,
    ) -> Result<FitReport<X>> {
        let m = problem.x.len();
        let p = compiled.n_free();
        if p == 0 {
            return Err(FitError::NoFreeParameters);
        }
        if m < p {
            return Err(FitError::NotEnoughData {
                data_points: m,
                free_params: p,
            });
        }

        // Partition free parameters into linear vs nonlinear
        let mut lin_slots: Vec<LinearSlot> = Vec::new();
        let mut nl_free: Vec<usize> = Vec::new();
        for (free_idx, &param_idx) in compiled.mapping.free_to_param.iter().enumerate() {
            if compiled.is_additive()
                && compiled.is_linear_param(param_idx)
                && let ParamRole::Free { transform, .. } = compiled.mapping.roles[param_idx]
            {
                lin_slots.push(LinearSlot {
                    free_idx,
                    param_idx,
                    transform,
                });
            } else {
                nl_free.push(free_idx);
            }
        }

        // Fallback to TrustRegionLm when problem is not separable or uses robust loss
        if !compiled.is_additive()
            || !problem.loss.is_linear()
            || problem.objective != Objective::LeastSquares
            || lin_slots.is_empty()
            || nl_free.is_empty()
        {
            return TrustRegionLm {
                max_iter: self.max_iter,
                ftol: self.ftol,
                xtol: self.xtol,
                gtol: self.gtol,
                initial_lambda: self.initial_lambda,
                max_lambda: self.max_lambda,
                ..TrustRegionLm::default()
            }
            .solve(compiled, problem, scratch);
        }

        let n_lin = lin_slots.len();
        let n_nl = nl_free.len();
        let n_total = compiled.n_total_params();

        let mut phi = compiled.initial_phi().to_vec();
        let mut phi_try = phi.clone();
        let mut diag_scale = vec![0.0_f64; n_nl];

        let mut phi_mat = DMatrix::<f64>::zeros(m, n_lin);
        let mut y_target = DVector::<f64>::zeros(m);
        let mut j_nl = DMatrix::<f64>::zeros(m, n_nl);
        let mut resid = DVector::<f64>::zeros(m);
        let mut a_nl = DMatrix::<f64>::zeros(n_nl, n_nl);
        let mut scaled_grad = DVector::<f64>::zeros(n_nl);

        let mut lambda = self.initial_lambda;
        let mut nu = 2.0_f64;
        let mut niter = 0_usize;
        let mut nfev = 0_usize;
        let mut njev = 0_usize;
        let mut termination = TerminationReason::MaxIterations;

        // Helper closure: project linear parameters optimally for current nonlinear slice of `phi_vec`
        let project_linear = |phi_vec: &mut [f64],
                              scratch: &mut EvalScratch,
                              phi_mat: &mut DMatrix<f64>,
                              y_target: &mut DVector<f64>|
         -> Result<(DMatrix<f64>, f64)> {
            let _ = compiled.eval_and_jacobian(scratch, problem.x, phi_vec)?;
            let vals = &scratch.reg_vals[..m];
            let jac = &scratch.reg_jacs[..m * p];
            let theta = &scratch.theta;
            let m_jac = &scratch.m_jac;

            // Extract weighted linear basis Phi_w (m x n_lin) and offset f0 = vals - Phi * c_curr
            for i in 0..m {
                let swi = problem.sqrt_weights.map_or(1.0, |s| s[i]);
                let mut lin_contrib = 0.0_f64;
                for (col, slot) in lin_slots.iter().enumerate() {
                    let dtheta_dphi = m_jac[slot.free_idx * n_total + slot.param_idx];
                    let basis = if dtheta_dphi.abs() > 1e-15 {
                        jac[slot.free_idx * m + i] / dtheta_dphi
                    } else {
                        0.0
                    };
                    phi_mat[(i, col)] = swi * basis;
                    lin_contrib = theta[slot.param_idx].mul_add(basis, lin_contrib);
                }
                let f0 = vals[i] - lin_contrib;
                y_target[i] = swi * (problem.y[i] - f0);
            }

            let svd_lin = phi_mat.clone().svd(true, true);
            let c_opt = svd_lin
                .solve(y_target, 1e-12)
                .map_err(|_| FitError::SingularCovariance)?;

            // Map optimal linear parameters back into latent `phi_vec` respecting bounds
            for (col, slot) in lin_slots.iter().enumerate() {
                let mut c_val = c_opt[col];
                match slot.transform {
                    BoundTransform::Unconstrained => {}
                    BoundTransform::Lower(lo) => c_val = c_val.max(lo + 1e-7),
                    BoundTransform::Upper(hi) => c_val = c_val.min(hi - 1e-7),
                    BoundTransform::Box { min, max } => {
                        let pad = 1e-6 * (max - min);
                        c_val = c_val.clamp(min + pad, max - pad);
                    }
                }
                phi_vec[slot.free_idx] = slot.transform.to_latent(c_val);
            }

            // Re-evaluate at updated linear parameters
            let vals_opt = compiled.eval(scratch, problem.x, phi_vec)?;
            let cost = eval_scalar_cost(
                vals_opt,
                problem.y,
                problem.sqrt_weights,
                problem.loss,
                Objective::LeastSquares,
            )?;

            // Extract thin U_r (m x r) for Kaufman projection P_perp = I - U_r U_r^T
            let s = &svd_lin.singular_values;
            let s_max = s.iter().copied().fold(0.0_f64, f64::max);
            let tol = s_max * 1e-12;
            let rank = s.iter().filter(|&&sv| sv > tol).count();
            let u_r = svd_lin
                .u
                .map_or_else(|| DMatrix::zeros(m, 0), |u| u.columns(0, rank).into_owned());

            Ok((u_r, cost))
        };

        for iter in 0..self.max_iter {
            niter = iter + 1;

            // 1. Project linear params & get thin U_r
            let (u_r, cost) = project_linear(&mut phi, scratch, &mut phi_mat, &mut y_target)?;
            nfev += 2;
            njev += 1;

            // 2. Evaluate full Jacobian at (alpha, c*(alpha)) and form Kaufman projected J_vp
            let (vals, jac) = compiled.eval_and_jacobian(scratch, problem.x, &phi)?;
            nfev += 1;
            njev += 1;

            for i in 0..m {
                let swi = problem.sqrt_weights.map_or(1.0, |s| s[i]);
                resid[i] = swi * (problem.y[i] - vals[i]);
                for (c, &f_idx) in nl_free.iter().enumerate() {
                    j_nl[(i, c)] = swi * jac[f_idx * m + i];
                }
            }

            // Kaufman projection: J_vp = J_nl - U_r * (U_r^T * J_nl)
            let j_vp = if u_r.ncols() > 0 {
                let proj = u_r.transpose() * &j_nl;
                &j_nl - (&u_r * proj)
            } else {
                j_nl.clone()
            };

            let h_nl = j_vp.transpose() * &j_vp;
            let grad_nl = j_vp.transpose() * &resid;

            for j in 0..n_nl {
                let col_norm = h_nl[(j, j)].max(0.0).sqrt();
                if iter == 0 {
                    diag_scale[j] = if col_norm > 1e-12 { col_norm } else { 1.0 };
                } else {
                    diag_scale[j] = diag_scale[j].max(col_norm);
                }
            }

            let g_inf = grad_nl.iter().fold(0.0_f64, |acc, &v| acc.max(v.abs()));
            if g_inf <= self.gtol {
                termination = TerminationReason::GradientTolerance;
                break;
            }

            for j in 0..n_nl {
                scaled_grad[j] = grad_nl[j] / diag_scale[j];
            }

            let mut accepted = false;
            for _inner in 0..64 {
                if lambda > self.max_lambda {
                    break;
                }
                for r in 0..n_nl {
                    let inv_dr = 1.0 / diag_scale[r];
                    for c in 0..n_nl {
                        a_nl[(r, c)] = h_nl[(r, c)] * inv_dr / diag_scale[c];
                    }
                    a_nl[(r, r)] += lambda;
                }

                let svd = a_nl.clone().svd(true, true);
                let Ok(mut d_alpha) = svd.solve(&scaled_grad, 1e-14) else {
                    lambda *= nu;
                    nu *= 2.0;
                    continue;
                };
                for j in 0..n_nl {
                    d_alpha[j] /= diag_scale[j];
                }

                let alpha_norm = nl_free
                    .iter()
                    .map(|&idx| phi[idx] * phi[idx])
                    .sum::<f64>()
                    .sqrt();
                if d_alpha.norm() <= self.xtol * (alpha_norm + self.xtol) {
                    termination = TerminationReason::StepTolerance;
                    accepted = true;
                    break;
                }

                phi_try.copy_from_slice(&phi);
                for (c, &f_idx) in nl_free.iter().enumerate() {
                    phi_try[f_idx] += d_alpha[c];
                }

                let Ok((_, cost_try)) =
                    project_linear(&mut phi_try, scratch, &mut phi_mat, &mut y_target)
                else {
                    lambda *= nu;
                    nu *= 2.0;
                    continue;
                };
                nfev += 2;

                let actual_red = cost - cost_try;
                let mut pred_red = 0.0_f64;
                for j in 0..n_nl {
                    let d2 = (diag_scale[j] * diag_scale[j]).max(1e-12);
                    pred_red =
                        d_alpha[j].mul_add(lambda.mul_add(d2 * d_alpha[j], grad_nl[j]), pred_red);
                }
                pred_red *= 0.5;

                if actual_red > 0.0 && pred_red > 0.0 {
                    let rho = actual_red / pred_red;
                    phi.copy_from_slice(&phi_try);
                    let factor = (1.0 - 2.0f64.mul_add(rho, -1.0).powi(3)).max(1.0 / 3.0);
                    lambda = (lambda * factor).max(1e-15);
                    nu = 2.0;
                    accepted = true;

                    if actual_red <= self.ftol * cost.max(1.0) {
                        termination = TerminationReason::CostTolerance;
                    }
                    break;
                }

                lambda *= nu;
                nu *= 2.0;
            }

            if !accepted {
                termination = TerminationReason::Stagnated;
                break;
            }
            if termination.is_converged() {
                break;
            }
        }

        build_report(
            compiled,
            problem,
            scratch,
            phi,
            niter,
            nfev,
            njev,
            termination,
        )
    }
}
