//! Single-Gaussian (`H1`) and left-EMG tailed singlet (`H1_tail`) solvers.

use super::super::signal_utils::usize_to_f64;
use super::multiplet::DoubleFitInit;
use super::primitives::{
    LossMode, accumulate_fisher_info, accumulate_fisher_system, eval_loss_with,
    finalize_symmetric_fisher, left_emg_tail, project_positive_endpoints, solve_linear,
};

/// Fitted 5-parameter single-Gaussian model.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SingleFit {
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

/// Fit the joint 5-parameter single-Gaussian model `[b0, b1, A, mu_u, ln(sigma_u)]`.
pub(crate) fn fit_single_gaussian(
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
pub(crate) fn fit_tailed_single_gaussian(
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
