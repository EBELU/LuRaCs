//! Limited-Memory BFGS (`Lbfgs`) quasi-Newton solver with two-loop recursion
//! and Armijo / curvature-guarded backtracking line search.
//!
//! Operates in $O(m \cdot p)$ time and memory per iteration across **any**
//! smooth [`Objective`](crate::objective::Objective) (unweighted OLS, WLS,
//! Triggs robust losses, and Poisson Cash $C$-stat), respecting all parameter
//! bounds and linear/nonlinear ties via [`ParamMapping`](crate::params::ParamMapping).

use std::collections::VecDeque;

use crate::error::{FitError, Result};
use crate::report::{FitReport, TerminationReason};
use crate::solver::{FitProblem, Solver};
use crate::solvers::common::{build_report, eval_scalar_cost, eval_scalar_cost_and_grad};
use crate::tape::{CompiledModel, EvalScratch};

/// Limited-Memory BFGS quasi-Newton optimizer.
#[derive(Debug, Clone)]
pub struct Lbfgs {
    /// Number of `(s_k, y_k)` curvature history pairs retained (default `10`).
    pub history_size: usize,
    pub max_iter: usize,
    pub ftol: f64,
    pub xtol: f64,
    pub gtol: f64,
}

impl Default for Lbfgs {
    fn default() -> Self {
        Self {
            history_size: 10,
            max_iter: 400,
            ftol: 1e-11,
            xtol: 1e-10,
            gtol: 1e-8,
        }
    }
}

impl Lbfgs {
    pub const fn with_history_size(mut self, m: usize) -> Self {
        self.history_size = m;
        self
    }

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
        let mut phi_next = vec![0.0_f64; p];
        let mut grad = vec![0.0_f64; p];
        let mut grad_next = vec![0.0_f64; p];
        let mut dir = vec![0.0_f64; p];

        let mut s_hist: VecDeque<Vec<f64>> = VecDeque::with_capacity(self.history_size);
        let mut y_hist: VecDeque<Vec<f64>> = VecDeque::with_capacity(self.history_size);
        let mut rho_hist: VecDeque<f64> = VecDeque::with_capacity(self.history_size);

        let mut niter = 0_usize;
        let mut nfev = 0_usize;
        let mut njev = 0_usize;
        let mut termination = TerminationReason::MaxIterations;

        let (vals0, jac0) = compiled.eval_and_jacobian(scratch, problem.x, &phi)?;
        nfev += 1;
        njev += 1;
        let mut cost = eval_scalar_cost_and_grad(
            vals0,
            jac0,
            problem.y,
            problem.sqrt_weights,
            problem.loss,
            problem.objective,
            &mut grad,
        )?;

        for iter in 0..self.max_iter {
            niter = iter + 1;

            let g_inf = grad.iter().fold(0.0_f64, |acc, &v| acc.max(v.abs()));
            if g_inf <= self.gtol {
                termination = TerminationReason::GradientTolerance;
                break;
            }

            // Two-loop L-BFGS recursion to compute search direction `dir = -H_k * grad`
            two_loop_direction(&grad, &s_hist, &y_hist, &rho_hist, &mut dir);

            // Ensure descent direction; reset history to steepest descent if not
            let mut slope: f64 = grad.iter().zip(dir.iter()).map(|(&g, &d)| g * d).sum();
            if !slope.is_finite() || slope >= 0.0 {
                s_hist.clear();
                y_hist.clear();
                rho_hist.clear();
                for (d, &g) in dir.iter_mut().zip(grad.iter()) {
                    *d = -g;
                }
                slope = grad.iter().zip(dir.iter()).map(|(&g, &d)| g * d).sum();
            }

            // Initial step length (unit step once curvature history exists)
            let mut alpha = if s_hist.is_empty() {
                let g_norm = grad.iter().map(|v| v * v).sum::<f64>().sqrt();
                if g_norm > 1.0 { 1.0 / g_norm } else { 1.0 }
            } else {
                1.0
            };

            // Armijo backtracking line search
            let c1 = 1e-4_f64;
            let mut step_accepted = false;
            let mut cost_next = cost;

            for _ls in 0..40 {
                for j in 0..p {
                    phi_next[j] = alpha.mul_add(dir[j], phi[j]);
                }
                nfev += 1;
                if let Ok(vals_try) = compiled.eval(scratch, problem.x, &phi_next)
                    && let Ok(c_try) = eval_scalar_cost(
                        vals_try,
                        problem.y,
                        problem.sqrt_weights,
                        problem.loss,
                        problem.objective,
                    )
                    && c_try <= (c1 * alpha).mul_add(slope, cost)
                {
                    cost_next = c_try;
                    step_accepted = true;
                    break;
                }
                alpha *= 0.5;
                if alpha < 1e-16 {
                    break;
                }
            }

            if !step_accepted {
                if !s_hist.is_empty() {
                    // Reset L-BFGS curvature memory once and retry steepest descent
                    s_hist.clear();
                    y_hist.clear();
                    rho_hist.clear();
                    continue;
                }
                termination = TerminationReason::Stagnated;
                break;
            }

            // Evaluate gradient at accepted point
            let (vals_n, jac_n) = compiled.eval_and_jacobian(scratch, problem.x, &phi_next)?;
            nfev += 1;
            njev += 1;
            let _ = eval_scalar_cost_and_grad(
                vals_n,
                jac_n,
                problem.y,
                problem.sqrt_weights,
                problem.loss,
                problem.objective,
                &mut grad_next,
            )?;

            let s_vec: Vec<f64> = phi_next
                .iter()
                .zip(phi.iter())
                .map(|(&a, &b)| a - b)
                .collect();
            let y_vec: Vec<f64> = grad_next
                .iter()
                .zip(grad.iter())
                .map(|(&a, &b)| a - b)
                .collect();
            let sy: f64 = s_vec.iter().zip(y_vec.iter()).map(|(&a, &b)| a * b).sum();
            let step_norm = s_vec.iter().map(|v| v * v).sum::<f64>().sqrt();
            let phi_norm = phi.iter().map(|v| v * v).sum::<f64>().sqrt();

            if sy > 1e-14 * step_norm * y_vec.iter().map(|v| v * v).sum::<f64>().sqrt() {
                if s_hist.len() == self.history_size {
                    s_hist.pop_front();
                    y_hist.pop_front();
                    rho_hist.pop_front();
                }
                s_hist.push_back(s_vec);
                y_hist.push_back(y_vec);
                rho_hist.push_back(1.0 / sy);
            }

            let actual_red = cost - cost_next;
            phi.copy_from_slice(&phi_next);
            grad.copy_from_slice(&grad_next);
            cost = cost_next;

            if step_norm <= self.xtol * (phi_norm + self.xtol) {
                termination = TerminationReason::StepTolerance;
                break;
            }
            if actual_red.abs() <= self.ftol * cost.max(1.0) {
                termination = TerminationReason::CostTolerance;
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

fn two_loop_direction(
    grad: &[f64],
    s_hist: &VecDeque<Vec<f64>>,
    y_hist: &VecDeque<Vec<f64>>,
    rho_hist: &VecDeque<f64>,
    dir_out: &mut [f64],
) {
    let k = s_hist.len();
    dir_out.copy_from_slice(grad);
    if k == 0 {
        for d in dir_out.iter_mut() {
            *d = -*d;
        }
        return;
    }

    let mut alphas = vec![0.0_f64; k];
    for i in (0..k).rev() {
        let dot: f64 = s_hist[i]
            .iter()
            .zip(dir_out.iter())
            .map(|(&s, &q)| s * q)
            .sum();
        let a = rho_hist[i] * dot;
        alphas[i] = a;
        for (q, &y) in dir_out.iter_mut().zip(y_hist[i].iter()) {
            *q = a.mul_add(-y, *q);
        }
    }

    let sy: f64 = s_hist[k - 1]
        .iter()
        .zip(y_hist[k - 1].iter())
        .map(|(&s, &y)| s * y)
        .sum();
    let yy: f64 = y_hist[k - 1].iter().map(|&y| y * y).sum();
    let gamma = if yy > 0.0 { sy / yy } else { 1.0 };
    for r in dir_out.iter_mut() {
        *r *= gamma;
    }

    for i in 0..k {
        let dot: f64 = y_hist[i]
            .iter()
            .zip(dir_out.iter())
            .map(|(&y, &r)| y * r)
            .sum();
        let beta = rho_hist[i] * dot;
        let diff = alphas[i] - beta;
        for (r, &s) in dir_out.iter_mut().zip(s_hist[i].iter()) {
            *r = diff.mul_add(s, *r);
        }
    }

    for d in dir_out.iter_mut() {
        *d = -*d;
    }
}

impl<X: Copy + Send + Sync + 'static> Solver<X> for Lbfgs {
    fn solve(
        &self,
        compiled: &CompiledModel<X>,
        problem: &FitProblem<'_, X>,
        scratch: &mut EvalScratch,
    ) -> Result<FitReport<X>> {
        self.solve_from_phi(compiled, problem, scratch, compiled.initial_phi())
    }
}
