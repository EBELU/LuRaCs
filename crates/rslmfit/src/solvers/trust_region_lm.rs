//! Production-grade Trust-Region Levenberg-Marquardt solver (`TrustRegionLm`).
//!
//! Features:
//! - Dedicated unweighted OLS fast path (zero weight multiplications)
//! - Weighted least squares & Triggs robust M-estimator losses
//! - Adaptive Moré diagonal column scaling $D_j = \max(D_j, \|J_{\cdot j}\|_2)$
//! - Column-equilibrated SVD step solve & Moore-Penrose covariance
//! - Nielsen continuous damping update $\lambda \leftarrow \lambda \max(1/3, 1 - (2\rho - 1)^3)$
//! - Optional Transtrum–Sethna Geodesic Acceleration via exact [`Jet2`](crate::autodiff::Jet2)

use nalgebra::{DMatrix, DVector};

use crate::error::{FitError, Result};
use crate::objective::Objective;
use crate::report::{FitReport, TerminationReason};
use crate::solver::{FitProblem, Solver};
use crate::solvers::PoissonFisher;
use crate::solvers::common::{
    assemble_normal_equations, build_report, eval_scalar_cost, is_step_converged,
    scaled_gradient_cos_norm,
};
use crate::tape::{CompiledModel, EvalScratch};

/// Trust-Region Levenberg-Marquardt optimizer.
#[derive(Debug, Clone)]
pub struct TrustRegionLm {
    /// Maximum number of outer Levenberg-Marquardt iterations (default `300`).
    pub max_iter: usize,
    /// Relative cost change stopping tolerance (default `1e-10`).
    pub ftol: f64,
    /// Relative parameter step stopping tolerance (default `1e-10`).
    pub xtol: f64,
    /// Scaled gradient cosine-norm stopping tolerance (default `1e-10`).
    pub gtol: f64,
    /// Initial damping parameter $\lambda_0$ (default `1e-3`).
    pub initial_lambda: f64,
    /// Maximum allowed damping parameter before reporting [`TerminationReason::Stagnated`] (default `1e16`).
    pub max_lambda: f64,
    /// Enable Transtrum–Sethna 2nd-order Geodesic Acceleration (default `true`).
    pub geodesic_acceleration: bool,
    /// Maximum allowed ratio $\|a\|_2 / \|v\|_2$ for geodesic acceleration.
    pub max_accel_ratio: f64,
}

impl Default for TrustRegionLm {
    fn default() -> Self {
        Self {
            max_iter: 300,
            ftol: 1e-10,
            xtol: 1e-10,
            gtol: 1e-10,
            initial_lambda: 1e-3,
            max_lambda: 1e16,
            geodesic_acceleration: true,
            max_accel_ratio: 0.75,
        }
    }
}

impl TrustRegionLm {
    /// Set the maximum number of outer Levenberg-Marquardt iterations.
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

    /// Enable or disable Transtrum–Sethna second-order geodesic acceleration.
    pub const fn with_geodesic_acceleration(mut self, enabled: bool) -> Self {
        self.geodesic_acceleration = enabled;
        self
    }

    /// Run LM starting from an explicit latent vector `initial_phi` (used by
    /// `GlobalThenLocal` polish and `VarPro`).
    pub(crate) fn solve_from_phi<X: Copy + Send + Sync + 'static>(
        &self,
        compiled: &CompiledModel<X>,
        problem: &FitProblem<'_, X>,
        scratch: &mut EvalScratch,
        initial_phi: &[f64],
    ) -> Result<FitReport<X>> {
        if problem.objective == Objective::PoissonCash {
            return PoissonFisher {
                max_iter: self.max_iter,
                ftol: self.ftol,
                xtol: self.xtol,
                gtol: self.gtol,
                initial_lambda: self.initial_lambda,
                max_lambda: self.max_lambda,
            }
            .solve_from_phi(compiled, problem, scratch, initial_phi);
        }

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

        let mut phi = initial_phi.to_vec();
        let mut phi_try = vec![0.0_f64; p];
        let mut diag_scale = vec![0.0_f64; p];
        let mut h_mat = DMatrix::<f64>::zeros(p, p);
        let mut a_mat = DMatrix::<f64>::zeros(p, p);
        let mut grad = DVector::<f64>::zeros(p);
        let mut scaled_grad = DVector::<f64>::zeros(p);
        let mut rhs_a = DVector::<f64>::zeros(p);

        let mut lambda = self.initial_lambda;
        let mut nu = 2.0_f64;
        let mut niter = 0_usize;
        let mut nfev = 0_usize;
        let mut njev = 0_usize;
        let mut termination = TerminationReason::MaxIterations;

        for iter in 0..self.max_iter {
            niter = iter + 1;

            let (vals, jac) = compiled.eval_and_jacobian(scratch, problem.x, &phi)?;
            nfev += 1;
            njev += 1;

            let cost = assemble_normal_equations(
                vals,
                jac,
                problem.y,
                problem.sqrt_weights,
                problem.loss,
                &mut h_mat,
                &mut grad,
            );

            for j in 0..p {
                let col_norm = h_mat[(j, j)].max(0.0).sqrt();
                if iter == 0 {
                    diag_scale[j] = if col_norm > 1e-30 { col_norm } else { 1.0 };
                } else {
                    diag_scale[j] = diag_scale[j].max(col_norm);
                }
            }

            let g_cos = scaled_gradient_cos_norm(grad.as_slice(), &h_mat, cost);
            if g_cos <= self.gtol {
                termination = TerminationReason::GradientTolerance;
                break;
            }

            for j in 0..p {
                scaled_grad[j] = grad[j] / diag_scale[j];
            }

            let mut accepted = false;
            for _inner in 0..64 {
                if lambda > self.max_lambda {
                    break;
                }
                for r in 0..p {
                    let inv_dr = 1.0 / diag_scale[r];
                    for c in 0..p {
                        a_mat[(r, c)] = h_mat[(r, c)] * inv_dr / diag_scale[c];
                    }
                    a_mat[(r, r)] += lambda;
                }

                let svd = a_mat.clone().svd(true, true);
                let Ok(v_hat) = svd.solve(&scaled_grad, 1e-14) else {
                    lambda *= nu;
                    nu *= 2.0;
                    continue;
                };
                let mut v_step = v_hat;
                for j in 0..p {
                    v_step[j] /= diag_scale[j];
                }

                let mut dphi = v_step.clone();
                if self.geodesic_acceleration
                    && problem.loss.is_linear()
                    && let Ok(Some(_)) =
                        compiled.eval_directional_d2(scratch, problem.x, &phi, v_step.as_slice())
                {
                    nfev += 1;
                    let f_vv = &scratch.fd_plus[..m];
                    let jac_ref = &scratch.reg_jacs[..m * p];
                    rhs_a.fill(0.0);
                    match problem.sqrt_weights {
                        None => {
                            for c in 0..p {
                                let col = &jac_ref[c * m..(c + 1) * m];
                                let mut dot = 0.0;
                                for (&jci, &fvvi) in col.iter().zip(f_vv.iter()) {
                                    dot = jci.mul_add(fvvi, dot);
                                }
                                rhs_a[c] = (-0.5 * dot) / diag_scale[c];
                            }
                        }
                        Some(sw) => {
                            for c in 0..p {
                                let col = &jac_ref[c * m..(c + 1) * m];
                                let mut dot = 0.0;
                                for ((&jci, &fvvi), &swi) in
                                    col.iter().zip(f_vv.iter()).zip(sw.iter())
                                {
                                    dot = (jci * swi).mul_add(fvvi * swi, dot);
                                }
                                rhs_a[c] = (-0.5 * dot) / diag_scale[c];
                            }
                        }
                    }
                    if let Ok(mut a_step) = svd.solve(&rhs_a, 1e-14) {
                        for j in 0..p {
                            a_step[j] /= diag_scale[j];
                        }
                        let v_norm = v_step.norm();
                        let a_norm = a_step.norm();
                        if v_norm > 0.0
                            && a_norm.is_finite()
                            && (a_norm / v_norm) <= self.max_accel_ratio
                        {
                            dphi += a_step;
                        }
                    }
                }

                if is_step_converged(dphi.as_slice(), &phi, self.xtol) {
                    termination = TerminationReason::StepTolerance;
                    accepted = true;
                    break;
                }

                for j in 0..p {
                    phi_try[j] = phi[j] + dphi[j];
                }

                let Ok(vals_try) = compiled.eval(scratch, problem.x, &phi_try) else {
                    lambda *= nu;
                    nu *= 2.0;
                    continue;
                };
                nfev += 1;

                let Ok(cost_try) = eval_scalar_cost(
                    vals_try,
                    problem.y,
                    problem.sqrt_weights,
                    problem.loss,
                    Objective::LeastSquares,
                ) else {
                    lambda *= nu;
                    nu *= 2.0;
                    continue;
                };
                let actual_red = cost - cost_try;

                // Evaluate trust-region predicted reduction on the Gauss-Newton velocity
                // step `v_step` (guaranteed strictly positive whenever grad != 0, per
                // Transtrum & Sethna 2012).
                let mut pred_red = 0.0_f64;
                for j in 0..p {
                    let d2 = (diag_scale[j] * diag_scale[j]).max(1e-60);
                    pred_red =
                        v_step[j].mul_add(lambda.mul_add(d2 * v_step[j], grad[j]), pred_red);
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

impl<X: Copy + Send + Sync + 'static> Solver<X> for TrustRegionLm {
    fn solve(
        &self,
        compiled: &CompiledModel<X>,
        problem: &FitProblem<'_, X>,
        scratch: &mut EvalScratch,
    ) -> Result<FitReport<X>> {
        self.solve_from_phi(compiled, problem, scratch, compiled.initial_phi())
    }
}
