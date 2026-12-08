//! Damped Fisher-Scoring Trust-Region solver for exact Poisson Cash deviance
//! ($C$-statistic):
//!
//! $$C(\theta) = 2 \sum_{i=1}^m \left[f_i(\theta) - y_i - y_i \ln\!\left(\frac{f_i(\theta)}{y_i}\right)\right]$$
//!
//! Eliminates Neyman $\chi^2$ downward net-area bias on low-count spectra
//! (0–10 counts/bin) while converging at Gauss-Newton speed using the expected
//! Fisher Information Matrix $\mathbf{F} = \mathbf{J}^T \operatorname{diag}(1/f_i)\mathbf{J}$.

use nalgebra::{DMatrix, DVector};

use crate::error::{FitError, Result};
use crate::objective::Objective;
use crate::report::{FitReport, TerminationReason};
use crate::solver::{FitProblem, Solver};
use crate::solvers::common::{
    assemble_poisson_fisher, build_report, cash_deviance, is_step_converged,
    scaled_gradient_cos_norm,
};
use crate::tape::{CompiledModel, EvalScratch};

/// Damped Fisher-scoring trust-region solver for [`Objective::PoissonCash`].
#[derive(Debug, Clone)]
pub struct PoissonFisher {
    /// Maximum number of outer Fisher-scoring iterations (default `300`).
    pub max_iter: usize,
    /// Relative deviance change stopping tolerance (default `1e-10`).
    pub ftol: f64,
    /// Relative parameter step stopping tolerance (default `1e-10`).
    pub xtol: f64,
    /// Scaled gradient cosine-norm stopping tolerance (default `1e-10`).
    pub gtol: f64,
    /// Initial Levenberg-Marquardt damping factor $\lambda_0$ (default `1e-3`).
    pub initial_lambda: f64,
    /// Maximum allowed damping factor before reporting [`TerminationReason::Stagnated`] (default `1e16`).
    pub max_lambda: f64,
}

impl Default for PoissonFisher {
    fn default() -> Self {
        Self {
            max_iter: 300,
            ftol: 1e-10,
            xtol: 1e-10,
            gtol: 1e-10,
            initial_lambda: 1e-3,
            max_lambda: 1e16,
        }
    }
}

impl PoissonFisher {
    /// Set the maximum number of outer iterations.
    pub const fn with_max_iter(mut self, max_iter: usize) -> Self {
        self.max_iter = max_iter;
        self
    }

    /// Set the relative deviance (`ftol`), step (`xtol`), and gradient (`gtol`) stopping tolerances.
    pub const fn with_tolerances(mut self, ftol: f64, xtol: f64, gtol: f64) -> Self {
        self.ftol = ftol;
        self.xtol = xtol;
        self.gtol = gtol;
        self
    }

    pub(crate) fn solve_from_phi<X: Copy + Send + Sync + 'static>(
        &self,
        compiled: &CompiledModel<X>,
        problem: &FitProblem<'_, X>,
        scratch: &mut EvalScratch,
        initial_phi: &[f64],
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

        let mut phi = initial_phi.to_vec();
        let mut phi_try = vec![0.0_f64; p];
        let mut diag_scale = vec![0.0_f64; p];
        let mut f_mat = DMatrix::<f64>::zeros(p, p);
        let mut a_mat = DMatrix::<f64>::zeros(p, p);
        let mut score = DVector::<f64>::zeros(p);
        let mut scaled_score = DVector::<f64>::zeros(p);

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

            let cost = assemble_poisson_fisher(vals, jac, problem.y, &mut f_mat, &mut score)?;

            for j in 0..p {
                let col_norm = f_mat[(j, j)].max(0.0).sqrt();
                if iter == 0 {
                    diag_scale[j] = if col_norm > 1e-30 { col_norm } else { 1.0 };
                } else {
                    diag_scale[j] = diag_scale[j].max(col_norm);
                }
            }

            let g_cos = scaled_gradient_cos_norm(score.as_slice(), &f_mat, cost);
            if g_cos <= self.gtol {
                termination = TerminationReason::GradientTolerance;
                break;
            }

            for j in 0..p {
                scaled_score[j] = score[j] / diag_scale[j];
            }

            let mut accepted = false;
            for _inner in 0..64 {
                if lambda > self.max_lambda {
                    break;
                }
                for r in 0..p {
                    let inv_dr = 1.0 / diag_scale[r];
                    for c in 0..p {
                        a_mat[(r, c)] = f_mat[(r, c)] * inv_dr / diag_scale[c];
                    }
                    a_mat[(r, r)] += lambda;
                }

                let svd = a_mat.clone().svd(true, true);
                let Ok(mut dphi) = svd.solve(&scaled_score, 1e-14) else {
                    lambda *= nu;
                    nu *= 2.0;
                    continue;
                };
                for j in 0..p {
                    dphi[j] /= diag_scale[j];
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

                // Reject steps that produce non-positive predicted counts f_i <= 0
                let Ok(deviance_try) = cash_deviance(vals_try, problem.y) else {
                    lambda *= nu;
                    nu *= 2.0;
                    continue;
                };
                let cost_try = 0.5 * deviance_try;
                let actual_red = cost - cost_try;

                let mut pred_red = 0.0_f64;
                for j in 0..p {
                    let d2 = (diag_scale[j] * diag_scale[j]).max(1e-60);
                    pred_red = dphi[j].mul_add(lambda.mul_add(d2 * dphi[j], score[j]), pred_red);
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

        // Ensure report uses PoissonCash Fisher covariance even if caller invoked PoissonFisher directly
        let mut cash_problem = problem.clone();
        cash_problem.objective = Objective::PoissonCash;
        build_report(
            compiled,
            &cash_problem,
            scratch,
            phi,
            niter,
            nfev,
            njev,
            termination,
        )
    }
}

impl<X: Copy + Send + Sync + 'static> Solver<X> for PoissonFisher {
    fn solve(
        &self,
        compiled: &CompiledModel<X>,
        problem: &FitProblem<'_, X>,
        scratch: &mut EvalScratch,
    ) -> Result<FitReport<X>> {
        self.solve_from_phi(compiled, problem, scratch, compiled.initial_phi())
    }
}
