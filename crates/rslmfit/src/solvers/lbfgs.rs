//! Limited-Memory BFGS (`Lbfgs`) quasi-Newton solver with pre-allocated
//! two-loop history ring buffer and Armijo backtracking line search.
//!
//! Operates in $O(m \cdot p)$ time and **zero per-iteration heap allocations**
//! across any smooth [`Objective`] (unweighted OLS,
//! WLS, Triggs robust losses, and Poisson Cash $C$-stat), respecting all
//! parameter bounds and linear/nonlinear ties via [`ParamMapping`](crate::params::ParamMapping).

use crate::error::{FitError, Result};
use crate::objective::Objective;
use crate::report::{FitReport, TerminationReason};
use crate::solver::{FitProblem, Solver};
use crate::solvers::common::{
    POISSON_MODEL_FLOOR, build_report, eval_scalar_cost, eval_scalar_cost_and_grad,
    is_step_converged,
};
use crate::tape::{CompiledModel, EvalScratch};

/// Limited-Memory BFGS quasi-Newton optimizer.
#[derive(Debug, Clone)]
pub struct Lbfgs {
    /// Number of `(s_k, y_k)` curvature history pairs retained (default `10`).
    pub history_size: usize,
    /// Maximum number of quasi-Newton iterations (default `400`).
    pub max_iter: usize,
    /// Relative objective change stopping tolerance (default `1e-11`).
    pub ftol: f64,
    /// Relative parameter step stopping tolerance (default `1e-10`).
    pub xtol: f64,
    /// Scaled gradient stopping tolerance (default `1e-8`).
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

/// Pre-allocated circular history buffer avoiding per-iteration `Vec` allocations.
struct LbfgsHistory {
    cap: usize,
    len: usize,
    head: usize,
    s: Vec<Vec<f64>>,
    y: Vec<Vec<f64>>,
    rho: Vec<f64>,
    alphas: Vec<f64>,
}

impl LbfgsHistory {
    fn new(cap: usize, p: usize) -> Self {
        Self {
            cap,
            len: 0,
            head: 0,
            s: vec![vec![0.0; p]; cap],
            y: vec![vec![0.0; p]; cap],
            rho: vec![0.0; cap],
            alphas: vec![0.0; cap],
        }
    }

    const fn is_empty(&self) -> bool {
        self.len == 0
    }

    const fn clear(&mut self) {
        self.len = 0;
        self.head = 0;
    }

    const fn slot_index(&self, logical_idx: usize) -> usize {
        (self.head + logical_idx) % self.cap
    }

    fn push(&mut self, s_in: &[f64], y_in: &[f64], rho_val: f64) {
        if self.cap == 0 {
            return;
        }
        let slot = if self.len < self.cap {
            let idx = (self.head + self.len) % self.cap;
            self.len += 1;
            idx
        } else {
            let idx = self.head;
            self.head = (self.head + 1) % self.cap;
            idx
        };
        self.s[slot].copy_from_slice(s_in);
        self.y[slot].copy_from_slice(y_in);
        self.rho[slot] = rho_val;
    }

    fn two_loop_direction(&mut self, grad: &[f64], diag_h: &[f64], dir_out: &mut [f64]) {
        dir_out.copy_from_slice(grad);
        if self.len == 0 {
            // Diagonal Gauss-Newton / Fisher Jacobi-preconditioned steepest descent on step 0
            for (d, &h_jj) in dir_out.iter_mut().zip(diag_h.iter()) {
                let scale = if h_jj > 1e-60 { 1.0 / h_jj } else { 1.0 };
                *d = -(*d) * scale;
            }
            return;
        }

        for i in (0..self.len).rev() {
            let slot = self.slot_index(i);
            let dot: f64 = self.s[slot]
                .iter()
                .zip(dir_out.iter())
                .map(|(&s, &q)| s * q)
                .sum();
            let a = self.rho[slot] * dot;
            self.alphas[i] = a;
            for (q, &yv) in dir_out.iter_mut().zip(self.y[slot].iter()) {
                *q = a.mul_add(-yv, *q);
            }
        }

        let last = self.slot_index(self.len - 1);
        let sy: f64 = self.s[last]
            .iter()
            .zip(self.y[last].iter())
            .map(|(&s, &y)| s * y)
            .sum();
        let yy: f64 = self.y[last].iter().map(|&y| y * y).sum();
        let gamma = if yy > 0.0 { sy / yy } else { 1.0 };
        for r in dir_out.iter_mut() {
            *r *= gamma;
        }

        for i in 0..self.len {
            let slot = self.slot_index(i);
            let dot: f64 = self.y[slot]
                .iter()
                .zip(dir_out.iter())
                .map(|(&y, &r)| y * r)
                .sum();
            let beta = self.rho[slot] * dot;
            let diff = self.alphas[i] - beta;
            for (r, &sv) in dir_out.iter_mut().zip(self.s[slot].iter()) {
                *r = diff.mul_add(sv, *r);
            }
        }

        for d in dir_out.iter_mut() {
            *d = -*d;
        }
    }
}

fn lbfgs_cosine_grad_and_diag(
    grad: &[f64],
    vals: &[f64],
    jac: &[f64],
    sqrt_weights: Option<&[f64]>,
    objective: Objective,
    cost: f64,
    diag_h_out: &mut [f64],
) -> f64 {
    let m = vals.len();
    let r_norm = if cost > 1e-300 {
        (2.0 * cost).sqrt()
    } else {
        0.0
    };
    let mut max_cos = 0.0_f64;
    for (j, &gj) in grad.iter().enumerate() {
        let col = &jac[j * m..(j + 1) * m];
        let col_sq: f64 = match (objective, sqrt_weights) {
            (Objective::PoissonCash, _) => col
                .iter()
                .zip(vals.iter())
                .map(|(&jci, &fi)| (jci * jci) / fi.max(POISSON_MODEL_FLOOR))
                .sum(),
            (Objective::LeastSquares, None) => col.iter().map(|&jci| jci * jci).sum(),
            (Objective::LeastSquares, Some(sw)) => col
                .iter()
                .zip(sw.iter())
                .map(|(&jci, &swi)| {
                    let wj = swi * jci;
                    wj * wj
                })
                .sum(),
        };
        diag_h_out[j] = col_sq.max(0.0);
        if cost > 1e-300 {
            let col_norm = diag_h_out[j].sqrt();
            if col_norm > 1e-300 {
                max_cos = max_cos.max(gj.abs() / (col_norm * r_norm));
            }
        }
    }
    max_cos
}

impl Lbfgs {
    /// Set the number of `(s_k, y_k)` curvature history pairs retained.
    pub const fn with_history_size(mut self, m: usize) -> Self {
        self.history_size = m;
        self
    }

    /// Set the maximum number of quasi-Newton iterations.
    pub const fn with_max_iter(mut self, max_iter: usize) -> Self {
        self.max_iter = max_iter;
        self
    }

    /// Set the relative objective (`ftol`), step (`xtol`), and gradient (`gtol`) tolerances.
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
        let mut diag_h = vec![1.0_f64; p];
        let mut s_buf = vec![0.0_f64; p];
        let mut y_buf = vec![0.0_f64; p];
        let mut hist = LbfgsHistory::new(self.history_size, p);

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
        let mut g_cos = lbfgs_cosine_grad_and_diag(
            &grad,
            vals0,
            jac0,
            problem.sqrt_weights,
            problem.objective,
            cost,
            &mut diag_h,
        );

        for iter in 0..self.max_iter {
            niter = iter + 1;

            if g_cos <= self.gtol {
                termination = TerminationReason::GradientTolerance;
                break;
            }

            hist.two_loop_direction(&grad, &diag_h, &mut dir);

            let mut slope: f64 = grad.iter().zip(dir.iter()).map(|(&g, &d)| g * d).sum();
            if !slope.is_finite() || slope >= 0.0 {
                hist.clear();
                hist.two_loop_direction(&grad, &diag_h, &mut dir);
                slope = grad.iter().zip(dir.iter()).map(|(&g, &d)| g * d).sum();
            }

            let mut alpha = 1.0_f64;

            let c1 = 1e-4_f64;
            let mut step_accepted = false;
            let mut cost_next = cost;

            for _ls in 0..44 {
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
                if !hist.is_empty() {
                    hist.clear();
                    continue;
                }
                termination = TerminationReason::Stagnated;
                break;
            }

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
            g_cos = lbfgs_cosine_grad_and_diag(
                &grad_next,
                vals_n,
                jac_n,
                problem.sqrt_weights,
                problem.objective,
                cost_next,
                &mut diag_h,
            );

            for j in 0..p {
                s_buf[j] = phi_next[j] - phi[j];
                y_buf[j] = grad_next[j] - grad[j];
            }
            let sy: f64 = s_buf.iter().zip(y_buf.iter()).map(|(&a, &b)| a * b).sum();
            let step_norm = s_buf.iter().map(|v| v * v).sum::<f64>().sqrt();
            let y_norm = y_buf.iter().map(|v| v * v).sum::<f64>().sqrt();

            if sy > 1e-14 * step_norm * y_norm {
                hist.push(&s_buf, &y_buf, 1.0 / sy);
            }

            let actual_red = cost - cost_next;
            let step_done = is_step_converged(&s_buf, &phi, self.xtol);
            phi.copy_from_slice(&phi_next);
            grad.copy_from_slice(&grad_next);
            cost = cost_next;

            if step_done {
                termination = TerminationReason::StepTolerance;
                break;
            }
            if actual_red.abs() <= self.ftol * cost.max(1e-30) {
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

// ===========================================================================
// LbfgsB: Native Projected Box-Constrained L-BFGS-B
// ===========================================================================

/// Native projected active-set box-constrained quasi-Newton solver (`L-BFGS-B`).
///
/// Unlike smooth latent-space [`Lbfgs`], `LbfgsB` optimizes directly in physical
/// bounded space $\theta \in [l, u]$ using Bertsekas projected Armijo searches
/// and active-set subspace two-loop curvature updates, attaining exact boundary
/// solutions (e.g. $\theta_j = 0.0$) in finite steps with KKT projected-gradient
/// optimality while still supporting all fixed parameters and linear/nonlinear ties.
#[derive(Debug, Clone)]
pub struct LbfgsB {
    /// Number of `(s_k, y_k)` curvature history pairs retained (default `10`).
    pub history_size: usize,
    /// Maximum number of projected quasi-Newton iterations (default `400`).
    pub max_iter: usize,
    /// Relative objective change stopping tolerance (default `1e-11`).
    pub ftol: f64,
    /// Relative parameter step stopping tolerance (default `1e-10`).
    pub xtol: f64,
    /// Projected-gradient KKT stopping tolerance (default `1e-8`).
    pub gtol: f64,
}

impl Default for LbfgsB {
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

impl LbfgsB {
    /// Set the number of `(s_k, y_k)` curvature history pairs retained.
    pub const fn with_history_size(mut self, m: usize) -> Self {
        self.history_size = m;
        self
    }

    /// Set the maximum number of projected quasi-Newton iterations.
    pub const fn with_max_iter(mut self, max_iter: usize) -> Self {
        self.max_iter = max_iter;
        self
    }

    /// Set the relative objective (`ftol`), step (`xtol`), and projected-gradient (`gtol`) tolerances.
    pub const fn with_tolerances(mut self, ftol: f64, xtol: f64, gtol: f64) -> Self {
        self.ftol = ftol;
        self.xtol = xtol;
        self.gtol = gtol;
        self
    }
}

impl<X: Copy + Send + Sync + 'static> Solver<X> for LbfgsB {
    fn solve(
        &self,
        compiled: &CompiledModel<X>,
        problem: &FitProblem<'_, X>,
        _scratch: &mut EvalScratch,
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

        // Build unconstrained ParamMapping over the exact same free parameters & ties,
        // handling [lo, hi] directly via Euclidean projection in physical coordinates.
        let orig_params = compiled.source_params();
        let mut raw_params = orig_params.clone();
        let mut lo = Vec::with_capacity(p);
        let mut hi = Vec::with_capacity(p);
        let mut x = Vec::with_capacity(p);
        let mut free_names = Vec::with_capacity(p);

        for &param_idx in &compiled.mapping.free_to_param {
            let name = &compiled.mapping.names[param_idx];
            let entry = raw_params
                .get_mut(name.as_str())
                .map_err(|_| FitError::UnknownParameter(name.clone()))?;
            lo.push(entry.min);
            hi.push(entry.max);
            x.push(entry.value.clamp(entry.min, entry.max));
            free_names.push(name.clone());
            entry.min = f64::NEG_INFINITY;
            entry.max = f64::INFINITY;
        }

        let raw_compiled = compiled.source_model.compile(&raw_params)?;
        let mut raw_scratch = EvalScratch::new(&raw_compiled, m);

        let mut x_next = vec![0.0_f64; p];
        let mut grad = vec![0.0_f64; p];
        let mut grad_next = vec![0.0_f64; p];
        let mut masked_grad = vec![0.0_f64; p];
        let mut dir = vec![0.0_f64; p];
        let mut diag_h = vec![1.0_f64; p];
        let mut active = vec![false; p];
        let mut s_buf = vec![0.0_f64; p];
        let mut y_buf = vec![0.0_f64; p];
        let mut hist = LbfgsHistory::new(self.history_size, p);

        let mut niter = 0_usize;
        let mut nfev = 0_usize;
        let mut njev = 0_usize;
        let mut termination = TerminationReason::MaxIterations;

        let (vals0, jac0) = raw_compiled.eval_and_jacobian(&mut raw_scratch, problem.x, &x)?;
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
        let _ = lbfgs_cosine_grad_and_diag(
            &grad,
            vals0,
            jac0,
            problem.sqrt_weights,
            problem.objective,
            cost,
            &mut diag_h,
        );

        for iter in 0..self.max_iter {
            niter = iter + 1;

            // Identify KKT active bound set and check projected gradient cosine norm
            let r_norm = if cost > 1e-300 { (2.0 * cost).sqrt() } else { 0.0 };
            let mut max_proj_cos = 0.0_f64;
            for j in 0..p {
                let at_lo = lo[j].is_finite() && x[j] <= lo[j] + 1e-15 && grad[j] >= 0.0;
                let at_hi = hi[j].is_finite() && x[j] >= hi[j] - 1e-15 && grad[j] <= 0.0;
                active[j] = at_lo || at_hi;
                masked_grad[j] = if active[j] { 0.0 } else { grad[j] };
                if !active[j] && cost > 1e-300 {
                    let col_norm = diag_h[j].sqrt();
                    if col_norm > 1e-300 {
                        max_proj_cos = max_proj_cos.max(grad[j].abs() / (col_norm * r_norm));
                    }
                }
            }

            if max_proj_cos <= self.gtol {
                termination = TerminationReason::GradientTolerance;
                break;
            }

            hist.two_loop_direction(&masked_grad, &diag_h, &mut dir);
            for j in 0..p {
                if active[j] {
                    dir[j] = 0.0;
                }
            }

            let slope: f64 = masked_grad
                .iter()
                .zip(dir.iter())
                .map(|(&g, &d)| g * d)
                .sum();
            if !slope.is_finite() || slope >= 0.0 {
                hist.clear();
                for j in 0..p {
                    if active[j] {
                        dir[j] = 0.0;
                    } else {
                        let scale = if diag_h[j] > 1e-60 { 1.0 / diag_h[j] } else { 1.0 };
                        dir[j] = -grad[j] * scale;
                    }
                }
            }

            // Bertsekas projected Armijo backtracking line search
            let mut alpha = 1.0_f64;
            let c1 = 1e-4_f64;
            let mut step_accepted = false;
            let mut cost_next = cost;

            for _ls in 0..48 {
                let mut lin_decrease = 0.0_f64;
                for j in 0..p {
                    x_next[j] = alpha.mul_add(dir[j], x[j]).clamp(lo[j], hi[j]);
                    lin_decrease = grad[j].mul_add(x_next[j] - x[j], lin_decrease);
                }
                nfev += 1;
                if lin_decrease < 0.0
                    && let Ok(vals_try) = raw_compiled.eval(&mut raw_scratch, problem.x, &x_next)
                    && let Ok(c_try) = eval_scalar_cost(
                        vals_try,
                        problem.y,
                        problem.sqrt_weights,
                        problem.loss,
                        problem.objective,
                    )
                    && c_try <= c1.mul_add(lin_decrease, cost)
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
                if !hist.is_empty() {
                    hist.clear();
                    continue;
                }
                termination = TerminationReason::Stagnated;
                break;
            }

            let (vals_n, jac_n) =
                raw_compiled.eval_and_jacobian(&mut raw_scratch, problem.x, &x_next)?;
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
            let _ = lbfgs_cosine_grad_and_diag(
                &grad_next,
                vals_n,
                jac_n,
                problem.sqrt_weights,
                problem.objective,
                cost_next,
                &mut diag_h,
            );

            for j in 0..p {
                s_buf[j] = x_next[j] - x[j];
                y_buf[j] = if s_buf[j] == 0.0 {
                    0.0
                } else {
                    grad_next[j] - grad[j]
                };
            }
            let sy: f64 = s_buf.iter().zip(y_buf.iter()).map(|(&a, &b)| a * b).sum();
            let step_norm = s_buf.iter().map(|v| v * v).sum::<f64>().sqrt();
            let y_norm = y_buf.iter().map(|v| v * v).sum::<f64>().sqrt();

            if sy > 1e-14 * step_norm * y_norm {
                hist.push(&s_buf, &y_buf, 1.0 / sy);
            }

            let actual_red = cost - cost_next;
            let step_done = is_step_converged(&s_buf, &x, self.xtol);
            x.copy_from_slice(&x_next);
            grad.copy_from_slice(&grad_next);
            cost = cost_next;

            if step_done {
                termination = TerminationReason::StepTolerance;
                break;
            }
            if actual_red.abs() <= self.ftol * cost.max(1e-30) {
                termination = TerminationReason::CostTolerance;
                break;
            }
        }

        let mut report = build_report(
            &raw_compiled,
            problem,
            &mut raw_scratch,
            x.clone(),
            niter,
            nfev,
            njev,
            termination,
        )?;

        // Restore original min/max bound metadata on report.params and populate exact boundary hits
        let mut pinned = Vec::new();
        for (j, name) in free_names.iter().enumerate() {
            if let Ok(entry) = report.params.get_mut(name.as_str()) {
                entry.min = lo[j];
                entry.max = hi[j];
            }
            let hit_lo = lo[j].is_finite() && (x[j] - lo[j]).abs() <= 1e-12 * lo[j].abs().max(1.0);
            let hit_hi = hi[j].is_finite() && (hi[j] - x[j]).abs() <= 1e-12 * hi[j].abs().max(1.0);
            if hit_lo || hit_hi {
                pinned.push(name.clone());
            }
        }
        report.at_boundary = pinned;

        Ok(report)
    }
}
