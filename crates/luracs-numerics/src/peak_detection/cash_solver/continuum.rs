//! Null-continuum (`H0`) and Compton-edge step (`H0_step`) solvers.

use super::super::signal_utils::usize_to_f64;
use super::primitives::{
    LossMode, accumulate_fisher_system, erfc_approx, eval_loss_with, finalize_symmetric_fisher,
    project_positive_endpoints, solve_linear,
};

#[derive(Clone, Copy)]
struct StepSearchCtx<'wls> {
    lsig_bounds: (f64, f64),
    mode: LossMode<'wls>,
    u0_lim: f64,
}

/// Fit the 2-parameter linear null continuum `m_i = b0 + b1 * u_i` (`H0`).
pub(crate) fn fit_null_continuum(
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

/// Fit the 4-parameter flat-shelf-to-flat-floor downward step null model (`H0_step`)
/// for Compton-edge rejection:
/// `m_i = b0 + 0.5 * S * erfc((u_i - u0) / (sqrt(2) * sigma_s))`, with `S >= 0`.
///
/// Fixing the linear slope to zero ensures `H0_step` only matches true shelf-to-floor
/// Compton edges and cannot mimic a real photopeak shoulder sitting on a steep downward
/// continuum. Returns the minimum loss (`C_step`) if the fit converges to a finite value.
pub(crate) fn fit_step_continuum(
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
