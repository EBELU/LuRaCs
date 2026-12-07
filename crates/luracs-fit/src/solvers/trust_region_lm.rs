//! Production-grade Trust-Region Levenberg-Marquardt solver (`TrustRegionLm`).
//!
//! Features:
//! - Dedicated unweighted OLS fast path (zero weight multiplications)
//! - Weighted least squares & Triggs robust M-estimator losses
//! - Adaptive Moré diagonal column scaling $D_j = \max(D_j, \|J_{\cdot j}\|_2)$
//! - Nielsen continuous damping update $\lambda \leftarrow \lambda \max(1/3, 1 - (2\rho - 1)^3)$
//! - SVD-regularized damped normal-equation solve & Moore-Penrose covariance
//! - Optional Transtrum–Sethna Geodesic Acceleration via exact [`Jet2`](crate::autodiff::Jet2)

use std::collections::BTreeMap;

use nalgebra::{DMatrix, DVector};

use crate::error::{FitError, Result};
use crate::objective::Loss;
use crate::report::{DerivedValue, FitReport, TerminationReason};
use crate::solver::{FitProblem, Solver};
use crate::tape::{CompiledModel, EvalScratch};

/// Trust-Region Levenberg-Marquardt optimizer.
#[derive(Debug, Clone)]
pub struct TrustRegionLm {
    pub max_iter: usize,
    pub ftol: f64,
    pub xtol: f64,
    pub gtol: f64,
    pub initial_lambda: f64,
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

    pub const fn with_geodesic_acceleration(mut self, enabled: bool) -> Self {
        self.geodesic_acceleration = enabled;
        self
    }
}

impl<X: Copy + Send + Sync + 'static> Solver<X> for TrustRegionLm {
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

        let mut phi = compiled.initial_phi().to_vec();
        let mut phi_try = vec![0.0_f64; p];
        let mut diag_scale = vec![0.0_f64; p];
        let mut h_mat = DMatrix::<f64>::zeros(p, p);
        let mut a_mat = DMatrix::<f64>::zeros(p, p);
        let mut grad = DVector::<f64>::zeros(p);
        let mut rhs_a = DVector::<f64>::zeros(p);

        let mut lambda = self.initial_lambda;
        let mut nu = 2.0_f64;
        let mut niter = 0_usize;
        let mut nfev = 0_usize;
        let mut njev = 0_usize;
        let mut termination = TerminationReason::MaxIterations;

        for iter in 0..self.max_iter {
            niter = iter + 1;

            // 1. Evaluate model & Jacobian at current phi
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

            // 2. Update adaptive Moré diagonal scaling
            for j in 0..p {
                let col_norm = h_mat[(j, j)].max(0.0).sqrt();
                if iter == 0 {
                    diag_scale[j] = if col_norm > 1e-12 { col_norm } else { 1.0 };
                } else {
                    diag_scale[j] = diag_scale[j].max(col_norm);
                }
            }

            // 3. Gradient convergence check
            let g_inf = grad.iter().fold(0.0_f64, |acc, &v| acc.max(v.abs()));
            if g_inf <= self.gtol {
                termination = TerminationReason::GradientTolerance;
                break;
            }

            // 4. Inner trust-region damping loop (column-equilibrated H_hat = D^-1 H D^-1)
            let mut accepted = false;
            let mut scaled_grad = DVector::<f64>::zeros(p);
            for j in 0..p {
                scaled_grad[j] = grad[j] / diag_scale[j];
            }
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

                // Optional Geodesic Acceleration (linear loss, exact Jet2 d2)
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

                // Step-size convergence check
                let phi_norm = phi.iter().map(|v| v * v).sum::<f64>().sqrt();
                let step_norm = dphi.norm();
                if step_norm <= self.xtol * (phi_norm + self.xtol) {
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

                let cost_try = eval_cost(vals_try, problem.y, problem.sqrt_weights, problem.loss);
                let actual_red = cost - cost_try;

                // Predicted reduction: 0.5 * dphi^T * (lambda * D^2 * dphi + grad)
                let mut pred_red = 0.0_f64;
                for j in 0..p {
                    let d2 = (diag_scale[j] * diag_scale[j]).max(1e-12);
                    pred_red = dphi[j].mul_add(lambda.mul_add(d2 * dphi[j], grad[j]), pred_red);
                }
                pred_red *= 0.5;

                if actual_red > 0.0 && pred_red > 0.0 {
                    let rho = actual_red / pred_red;
                    phi.copy_from_slice(&phi_try);

                    // Nielsen smooth damping update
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

fn eval_cost(vals: &[f64], y: &[f64], sqrt_weights: Option<&[f64]>, loss: Loss) -> f64 {
    let sum = match (sqrt_weights, loss.is_linear()) {
        // Dedicated unweighted OLS fast path
        (None, true) => vals
            .iter()
            .zip(y.iter())
            .map(|(&f, &yi)| {
                let r = yi - f;
                r * r
            })
            .sum::<f64>(),
        (Some(sw), true) => vals
            .iter()
            .zip(y.iter())
            .zip(sw.iter())
            .map(|((&f, &yi), &swi)| {
                let r = swi * (yi - f);
                r * r
            })
            .sum::<f64>(),
        (None, false) => vals
            .iter()
            .zip(y.iter())
            .map(|(&f, &yi)| {
                let r = yi - f;
                loss.eval_rho_and_deriv(r * r).0
            })
            .sum::<f64>(),
        (Some(sw), false) => vals
            .iter()
            .zip(y.iter())
            .zip(sw.iter())
            .map(|((&f, &yi), &swi)| {
                let r = swi * (yi - f);
                loss.eval_rho_and_deriv(r * r).0
            })
            .sum::<f64>(),
    };
    0.5 * sum
}

fn assemble_normal_equations(
    vals: &[f64],
    jac: &[f64],
    y: &[f64],
    sqrt_weights: Option<&[f64]>,
    loss: Loss,
    h_mat: &mut DMatrix<f64>,
    grad: &mut DVector<f64>,
) -> f64 {
    let m = y.len();
    let p = grad.len();
    h_mat.fill(0.0);
    grad.fill(0.0);

    let mut cost_sum = 0.0_f64;

    match (sqrt_weights, loss.is_linear()) {
        // Dedicated unweighted OLS fast path (zero weight multiplications)
        (None, true) => {
            for i in 0..m {
                let r = y[i] - vals[i];
                cost_sum = r.mul_add(r, cost_sum);
            }
            for c in 0..p {
                let col_c = &jac[c * m..(c + 1) * m];
                let mut g = 0.0;
                for ((&jci, &yi), &fi) in col_c.iter().zip(y.iter()).zip(vals.iter()) {
                    g = jci.mul_add(yi - fi, g);
                }
                grad[c] = g;

                for k in c..p {
                    let col_k = &jac[k * m..(k + 1) * m];
                    let mut h = 0.0;
                    for (&jci, &jki) in col_c.iter().zip(col_k.iter()) {
                        h = jci.mul_add(jki, h);
                    }
                    h_mat[(c, k)] = h;
                    h_mat[(k, c)] = h;
                }
            }
        }
        (Some(sw), true) => {
            for i in 0..m {
                let r = sw[i] * (y[i] - vals[i]);
                cost_sum = r.mul_add(r, cost_sum);
            }
            for c in 0..p {
                let col_c = &jac[c * m..(c + 1) * m];
                let mut g = 0.0;
                for i in 0..m {
                    let w = sw[i] * sw[i];
                    g = (col_c[i] * w).mul_add(y[i] - vals[i], g);
                }
                grad[c] = g;

                for k in c..p {
                    let col_k = &jac[k * m..(k + 1) * m];
                    let mut h = 0.0;
                    for i in 0..m {
                        let w = sw[i] * sw[i];
                        h = (col_c[i] * w).mul_add(col_k[i], h);
                    }
                    h_mat[(c, k)] = h;
                    h_mat[(k, c)] = h;
                }
            }
        }
        _ => {
            // General weighted / unweighted Triggs robust loss
            for i in 0..m {
                let swi = sqrt_weights.map_or(1.0, |s| s[i]);
                let r = swi * (y[i] - vals[i]);
                let (rho, rho_p) = loss.eval_rho_and_deriv(r * r);
                cost_sum += rho;
                let w_eff = swi * swi * rho_p;
                let wr = w_eff * (y[i] - vals[i]);

                for c in 0..p {
                    let jci = jac[c * m + i];
                    grad[c] = jci.mul_add(wr, grad[c]);
                    let jci_w = jci * w_eff;
                    for k in c..p {
                        h_mat[(c, k)] = jci_w.mul_add(jac[k * m + i], h_mat[(c, k)]);
                    }
                }
            }
            for c in 0..p {
                for k in (c + 1)..p {
                    h_mat[(k, c)] = h_mat[(c, k)];
                }
            }
        }
    }

    0.5 * cost_sum
}

#[allow(clippy::too_many_arguments)]
fn build_report<X: Copy + Send + Sync + 'static>(
    compiled: &CompiledModel<X>,
    problem: &FitProblem<'_, X>,
    scratch: &mut EvalScratch,
    phi: Vec<f64>,
    niter: usize,
    nfev: usize,
    njev: usize,
    termination: TerminationReason,
) -> Result<FitReport<X>> {
    let m = problem.x.len();
    let p = compiled.n_free();
    let n_total = compiled.n_total_params();

    let (vals, jac) = compiled.eval_and_jacobian(scratch, problem.x, &phi)?;

    let mut h_mat = DMatrix::<f64>::zeros(p, p);
    let mut grad = DVector::<f64>::zeros(p);
    let _ = assemble_normal_equations(
        vals,
        jac,
        problem.y,
        problem.sqrt_weights,
        problem.loss,
        &mut h_mat,
        &mut grad,
    );

    // Raw RSS and weighted chi-square
    let mut rss = 0.0_f64;
    let mut chisq = 0.0_f64;
    let y_mean = problem.y.iter().sum::<f64>() / (m as f64);
    let mut ss_tot = 0.0_f64;
    for i in 0..m {
        let diff = problem.y[i] - vals[i];
        rss = diff.mul_add(diff, rss);
        let swi = problem.sqrt_weights.map_or(1.0, |s| s[i]);
        let wr = swi * diff;
        chisq = wr.mul_add(wr, chisq);
        let dy = problem.y[i] - y_mean;
        ss_tot = dy.mul_add(dy, ss_tot);
    }

    let dof = m.saturating_sub(p);
    let reduced_chisq = if dof > 0 {
        Some(chisq / (dof as f64))
    } else {
        None
    };

    // Equilibrated SVD Moore-Penrose inverse of H: H_hat = D^-1 H D^-1, Cov = D^-1 H_hat^+ D^-1
    let mut d_inv = vec![1.0_f64; p];
    for j in 0..p {
        let s_j = h_mat[(j, j)].max(0.0).sqrt();
        if s_j > 1e-15 {
            d_inv[j] = 1.0 / s_j;
        }
    }
    let mut h_hat = DMatrix::<f64>::zeros(p, p);
    for r in 0..p {
        for c in 0..p {
            h_hat[(r, c)] = h_mat[(r, c)] * d_inv[r] * d_inv[c];
        }
    }
    let svd = h_hat.svd(true, true);
    let s = &svd.singular_values;
    let s_max = s.iter().copied().fold(0.0_f64, f64::max);
    let s_min = s.iter().copied().fold(f64::INFINITY, f64::min);
    let condition_number = if s_min > 0.0 {
        (s_max / s_min).sqrt()
    } else {
        f64::INFINITY
    };

    let mut cov_phi = if let (Some(u), Some(vt)) = (&svd.u, &svd.v_t) {
        let tol = s_max * 1e-13;
        let s_inv = DVector::from_iterator(
            s.len(),
            s.iter().map(|&sv| if sv > tol { 1.0 / sv } else { 0.0 }),
        );
        let mut c_mat = vt.transpose() * DMatrix::from_diagonal(&s_inv) * u.transpose();
        for r in 0..p {
            for c in 0..p {
                c_mat[(r, c)] *= d_inv[r] * d_inv[c];
            }
        }
        c_mat
    } else {
        return Err(FitError::SingularCovariance);
    };

    if problem.scale_covar
        && let Some(rchi2) = reduced_chisq
    {
        cov_phi *= rchi2;
    }

    // Physical parameter covariance: Sigma_theta = M * Sigma_phi * M^T
    let mut m_mat = DMatrix::<f64>::zeros(n_total, p);
    for c in 0..p {
        for r in 0..n_total {
            m_mat[(r, c)] = scratch.m_jac[c * n_total + r];
        }
    }
    let covariance = &m_mat * &cov_phi * m_mat.transpose();

    // Correlation matrix
    let mut correlation = DMatrix::<f64>::zeros(n_total, n_total);
    for i in 0..n_total {
        let si = covariance[(i, i)].max(0.0).sqrt();
        for j in 0..n_total {
            let sj = covariance[(j, j)].max(0.0).sqrt();
            correlation[(i, j)] = if si > 0.0 && sj > 0.0 {
                (covariance[(i, j)] / (si * sj)).clamp(-1.0, 1.0)
            } else if i == j {
                1.0
            } else {
                0.0
            };
        }
    }

    // Populate converged Parameters & uncertainties
    let mut params = compiled.source_model.make_params().unwrap_or_default();
    let mut uncertainties = BTreeMap::new();
    for (idx, name) in compiled.mapping.names.iter().enumerate() {
        let val = scratch.theta[idx];
        let err = covariance[(idx, idx)].max(0.0).sqrt();
        if let Ok(entry) = params.get_mut(name.as_str()) {
            entry.value = val;
        } else {
            params.upsert(crate::params::Parameter::new(name.clone(), val));
        }
        uncertainties.insert(name.clone(), err);
    }

    // Derived quantities with delta-method uncertainty propagation
    let mut derived = BTreeMap::new();
    let mut local_vals = Vec::new();
    let mut local_grad = Vec::new();
    for leaf in &compiled.leaves {
        let specs = leaf.component.derived_specs();
        if specs.is_empty() {
            continue;
        }
        let k = leaf.param_indices.len();
        local_vals.resize(k, 0.0);
        local_grad.resize(k, 0.0);
        for (slot, &pi) in leaf.param_indices.iter().enumerate() {
            local_vals[slot] = scratch.theta[pi];
        }
        let prefix = leaf.component.prefix();
        for dspec in specs {
            let val = (dspec.eval)(&local_vals);
            local_grad.fill(0.0);
            (dspec.grad)(&local_vals, &mut local_grad);
            let mut var_g = 0.0_f64;
            for a in 0..k {
                let pa = leaf.param_indices[a];
                for b in 0..k {
                    let pb = leaf.param_indices[b];
                    var_g = (local_grad[a] * local_grad[b]).mul_add(covariance[(pa, pb)], var_g);
                }
            }
            derived.insert(
                format!("{prefix}{}", dspec.name),
                DerivedValue {
                    value: val,
                    stderr: var_g.max(0.0).sqrt(),
                },
            );
        }
    }

    // Goodness-of-fit statistics (lmfit conventions)
    let mf = m as f64;
    let pf = p as f64;
    let r_squared = if ss_tot > 0.0 {
        1.0 - (rss / ss_tot)
    } else {
        1.0
    };
    let adj_r_squared = if dof > 0 && m > 1 {
        Some(1.0 - (1.0 - r_squared) * ((m - 1) as f64) / (dof as f64))
    } else {
        None
    };
    let safe_stat = (chisq / mf).max(1e-300);
    let aic = mf.mul_add(safe_stat.ln(), 2.0 * pf);
    let aicc = if m > p + 1 {
        Some(aic + (2.0 * pf * (pf + 1.0)) / ((m - p - 1) as f64))
    } else {
        None
    };
    let bic = mf.mul_add(safe_stat.ln(), pf * mf.ln());

    let at_boundary = compiled.mapping.boundary_pinned_names(&phi);

    Ok(FitReport {
        compiled: compiled.clone(),
        phi,
        params,
        param_names: compiled.mapping.names.clone(),
        uncertainties,
        derived,
        covariance,
        correlation,
        condition_number,
        rss,
        chisq,
        reduced_chisq,
        dof,
        r_squared,
        adj_r_squared,
        aic,
        aicc,
        bic,
        niter,
        nfev: nfev + 1,
        njev: njev + 1,
        termination,
        at_boundary,
    })
}
