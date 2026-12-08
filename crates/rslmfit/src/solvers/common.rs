//! Shared numerical helpers for all optimization backends:
//! objective/gradient evaluation, normal-equation assembly, equilibrated SVD
//! covariance estimation, and [`FitReport`] construction.

use std::collections::BTreeMap;

use nalgebra::{DMatrix, DVector};

use crate::error::{FitError, Result};
use crate::objective::{Loss, Objective};
use crate::report::{DerivedValue, FitReport, TerminationReason};
use crate::solver::FitProblem;
use crate::tape::{CompiledModel, EvalScratch};

/// Minimum model prediction floor used in Poisson Cash deviance ($f_i > 0$).
pub const POISSON_MODEL_FLOOR: f64 = 1e-12;

/// Compute exact Poisson Cash deviance:
/// $C = 2 \sum_i \left[ f_i - y_i - y_i \ln(f_i / y_i) \right]$
/// (using $0 \ln 0 = 0$ when $y_i = 0$). Returns `Err` if any $f_i \le 0$ or $y_i < 0$.
#[inline]
pub fn cash_deviance(vals: &[f64], y: &[f64]) -> Result<f64> {
    let mut c = 0.0_f64;
    for (&f, &yi) in vals.iter().zip(y.iter()) {
        if yi < 0.0 {
            return Err(FitError::NonFiniteInput("negative count in PoissonCash"));
        }
        if !f.is_finite() || f <= 0.0 {
            return Err(FitError::NonFiniteEvaluation);
        }
        let term = if yi > 0.0 {
            yi.mul_add(-(f / yi).ln(), f - yi)
        } else {
            f
        };
        c += term;
    }
    Ok(2.0 * c)
}

/// Evaluate scalar objective value ($\tfrac{1}{2}\sum \rho(r_i^2)$ for LeastSquares,
/// or $\tfrac{1}{2} C(\theta)$ for PoissonCash).
pub fn eval_scalar_cost(
    vals: &[f64],
    y: &[f64],
    sqrt_weights: Option<&[f64]>,
    loss: Loss,
    objective: Objective,
) -> Result<f64> {
    match objective {
        Objective::PoissonCash => Ok(0.5 * cash_deviance(vals, y)?),
        Objective::LeastSquares => {
            let sum = match (sqrt_weights, loss.is_linear()) {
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
            Ok(0.5 * sum)
        }
    }
}

/// Evaluate scalar cost AND **minimization gradient** $\nabla_\phi \text{cost}$
/// (note: points uphill, so descent direction is $-\nabla_\phi \text{cost}$).
pub fn eval_scalar_cost_and_grad(
    vals: &[f64],
    jac: &[f64],
    y: &[f64],
    sqrt_weights: Option<&[f64]>,
    loss: Loss,
    objective: Objective,
    grad_out: &mut [f64],
) -> Result<f64> {
    let m = y.len();
    let p = grad_out.len();
    grad_out.fill(0.0);

    match objective {
        Objective::PoissonCash => {
            let c_half = 0.5 * cash_deviance(vals, y)?;
            for c in 0..p {
                let col = &jac[c * m..(c + 1) * m];
                let mut g = 0.0_f64;
                for ((&jci, &fi), &yi) in col.iter().zip(vals.iter()).zip(y.iter()) {
                    // d/dphi [f - y ln f] = (1 - y/f) * df/dphi
                    let f_safe = fi.max(POISSON_MODEL_FLOOR);
                    g = jci.mul_add(1.0 - yi / f_safe, g);
                }
                grad_out[c] = g;
            }
            Ok(c_half)
        }
        Objective::LeastSquares => {
            let cost = eval_scalar_cost(vals, y, sqrt_weights, loss, objective)?;
            match (sqrt_weights, loss.is_linear()) {
                (None, true) => {
                    for c in 0..p {
                        let col = &jac[c * m..(c + 1) * m];
                        let mut g = 0.0_f64;
                        for ((&jci, &fi), &yi) in col.iter().zip(vals.iter()).zip(y.iter()) {
                            // d/dphi [0.5*(y - f)^2] = (f - y) * df/dphi
                            g = jci.mul_add(fi - yi, g);
                        }
                        grad_out[c] = g;
                    }
                }
                (Some(sw), true) => {
                    for c in 0..p {
                        let col = &jac[c * m..(c + 1) * m];
                        let mut g = 0.0_f64;
                        for i in 0..m {
                            let w = sw[i] * sw[i];
                            g = (col[i] * w).mul_add(vals[i] - y[i], g);
                        }
                        grad_out[c] = g;
                    }
                }
                _ => {
                    for i in 0..m {
                        let swi = sqrt_weights.map_or(1.0, |s| s[i]);
                        let r = swi * (y[i] - vals[i]);
                        let (_, rho_p) = loss.eval_rho_and_deriv(r * r);
                        let factor = swi * swi * rho_p * (vals[i] - y[i]);
                        for c in 0..p {
                            grad_out[c] = jac[c * m + i].mul_add(factor, grad_out[c]);
                        }
                    }
                }
            }
            Ok(cost)
        }
    }
}

/// Assemble Gauss-Newton normal equations (`H = J^T W J`, `rhs = J^T W (y - f)`)
/// and return scalar cost `0.5 * sum(rho(r^2))`.
pub fn assemble_normal_equations(
    vals: &[f64],
    jac: &[f64],
    y: &[f64],
    sqrt_weights: Option<&[f64]>,
    loss: Loss,
    h_mat: &mut DMatrix<f64>,
    rhs: &mut DVector<f64>,
) -> f64 {
    let m = y.len();
    let p = rhs.len();
    h_mat.fill(0.0);
    rhs.fill(0.0);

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
                rhs[c] = g;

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
                rhs[c] = g;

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
            for i in 0..m {
                let swi = sqrt_weights.map_or(1.0, |s| s[i]);
                let r = swi * (y[i] - vals[i]);
                let (rho, rho_p) = loss.eval_rho_and_deriv(r * r);
                cost_sum += rho;
                let w_eff = swi * swi * rho_p;
                let wr = w_eff * (y[i] - vals[i]);

                for c in 0..p {
                    let jci = jac[c * m + i];
                    rhs[c] = jci.mul_add(wr, rhs[c]);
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

/// Assemble expected Fisher Information Matrix `F = J^T diag(1/f_i) J` and
/// Poisson score vector `score = J^T ((y_i - f_i)/f_i)`.
pub fn assemble_poisson_fisher(
    vals: &[f64],
    jac: &[f64],
    y: &[f64],
    f_mat: &mut DMatrix<f64>,
    score: &mut DVector<f64>,
) -> Result<f64> {
    let m = y.len();
    let p = score.len();
    let deviance = cash_deviance(vals, y)?;
    f_mat.fill(0.0);
    score.fill(0.0);

    for c in 0..p {
        let col_c = &jac[c * m..(c + 1) * m];
        let mut g = 0.0_f64;
        for i in 0..m {
            let inv_f = 1.0 / vals[i].max(POISSON_MODEL_FLOOR);
            g = (col_c[i] * inv_f).mul_add(y[i] - vals[i], g);
        }
        score[c] = g;

        for k in c..p {
            let col_k = &jac[k * m..(k + 1) * m];
            let mut h = 0.0_f64;
            for i in 0..m {
                let inv_f = 1.0 / vals[i].max(POISSON_MODEL_FLOOR);
                h = (col_c[i] * inv_f).mul_add(col_k[i], h);
            }
            f_mat[(c, k)] = h;
            f_mat[(k, c)] = h;
        }
    }

    Ok(0.5 * deviance)
}

/// Scale-invariant MINPACK gradient cosine infinity-norm:
/// $\max_j \frac{|g_j|}{\|J_{\cdot j}\|_2 \, \sqrt{2 \cdot \text{cost}}}$.
///
/// Invariant to arbitrary data and parameter rescalings ($10^{-15} \dots 10^{+15}$).
#[inline]
pub fn scaled_gradient_cos_norm(grad: &[f64], h_mat: &DMatrix<f64>, cost: f64) -> f64 {
    if cost <= 1e-300 {
        return 0.0;
    }
    let r_norm = (2.0 * cost).sqrt();
    let mut max_cos = 0.0_f64;
    for (j, &gj) in grad.iter().enumerate() {
        let col_norm = h_mat[(j, j)].max(0.0).sqrt();
        if col_norm > 1e-300 {
            let cos_j = gj.abs() / (col_norm * r_norm);
            max_cos = max_cos.max(cos_j);
        }
    }
    max_cos
}

/// Component-wise relative parameter step convergence test.
#[inline]
pub fn is_step_converged(dphi: &[f64], phi: &[f64], xtol: f64) -> bool {
    dphi.iter()
        .zip(phi.iter())
        .all(|(&dp, &pv)| dp.abs() <= xtol * (pv.abs() + xtol))
}

/// Robust residual variance scale factor ($s^2$) using the Median Absolute Deviation
/// ($s = 1.4826 \cdot \text{MAD}$ of weighted residuals) so gross outliers do not
/// inflate parameter standard errors under non-linear robust losses.
fn robust_variance_scale(
    vals: &[f64],
    y: &[f64],
    sqrt_weights: Option<&[f64]>,
    robust_cost: f64,
    dof: usize,
) -> f64 {
    if dof == 0 {
        return 1.0;
    }
    let m = y.len();
    if m < 4 {
        return (2.0 * robust_cost) / (dof as f64);
    }
    let mut abs_res: Vec<f64> = (0..m)
        .map(|i| {
            let swi = sqrt_weights.map_or(1.0, |s| s[i]);
            (swi * (y[i] - vals[i])).abs()
        })
        .collect();
    abs_res.sort_by(f64::total_cmp);
    let med = if m % 2 == 1 {
        abs_res[m / 2]
    } else {
        0.5 * (abs_res[m / 2 - 1] + abs_res[m / 2])
    };
    let sigma_mad = 1.482_602_218_505_602 * med;
    // Correct finite-sample degrees of freedom m / dof
    let s2_mad = (sigma_mad * sigma_mad) * (m as f64) / (dof as f64);
    if s2_mad > 0.0 {
        s2_mad
    } else {
        (2.0 * robust_cost) / (dof as f64)
    }
}

/// Build a complete [`FitReport<X>`] at converged latent vector `phi`,
/// computing equilibrated SVD covariance (either Gauss-Newton or Fisher Information),
/// correlation matrix, delta-method derived quantities, and AIC/AICc/BIC/$R^2$.
#[allow(clippy::too_many_arguments)]
pub fn build_report<X: Copy + Send + Sync + 'static>(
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

    let mut info_mat = DMatrix::<f64>::zeros(p, p);
    let mut rhs = DVector::<f64>::zeros(p);
    let mut robust_cost = 0.0_f64;
    let stat_for_info = match problem.objective {
        Objective::LeastSquares => {
            robust_cost = assemble_normal_equations(
                vals,
                jac,
                problem.y,
                problem.sqrt_weights,
                problem.loss,
                &mut info_mat,
                &mut rhs,
            );
            None
        }
        Objective::PoissonCash => {
            let half_c = assemble_poisson_fisher(vals, jac, problem.y, &mut info_mat, &mut rhs)?;
            Some(2.0 * half_c)
        }
    };

    // Raw RSS, weighted chi-square (or Cash C-stat), and R^2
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

    let primary_stat = stat_for_info.unwrap_or(chisq);
    let dof = m.saturating_sub(p);
    let reduced_chisq = if dof > 0 {
        Some(primary_stat / (dof as f64))
    } else {
        None
    };

    // Equilibrated SVD Moore-Penrose inverse of info_mat:
    // H_hat = D^-1 H D^-1, Cov_phi = D^-1 H_hat^+ D^-1
    let mut d_inv = vec![1.0_f64; p];
    for j in 0..p {
        let s_j = info_mat[(j, j)].max(0.0).sqrt();
        if s_j > 1e-30 {
            d_inv[j] = 1.0 / s_j;
        }
    }
    let mut h_hat = DMatrix::<f64>::zeros(p, p);
    for r in 0..p {
        for c in 0..p {
            h_hat[(r, c)] = info_mat[(r, c)] * d_inv[r] * d_inv[c];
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

    // For PoissonCash, inverse Fisher information is already properly scaled (unit variance).
    if problem.objective == Objective::LeastSquares && problem.scale_covar && dof > 0 {
        let s2 = if problem.loss.is_linear() {
            reduced_chisq.unwrap_or(1.0)
        } else {
            robust_variance_scale(vals, problem.y, problem.sqrt_weights, robust_cost, dof)
        };
        cov_phi *= s2;
    }

    // Physical parameter covariance: Sigma_theta = M * Sigma_phi * M^T
    let mut m_mat = DMatrix::<f64>::zeros(n_total, p);
    for c in 0..p {
        for r in 0..n_total {
            m_mat[(r, c)] = scratch.m_jac[c * n_total + r];
        }
    }
    let covariance = &m_mat * &cov_phi * m_mat.transpose();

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

    let mut params = compiled.source_params.clone();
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
    let (aic, bic) = match problem.objective {
        Objective::LeastSquares => {
            let safe_stat = (primary_stat / mf).max(1e-300);
            (
                mf.mul_add(safe_stat.ln(), 2.0 * pf),
                mf.mul_add(safe_stat.ln(), pf * mf.ln()),
            )
        }
        Objective::PoissonCash => (
            2.0f64.mul_add(pf, primary_stat),
            pf.mul_add(mf.ln(), primary_stat),
        ),
    };
    let aicc = if m > p + 1 {
        Some(aic + (2.0 * pf * (pf + 1.0)) / ((m - p - 1) as f64))
    } else {
        None
    };

    let at_boundary = compiled.mapping.boundary_pinned_names(&phi);
    let p_value = crate::report::compute_gof_p_value(
        primary_stat,
        dof,
        problem.scale_covar,
        problem.objective,
    );

    Ok(FitReport {
        compiled: compiled.clone(),
        phi,
        cov_phi,
        scale_covar: problem.scale_covar,
        objective: problem.objective,
        params,
        param_names: compiled.mapping.names.clone(),
        uncertainties,
        derived,
        covariance,
        correlation,
        condition_number,
        rss,
        chisq: primary_stat,
        reduced_chisq,
        dof,
        p_value,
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
