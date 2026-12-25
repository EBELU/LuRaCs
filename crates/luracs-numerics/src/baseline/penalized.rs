use super::config::count_to_f64;
use super::whittaker::{WhittakerWorkspace, solve_whittaker_banded, solve_whittaker_banded_into};

pub(super) fn aspls_impl(y: &[f64], lam: f64, max_iter: usize, tol: f64) -> Vec<f64> {
    let n = y.len();
    let mut weights = vec![1.0_f64; n];
    let mut w_new = vec![0.0_f64; n];
    let mut alpha = vec![1.0_f64; n.saturating_sub(2)];
    let mut lam_vec = vec![lam; n.saturating_sub(2)];
    let mut fitted = y.to_vec();
    let mut ws = WhittakerWorkspace::new(n);

    for _ in 0..max_iter {
        for (dst, &scale) in lam_vec.iter_mut().zip(alpha.iter()) {
            *dst = lam * scale;
        }
        solve_whittaker_banded_into(y, &weights, &lam_vec, &mut ws, &mut fitted);

        let mut neg_sum = 0.0_f64;
        let mut neg_sq = 0.0_f64;
        let mut neg_cnt = 0_usize;
        let mut max_abs_d = 1e-12_f64;
        for (&y_val, &z_val) in y.iter().zip(fitted.iter()) {
            let diff = y_val - z_val;
            max_abs_d = max_abs_d.max(diff.abs());
            if diff < 0.0_f64 {
                neg_sum += diff;
                neg_sq = diff.mul_add(diff, neg_sq);
                neg_cnt = neg_cnt.saturating_add(1);
            }
        }
        let std_neg = if neg_cnt > 1 {
            let cnt_f = count_to_f64(neg_cnt);
            let mean = neg_sum / cnt_f;
            mean.mul_add(-mean, neg_sq / cnt_f).max(1e-12_f64).sqrt()
        } else {
            max_abs_d * 0.1_f64
        };

        let mut diff_sq = 0.0_f64;
        let mut w_sq = 0.0_f64;
        for (((&y_val, &z_val), &w_old), w_dst) in y
            .iter()
            .zip(fitted.iter())
            .zip(weights.iter())
            .zip(w_new.iter_mut())
        {
            let diff = y_val - z_val;
            let wi = 1.0_f64
                / (1.0_f64
                    + (2.0_f64 * (diff - std_neg) / std_neg)
                        .clamp(-40.0_f64, 40.0_f64)
                        .exp());
            diff_sq += (wi - w_old).powi(2);
            w_sq += w_old.powi(2);
            *w_dst = wi;
        }
        // Adaptive per-channel smoothness: smaller penalty where residual varies sharply.
        for (alpha_slot, (&y_next, &z_next)) in alpha
            .iter_mut()
            .zip(y.iter().skip(1).zip(fitted.iter().skip(1)))
        {
            let d_abs = (y_next - z_next).abs();
            *alpha_slot = (d_abs / max_abs_d).clamp(0.05_f64, 1.0_f64);
        }
        std::mem::swap(&mut weights, &mut w_new);
        if (diff_sq / w_sq.max(1e-12_f64)).sqrt() < tol {
            break;
        }
    }
    fitted
}

pub(super) fn fabc_impl(y: &[f64], lam: f64, scale: usize) -> Vec<f64> {
    let n = y.len();
    let z_sig = crate::bkg_compare::mariscotti_significance(y, scale, 2);
    // Classify channels with strong peak curvature (|Z| > 3.5 or Z > 2.0) as peak regions.
    let weights: Vec<f64> = z_sig
        .iter()
        .map(|&zi| {
            if zi > 2.0_f64 || zi.abs() > 3.5_f64 {
                0.0_f64
            } else {
                1.0_f64
            }
        })
        .collect();
    let lam_vec = vec![lam; n.saturating_sub(2)];
    solve_whittaker_banded(y, &weights, &lam_vec)
}

pub(super) fn beads_impl(
    y: &[f64],
    lam: f64,
    asymmetry: f64,
    max_iter: usize,
    tol: f64,
) -> Vec<f64> {
    let n = y.len();
    let mut weights = vec![1.0_f64; n];
    let lam_vec = vec![lam; n.saturating_sub(2)];
    let mut fitted = y.to_vec();
    let mut z_next = vec![0.0_f64; n];
    let mut ws = WhittakerWorkspace::new(n);
    let eps = y.iter().copied().fold(0.0_f64, f64::max).max(1.0_f64) * 1e-4_f64;

    for _ in 0..max_iter {
        solve_whittaker_banded_into(y, &weights, &lam_vec, &mut ws, &mut z_next);
        let mut diff_sq = 0.0_f64;
        let mut norm_sq = 0.0_f64;
        for (((&y_val, &z_new), &z_old), weight_slot) in y
            .iter()
            .zip(z_next.iter())
            .zip(fitted.iter())
            .zip(weights.iter_mut())
        {
            diff_sq += (z_new - z_old).powi(2);
            norm_sq += z_old.powi(2);
            let res = y_val - z_new;
            let abs_r = res.hypot(eps);
            // Asymmetric IRLS weight: penalize negative residuals `asymmetry`x more than positive peaks.
            *weight_slot = if res < 0.0_f64 {
                asymmetry / abs_r
            } else {
                1.0_f64 / (asymmetry * abs_r)
            };
        }
        std::mem::swap(&mut fitted, &mut z_next);
        if (diff_sq / norm_sq.max(1e-12_f64)).sqrt() < tol {
            break;
        }
    }
    fitted
}

pub(super) fn shirley_step_impl(y: &[f64], max_iter: usize, tol: f64) -> Vec<f64> {
    let n = y.len();
    if n < 3 {
        return y.to_vec();
    }
    // Endpoint levels estimated from small edge means to suppress single-bin noise.
    let edge_w = (n / 32).clamp(1, 8);
    let edge_w_f = count_to_f64(edge_w);
    let y_left = y.iter().take(edge_w).sum::<f64>() / edge_w_f;
    let y_right = y.iter().rev().take(edge_w).sum::<f64>() / edge_w_f;

    let mut bg = vec![y_right; n];
    for _ in 0..max_iter {
        let mut cum_above = vec![0.0_f64; n];
        let mut acc = 0.0_f64;
        for ((&y_val, &bg_val), cum_slot) in y
            .iter()
            .rev()
            .zip(bg.iter().rev())
            .zip(cum_above.iter_mut().rev())
        {
            acc += (y_val - bg_val).max(0.0_f64);
            *cum_slot = acc;
        }
        let total = cum_above.first().copied().unwrap_or(0.0_f64);
        if total <= 1e-12_f64 {
            break;
        }
        let mut diff_sq = 0.0_f64;
        let mut norm_sq = 0.0_f64;
        for (bg_slot, &cum_val) in bg.iter_mut().zip(cum_above.iter()) {
            let next_b = (y_left - y_right).mul_add(cum_val / total, y_right);
            diff_sq += (next_b - *bg_slot).powi(2);
            norm_sq += bg_slot.powi(2);
            *bg_slot = next_b;
        }
        if (diff_sq / norm_sq.max(1e-12_f64)).sqrt() < tol {
            break;
        }
    }
    bg
}
