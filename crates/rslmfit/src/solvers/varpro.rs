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
use crate::solvers::common::{build_report, eval_scalar_cost, scaled_gradient_cos_norm};
use crate::tape::{CompiledModel, EvalScratch};

/// Golub–Pereyra / Kaufman Variable Projection solver.
#[derive(Debug, Clone)]
pub struct VarPro {
    /// Maximum number of outer reduced-subspace LM iterations (default `250`).
    pub max_iter: usize,
    /// Relative cost change stopping tolerance (default `1e-10`).
    pub ftol: f64,
    /// Relative nonlinear parameter step stopping tolerance (default `1e-10`).
    pub xtol: f64,
    /// Scaled gradient cosine-norm stopping tolerance (default `1e-10`).
    pub gtol: f64,
    /// Initial Levenberg-Marquardt damping factor $\lambda_0$ (default `1e-3`).
    pub initial_lambda: f64,
    /// Maximum allowed damping factor before reporting [`TerminationReason::Stagnated`] (default `1e16`).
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
    /// Set the maximum number of outer iterations.
    pub const fn with_max_iter(mut self, max_iter: usize) -> Self {
        self.max_iter = max_iter;
        self
    }

    /// Set the relative cost (`ftol`), step (`xtol`), and gradient (`gtol`) stopping tolerances.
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

            let mut active = vec![false; n_lin];
            let mut c_vals = vec![0.0_f64; n_lin];
            let mut u_r = DMatrix::<f64>::zeros(m, 0);

            for _as_iter in 0..=n_lin {
                let free_cols: Vec<usize> = (0..n_lin).filter(|&c| !active[c]).collect();
                if free_cols.is_empty() {
                    u_r = DMatrix::zeros(m, 0);
                    break;
                }
                let n_f = free_cols.len();
                let mut phi_sub = DMatrix::<f64>::zeros(m, n_f);
                for (sub_c, &orig_c) in free_cols.iter().enumerate() {
                    phi_sub.column_mut(sub_c).copy_from(&phi_mat.column(orig_c));
                }
                let mut y_rem = y_target.clone();
                for orig_c in 0..n_lin {
                    if active[orig_c] {
                        let c_act = c_vals[orig_c];
                        for i in 0..m {
                            y_rem[i] = (-c_act).mul_add(phi_mat[(i, orig_c)], y_rem[i]);
                        }
                    }
                }

                let svd_sub = phi_sub.svd(true, true);
                let c_sub = svd_sub
                    .solve(&y_rem, 1e-12)
                    .map_err(|_| FitError::SingularCovariance)?;

                let mut newly_clamped = false;
                for (sub_c, &orig_c) in free_cols.iter().enumerate() {
                    let c_raw = c_sub[sub_c];
                    match lin_slots[orig_c].transform {
                        BoundTransform::Unconstrained => {
                            c_vals[orig_c] = c_raw;
                        }
                        BoundTransform::Lower(lo) => {
                            let edge = lo + 1e-9;
                            if c_raw <= edge {
                                c_vals[orig_c] = edge;
                                active[orig_c] = true;
                                newly_clamped = true;
                            } else {
                                c_vals[orig_c] = c_raw;
                            }
                        }
                        BoundTransform::Upper(hi) => {
                            let edge = hi - 1e-9;
                            if c_raw >= edge {
                                c_vals[orig_c] = edge;
                                active[orig_c] = true;
                                newly_clamped = true;
                            } else {
                                c_vals[orig_c] = c_raw;
                            }
                        }
                        BoundTransform::Box { min, max } => {
                            let pad = 1e-7 * (max - min);
                            if c_raw <= min + pad {
                                c_vals[orig_c] = min + pad;
                                active[orig_c] = true;
                                newly_clamped = true;
                            } else if c_raw >= max - pad {
                                c_vals[orig_c] = max - pad;
                                active[orig_c] = true;
                                newly_clamped = true;
                            } else {
                                c_vals[orig_c] = c_raw;
                            }
                        }
                    }
                }

                if !newly_clamped {
                    // Extract thin U_r (m x r) ONLY over interior free columns so Phi_free^T * r == 0 holds
                    let s = &svd_sub.singular_values;
                    let s_max = s.iter().copied().fold(0.0_f64, f64::max);
                    let tol = s_max * 1e-12;
                    let rank = s.iter().filter(|&&sv| sv > tol).count();
                    u_r = svd_sub
                        .u
                        .map_or_else(|| DMatrix::zeros(m, 0), |u| u.columns(0, rank).into_owned());
                    break;
                }
            }

            // Map optimal linear parameters back into latent `phi_vec`
            for (col, slot) in lin_slots.iter().enumerate() {
                phi_vec[slot.free_idx] = slot.transform.to_latent(c_vals[col]);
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
                    diag_scale[j] = if col_norm > 1e-30 { col_norm } else { 1.0 };
                } else {
                    diag_scale[j] = diag_scale[j].max(col_norm);
                }
            }

            let g_cos = scaled_gradient_cos_norm(grad_nl.as_slice(), &h_nl, cost);
            if g_cos <= self.gtol {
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

                let nl_step_converged = d_alpha
                    .iter()
                    .zip(nl_free.iter())
                    .all(|(&da, &f_idx)| da.abs() <= self.xtol * (phi[f_idx].abs() + self.xtol));
                if nl_step_converged {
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
                    let d2 = (diag_scale[j] * diag_scale[j]).max(1e-60);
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

                    let tol_scale = cost.max(1e-30);
                    if actual_red <= self.ftol * tol_scale
                        && pred_red <= self.ftol * tol_scale
                        && rho <= 2.0
                    {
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
