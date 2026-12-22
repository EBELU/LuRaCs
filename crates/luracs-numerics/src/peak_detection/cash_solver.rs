//! Zero-heap-allocation, stack-solved damped Fisher-scoring solvers for
//! local peak-detection hypothesis models under exact Cash / Baker-Cousins
//! Poisson deviance or weighted Gaussian least squares (Skellam / variance mode):
//!
//! - `H0` ([`fit_null_continuum`]): 2-parameter linear continuum.
//! - `H1` ([`fit_single_gaussian`]): 5-parameter linear continuum + Gaussian.
//! - `H0_quad` / `H1_quad` ([`fit_concave_continuum_rescue`]): 3- vs. 6-parameter
//!   nested concave-up (`b2 >= 0`) quadratic continuum rescue.
//! - `H0_step` ([`fit_step_continuum`]): 4-parameter `erfc` downward Compton-edge step null.
//! - `H1_tail` ([`fit_tailed_single_gaussian`]): 6-parameter left-EMG tailed singlet guard.
//! - `H2` ([`fit_double_gaussian`]): 7-parameter shared-width 2-Gaussian doublet.
//! - `H_K` ([`fit_multi_gaussian`]): `(2K + 3)`-parameter shared-width `K`-Gaussian multiplet (`K = 3, 4`).
//!
//! All `DIM × DIM` Fisher normal equations and per-channel basis terms are evaluated
//! in registers / fixed stack arrays without intermediate `Vec` scratch buffers.

use super::signal_utils::usize_to_f64;

/// Fitted 7-parameter shared-width doublet model.
#[derive(Debug, Clone, Copy)]
pub(super) struct DoubleFit {
    pub amp1: f64,
    pub amp2: f64,
    pub b0: f64,
    pub b1: f64,
    pub loss: f64,
    pub mu1_u: f64,
    pub mu2_u: f64,
    pub sigma_u: f64,
}

/// Width and centroid-separation bounds for [`fit_double_gaussian`].
#[derive(Debug, Clone, Copy)]
pub(super) struct DoubleFitBounds {
    pub min_abs_sep: f64,
    pub sep_sigma: (f64, f64),
    pub sigma: (f64, f64),
}

/// Initial continuum and shared-width parameters for [`fit_double_gaussian`].
#[derive(Debug, Clone, Copy)]
pub(super) struct DoubleFitInit {
    pub b0: f64,
    pub b1: f64,
    pub sigma: f64,
}

#[derive(Clone, Copy)]
struct DoubleLineSearchCtx<'wls> {
    bounds: DoubleFitBounds,
    lsig_bounds: (f64, f64),
    mode: LossMode<'wls>,
    mu_lim: f64,
    u_endpoints: (f64, f64),
}

/// Statistical objective used inside a candidate window.
#[derive(Clone, Copy)]
pub(super) enum LossMode<'wls> {
    /// Weighted Gaussian chi-square with per-bin inverse variances `1 / Var(y_i)`.
    GaussianWls(&'wls [f64]),
    /// Exact Cash / Baker-Cousins Poisson deviance on non-negative counts.
    PoissonCash,
}

/// Fitted `(2K + 3)`-parameter shared-width `K`-Gaussian multiplet model.
#[derive(Debug, Clone)]
pub(super) struct MultiFit {
    pub b0: f64,
    pub b1: f64,
    pub loss: f64,
    /// `(mu_u, amp)` pairs sorted in ascending `mu_u` order.
    pub peaks: Vec<(f64, f64)>,
    pub sigma_u: f64,
}

/// Fitted 5-parameter single-Gaussian model.
#[derive(Debug, Clone, Copy)]
pub(super) struct SingleFit {
    pub amp: f64,
    pub b0: f64,
    pub b1: f64,
    pub loss: f64,
    pub mu_u: f64,
    pub se_sigma_rel: f64,
    pub sigma_u: f64,
}

#[derive(Clone, Copy)]
struct SingleSearchCtx<'wls> {
    lsig_bounds: (f64, f64),
    mode: LossMode<'wls>,
    mu_lim: f64,
    u_endpoints: (f64, f64),
}

#[derive(Clone, Copy)]
struct StepSearchCtx<'wls> {
    lsig_bounds: (f64, f64),
    mode: LossMode<'wls>,
    u0_lim: f64,
}

#[derive(Clone, Copy)]
struct TailSearchCtx<'wls> {
    lsig_bounds: (f64, f64),
    mode: LossMode<'wls>,
    mu_lim: f64,
    r_tail: f64,
    u_endpoints: (f64, f64),
}

#[derive(Clone, Copy)]
struct TailedFitCtx<'wls> {
    amp_init: f64,
    init: DoubleFitInit,
    lsig_bounds: (f64, f64),
    mode: LossMode<'wls>,
    mu_init: f64,
    mu_lim: f64,
    r_tail: f64,
    sig_hi: f64,
    sig_lo: f64,
    u_endpoints: (f64, f64),
}

impl LossMode<'_> {
    #[inline]
    pub(super) const fn is_poisson(self) -> bool {
        matches!(self, Self::PoissonCash)
    }

    #[inline]
    fn weight_at(self, idx: usize, model_val: f64) -> f64 {
        match self {
            Self::PoissonCash => 1.0_f64 / model_val.max(1e-5_f64),
            Self::GaussianWls(inv_var) => inv_var.get(idx).copied().unwrap_or(0.0_f64),
        }
    }
}

fn accumulate_fisher_info<const DIM: usize>(
    info_mat: &mut [[f64; DIM]; DIM],
    j_row: &[f64; DIM],
    weight: f64,
) {
    for (row_idx, (info_row, &j_row_val)) in info_mat.iter_mut().zip(j_row.iter()).enumerate() {
        let w_jr = weight * j_row_val;
        if let Some((upper_cols, j_tail)) = info_row.get_mut(row_idx..).zip(j_row.get(row_idx..)) {
            for (slot, &j_col_val) in upper_cols.iter_mut().zip(j_tail.iter()) {
                *slot = w_jr.mul_add(j_col_val, *slot);
            }
        }
    }
}

fn accumulate_fisher_system<const DIM: usize>(
    info_mat: &mut [[f64; DIM]; DIM],
    grad_vec: &mut [f64; DIM],
    j_row: &[f64; DIM],
    weight: f64,
    residual: f64,
) {
    let w_res = weight * residual;
    for (row_idx, ((grad_slot, info_row), &j_row_val)) in grad_vec
        .iter_mut()
        .zip(info_mat.iter_mut())
        .zip(j_row.iter())
        .enumerate()
    {
        *grad_slot = w_res.mul_add(j_row_val, *grad_slot);
        let w_jr = weight * j_row_val;
        if let Some((upper_cols, j_tail)) = info_row.get_mut(row_idx..).zip(j_row.get(row_idx..)) {
            for (slot, &j_col_val) in upper_cols.iter_mut().zip(j_tail.iter()) {
                *slot = w_jr.mul_add(j_col_val, *slot);
            }
        }
    }
}

fn back_substitute<const DIM: usize>(
    mat_a: &[[f64; DIM]; DIM],
    rhs_b: &[f64; DIM],
) -> Option<[f64; DIM]> {
    let mut sol_x = [0.0_f64; DIM];
    for row_idx in (0..DIM).rev() {
        let mut acc = rhs_b.get(row_idx).copied()?;
        let row = mat_a.get(row_idx)?;
        if let Some((row_tail, x_tail)) = row
            .get(row_idx.saturating_add(1)..)
            .zip(sol_x.get(row_idx.saturating_add(1)..))
        {
            for (&a_val, &x_val) in row_tail.iter().zip(x_tail.iter()) {
                acc = (-a_val).mul_add(x_val, acc);
            }
        }
        let diag_val = row.get(row_idx).copied()?;
        let x_val = acc / diag_val;
        if !x_val.is_finite() {
            return None;
        }
        *sol_x.get_mut(row_idx)? = x_val;
    }
    Some(sol_x)
}

fn build_multi_fisher<const NUM_PEAKS: usize, const DIM: usize>(
    u_vals: &[f64],
    y_vals: &[f64],
    params: &[f64; DIM],
    mode: LossMode<'_>,
) -> Option<([[f64; DIM]; DIM], [f64; DIM])> {
    let inv_s = 1.0_f64 / params[2].exp();
    let mut info_mat = [[0.0_f64; DIM]; DIM];
    let mut beta = [0.0_f64; DIM];
    let peak_params = params.get(3..)?.as_chunks::<2>().0;

    for (idx, (&ui, &yi)) in u_vals.iter().zip(y_vals.iter()).enumerate() {
        let (mi, z_arr, g_arr) = mk_point::<NUM_PEAKS, DIM>(params, inv_s, ui, mode);
        let weight = mode.weight_at(idx, mi);
        let mut j_row = [0.0_f64; DIM];
        j_row[0] = 1.0_f64;
        j_row[1] = ui;
        let mut d_lsig = 0.0_f64;
        if let Some(j_tail) = j_row.get_mut(3..) {
            for (((&[amp_k, _mu_k], j_pair), &zk), &gk) in peak_params
                .iter()
                .zip(j_tail.as_chunks_mut::<2>().0.iter_mut())
                .zip(z_arr.iter())
                .zip(g_arr.iter())
            {
                j_pair[0] = gk;
                j_pair[1] = amp_k * gk * zk * inv_s;
                d_lsig = (amp_k * gk * zk).mul_add(zk, d_lsig);
            }
        }
        j_row[2] = d_lsig;
        accumulate_fisher_system(&mut info_mat, &mut beta, &j_row, weight, yi - mi);
    }

    Some((info_mat, beta))
}

fn compute_h1_quad_sigma_se(u_vals: &[f64], params: &[f64; 6]) -> f64 {
    let inv_s = 1.0_f64 / params[5].exp();
    let mut info_mat = [[0.0_f64; 6]; 6];
    for &ui in u_vals {
        let (raw_m, zi, gi) = h1q_point(params, inv_s, ui).unwrap_or_else(|| {
            let z_val = (ui - params[4]) * inv_s;
            let g_val = (-0.5_f64 * z_val * z_val).exp();
            (params[3].mul_add(g_val, 1e-5_f64), z_val, g_val)
        });
        let weight = 1.0_f64 / raw_m.max(1e-5_f64);
        let j_row = [
            1.0_f64,
            ui,
            ui * ui,
            gi,
            params[3] * gi * zi * inv_s,
            params[3] * gi * zi * zi,
        ];
        accumulate_fisher_info(&mut info_mat, &j_row, weight);
    }
    finalize_symmetric_fisher(&mut info_mat, 0.0_f64);
    solve_linear(
        info_mat,
        [0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64, 1.0_f64],
    )
    .map_or(999.0_f64, |col| col[5].max(0.0_f64).sqrt())
}

fn compute_h1_sigma_se(u_vals: &[f64], params: &[f64; 5], mode: LossMode<'_>) -> f64 {
    let inv_s = 1.0_f64 / params[4].exp();
    let mut info_mat = [[0.0_f64; 5]; 5];
    for (idx, &ui) in u_vals.iter().enumerate() {
        let (mi, zi, gi) = h1_point(params, inv_s, ui, mode);
        let weight = mode.weight_at(idx, mi);
        let j_row = [
            1.0_f64,
            ui,
            gi,
            params[2] * gi * zi * inv_s,
            params[2] * gi * zi * zi,
        ];
        accumulate_fisher_info(&mut info_mat, &j_row, weight);
    }
    finalize_symmetric_fisher(&mut info_mat, 0.0_f64);
    solve_linear(info_mat, [0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64, 1.0_f64])
        .map_or(999.0_f64, |col| col[4].max(0.0_f64).sqrt())
}

/// Complementary error function `erfc(x)` via Abramowitz & Stegun 7.1.26
/// (max absolute error `< 1.5e-7`, zero external dependencies).
#[inline]
pub(super) fn erfc_approx(x_val: f64) -> f64 {
    let abs_x = x_val.abs();
    let res = erfcx_nonneg(abs_x) * (-abs_x * abs_x).exp();
    if x_val >= 0.0_f64 { res } else { 2.0_f64 - res }
}

/// Scaled complementary error function `erfcx(x) = exp(x²) * erfc(x)` for `x >= 0`
/// via Abramowitz & Stegun 7.1.26 (max error `< 1.5e-7`, overflow-free for all `x >= 0`).
#[inline]
fn erfcx_nonneg(x_val: f64) -> f64 {
    let t_val = 1.0_f64 / 0.327_591_1_f64.mul_add(x_val, 1.0_f64);
    let poly = 1.061_405_429_f64.mul_add(t_val, -1.453_152_027_f64);
    let poly = poly.mul_add(t_val, 1.421_413_741_f64);
    let poly = poly.mul_add(t_val, -0.284_496_736_f64);
    t_val * poly.mul_add(t_val, 0.254_829_592_f64)
}

#[inline]
fn eval_loss_with(
    y_vals: &[f64],
    mode: LossMode<'_>,
    mut model_at: impl FnMut(usize) -> f64,
) -> f64 {
    match mode {
        LossMode::PoissonCash => {
            // INVARIANT: Baker–Cousins / Cash Poisson deviance
            // `C = 2 * sum(m_i - y_i - y_i * ln(m_i / y_i))` with `m_i >= 1e-12` floor;
            // exact for zero-count bins (`0 * ln(...) = 0`) and non-negative everywhere.
            let mut sum = 0.0_f64;
            for (idx, &yi) in y_vals.iter().enumerate() {
                let model = model_at(idx).max(1e-12_f64);
                let mut term = model - yi;
                if yi > 0.0_f64 {
                    term = (-yi).mul_add((model / yi).ln(), term);
                }
                sum += term;
            }
            2.0_f64 * sum
        }
        LossMode::GaussianWls(inv_var) => {
            let mut sum = 0.0_f64;
            for (idx, (&yi, &inv_v)) in y_vals.iter().zip(inv_var.iter()).enumerate() {
                let res = yi - model_at(idx);
                sum = (inv_v * res).mul_add(res, sum);
            }
            sum
        }
    }
}

fn finalize_symmetric_fisher<const DIM: usize>(info_mat: &mut [[f64; DIM]; DIM], lam: f64) {
    for row_idx in 0..DIM {
        if let Some(diag_slot) = info_mat
            .get_mut(row_idx)
            .and_then(|row| row.get_mut(row_idx))
        {
            *diag_slot = diag_slot.mul_add(1.0_f64 + lam, 1e-9_f64);
        }
        for col_idx in 0..row_idx {
            if let Some(val) = info_mat
                .get(col_idx)
                .and_then(|row| row.get(row_idx))
                .copied()
                && let Some(slot) = info_mat
                    .get_mut(row_idx)
                    .and_then(|row| row.get_mut(col_idx))
            {
                *slot = val;
            }
        }
    }
}

/// Nested LRT rescue `(C0_quad, SingleFit, b2)` on steep concave-up (`b2 >= 0`)
/// exponential Compton continua: compares `H0: b0 + b1*u + b2*u^2 (b2 >= 0)`
/// against `H1: b0 + b1*u + b2*u^2 + A * exp(-0.5 * ((u - mu)/sigma)^2) (b2 >= 0)`.
pub(super) fn fit_concave_continuum_rescue(
    u_vals: &[f64],
    y_vals: &[f64],
    s_seed: f64,
    sigma_bounds: (f64, f64),
) -> Option<(f64, SingleFit, f64)> {
    let n_len = y_vals.len();
    if n_len < 12 {
        return None;
    }

    let (p0, c0_cur) = fit_h0_quad_continuum(u_vals, y_vals);
    let b_init = init_h1_quad_baseline(u_vals, y_vals, s_seed, p0);

    let (Some(&u_first), Some(&u_last)) = (u_vals.first(), u_vals.last()) else {
        return None;
    };
    let span_u = (u_last - u_first).max(4.0_f64);
    let sig_lo = sigma_bounds.0.max(0.50_f64);
    let sig_hi = sigma_bounds.1.max(sig_lo + 0.02_f64);
    let mu_lim = 2.0_f64.mul_add(s_seed, 2.0_f64).min(0.35_f64 * span_u);

    let mut amp0 = 1.0_f64;
    let mut mu0 = 0.0_f64;
    for (&ui, &yi) in u_vals.iter().zip(y_vals.iter()) {
        if ui.abs() <= mu_lim {
            let base = b_init[2].mul_add(ui * ui, b_init[1].mul_add(ui, b_init[0]));
            let net = yi - base;
            if net > amp0 {
                amp0 = net;
                mu0 = ui;
            }
        }
    }

    let init_params = [
        b_init[0],
        b_init[1],
        b_init[2].max(0.0_f64),
        amp0,
        mu0,
        s_seed.clamp(sig_lo, sig_hi).ln(),
    ];
    let (params, c1_cur) = fit_h1_quad_peak(
        u_vals,
        y_vals,
        init_params,
        mu_lim,
        (sig_lo.ln(), sig_hi.ln()),
    )?;
    let se_sigma_rel = compute_h1_quad_sigma_se(u_vals, &params);
    let fit = SingleFit {
        amp: params[3],
        b0: params[0],
        b1: params[1],
        loss: c1_cur,
        mu_u: params[4],
        se_sigma_rel,
        sigma_u: params[5].exp(),
    };
    Some((c0_cur, fit, params[2]))
}

fn fit_double_from_seed(
    u_vals: &[f64],
    y_vals: &[f64],
    init: DoubleFitInit,
    seed: (f64, f64, f64, f64),
    bounds: DoubleFitBounds,
    mode: LossMode<'_>,
) -> Option<DoubleFit> {
    let (Some(&u_first), Some(&u_last)) = (u_vals.first(), u_vals.last()) else {
        return None;
    };
    let span_u = (u_last - u_first).max(4.0_f64);
    let sig_lo = bounds.sigma.0.max(0.50_f64);
    let sig_hi = bounds.sigma.1.max(sig_lo + 0.02_f64);
    let lsig_bounds = (sig_lo.ln(), sig_hi.ln());
    let mu_lim = 0.44_f64 * span_u;

    let mut params = [
        init.b0,
        init.b1,
        seed.1.max(0.5_f64),
        seed.0,
        seed.3.max(0.5_f64),
        seed.2,
        init.sigma.clamp(sig_lo, sig_hi).ln(),
    ];
    if params[3] > params[5] {
        params.swap(3, 5);
        params.swap(2, 4);
    }

    let inv_s0 = 1.0_f64 / params[6].exp();
    let mut c_cur = eval_loss_with(y_vals, mode, |idx| {
        u_vals
            .get(idx)
            .map_or(0.0_f64, |&ui| h2_point(&params, inv_s0, ui, mode).0)
    });
    let mut lam = 1e-2_f64;

    for _ in 0..35_usize {
        let inv_s = 1.0_f64 / params[6].exp();
        let mut info_mat = [[0.0_f64; 7]; 7];
        let mut beta = [0.0_f64; 7];
        for (idx, (&ui, &yi)) in u_vals.iter().zip(y_vals.iter()).enumerate() {
            let (mi, z1, g1, z2, g2) = h2_point(&params, inv_s, ui, mode);
            let weight = mode.weight_at(idx, mi);
            let j_row = [
                1.0_f64,
                ui,
                g1,
                params[2] * g1 * z1 * inv_s,
                g2,
                params[4] * g2 * z2 * inv_s,
                (params[2] * g1 * z1).mul_add(z1, params[4] * g2 * z2 * z2),
            ];
            accumulate_fisher_system(&mut info_mat, &mut beta, &j_row, weight, yi - mi);
        }
        finalize_symmetric_fisher(&mut info_mat, lam);

        let Some(step_dp) = solve_linear(info_mat, beta) else {
            lam *= 10.0_f64;
            if lam > 1e5_f64 {
                break;
            }
            continue;
        };

        let ctx = DoubleLineSearchCtx {
            bounds,
            lsig_bounds,
            mode,
            mu_lim,
            u_endpoints: (u_first, u_last),
        };
        let (accepted, diff) = line_search_double(
            u_vals,
            y_vals,
            &mut params,
            &step_dp,
            &mut c_cur,
            &mut lam,
            ctx,
        );
        if !accepted {
            lam *= 10.0_f64;
            if lam > 1e5_f64 {
                break;
            }
        } else if diff < 1e-4_f64 {
            break;
        }
    }

    Some(DoubleFit {
        amp1: params[2],
        amp2: params[4],
        b0: params[0],
        b1: params[1],
        loss: c_cur,
        mu1_u: params[3],
        mu2_u: params[5],
        sigma_u: params[6].exp(),
    })
}

/// Fit a 7-parameter shared-width 2-Gaussian model `[b0, b1, A1, mu1, A2, mu2, ln(sigma)]`
/// across one or more seed initializations `(mu1_0, amp1_0, mu2_0, amp2_0)`.
pub(super) fn fit_double_gaussian(
    u_vals: &[f64],
    y_vals: &[f64],
    init: DoubleFitInit,
    seeds: &[(f64, f64, f64, f64)],
    bounds: DoubleFitBounds,
    mode: LossMode<'_>,
) -> Option<DoubleFit> {
    if y_vals.len() < 8 || seeds.is_empty() {
        return None;
    }

    let mut best_fit: Option<DoubleFit> = None;
    for &seed in seeds {
        if let Some(cand) = fit_double_from_seed(u_vals, y_vals, init, seed, bounds, mode)
            && best_fit.is_none_or(|best| cand.loss < best.loss)
        {
            best_fit = Some(cand);
        }
    }
    best_fit
}

fn fit_h0_quad_continuum(u_vals: &[f64], y_vals: &[f64]) -> ([f64; 3], f64) {
    let n_len = y_vals.len();
    let edge = 3_usize.min((n_len / 4).max(1));
    let edge_f = usize_to_f64(edge);
    let tail_start = n_len.saturating_sub(edge);
    let y_lo = y_vals
        .get(..edge)
        .map_or(0.0_f64, |sl| sl.iter().sum::<f64>())
        / edge_f;
    let y_hi = y_vals
        .get(tail_start..)
        .map_or(0.0_f64, |sl| sl.iter().sum::<f64>())
        / edge_f;
    let u_lo = u_vals
        .get(..edge)
        .map_or(0.0_f64, |sl| sl.iter().sum::<f64>())
        / edge_f;
    let u_hi = u_vals
        .get(tail_start..)
        .map_or(0.0_f64, |sl| sl.iter().sum::<f64>())
        / edge_f;
    let b1_0 = (y_hi - y_lo) / (u_hi - u_lo).max(1e-6_f64);
    let b0_0 = y_lo.min(y_hi).max(1.0_f64);

    let mut params = [b0_0, b1_0 * 0.5_f64, 0.0_f64];
    let mut c0_cur = eval_loss_with(y_vals, LossMode::PoissonCash, |idx| {
        let ui = u_vals.get(idx).copied().unwrap_or(0.0_f64);
        params[2]
            .mul_add(ui * ui, params[1].mul_add(ui, params[0]))
            .max(1e-5_f64)
    });
    let mut lam = 1e-3_f64;

    for _ in 0..18_usize {
        let mut info_mat = [[0.0_f64; 3]; 3];
        let mut grad_vec = [0.0_f64; 3];
        for (&ui, &yi) in u_vals.iter().zip(y_vals.iter()) {
            let u2 = ui * ui;
            let model = params[2]
                .mul_add(u2, params[1].mul_add(ui, params[0]))
                .max(1e-5_f64);
            let j_row = [1.0_f64, ui, u2];
            accumulate_fisher_system(
                &mut info_mat,
                &mut grad_vec,
                &j_row,
                1.0_f64 / model,
                yi - model,
            );
        }
        finalize_symmetric_fisher(&mut info_mat, lam);
        let Some(step_dp) = solve_linear(info_mat, grad_vec) else {
            break;
        };
        let (accepted, diff) =
            line_search_h0_quad(u_vals, y_vals, &mut params, &step_dp, &mut c0_cur, &mut lam);
        if !accepted {
            lam *= 10.0_f64;
        } else if diff < 1e-5_f64 {
            break;
        }
    }

    (params, c0_cur)
}

fn fit_h1_quad_peak(
    u_vals: &[f64],
    y_vals: &[f64],
    mut params: [f64; 6],
    mu_lim: f64,
    lsig_bounds: (f64, f64),
) -> Option<([f64; 6], f64)> {
    let inv_s_init = 1.0_f64 / params[5].exp();
    let mut c1_cur = try_eval_poisson_loss_with(y_vals, |idx| {
        let ui = u_vals.get(idx).copied()?;
        h1q_point(&params, inv_s_init, ui).map(|tup| tup.0)
    })?;
    let mut lam = 1e-2_f64;

    for _ in 0..30_usize {
        let inv_s = 1.0_f64 / params[5].exp();
        let mut info_mat = [[0.0_f64; 6]; 6];
        let mut beta = [0.0_f64; 6];
        for (&ui, &yi) in u_vals.iter().zip(y_vals.iter()) {
            let (raw_m, zi, gi) = h1q_point(&params, inv_s, ui).unwrap_or_else(|| {
                let z_val = (ui - params[4]) * inv_s;
                let g_val = (-0.5_f64 * z_val * z_val).exp();
                (params[3].mul_add(g_val, 1e-5_f64), z_val, g_val)
            });
            let model = raw_m.max(1e-5_f64);
            let j_row = [
                1.0_f64,
                ui,
                ui * ui,
                gi,
                params[3] * gi * zi * inv_s,
                params[3] * gi * zi * zi,
            ];
            accumulate_fisher_system(
                &mut info_mat,
                &mut beta,
                &j_row,
                1.0_f64 / model,
                yi - model,
            );
        }
        finalize_symmetric_fisher(&mut info_mat, lam);

        let Some(step_dp) = solve_linear(info_mat, beta) else {
            lam *= 10.0_f64;
            if lam > 1e5_f64 {
                break;
            }
            continue;
        };
        let (accepted, diff) = line_search_h1_quad(
            u_vals,
            y_vals,
            &mut params,
            &step_dp,
            &mut c1_cur,
            &mut lam,
            (mu_lim, lsig_bounds),
        );
        if !accepted {
            lam *= 10.0_f64;
            if lam > 1e5_f64 {
                break;
            }
        } else if diff < 1e-4_f64 {
            break;
        }
    }
    Some((params, c1_cur))
}

/// Fit a shared-width `NUM_PEAKS`-Gaussian multiplet (`DIM = 2*NUM_PEAKS + 3` parameters:
/// `[b0, b1, ln(sigma), A_0, mu_0, ..., A_{K-1}, mu_{K-1}]`) under exact Cash Poisson
/// deviance or Gaussian WLS using damped Fisher scoring.
pub(super) fn fit_multi_gaussian<const NUM_PEAKS: usize, const DIM: usize>(
    u_vals: &[f64],
    y_vals: &[f64],
    init: DoubleFitInit,
    peak_seeds: &[(f64, f64); NUM_PEAKS],
    bounds: DoubleFitBounds,
    mode: LossMode<'_>,
) -> Option<MultiFit> {
    debug_assert_eq!(
        DIM,
        NUM_PEAKS.saturating_mul(2).saturating_add(3),
        "DIM must equal 2 * NUM_PEAKS + 3"
    );
    let n_len = y_vals.len();
    if n_len < DIM.saturating_add(2) || NUM_PEAKS < 2 {
        return None;
    }
    let (Some(&u_first), Some(&u_last)) = (u_vals.first(), u_vals.last()) else {
        return None;
    };
    let span_u = (u_last - u_first).max(4.0_f64);
    let sig_lo = bounds.sigma.0.max(0.50_f64);
    let sig_hi = bounds.sigma.1.max(sig_lo + 0.02_f64);
    let lsig_bounds = (sig_lo.ln(), sig_hi.ln());
    let mu_lim = 0.46_f64 * span_u;

    let mut params = init_multi_params::<NUM_PEAKS, DIM>(init, peak_seeds, sig_lo, sig_hi, mu_lim);
    let inv_s0 = 1.0_f64 / params[2].exp();
    let mut c_cur = eval_loss_with(y_vals, mode, |idx| {
        u_vals.get(idx).map_or(0.0_f64, |&ui| {
            mk_point::<NUM_PEAKS, DIM>(&params, inv_s0, ui, mode).0
        })
    });
    if !c_cur.is_finite() {
        return None;
    }
    let mut lam = 1e-2_f64;

    for _ in 0..35_usize {
        let Some((info_mat, beta)) =
            build_multi_fisher::<NUM_PEAKS, DIM>(u_vals, y_vals, &params, mode)
        else {
            break;
        };
        let mut damped = info_mat;
        finalize_symmetric_fisher(&mut damped, lam);
        let Some(step_dp) = solve_linear(damped, beta) else {
            lam *= 10.0_f64;
            if lam > 1e5_f64 {
                break;
            }
            continue;
        };

        let ctx = DoubleLineSearchCtx {
            bounds,
            lsig_bounds,
            mode,
            mu_lim,
            u_endpoints: (u_first, u_last),
        };
        let (accepted, diff) = line_search_multi::<NUM_PEAKS, DIM>(
            u_vals,
            y_vals,
            &mut params,
            &step_dp,
            &mut c_cur,
            &mut lam,
            ctx,
        );
        if !accepted {
            lam *= 10.0_f64;
            if lam > 1e5_f64 {
                break;
            }
        } else if diff < 1e-4_f64 {
            break;
        }
    }

    let mut peaks: Vec<(f64, f64)> = params.get(3..).map_or_else(Vec::new, |sl| {
        sl.as_chunks::<2>()
            .0
            .iter()
            .map(|&[amp_val, mu_val]| (mu_val, amp_val))
            .collect()
    });
    peaks.sort_by(|lhs, rhs| lhs.0.total_cmp(&rhs.0));

    c_cur.is_finite().then_some(MultiFit {
        b0: params[0],
        b1: params[1],
        loss: c_cur,
        peaks,
        sigma_u: params[2].exp(),
    })
}

/// Fit the 2-parameter linear null continuum `m_i = b0 + b1 * u_i` (`H0`).
pub(super) fn fit_null_continuum(
    u_vals: &[f64],
    y_vals: &[f64],
    mode: LossMode<'_>,
) -> (f64, f64, f64) {
    if y_vals.len() < 2 {
        return (0.0_f64, 0.0_f64, 0.0_f64);
    }

    match mode {
        LossMode::GaussianWls(inv_var) => fit_null_wls(u_vals, y_vals, inv_var, mode),
        LossMode::PoissonCash => fit_null_poisson(u_vals, y_vals, mode),
    }
}

fn fit_null_poisson(u_vals: &[f64], y_vals: &[f64], mode: LossMode<'_>) -> (f64, f64, f64) {
    let (Some(&u_first), Some(&u_last)) = (u_vals.first(), u_vals.last()) else {
        return (0.0_f64, 0.0_f64, 0.0_f64);
    };
    let mean_y = (y_vals.iter().sum::<f64>() / usize_to_f64(y_vals.len())).max(1e-4_f64);
    let mut b0 = mean_y;
    let mut b1 = 0.0_f64;
    let mut c_cur = eval_loss_with(y_vals, mode, |_| mean_y);
    let mut lam = 1e-3_f64;

    for _ in 0..12_usize {
        let mut i00 = 0.0_f64;
        let mut i01 = 0.0_f64;
        let mut i11 = 0.0_f64;
        let mut g0 = 0.0_f64;
        let mut g1 = 0.0_f64;
        for (&ui, &yi) in u_vals.iter().zip(y_vals.iter()) {
            let model = b1.mul_add(ui, b0).max(1e-5_f64);
            let weight = 1.0_f64 / model;
            let res = yi - model;
            i00 += weight;
            i01 = weight.mul_add(ui, i01);
            i11 = (weight * ui).mul_add(ui, i11);
            g0 = weight.mul_add(res, g0);
            g1 = (weight * ui).mul_add(res, g1);
        }
        let Some([db0, db1]) = solve_linear(
            [
                [i00.mul_add(1.0_f64 + lam, 1e-12_f64), i01],
                [i01, i11.mul_add(1.0_f64 + lam, 1e-12_f64)],
            ],
            [g0, g1],
        ) else {
            break;
        };

        let mut base = [b0, b1];
        let mut state = [c_cur, lam];
        let (accepted, diff) = line_search_null_poisson(
            u_vals,
            y_vals,
            (u_first, u_last),
            &mut base,
            [db0, db1],
            &mut state,
            mode,
        );
        b0 = base[0];
        b1 = base[1];
        c_cur = state[0];
        lam = state[1];
        if !accepted {
            lam *= 10.0_f64;
            if lam > 1e5_f64 {
                break;
            }
        } else if diff < 1e-5_f64 {
            break;
        }
    }
    (b0, b1, c_cur)
}

fn fit_null_wls(
    u_vals: &[f64],
    y_vals: &[f64],
    inv_var: &[f64],
    mode: LossMode<'_>,
) -> (f64, f64, f64) {
    let mut sum_w = 0.0_f64;
    let mut sum_wu = 0.0_f64;
    let mut sum_wuu = 0.0_f64;
    let mut sum_wy = 0.0_f64;
    let mut sum_wuy = 0.0_f64;
    for ((&ui, &yi), &inv_v) in u_vals.iter().zip(y_vals.iter()).zip(inv_var.iter()) {
        sum_w += inv_v;
        sum_wu = inv_v.mul_add(ui, sum_wu);
        sum_wuu = (inv_v * ui).mul_add(ui, sum_wuu);
        sum_wy = inv_v.mul_add(yi, sum_wy);
        sum_wuy = (inv_v * ui).mul_add(yi, sum_wuy);
    }
    let [b0, b1] = solve_linear(
        [[sum_w, sum_wu], [sum_wu, sum_wuu + 1e-12_f64]],
        [sum_wy, sum_wuy],
    )
    .unwrap_or_else(|| [sum_wy / sum_w.max(1e-12_f64), 0.0_f64]);
    let loss = eval_loss_with(y_vals, mode, |idx| {
        b1.mul_add(u_vals.get(idx).copied().unwrap_or(0.0_f64), b0)
    });
    (b0, b1, loss)
}

/// Fit the joint 5-parameter single-Gaussian model `[b0, b1, A, mu_u, ln(sigma_u)]`.
pub(super) fn fit_single_gaussian(
    u_vals: &[f64],
    y_vals: &[f64],
    s_seed: f64,
    sigma_bounds: (f64, f64),
    mode: LossMode<'_>,
) -> SingleFit {
    let (Some(&u_first), Some(&u_last)) = (u_vals.first(), u_vals.last()) else {
        return SingleFit {
            amp: 0.0_f64,
            b0: 0.0_f64,
            b1: 0.0_f64,
            loss: 0.0_f64,
            mu_u: 0.0_f64,
            se_sigma_rel: 999.0_f64,
            sigma_u: s_seed,
        };
    };
    let span_u = (u_last - u_first).max(4.0_f64);
    let (b0_init, b1_init, amp_init, mu_init) =
        initial_baseline_and_peak(u_vals, y_vals, s_seed, mode.is_poisson());

    let sig_lo = sigma_bounds.0.max(0.50_f64);
    let sig_hi = sigma_bounds.1.max(sig_lo + 0.02_f64);
    let lsig_bounds = (sig_lo.ln(), sig_hi.ln());
    let mu_lim = 2.8_f64.mul_add(s_seed, 2.5_f64).min(0.42_f64 * span_u);

    let mut params = [
        b0_init,
        b1_init,
        amp_init,
        mu_init.clamp(-mu_lim, mu_lim),
        s_seed.clamp(sig_lo, sig_hi).ln(),
    ];

    let inv_s0 = 1.0_f64 / params[4].exp();
    let mut c_cur = eval_loss_with(y_vals, mode, |idx| {
        u_vals
            .get(idx)
            .map_or(0.0_f64, |&ui| h1_point(&params, inv_s0, ui, mode).0)
    });
    let mut lam = 1e-2_f64;

    for _ in 0..30_usize {
        let inv_s = 1.0_f64 / params[4].exp();
        let mut info_mat = [[0.0_f64; 5]; 5];
        let mut beta = [0.0_f64; 5];
        for (idx, (&ui, &yi)) in u_vals.iter().zip(y_vals.iter()).enumerate() {
            let (mi, zi, gi) = h1_point(&params, inv_s, ui, mode);
            let weight = mode.weight_at(idx, mi);
            let j_row = [
                1.0_f64,
                ui,
                gi,
                params[2] * gi * zi * inv_s,
                params[2] * gi * zi * zi,
            ];
            accumulate_fisher_system(&mut info_mat, &mut beta, &j_row, weight, yi - mi);
        }
        finalize_symmetric_fisher(&mut info_mat, lam);

        let Some(step_dp) = solve_linear(info_mat, beta) else {
            lam *= 10.0_f64;
            if lam > 1e5_f64 {
                break;
            }
            continue;
        };

        let ctx = SingleSearchCtx {
            lsig_bounds,
            mode,
            mu_lim,
            u_endpoints: (u_first, u_last),
        };
        let (accepted, diff) = line_search_single(
            u_vals,
            y_vals,
            &mut params,
            &step_dp,
            &mut c_cur,
            &mut lam,
            ctx,
        );
        if !accepted {
            lam *= 10.0_f64;
            if lam > 1e5_f64 {
                break;
            }
        } else if diff < 1e-4_f64 {
            break;
        }
    }

    let se_sigma_rel = compute_h1_sigma_se(u_vals, &params, mode);
    SingleFit {
        amp: params[2],
        b0: params[0],
        b1: params[1],
        loss: c_cur,
        mu_u: params[3],
        se_sigma_rel,
        sigma_u: params[4].exp(),
    }
}

/// Fit the 4-parameter flat-shelf-to-flat-floor downward step null model (`H0_step`)
/// for Compton-edge rejection:
/// `m_i = b0 + 0.5 * S * erfc((u_i - u0) / (sqrt(2) * sigma_s))`, with `S >= 0`.
///
/// Fixing the linear slope to zero ensures `H0_step` only matches true shelf-to-floor
/// Compton edges and cannot mimic a real photopeak shoulder sitting on a steep downward
/// continuum. Returns the minimum loss (`C_step`) if the fit converges to a finite value.
pub(super) fn fit_step_continuum(
    u_vals: &[f64],
    y_vals: &[f64],
    sigma_seed: f64,
    sigma_bounds: (f64, f64),
    mode: LossMode<'_>,
) -> Option<f64> {
    let n_len = y_vals.len();
    if n_len < 8 {
        return None;
    }
    let (Some(&u_first), Some(&u_last)) = (u_vals.first(), u_vals.last()) else {
        return None;
    };

    let edge = 3_usize.min((n_len / 4).max(1));
    let edge_f = usize_to_f64(edge);
    let y_lo = y_vals
        .get(..edge)
        .map_or(0.0_f64, |sl| sl.iter().sum::<f64>())
        / edge_f;
    let y_hi = y_vals
        .get(n_len.saturating_sub(edge)..)
        .map_or(0.0_f64, |sl| sl.iter().sum::<f64>())
        / edge_f;
    let step_init = (y_lo - y_hi).max(1.0_f64);
    let b0_init = if mode.is_poisson() {
        y_hi.max(1e-4_f64)
    } else {
        y_hi
    };

    let span_u = (u_last - u_first).max(4.0_f64);
    let sig_lo = sigma_bounds.0.max(0.50_f64);
    let sig_hi = sigma_bounds.1.max(sig_lo + 0.02_f64);
    let lsig_bounds = (sig_lo.ln(), sig_hi.ln());
    let u0_lim = 0.44_f64 * span_u;
    let inv_sqrt_2pi = 1.0_f64 / std::f64::consts::TAU.sqrt();

    let mut params = [
        b0_init,
        step_init,
        0.0_f64,
        sigma_seed.clamp(sig_lo, sig_hi).ln(),
    ];
    let inv_s0 = 1.0_f64 / params[3].exp();
    let mut c_cur = eval_loss_with(y_vals, mode, |idx| {
        u_vals
            .get(idx)
            .map_or(0.0_f64, |&ui| step_point(&params, inv_s0, ui, mode).0)
    });
    if !c_cur.is_finite() {
        return None;
    }
    let mut lam = 1e-2_f64;

    for _ in 0..24_usize {
        let inv_s = 1.0_f64 / params[3].exp();
        let mut info_mat = [[0.0_f64; 4]; 4];
        let mut beta = [0.0_f64; 4];
        for (idx, (&ui, &yi)) in u_vals.iter().zip(y_vals.iter()).enumerate() {
            let (mi, zi, si) = step_point(&params, inv_s, ui, mode);
            let weight = mode.weight_at(idx, mi);
            let phi = (-0.5_f64 * zi * zi).exp() * inv_sqrt_2pi;
            let j_row = [1.0_f64, si, params[1] * phi * inv_s, params[1] * phi * zi];
            accumulate_fisher_system(&mut info_mat, &mut beta, &j_row, weight, yi - mi);
        }
        finalize_symmetric_fisher(&mut info_mat, lam);

        let Some(step_dp) = solve_linear(info_mat, beta) else {
            lam *= 10.0_f64;
            if lam > 1e5_f64 {
                break;
            }
            continue;
        };

        let ctx = StepSearchCtx {
            lsig_bounds,
            mode,
            u0_lim,
        };
        let (accepted, diff) = line_search_step(
            u_vals,
            y_vals,
            &mut params,
            &step_dp,
            &mut c_cur,
            &mut lam,
            ctx,
        );
        if !accepted {
            lam *= 10.0_f64;
            if lam > 1e5_f64 {
                break;
            }
        } else if diff < 1e-4_f64 {
            break;
        }
    }

    c_cur.is_finite().then_some(c_cur)
}

fn fit_tailed_for_ratio(u_vals: &[f64], y_vals: &[f64], ctx: TailedFitCtx<'_>) -> f64 {
    let inv_sqrt_2pi = 1.0_f64 / std::f64::consts::TAU.sqrt();
    let mut params = [
        ctx.init.b0,
        ctx.init.b1,
        (0.80_f64 * ctx.amp_init).max(0.5_f64),
        (0.25_f64 * ctx.amp_init).max(0.1_f64),
        ctx.mu_init.clamp(-ctx.mu_lim, ctx.mu_lim),
        ctx.init.sigma.clamp(ctx.sig_lo, ctx.sig_hi).ln(),
    ];

    let inv_s0 = 1.0_f64 / params[5].exp();
    let mut c_cur = eval_loss_with(y_vals, ctx.mode, |idx| {
        u_vals.get(idx).map_or(0.0_f64, |&ui| {
            tail_point(&params, inv_s0, ctx.r_tail, ui, ctx.mode).0
        })
    });
    if !c_cur.is_finite() {
        return f64::INFINITY;
    }
    let mut lam = 1e-2_f64;

    for _ in 0..24_usize {
        let inv_s = 1.0_f64 / params[5].exp();
        let mut info_mat = [[0.0_f64; 6]; 6];
        let mut beta = [0.0_f64; 6];
        for (idx, (&ui, &yi)) in u_vals.iter().zip(y_vals.iter()).enumerate() {
            let (mi, zi, gi, ti) = tail_point(&params, inv_s, ctx.r_tail, ui, ctx.mode);
            let weight = ctx.mode.weight_at(idx, mi);
            let dt_dz = ctx.r_tail.mul_add(ti, -(inv_sqrt_2pi * gi));
            let dm_dz = params[3].mul_add(dt_dz, -(params[2] * gi * zi));
            let j_row = [1.0_f64, ui, gi, ti, -dm_dz * inv_s, -dm_dz * zi];
            accumulate_fisher_system(&mut info_mat, &mut beta, &j_row, weight, yi - mi);
        }
        finalize_symmetric_fisher(&mut info_mat, lam);

        let Some(step_dp) = solve_linear(info_mat, beta) else {
            lam *= 10.0_f64;
            if lam > 1e5_f64 {
                break;
            }
            continue;
        };
        let search_ctx = TailSearchCtx {
            lsig_bounds: ctx.lsig_bounds,
            mode: ctx.mode,
            mu_lim: ctx.mu_lim,
            r_tail: ctx.r_tail,
            u_endpoints: ctx.u_endpoints,
        };
        let (accepted, diff) = line_search_tail(
            u_vals,
            y_vals,
            &mut params,
            &step_dp,
            &mut c_cur,
            &mut lam,
            search_ctx,
        );
        if !accepted {
            lam *= 10.0_f64;
            if lam > 1e5_f64 {
                break;
            }
        } else if diff < 1e-4_f64 {
            break;
        }
    }

    c_cur
}

/// Fit a 6-parameter left-tailed singlet model (`H1_tail`) for blind CZT/CdTe and
/// high-count `HPGe` incomplete-charge-collection tailing:
/// `m_i = b0 + b1*u_i + A_g * exp(-z_i²/2) + A_t * T(z_i, r)` (`A_g >= 0, A_t >= 0`),
/// evaluated across two physical tail ratios `r = sigma / beta in {0.65, 1.25}`.
///
/// Returns the minimum loss (`C_tail`) if the fit converges to a finite value.
pub(super) fn fit_tailed_single_gaussian(
    u_vals: &[f64],
    y_vals: &[f64],
    init: DoubleFitInit,
    mu_init: f64,
    amp_init: f64,
    sigma_bounds: (f64, f64),
    mode: LossMode<'_>,
) -> Option<f64> {
    if y_vals.len() < 8 {
        return None;
    }
    let (Some(&u_first), Some(&u_last)) = (u_vals.first(), u_vals.last()) else {
        return None;
    };
    let span_u = (u_last - u_first).max(4.0_f64);
    let sig_lo = sigma_bounds.0.max(0.50_f64);
    let sig_hi = sigma_bounds.1.max(sig_lo + 0.02_f64);
    let lsig_bounds = (sig_lo.ln(), sig_hi.ln());
    let mu_lim = 0.44_f64 * span_u;

    let mut best_loss = f64::INFINITY;
    for r_tail in [0.65_f64, 1.25_f64] {
        let loss = fit_tailed_for_ratio(
            u_vals,
            y_vals,
            TailedFitCtx {
                amp_init,
                init,
                lsig_bounds,
                mode,
                mu_init,
                mu_lim,
                r_tail,
                sig_hi,
                sig_lo,
                u_endpoints: (u_first, u_last),
            },
        );
        if loss.is_finite() && loss < best_loss {
            best_loss = loss;
        }
    }
    best_loss.is_finite().then_some(best_loss)
}

fn forward_eliminate_column<const DIM: usize>(
    mat_a: &mut [[f64; DIM]; DIM],
    rhs_b: &mut [f64; DIM],
    col_idx: usize,
) -> Option<()> {
    let mut pivot = col_idx;
    let mut best = mat_a
        .get(col_idx)
        .and_then(|row| row.get(col_idx))
        .copied()?
        .abs();
    for (row_idx, row) in mat_a.iter().enumerate().skip(col_idx.saturating_add(1)) {
        let val = row.get(col_idx).copied()?.abs();
        if val > best {
            best = val;
            pivot = row_idx;
        }
    }
    if !best.is_finite() || best < 1e-15_f64 {
        return None;
    }
    if pivot != col_idx {
        mat_a.swap(col_idx, pivot);
        rhs_b.swap(col_idx, pivot);
    }
    let inv_piv = 1.0_f64
        / mat_a
            .get(col_idx)
            .and_then(|row| row.get(col_idx))
            .copied()?;
    let piv_row = mat_a.get(col_idx).copied()?;
    let piv_b = rhs_b.get(col_idx).copied()?;
    let next_row = col_idx.saturating_add(1);
    if let Some((lower_rows, lower_rhs)) = mat_a.get_mut(next_row..).zip(rhs_b.get_mut(next_row..))
    {
        for (row, b_slot) in lower_rows.iter_mut().zip(lower_rhs.iter_mut()) {
            let factor = row.get(col_idx).copied()? * inv_piv;
            if factor == 0.0_f64 {
                continue;
            }
            if let Some((row_tail, piv_tail)) = row.get_mut(col_idx..).zip(piv_row.get(col_idx..)) {
                for (cell, &piv_val) in row_tail.iter_mut().zip(piv_tail.iter()) {
                    *cell = (-factor).mul_add(piv_val, *cell);
                }
            }
            *b_slot = (-factor).mul_add(piv_b, *b_slot);
        }
    }
    Some(())
}

#[inline]
fn h1_point(params: &[f64; 5], inv_s: f64, u_val: f64, mode: LossMode<'_>) -> (f64, f64, f64) {
    let z_val = (u_val - params[3]) * inv_s;
    let g_val = (-0.5_f64 * z_val * z_val).exp();
    let raw = params[2].mul_add(g_val, params[1].mul_add(u_val, params[0]));
    let model = if mode.is_poisson() {
        raw.max(1e-5_f64)
    } else {
        raw
    };
    (model, z_val, g_val)
}

#[inline]
fn h1q_point(params: &[f64; 6], inv_s: f64, u_val: f64) -> Option<(f64, f64, f64)> {
    let base = params[2].mul_add(u_val * u_val, params[1].mul_add(u_val, params[0]));
    if base < 1e-5_f64 {
        return None;
    }
    let z_val = (u_val - params[4]) * inv_s;
    let g_val = (-0.5_f64 * z_val * z_val).exp();
    Some((params[3].mul_add(g_val, base), z_val, g_val))
}

#[inline]
fn h2_point(
    params: &[f64; 7],
    inv_s: f64,
    u_val: f64,
    mode: LossMode<'_>,
) -> (f64, f64, f64, f64, f64) {
    let z1 = (u_val - params[3]) * inv_s;
    let z2 = (u_val - params[5]) * inv_s;
    let g1 = (-0.5_f64 * z1 * z1).exp();
    let g2 = (-0.5_f64 * z2 * z2).exp();
    let raw = params[4].mul_add(
        g2,
        params[2].mul_add(g1, params[1].mul_add(u_val, params[0])),
    );
    let model = if mode.is_poisson() {
        raw.max(1e-5_f64)
    } else {
        raw
    };
    (model, z1, g1, z2, g2)
}

fn init_h1_quad_baseline(
    u_vals: &[f64],
    y_vals: &[f64],
    s_seed: f64,
    fallback: [f64; 3],
) -> [f64; 3] {
    let wing_cut = (1.6_f64 * s_seed).max(3.0_f64);
    let mut info_w = [[0.0_f64; 3]; 3];
    let mut grad_w = [0.0_f64; 3];
    let mut n_wing = 0_usize;
    for (&ui, &yi) in u_vals.iter().zip(y_vals.iter()) {
        if ui.abs() >= wing_cut {
            let weight = 1.0_f64 / yi.max(1.0_f64);
            let j_row = [1.0_f64, ui, ui * ui];
            accumulate_fisher_system(&mut info_w, &mut grad_w, &j_row, weight, yi);
            n_wing = n_wing.saturating_add(1);
        }
    }
    if n_wing >= 6 {
        finalize_symmetric_fisher(&mut info_w, 0.0_f64);
        if let Some(bw) = solve_linear(info_w, grad_w)
            && bw[2] >= 0.0_f64
            && u_vals
                .iter()
                .all(|&ui| bw[2].mul_add(ui * ui, bw[1].mul_add(ui, bw[0])) >= 1e-4_f64)
        {
            return bw;
        }
    }
    fallback
}

fn init_multi_params<const NUM_PEAKS: usize, const DIM: usize>(
    init: DoubleFitInit,
    peak_seeds: &[(f64, f64); NUM_PEAKS],
    sig_lo: f64,
    sig_hi: f64,
    mu_lim: f64,
) -> [f64; DIM] {
    let mut sorted_seeds = *peak_seeds;
    sorted_seeds.sort_by(|lhs, rhs| lhs.0.total_cmp(&rhs.0));

    let mut params = [0.0_f64; DIM];
    params[0] = init.b0;
    params[1] = init.b1;
    params[2] = init.sigma.clamp(sig_lo, sig_hi).ln();
    if let Some(peak_slice) = params.get_mut(3..) {
        for (pair_slot, &(mu_k, amp_k)) in peak_slice
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(sorted_seeds.iter())
        {
            pair_slot[0] = amp_k.max(0.5_f64);
            pair_slot[1] = mu_k.clamp(-mu_lim, mu_lim);
        }
    }
    params
}

fn initial_baseline_and_peak(
    u_vals: &[f64],
    y_vals: &[f64],
    s_seed: f64,
    is_poisson: bool,
) -> (f64, f64, f64, f64) {
    let n_len = y_vals.len();
    let edge = 3_usize.min((n_len / 4).max(1));
    let edge_f = usize_to_f64(edge);
    let tail_start = n_len.saturating_sub(edge);
    let y_lo = y_vals
        .get(..edge)
        .map_or(0.0_f64, |sl| sl.iter().sum::<f64>())
        / edge_f;
    let y_hi = y_vals
        .get(tail_start..)
        .map_or(0.0_f64, |sl| sl.iter().sum::<f64>())
        / edge_f;
    let u_lo = u_vals
        .get(..edge)
        .map_or(0.0_f64, |sl| sl.iter().sum::<f64>())
        / edge_f;
    let u_hi = u_vals
        .get(tail_start..)
        .map_or(0.0_f64, |sl| sl.iter().sum::<f64>())
        / edge_f;

    let mut b1 = (y_hi - y_lo) / (u_hi - u_lo).max(1e-6_f64);
    let mut b0 = (-b1).mul_add(u_lo, y_lo);
    let u_first = u_vals.first().copied().unwrap_or(0.0_f64);
    let u_last = u_vals.last().copied().unwrap_or(0.0_f64);
    if is_poisson {
        b0 = b0.max(1e-4_f64);
        if b1.mul_add(u_first, b0) < 1e-5_f64 || b1.mul_add(u_last, b0) < 1e-5_f64 {
            b0 = y_lo.min(y_hi).max(1e-4_f64);
            b1 = 0.0_f64;
        }
    }

    let near_lim = 2.0_f64.mul_add(s_seed, 2.5_f64);
    let mut best_idx = n_len / 2;
    let mut best_net = f64::NEG_INFINITY;
    for (idx, (&ui, &yi)) in u_vals.iter().zip(y_vals.iter()).enumerate() {
        if ui.abs() <= near_lim {
            let yn = yi - b1.mul_add(ui, b0);
            if yn > best_net {
                best_net = yn;
                best_idx = idx;
            }
        }
    }
    if !best_net.is_finite() || best_net <= 0.0_f64 {
        let min_y = y_vals.iter().copied().fold(f64::INFINITY, f64::min);
        b0 = if is_poisson {
            min_y.max(1e-4_f64)
        } else {
            min_y
        };
        b1 = 0.0_f64;
        best_net = 0.5_f64;
        let fallback_lim = 1.5_f64.mul_add(s_seed, 1.5_f64);
        for (idx, (&ui, &yi)) in u_vals.iter().zip(y_vals.iter()).enumerate() {
            if ui.abs() <= fallback_lim && yi - b0 > best_net {
                best_net = yi - b0;
                best_idx = idx;
            }
        }
    }

    let amp0 = best_net.max(0.5_f64);
    let mu0 = u_vals
        .get(best_idx)
        .copied()
        .unwrap_or(0.0_f64)
        .clamp(-2.0_f64 * s_seed, 2.0_f64 * s_seed);
    (b0, b1, amp0, mu0)
}

/// Overflow-free left-side Exponentially Modified Gaussian (EMG / Hypermet) tail basis:
/// `T(z, r) = 0.5 * exp(r*z + 0.5*r²) * erfc((z + r) / sqrt(2))`, where `z = (u - mu) / sigma`
/// and `r = sigma / beta > 0`.
#[inline]
pub(super) fn left_emg_tail(z_val: f64, r_ratio: f64) -> f64 {
    let inv_sqrt2 = std::f64::consts::FRAC_1_SQRT_2;
    let zr = z_val + r_ratio;
    if zr >= 0.0_f64 {
        0.5_f64 * (-0.5_f64 * z_val * z_val).exp() * erfcx_nonneg(zr * inv_sqrt2)
    } else {
        let arg = r_ratio * 0.5_f64.mul_add(r_ratio, z_val);
        let gauss_erfcx =
            0.5_f64 * (-0.5_f64 * z_val * z_val).exp() * erfcx_nonneg(-zr * inv_sqrt2);
        (arg.exp() - gauss_erfcx).max(0.0_f64)
    }
}

fn line_search_double(
    u_vals: &[f64],
    y_vals: &[f64],
    params: &mut [f64; 7],
    step_dp: &[f64; 7],
    c_cur: &mut f64,
    lam: &mut f64,
    ctx: DoubleLineSearchCtx<'_>,
) -> (bool, f64) {
    let mut alpha = 1.0_f64;
    for _ in 0..6_usize {
        let mut cand = [
            alpha.mul_add(step_dp[0], params[0]),
            alpha.mul_add(step_dp[1], params[1]),
            alpha.mul_add(step_dp[2], params[2]).max(0.0_f64),
            alpha.mul_add(step_dp[3], params[3]),
            alpha.mul_add(step_dp[4], params[4]).max(0.0_f64),
            alpha.mul_add(step_dp[5], params[5]),
            alpha
                .mul_add(step_dp[6], params[6])
                .clamp(ctx.lsig_bounds.0, ctx.lsig_bounds.1),
        ];
        if !project_double_candidate(&mut cand, ctx) {
            alpha *= 0.5_f64;
            continue;
        }
        let inv_s_n = 1.0_f64 / cand[6].exp();
        let next_loss = eval_loss_with(y_vals, ctx.mode, |idx| {
            u_vals
                .get(idx)
                .map_or(0.0_f64, |&ui| h2_point(&cand, inv_s_n, ui, ctx.mode).0)
        });
        if next_loss.is_finite() && next_loss <= *c_cur + 1e-9_f64 {
            let diff = *c_cur - next_loss;
            *params = cand;
            *c_cur = next_loss;
            *lam = (*lam * 0.3_f64).max(1e-6_f64);
            return (true, diff);
        }
        alpha *= 0.5_f64;
    }
    (false, 0.0_f64)
}

fn line_search_h0_quad(
    u_vals: &[f64],
    y_vals: &[f64],
    params: &mut [f64; 3],
    step_dp: &[f64; 3],
    c0_cur: &mut f64,
    lam: &mut f64,
) -> (bool, f64) {
    let mut alpha = 1.0_f64;
    for _ in 0..6_usize {
        let cand = [
            alpha.mul_add(step_dp[0], params[0]),
            alpha.mul_add(step_dp[1], params[1]),
            alpha.mul_add(step_dp[2], params[2]).max(0.0_f64),
        ];
        if let Some(next_loss) = try_eval_poisson_loss_with(y_vals, |idx| {
            let ui = u_vals.get(idx).copied()?;
            let val = cand[2].mul_add(ui * ui, cand[1].mul_add(ui, cand[0]));
            (val >= 1e-5_f64).then_some(val)
        }) && next_loss <= *c0_cur + 1e-9_f64
        {
            let diff = *c0_cur - next_loss;
            *params = cand;
            *c0_cur = next_loss;
            *lam = (*lam * 0.3_f64).max(1e-6_f64);
            return (true, diff);
        }
        alpha *= 0.5_f64;
    }
    (false, 0.0_f64)
}

fn line_search_h1_quad(
    u_vals: &[f64],
    y_vals: &[f64],
    params: &mut [f64; 6],
    step_dp: &[f64; 6],
    c1_cur: &mut f64,
    lam: &mut f64,
    bounds: (f64, (f64, f64)),
) -> (bool, f64) {
    let (mu_lim, lsig_bounds) = bounds;
    let mut alpha = 1.0_f64;
    for _ in 0..6_usize {
        let cand = [
            alpha.mul_add(step_dp[0], params[0]),
            alpha.mul_add(step_dp[1], params[1]),
            alpha.mul_add(step_dp[2], params[2]).max(0.0_f64),
            alpha.mul_add(step_dp[3], params[3]).max(0.0_f64),
            alpha.mul_add(step_dp[4], params[4]).clamp(-mu_lim, mu_lim),
            alpha
                .mul_add(step_dp[5], params[5])
                .clamp(lsig_bounds.0, lsig_bounds.1),
        ];
        let inv_s_n = 1.0_f64 / cand[5].exp();
        if let Some(next_loss) = try_eval_poisson_loss_with(y_vals, |idx| {
            let ui = u_vals.get(idx).copied()?;
            h1q_point(&cand, inv_s_n, ui).map(|tup| tup.0)
        }) && next_loss.is_finite()
            && next_loss <= *c1_cur + 1e-9_f64
        {
            let diff = *c1_cur - next_loss;
            *params = cand;
            *c1_cur = next_loss;
            *lam = (*lam * 0.3_f64).max(1e-6_f64);
            return (true, diff);
        }
        alpha *= 0.5_f64;
    }
    (false, 0.0_f64)
}

fn line_search_multi<const NUM_PEAKS: usize, const DIM: usize>(
    u_vals: &[f64],
    y_vals: &[f64],
    params: &mut [f64; DIM],
    step_dp: &[f64; DIM],
    c_cur: &mut f64,
    lam: &mut f64,
    ctx: DoubleLineSearchCtx<'_>,
) -> (bool, f64) {
    let mut alpha = 1.0_f64;
    for _ in 0..6_usize {
        if let Some(cand) = project_multi_candidate::<NUM_PEAKS, DIM>(params, step_dp, alpha, ctx) {
            let inv_s_n = 1.0_f64 / cand[2].exp();
            let next_loss = eval_loss_with(y_vals, ctx.mode, |idx| {
                u_vals.get(idx).map_or(0.0_f64, |&ui| {
                    mk_point::<NUM_PEAKS, DIM>(&cand, inv_s_n, ui, ctx.mode).0
                })
            });
            if next_loss.is_finite() && next_loss <= *c_cur + 1e-9_f64 {
                let diff = *c_cur - next_loss;
                *params = cand;
                *c_cur = next_loss;
                *lam = (*lam * 0.3_f64).max(1e-6_f64);
                return (true, diff);
            }
        }
        alpha *= 0.5_f64;
    }
    (false, 0.0_f64)
}

fn line_search_null_poisson(
    u_vals: &[f64],
    y_vals: &[f64],
    u_endpoints: (f64, f64),
    base: &mut [f64; 2],
    step: [f64; 2],
    state: &mut [f64; 2],
    mode: LossMode<'_>,
) -> (bool, f64) {
    let mut alpha = 1.0_f64;
    for _ in 0..6_usize {
        let mut nb0 = alpha.mul_add(step[0], base[0]);
        let mut nb1 = alpha.mul_add(step[1], base[1]);
        if project_positive_endpoints(&mut nb0, &mut nb1, u_endpoints.0, u_endpoints.1) {
            let next_loss = eval_loss_with(y_vals, mode, |idx| {
                nb1.mul_add(u_vals.get(idx).copied().unwrap_or(0.0_f64), nb0)
                    .max(1e-5_f64)
            });
            if next_loss <= state[0] + 1e-9_f64 {
                let diff = state[0] - next_loss;
                base[0] = nb0;
                base[1] = nb1;
                state[0] = next_loss;
                state[1] = (state[1] * 0.3_f64).max(1e-6_f64);
                return (true, diff);
            }
        }
        alpha *= 0.5_f64;
    }
    (false, 0.0_f64)
}

fn line_search_single(
    u_vals: &[f64],
    y_vals: &[f64],
    params: &mut [f64; 5],
    step_dp: &[f64; 5],
    c_cur: &mut f64,
    lam: &mut f64,
    ctx: SingleSearchCtx<'_>,
) -> (bool, f64) {
    let mut alpha = 1.0_f64;
    for _ in 0..6_usize {
        let mut cand = [
            alpha.mul_add(step_dp[0], params[0]),
            alpha.mul_add(step_dp[1], params[1]),
            alpha.mul_add(step_dp[2], params[2]).max(0.0_f64),
            alpha
                .mul_add(step_dp[3], params[3])
                .clamp(-ctx.mu_lim, ctx.mu_lim),
            alpha
                .mul_add(step_dp[4], params[4])
                .clamp(ctx.lsig_bounds.0, ctx.lsig_bounds.1),
        ];
        if ctx.mode.is_poisson() {
            let mut nb0 = cand[0];
            let mut nb1 = cand[1];
            if !project_positive_endpoints(&mut nb0, &mut nb1, ctx.u_endpoints.0, ctx.u_endpoints.1)
            {
                alpha *= 0.5_f64;
                continue;
            }
            cand[0] = nb0;
            cand[1] = nb1;
        }
        let inv_s_n = 1.0_f64 / cand[4].exp();
        let next_loss = eval_loss_with(y_vals, ctx.mode, |idx| {
            u_vals
                .get(idx)
                .map_or(0.0_f64, |&ui| h1_point(&cand, inv_s_n, ui, ctx.mode).0)
        });
        if next_loss.is_finite() && next_loss <= *c_cur + 1e-9_f64 {
            let diff = *c_cur - next_loss;
            *params = cand;
            *c_cur = next_loss;
            *lam = (*lam * 0.3_f64).max(1e-6_f64);
            return (true, diff);
        }
        alpha *= 0.5_f64;
    }
    (false, 0.0_f64)
}

fn line_search_step(
    u_vals: &[f64],
    y_vals: &[f64],
    params: &mut [f64; 4],
    step_dp: &[f64; 4],
    c_cur: &mut f64,
    lam: &mut f64,
    ctx: StepSearchCtx<'_>,
) -> (bool, f64) {
    let mut alpha = 1.0_f64;
    for _ in 0..6_usize {
        let raw_b0 = alpha.mul_add(step_dp[0], params[0]);
        let cand = [
            if ctx.mode.is_poisson() {
                raw_b0.max(1e-5_f64)
            } else {
                raw_b0
            },
            alpha.mul_add(step_dp[1], params[1]).max(0.0_f64),
            alpha
                .mul_add(step_dp[2], params[2])
                .clamp(-ctx.u0_lim, ctx.u0_lim),
            alpha
                .mul_add(step_dp[3], params[3])
                .clamp(ctx.lsig_bounds.0, ctx.lsig_bounds.1),
        ];
        let inv_s_n = 1.0_f64 / cand[3].exp();
        let next_loss = eval_loss_with(y_vals, ctx.mode, |idx| {
            u_vals
                .get(idx)
                .map_or(0.0_f64, |&ui| step_point(&cand, inv_s_n, ui, ctx.mode).0)
        });
        if next_loss.is_finite() && next_loss <= *c_cur + 1e-9_f64 {
            let diff = *c_cur - next_loss;
            *params = cand;
            *c_cur = next_loss;
            *lam = (*lam * 0.3_f64).max(1e-6_f64);
            return (true, diff);
        }
        alpha *= 0.5_f64;
    }
    (false, 0.0_f64)
}

fn line_search_tail(
    u_vals: &[f64],
    y_vals: &[f64],
    params: &mut [f64; 6],
    step_dp: &[f64; 6],
    c_cur: &mut f64,
    lam: &mut f64,
    ctx: TailSearchCtx<'_>,
) -> (bool, f64) {
    let mut alpha = 1.0_f64;
    for _ in 0..6_usize {
        let mut cand = [
            alpha.mul_add(step_dp[0], params[0]),
            alpha.mul_add(step_dp[1], params[1]),
            alpha.mul_add(step_dp[2], params[2]).max(0.0_f64),
            alpha.mul_add(step_dp[3], params[3]).max(0.0_f64),
            alpha
                .mul_add(step_dp[4], params[4])
                .clamp(-ctx.mu_lim, ctx.mu_lim),
            alpha
                .mul_add(step_dp[5], params[5])
                .clamp(ctx.lsig_bounds.0, ctx.lsig_bounds.1),
        ];
        if ctx.mode.is_poisson() {
            let mut nb0 = cand[0];
            let mut nb1 = cand[1];
            if !project_positive_endpoints(&mut nb0, &mut nb1, ctx.u_endpoints.0, ctx.u_endpoints.1)
            {
                alpha *= 0.5_f64;
                continue;
            }
            cand[0] = nb0;
            cand[1] = nb1;
        }
        let inv_s_n = 1.0_f64 / cand[5].exp();
        let next_loss = eval_loss_with(y_vals, ctx.mode, |idx| {
            u_vals.get(idx).map_or(0.0_f64, |&ui| {
                tail_point(&cand, inv_s_n, ctx.r_tail, ui, ctx.mode).0
            })
        });
        if next_loss.is_finite() && next_loss <= *c_cur + 1e-9_f64 {
            let diff = *c_cur - next_loss;
            *params = cand;
            *c_cur = next_loss;
            *lam = (*lam * 0.3_f64).max(1e-6_f64);
            return (true, diff);
        }
        alpha *= 0.5_f64;
    }
    (false, 0.0_f64)
}

fn mk_point<const NUM_PEAKS: usize, const DIM: usize>(
    params: &[f64; DIM],
    inv_sigma: f64,
    u_val: f64,
    mode: LossMode<'_>,
) -> (f64, [f64; NUM_PEAKS], [f64; NUM_PEAKS]) {
    let mut z_arr = [0.0_f64; NUM_PEAKS];
    let mut g_arr = [0.0_f64; NUM_PEAKS];
    let mut raw = params[1].mul_add(u_val, params[0]);
    if let Some(peak_params) = params.get(3..) {
        for ((&[amp_val, mu_val], z_slot), g_slot) in peak_params
            .as_chunks::<2>()
            .0
            .iter()
            .zip(z_arr.iter_mut())
            .zip(g_arr.iter_mut())
        {
            let z_val = (u_val - mu_val) * inv_sigma;
            let g_val = (-0.5_f64 * z_val * z_val).exp();
            *z_slot = z_val;
            *g_slot = g_val;
            raw = amp_val.mul_add(g_val, raw);
        }
    }
    let model = if mode.is_poisson() {
        raw.max(1e-5_f64)
    } else {
        raw
    };
    (model, z_arr, g_arr)
}

fn project_double_candidate(cand: &mut [f64; 7], ctx: DoubleLineSearchCtx<'_>) -> bool {
    if cand[3] > cand[5] {
        cand.swap(3, 5);
        cand.swap(2, 4);
    }
    let psig_n = cand[6].exp();
    let min_sep = (ctx.bounds.sep_sigma.0 * psig_n).max(ctx.bounds.min_abs_sep);
    let max_sep = (ctx.bounds.sep_sigma.1 * psig_n).max(min_sep + 0.25_f64);
    let sep = cand[5] - cand[3];
    let mid = f64::midpoint(cand[3], cand[5]);
    if sep < min_sep {
        cand[3] = 0.5_f64.mul_add(-min_sep, mid);
        cand[5] = 0.5_f64.mul_add(min_sep, mid);
    } else if sep > max_sep {
        cand[3] = 0.5_f64.mul_add(-max_sep, mid);
        cand[5] = 0.5_f64.mul_add(max_sep, mid);
    }
    if -ctx.mu_lim > ctx.mu_lim - min_sep {
        return false;
    }
    cand[3] = cand[3].clamp(-ctx.mu_lim, ctx.mu_lim - min_sep);
    let lo5 = (cand[3] + min_sep).min(ctx.mu_lim);
    cand[5] = cand[5].clamp(lo5, ctx.mu_lim);

    if ctx.mode.is_poisson() {
        let mut nb0 = cand[0];
        let mut nb1 = cand[1];
        if !project_positive_endpoints(&mut nb0, &mut nb1, ctx.u_endpoints.0, ctx.u_endpoints.1) {
            return false;
        }
        cand[0] = nb0;
        cand[1] = nb1;
    }
    true
}

fn project_multi_candidate<const NUM_PEAKS: usize, const DIM: usize>(
    params: &[f64; DIM],
    step_dp: &[f64; DIM],
    alpha: f64,
    ctx: DoubleLineSearchCtx<'_>,
) -> Option<[f64; DIM]> {
    let mut cand = [0.0_f64; DIM];
    cand[0] = alpha.mul_add(step_dp[0], params[0]);
    cand[1] = alpha.mul_add(step_dp[1], params[1]);
    cand[2] = alpha
        .mul_add(step_dp[2], params[2])
        .clamp(ctx.lsig_bounds.0, ctx.lsig_bounds.1);

    let mut pairs = [(0.0_f64, 0.0_f64); NUM_PEAKS];
    let p_tail = params.get(3..)?.as_chunks::<2>().0;
    let d_tail = step_dp.get(3..)?.as_chunks::<2>().0;
    for ((&[amp_k, mu_k], &[d_amp, d_mu]), pair_slot) in
        p_tail.iter().zip(d_tail.iter()).zip(pairs.iter_mut())
    {
        *pair_slot = (
            alpha.mul_add(d_mu, mu_k).clamp(-ctx.mu_lim, ctx.mu_lim),
            alpha.mul_add(d_amp, amp_k).max(0.0_f64),
        );
    }
    pairs.sort_by(|lhs, rhs| lhs.0.total_cmp(&rhs.0));

    let min_sep = (ctx.bounds.sep_sigma.0 * cand[2].exp()).max(ctx.bounds.min_abs_sep);
    let mut prev_mu = f64::NEG_INFINITY;
    for pair in &mut pairs {
        if prev_mu.is_finite() && pair.0 - prev_mu < min_sep {
            pair.0 = prev_mu + min_sep;
        }
        prev_mu = pair.0;
    }
    if let Some(last_pair) = pairs.last()
        && last_pair.0 > ctx.mu_lim
    {
        let shift = last_pair.0 - ctx.mu_lim;
        for pair in &mut pairs {
            pair.0 -= shift;
        }
        if pairs.first().is_none_or(|p0| p0.0 < -ctx.mu_lim) {
            return None;
        }
    }

    if let Some(cand_tail) = cand.get_mut(3..) {
        for (pair_slot, &(mu_k, amp_k)) in cand_tail
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(pairs.iter())
        {
            pair_slot[0] = amp_k;
            pair_slot[1] = mu_k;
        }
    }
    if ctx.mode.is_poisson() {
        let mut nb0 = cand[0];
        let mut nb1 = cand[1];
        if !project_positive_endpoints(&mut nb0, &mut nb1, ctx.u_endpoints.0, ctx.u_endpoints.1) {
            return None;
        }
        cand[0] = nb0;
        cand[1] = nb1;
    }
    Some(cand)
}

fn project_positive_endpoints(b0: &mut f64, b1: &mut f64, u_first: f64, u_last: f64) -> bool {
    const EPS_M: f64 = 1e-5_f64;
    if b1.mul_add(u_first, *b0) >= EPS_M && b1.mul_add(u_last, *b0) >= EPS_M {
        return true;
    }
    if *b0 < EPS_M {
        *b0 = EPS_M;
    }
    let b1_min = if u_last > 1e-9_f64 {
        (EPS_M - *b0) / u_last
    } else {
        f64::NEG_INFINITY
    };
    let b1_max = if u_first < -1e-9_f64 {
        (*b0 - EPS_M) / (-u_first)
    } else {
        f64::INFINITY
    };
    if b1_min <= b1_max {
        *b1 = b1.clamp(b1_min, b1_max);
        true
    } else {
        false
    }
}

/// Solve `A x = b` via Gaussian elimination with partial pivoting on the stack.
pub(super) fn solve_linear<const DIM: usize>(
    mut mat_a: [[f64; DIM]; DIM],
    mut rhs_b: [f64; DIM],
) -> Option<[f64; DIM]> {
    for col_idx in 0..DIM {
        forward_eliminate_column(&mut mat_a, &mut rhs_b, col_idx)?;
    }
    back_substitute(&mat_a, &rhs_b)
}

#[inline]
fn step_point(params: &[f64; 4], inv_s: f64, u_val: f64, mode: LossMode<'_>) -> (f64, f64, f64) {
    let z_val = (u_val - params[2]) * inv_s;
    let step_frac = 0.5_f64 * erfc_approx(z_val * std::f64::consts::FRAC_1_SQRT_2);
    let raw = params[1].mul_add(step_frac, params[0]);
    let model = if mode.is_poisson() {
        raw.max(1e-5_f64)
    } else {
        raw
    };
    (model, z_val, step_frac)
}

#[inline]
fn tail_point(
    params: &[f64; 6],
    inv_s: f64,
    r_tail: f64,
    u_val: f64,
    mode: LossMode<'_>,
) -> (f64, f64, f64, f64) {
    let z_val = (u_val - params[4]) * inv_s;
    let g_val = (-0.5_f64 * z_val * z_val).exp();
    let t_val = left_emg_tail(z_val, r_tail);
    let raw = params[3].mul_add(
        t_val,
        params[2].mul_add(g_val, params[1].mul_add(u_val, params[0])),
    );
    let model = if mode.is_poisson() {
        raw.max(1e-5_f64)
    } else {
        raw
    };
    (model, z_val, g_val, t_val)
}

#[inline]
fn try_eval_poisson_loss_with(
    y_vals: &[f64],
    mut model_at: impl FnMut(usize) -> Option<f64>,
) -> Option<f64> {
    let mut sum = 0.0_f64;
    for (idx, &yi) in y_vals.iter().enumerate() {
        let model = model_at(idx)?.max(1e-12_f64);
        let mut term = model - yi;
        if yi > 0.0_f64 {
            term = (-yi).mul_add((model / yi).ln(), term);
        }
        sum += term;
    }
    Some(2.0_f64 * sum)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concave_continuum_rescue_separates_peak_from_curved_baseline() {
        let u_vals: Vec<f64> = (-12_i32..=12_i32).map(f64::from).collect();
        let y_vals: Vec<f64> = u_vals
            .iter()
            .map(|&ui| {
                let cont = 0.35_f64.mul_add(ui * ui, (-2.5_f64).mul_add(ui, 60.0_f64));
                let peak = 250.0_f64 * (-0.5_f64 * (ui / 1.8_f64).powi(2)).exp();
                cont + peak
            })
            .collect();

        // Short slice returns None
        assert!(
            fit_concave_continuum_rescue(
                u_vals.get(..8).unwrap_or(&[]),
                y_vals.get(..8).unwrap_or(&[]),
                1.8_f64,
                (0.6_f64, 5.0_f64)
            )
            .is_none()
        );

        let (c0_loss, fit, _b2) =
            fit_concave_continuum_rescue(&u_vals, &y_vals, 1.8_f64, (0.6_f64, 5.0_f64))
                .expect("concave continuum rescue should converge on synthetic peak");
        assert!(c0_loss.is_finite() && fit.loss.is_finite());
        assert!(
            c0_loss > fit.loss + 50.0_f64,
            "peak model should improve Cash deviance over H0"
        );
        assert!(fit.mu_u.abs() < 0.5_f64);
        assert!((fit.sigma_u - 1.8_f64).abs() < 0.5_f64);
        assert!(fit.amp > 150.0_f64);
    }
}
