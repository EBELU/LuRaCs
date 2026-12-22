//! Nested concave-up (`b2 >= 0`) quadratic continuum rescue (`H0_quad` vs. `H1_quad`).

use super::super::signal_utils::usize_to_f64;
use super::primitives::{
    LossMode, accumulate_fisher_info, accumulate_fisher_system, eval_loss_with,
    finalize_symmetric_fisher, solve_linear, try_eval_poisson_loss_with,
};
use super::single::SingleFit;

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

/// Nested LRT rescue `(C0_quad, SingleFit, b2)` on steep concave-up (`b2 >= 0`)
/// exponential Compton continua: compares `H0: b0 + b1*u + b2*u^2 (b2 >= 0)`
/// against `H1: b0 + b1*u + b2*u^2 + A * exp(-0.5 * ((u - mu)/sigma)^2) (b2 >= 0)`.
pub(crate) fn fit_concave_continuum_rescue(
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
