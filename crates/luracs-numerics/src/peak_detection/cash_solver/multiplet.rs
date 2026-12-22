//! Shared-width doublet (`H2`) and `K`-Gaussian multiplet (`H_K`) solvers.

use super::primitives::{
    LossMode, accumulate_fisher_system, eval_loss_with, finalize_symmetric_fisher,
    project_positive_endpoints, solve_linear,
};

/// Fitted 7-parameter shared-width doublet model.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DoubleFit {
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
pub(crate) struct DoubleFitBounds {
    pub min_abs_sep: f64,
    pub sep_sigma: (f64, f64),
    pub sigma: (f64, f64),
}

/// Initial continuum and shared-width parameters for [`fit_double_gaussian`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct DoubleFitInit {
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

/// Fitted `(2K + 3)`-parameter shared-width `K`-Gaussian multiplet model.
#[derive(Debug, Clone)]
pub(crate) struct MultiFit {
    pub b0: f64,
    pub b1: f64,
    pub loss: f64,
    /// `(mu_u, amp)` pairs sorted in ascending `mu_u` order.
    pub peaks: Vec<(f64, f64)>,
    pub sigma_u: f64,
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
pub(crate) fn fit_double_gaussian(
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

/// Fit a shared-width `NUM_PEAKS`-Gaussian multiplet (`DIM = 2*NUM_PEAKS + 3` parameters:
/// `[b0, b1, ln(sigma), A_0, mu_0, ..., A_{K-1}, mu_{K-1}]`) under exact Cash Poisson
/// deviance or Gaussian WLS using damped Fisher scoring.
pub(crate) fn fit_multi_gaussian<const NUM_PEAKS: usize, const DIM: usize>(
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
