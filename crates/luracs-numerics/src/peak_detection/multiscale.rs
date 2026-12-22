//! Multi-scale zero-area Mexican-hat matched-filter search, blind resolution
//! self-calibration, and pre-smoothed adaptive LLS-SNIP continuum estimation.

use std::sync::OnceLock;

use super::peak_search::PeakFinderConfig;
use super::resolution::fit_resolution_profile;
use super::signal_utils::{
    compute_local_dx, estimate_skellam_fallback_variance, f64_to_usize_saturating,
    has_prior_left_valley, smooth_binomial, usize_to_f64,
};
use crate::helpers::median;

/// Minimum SNR for Pass-1 blind resolution anchors.
const ANCHOR_MIN_SNR: f64 = 6.5;
/// Non-maximum suppression separation multipliers (in units of `min(σ_a, σ_b)`).
const ANCHOR_SEP_SIGMA: f64 = 2.5;
const CANDIDATE_SEP_SIGMA: f64 = 1.6;
/// L1-cache tile width for SIMD-vectorized symmetric correlation.
const CONV_TILE: usize = 256;
/// Minimum core-window gross counts for non-background-subtracted spectra.
const CORE_MIN_COUNTS: f64 = 5.0;
const CORRIDOR_MAX_FACTOR: f64 = 1.95;
/// Pass-2 resolution corridor lower/upper scale factors relative to `σ_pred`.
const CORRIDOR_MIN_FACTOR: f64 = 0.50;
/// Widest Gaussian scale `σ` in channels (covers ~60-ch FWHM high-E `NaI` peaks).
const MAX_SCALE_CH: f64 = 26.0;
/// Narrowest Gaussian scale `σ` in channels (covers 2-ch FWHM `HPGe` peaks).
const MIN_SCALE_CH: f64 = 0.75;
/// Number of logarithmic scales in the static matched-filter bank.
const NUM_SCALES: usize = 12;

static FILTER_BANK: OnceLock<FilterBank> = OnceLock::new();

/// Candidate peak region produced by the search stage.
#[derive(Debug, Clone, Copy)]
pub(super) struct CandidateRegion {
    pub centre: usize,
    pub left: usize,
    pub right: usize,
    pub sigma_est: Option<f64>,
    pub sigma_pred: Option<f64>,
}

/// Extraction policy shared between Pass-1 anchor search and Pass-2 candidate search.
#[derive(Clone, Copy)]
struct ExtractPolicy<'cor> {
    active_corridor: Option<&'cor [Vec<bool>; NUM_SCALES]>,
    first_nz: usize,
    flank_ratio: f64,
    is_net_or_var: bool,
    require_unpinned_top: bool,
    tau_snr: f64,
}

struct FilterBank {
    kernels: [ScaleKernel; NUM_SCALES],
    max_radius: usize,
}

struct ScaleKernel {
    /// Lindeberg `γ = 3/4` scale-normalization factor `1 / (||w||_2 * sigma)`.
    inv_lindeberg: f64,
    sigma: f64,
    /// Squared half-kernel `w_half[k]^2` for propagated Poisson/Gaussian variance.
    w2_half: Vec<f64>,
    /// Symmetric half-kernel `w[0..=radius]` (`w[0]` = centre, `w[k]` = `±k` offset).
    w_half: Vec<f64>,
}

/// Pre-smoothed decreasing-window LLS-SNIP with channel-adaptive half-width `M(i)`.
fn adaptive_lls_snip(counts: &[f64], first_nz: usize, sig_pred: &[f64]) -> Vec<f64> {
    let len = counts.len();
    let (Some(y_tail), Some(sig_tail)) = (counts.get(first_nz..), sig_pred.get(first_nz..)) else {
        return vec![0.0_f64; len];
    };
    if y_tail.is_empty() {
        return vec![0.0_f64; len];
    }
    let med_sig = median(sig_tail);
    let smooth_passes =
        f64_to_usize_saturating((0.6_f64 * med_sig).round().clamp(1.0_f64, 6.0_f64));
    let y_sm = smooth_binomial(y_tail, smooth_passes);
    let n_sub = y_sm.len();

    let mut v_buf: Vec<f64> = y_sm
        .iter()
        .map(|&yi| (yi.max(0.0_f64) + 1.0_f64).sqrt().ln_1p().ln_1p())
        .collect();
    let m_win: Vec<usize> = sig_tail
        .iter()
        .map(|&sig_val| {
            f64_to_usize_saturating((3.0_f64 * sig_val).ceil().clamp(4.0_f64, 46.0_f64))
        })
        .collect();
    let p_max = m_win.iter().copied().max().unwrap_or(4);

    let mut nxt = v_buf.clone();
    let last_sub = n_sub.saturating_sub(1);
    for step in (1..=p_max).rev() {
        for (idx, ((dst, &val_i), &win_half)) in nxt
            .iter_mut()
            .zip(v_buf.iter())
            .zip(m_win.iter())
            .enumerate()
        {
            if win_half >= step
                && let (Some(&v_lo), Some(&v_hi)) = (
                    v_buf.get(idx.saturating_sub(step)),
                    v_buf.get(idx.saturating_add(step).min(last_sub)),
                )
            {
                let avg = f64::midpoint(v_lo, v_hi);
                *dst = val_i.min(avg);
            } else {
                *dst = val_i;
            }
        }
        std::mem::swap(&mut v_buf, &mut nxt);
    }

    let mut bkg = vec![0.0_f64; len];
    if let Some(bkg_tail) = bkg.get_mut(first_nz..) {
        for (dst, &vi) in bkg_tail.iter_mut().zip(v_buf.iter()) {
            let e1 = vi.exp_m1();
            let e2 = e1.exp_m1();
            *dst = e2.mul_add(e2, -1.0_f64).max(0.0_f64);
        }
    }
    bkg
}

fn build_padded(src: &[f64], first_nz: usize, pad: usize) -> Vec<f64> {
    let len = src.len();
    let mut out = vec![0.0_f64; len.saturating_add(pad.saturating_mul(2))];
    let Some(&right_val) = src.last() else {
        return out;
    };
    let clamp_idx = first_nz.min(len.saturating_sub(1));
    let left_val = src.get(clamp_idx).copied().unwrap_or(right_val);
    let prefix_end = pad.saturating_add(clamp_idx);
    let body_end = pad.saturating_add(len);
    if let Some(prefix) = out.get_mut(..prefix_end) {
        prefix.fill(left_val);
    }
    if let (Some(dst_body), Some(src_tail)) =
        (out.get_mut(prefix_end..body_end), src.get(clamp_idx..))
    {
        dst_body.copy_from_slice(src_tail);
    }
    if let Some(suffix) = out.get_mut(body_end..) {
        suffix.fill(right_val);
    }
    out
}

fn build_pass2_active_corridor(
    sig_pred: &[f64],
    bank: &FilterBank,
) -> ([Vec<bool>; NUM_SCALES], [Vec<bool>; NUM_SCALES]) {
    let len = sig_pred.len();
    let mut active: [Vec<bool>; NUM_SCALES] = std::array::from_fn(|_| vec![false; len]);
    for (idx, &sp) in sig_pred.iter().enumerate() {
        let mut any_on = false;
        let mut nearest_m = 0_usize;
        let mut best_dist = f64::INFINITY;
        for (scale_idx, kernel) in bank.kernels.iter().enumerate() {
            let sm = kernel.sigma;
            let dist = (sm - sp).abs();
            if dist < best_dist {
                best_dist = dist;
                nearest_m = scale_idx;
            }
            if sm >= CORRIDOR_MIN_FACTOR * sp
                && sm <= CORRIDOR_MAX_FACTOR * sp
                && let Some(row) = active.get_mut(scale_idx)
                && let Some(slot) = row.get_mut(idx)
            {
                *slot = true;
                any_on = true;
            }
        }
        if !any_on
            && let Some(row) = active.get_mut(nearest_m)
            && let Some(slot) = row.get_mut(idx)
        {
            *slot = true;
        }
    }
    // 1-channel dilation ensures `snr2[m][i - 1]` and `snr2[m][i + 1]` are populated
    // whenever scale `m` is active at `i`.
    let eval_active: [Vec<bool>; NUM_SCALES] = std::array::from_fn(|scale_idx| {
        active.get(scale_idx).map_or_else(
            || vec![false; len],
            |row| {
                (0..len)
                    .map(|idx| {
                        row.get(idx).copied().unwrap_or(false)
                            || idx
                                .checked_sub(1)
                                .and_then(|prev| row.get(prev))
                                .copied()
                                .unwrap_or(false)
                            || row.get(idx.saturating_add(1)).copied().unwrap_or(false)
                    })
                    .collect()
            },
        )
    });
    (active, eval_active)
}

fn compute_var_vec(
    spectrum_y: &[f64],
    y_sm3: &[f64],
    variance: Option<&[f64]>,
    is_net_or_var: bool,
) -> Vec<f64> {
    let len = spectrum_y.len();
    match variance {
        Some(var_slice) if var_slice.len() == len => var_slice
            .iter()
            .map(|&vi| {
                if vi.is_finite() {
                    vi.max(1e-6_f64)
                } else {
                    1.0_f64
                }
            })
            .collect(),
        _ if is_net_or_var => estimate_skellam_fallback_variance(spectrum_y, y_sm3),
        _ => spectrum_y
            .iter()
            .zip(y_sm3.iter())
            .map(|(&yi, &ys)| yi.max(ys).max(1.0_f64))
            .collect(),
    }
}

fn dedup_pass1_anchors(
    mut raw_anchors: Vec<(usize, f64, f64)>,
    spectrum_x: &[f64],
    dx: &[f64],
) -> Vec<(usize, f64, f64, f64)> {
    raw_anchors.sort_by(|lhs, rhs| rhs.2.total_cmp(&lhs.2));
    let mut kept_anchors: Vec<(usize, f64, f64, f64)> = Vec::new();
    for (idx, s_est, _) in raw_anchors {
        if kept_anchors.iter().all(|&(ki, _, _, ks)| {
            usize_to_f64(idx.abs_diff(ki)) > ANCHOR_SEP_SIGMA * s_est.min(ks)
        }) && let (Some(&x_idx), Some(&dx_idx)) = (spectrum_x.get(idx), dx.get(idx))
        {
            kept_anchors.push((idx, x_idx, s_est * dx_idx, s_est));
        }
    }
    kept_anchors
}

fn eval_bank(
    u_vals: &[f64],
    var_vals: &[f64],
    first_nz: usize,
    bank: &FilterBank,
    active_per_scale: Option<&[Vec<bool>; NUM_SCALES]>,
) -> (Vec<Vec<f64>>, Vec<Vec<f64>>) {
    let len = u_vals.len();
    let u_pad = build_padded(u_vals, first_nz, bank.max_radius);
    let v_pad = build_padded(var_vals, first_nz, bank.max_radius);

    let mut snr = vec![vec![0.0_f64; len]; NUM_SCALES];
    let mut lind = vec![vec![0.0_f64; len]; NUM_SCALES];

    for (scale_idx, ((kernel, snr_row), lind_row)) in bank
        .kernels
        .iter()
        .zip(snr.iter_mut())
        .zip(lind.iter_mut())
        .enumerate()
    {
        let act = active_per_scale.and_then(|arr| arr.get(scale_idx).map(Vec::as_slice));
        eval_scale_row(
            &u_pad,
            &v_pad,
            bank.max_radius,
            len,
            kernel,
            act,
            snr_row,
            lind_row,
        );
    }
    (snr, lind)
}

/// Evaluate one scale kernel across `len` channels using L1-cache tiling.
///
/// Deliberately avoids `f64::mul_add` so baseline `x86_64` (without `+fma`)
/// auto-vectorizes with packed SIMD instructions instead of calling scalar `libm::fma`.
#[expect(
    clippy::suboptimal_flops,
    reason = "avoid scalar libm::fma calls on baseline x86_64 so LLVM auto-vectorizes"
)]
#[expect(
    clippy::too_many_arguments,
    reason = "hot L1-tiled kernel borrows pre-padded input/output slices directly"
)]
fn eval_scale_row(
    u_pad: &[f64],
    v_pad: &[f64],
    max_pad: usize,
    len: usize,
    kernel: &ScaleKernel,
    active: Option<&[bool]>,
    snr_out: &mut [f64],
    lind_out: &mut [f64],
) {
    let base = max_pad;
    let mut acc_num = [0.0_f64; CONV_TILE];
    let mut acc_den = [0.0_f64; CONV_TILE];

    let mut t0 = 0_usize;
    while t0 < len {
        let t1 = t0.saturating_add(CONV_TILE).min(len);
        let tile_len = t1.saturating_sub(t0);

        let (Some(snr_tile), Some(lind_tile)) = (snr_out.get_mut(t0..t1), lind_out.get_mut(t0..t1))
        else {
            break;
        };

        if let Some(act_slice) = active.and_then(|act| act.get(t0..t1))
            && !act_slice.iter().any(|&is_on| is_on)
        {
            snr_tile.fill(0.0_f64);
            lind_tile.fill(0.0_f64);
            t0 = t1;
            continue;
        }

        let Some(&w0) = kernel.w_half.first() else {
            break;
        };
        let Some(&w2_0) = kernel.w2_half.first() else {
            break;
        };
        let (Some(acc_n), Some(acc_d)) = (acc_num.get_mut(..tile_len), acc_den.get_mut(..tile_len))
        else {
            break;
        };
        let mid_lo = base.saturating_add(t0);
        let mid_hi = base.saturating_add(t1);
        let (Some(u_mid), Some(v_mid)) = (u_pad.get(mid_lo..mid_hi), v_pad.get(mid_lo..mid_hi))
        else {
            break;
        };

        for ((dst_n, dst_d), (&u_val, &v_val)) in acc_n
            .iter_mut()
            .zip(acc_d.iter_mut())
            .zip(u_mid.iter().zip(v_mid.iter()))
        {
            *dst_n = w0 * u_val;
            *dst_d = w2_0 * v_val;
        }

        for (off, (&wk, &w2k)) in kernel
            .w_half
            .iter()
            .zip(kernel.w2_half.iter())
            .enumerate()
            .skip(1)
        {
            let lo_start = mid_lo.saturating_sub(off);
            let lo_end = mid_hi.saturating_sub(off);
            let hi_start = mid_lo.saturating_add(off);
            let hi_end = mid_hi.saturating_add(off);
            if let (Some(u_lo), Some(u_hi), Some(v_lo), Some(v_hi)) = (
                u_pad.get(lo_start..lo_end),
                u_pad.get(hi_start..hi_end),
                v_pad.get(lo_start..lo_end),
                v_pad.get(hi_start..hi_end),
            ) {
                for (((dst_n, dst_d), (&ul, &uh)), (&vl, &vh)) in acc_n
                    .iter_mut()
                    .zip(acc_d.iter_mut())
                    .zip(u_lo.iter().zip(u_hi.iter()))
                    .zip(v_lo.iter().zip(v_hi.iter()))
                {
                    *dst_n += wk * (ul + uh);
                    *dst_d += w2k * (vl + vh);
                }
            }
        }

        let inv_lind = kernel.inv_lindeberg;
        let act_tile = active.and_then(|act| act.get(t0..t1));
        for (jdx, ((snr_slot, lind_slot), (&num, &den_raw))) in snr_tile
            .iter_mut()
            .zip(lind_tile.iter_mut())
            .zip(acc_n.iter().zip(acc_d.iter()))
            .enumerate()
        {
            let is_on = act_tile.is_none_or(|tile| tile.get(jdx).copied().unwrap_or(false));
            if is_on {
                let den = den_raw.max(1e-12_f64).sqrt();
                *snr_slot = num / den;
                *lind_slot = num * inv_lind;
            } else {
                *snr_slot = 0.0_f64;
                *lind_slot = 0.0_f64;
            }
        }

        t0 = t1;
    }
}

fn extract_multiscale_peaks(
    snr: &[Vec<f64>],
    lind: &[Vec<f64>],
    bank: &FilterBank,
    counts: &[f64],
    y_sm3: &[f64],
    policy: ExtractPolicy<'_>,
) -> (Vec<(usize, f64, f64)>, Vec<f64>) {
    let len = counts.len();
    let mut max_snr = vec![0.0_f64; len];

    for (idx, out_s) in max_snr.iter_mut().enumerate() {
        let mut best = 0.0_f64;
        for (scale_idx, snr_m) in snr.iter().enumerate() {
            let is_active = policy.active_corridor.is_none_or(|act| {
                act.get(scale_idx)
                    .and_then(|row| row.get(idx))
                    .copied()
                    .unwrap_or(false)
            });
            let val = snr_m.get(idx).copied().unwrap_or(0.0_f64);
            if is_active && val > best {
                best = val;
            }
        }
        *out_s = best;
    }

    let start_i = policy.first_nz.saturating_add(3).max(4);
    let end_i = len.saturating_sub(4);
    let mut raw = Vec::new();

    for idx in start_i..end_i {
        let peak_snr = max_snr.get(idx).copied().unwrap_or(0.0_f64);
        if peak_snr < policy.tau_snr {
            continue;
        }
        // Evaluate neighbor SNR over channel `idx`'s own active scale set so discrete
        // scale-corridor boundaries never create step-function fake local maxima.
        let mut prev_snr = 0.0_f64;
        let mut next_snr = 0.0_f64;
        let prev_i = idx.saturating_sub(1);
        let next_i = idx.saturating_add(1);
        for (scale_idx, snr_m) in snr.iter().enumerate() {
            let is_active = policy.active_corridor.is_none_or(|act| {
                act.get(scale_idx)
                    .and_then(|row| row.get(idx))
                    .copied()
                    .unwrap_or(false)
            });
            if is_active {
                prev_snr = prev_snr.max(snr_m.get(prev_i).copied().unwrap_or(0.0_f64));
                next_snr = next_snr.max(snr_m.get(next_i).copied().unwrap_or(0.0_f64));
            }
        }
        if peak_snr <= prev_snr || peak_snr < next_snr {
            continue;
        }
        let gate = (0.85_f64 * policy.tau_snr).max(0.55_f64 * peak_snr);
        let (best_m, sig_mask) = select_best_scale_at(snr, lind, policy.active_corridor, idx, gate);
        let Some(bm) = best_m else {
            continue;
        };
        if policy.require_unpinned_top && bm.saturating_add(1) >= NUM_SCALES {
            continue;
        }
        let s_est = refine_scale_parabolic(bank, lind, bm, idx, &sig_mask);
        if !passes_lld_and_counts_guard(
            counts,
            y_sm3,
            policy.first_nz,
            idx,
            s_est,
            policy.is_net_or_var,
            policy.flank_ratio,
        ) {
            continue;
        }
        raw.push((idx, s_est, peak_snr));
    }

    (raw, max_snr)
}

fn filter_bank() -> &'static FilterBank {
    FILTER_BANK.get_or_init(|| {
        let ratio = MAX_SCALE_CH / MIN_SCALE_CH;
        let mut max_radius = 0_usize;
        let denom_scales = usize_to_f64(NUM_SCALES.saturating_sub(1));
        let kernels = std::array::from_fn(|scale_idx| {
            let frac = usize_to_f64(scale_idx) / denom_scales;
            let sigma = MIN_SCALE_CH * ratio.powf(frac);
            let radius = f64_to_usize_saturating((3.5_f64 * sigma).ceil()).max(3);
            max_radius = max_radius.max(radius);

            // Closed-form bin-integrated Mexican hat:
            // ∫_{k-1/2}^{k+1/2} (1 - u^2/s^2) exp(-u^2/(2 s^2)) du = b exp(-b^2/2s^2) - a exp(-a^2/2s^2)
            let full_len = radius.saturating_mul(2).saturating_add(1);
            let inv_2s2 = 0.5_f64 / (sigma * sigma);
            let mut psi_half = Vec::with_capacity(radius.saturating_add(1));
            let mut sum_full = 0.0_f64;
            for offset in 0..=radius {
                let off_f = usize_to_f64(offset);
                let lo_e = off_f - 0.5_f64;
                let hi_e = off_f + 0.5_f64;
                let val = lo_e.mul_add(
                    -(-lo_e * lo_e * inv_2s2).exp(),
                    hi_e * (-hi_e * hi_e * inv_2s2).exp(),
                );
                psi_half.push(val);
                sum_full += if offset == 0 { val } else { 2.0_f64 * val };
            }

            // Discrete mean subtraction guarantees exact ∑ w_k = 0 and ∑ k w_k = 0.
            let mean = sum_full / usize_to_f64(full_len);
            let w_half: Vec<f64> = psi_half.into_iter().map(|val| val - mean).collect();
            let w2_half: Vec<f64> = w_half.iter().map(|&weight| weight * weight).collect();
            let w2_0 = w2_half.first().copied().unwrap_or(0.0_f64);
            let w2_tail: f64 = w2_half.get(1..).unwrap_or(&[]).iter().sum();
            let norm_sq = 2.0_f64.mul_add(w2_tail, w2_0);
            let inv_lindeberg = 1.0_f64 / (norm_sq.sqrt() * sigma);

            ScaleKernel {
                inv_lindeberg,
                sigma,
                w2_half,
                w_half,
            }
        });

        FilterBank {
            kernels,
            max_radius,
        }
    })
}

fn nms_and_build_candidates(
    mut raw_cands: Vec<(usize, f64, f64)>,
    y_sm3: &[f64],
    bkg: &[f64],
    sig_pred: &[f64],
    first_nz: usize,
    has_anchors: bool,
) -> Vec<CandidateRegion> {
    raw_cands.sort_by(|lhs, rhs| rhs.2.total_cmp(&lhs.2));
    let mut kept: Vec<(usize, f64)> = Vec::new();
    for (idx, s_est, _) in raw_cands {
        if kept
            .iter()
            .all(|&(ki, ks)| usize_to_f64(idx.abs_diff(ki)) > CANDIDATE_SEP_SIGMA * s_est.min(ks))
        {
            kept.push((idx, s_est));
        }
    }
    kept.sort_unstable_by_key(|&(idx, _)| idx);

    let y_net_sm: Vec<f64> = y_sm3
        .iter()
        .zip(bkg.iter())
        .map(|(&ys, &bi)| ys - bi)
        .collect();
    let mut candidates = Vec::with_capacity(kept.len());
    for (k_idx, &(c_idx, s_est)) in kept.iter().enumerate() {
        let (lo, hi) =
            valley_clip_candidate_bounds(&y_net_sm, &kept, k_idx, c_idx, s_est, first_nz);
        candidates.push(CandidateRegion {
            centre: c_idx,
            left: lo,
            right: hi,
            sigma_est: Some(s_est),
            sigma_pred: has_anchors.then(|| sig_pred.get(c_idx).copied()).flatten(),
        });
    }
    candidates
}

fn passes_lld_and_counts_guard(
    counts: &[f64],
    y_sm3: &[f64],
    first_nz: usize,
    idx: usize,
    s_est: f64,
    is_net_or_var: bool,
    flank_ratio: f64,
) -> bool {
    let len = counts.len();
    if !is_net_or_var {
        let r_core = f64_to_usize_saturating(s_est.ceil()).max(1);
        let lo_c = idx.saturating_sub(r_core);
        let hi_c = idx.saturating_add(r_core).min(len.saturating_sub(1));
        let core_sum: f64 = counts.get(lo_c..=hi_c).unwrap_or(&[]).iter().sum();
        if core_sum < CORE_MIN_COUNTS {
            return false;
        }

        let guard_span = f64_to_usize_saturating((4.0_f64 * s_est).ceil());
        if idx.saturating_sub(first_nz) <= guard_span
            && !has_prior_left_valley(y_sm3, first_nz, idx)
        {
            let r_end = idx
                .saturating_add(f64_to_usize_saturating((3.0_f64 * s_est).ceil()))
                .min(len.saturating_sub(1));
            if r_end <= idx {
                return false;
            }
            let right_min = y_sm3
                .get(idx.saturating_add(1)..=r_end)
                .unwrap_or(&[])
                .iter()
                .copied()
                .fold(f64::INFINITY, f64::min);
            let y_idx = y_sm3.get(idx).copied().unwrap_or(0.0_f64);
            if right_min > flank_ratio * y_idx {
                return false;
            }
        }
    }
    true
}

fn refine_scale_parabolic(
    bank: &FilterBank,
    lind: &[Vec<f64>],
    best_m: usize,
    idx: usize,
    sig_mask: &[bool; NUM_SCALES],
) -> f64 {
    let base_s = bank
        .kernels
        .get(best_m)
        .map_or(MIN_SCALE_CH, |kernel| kernel.sigma);
    let Some(prev_m) = best_m.checked_sub(1) else {
        return base_s;
    };
    let next_m = best_m.saturating_add(1);
    let (Some(&mask_prev), Some(&mask_next)) = (sig_mask.get(prev_m), sig_mask.get(next_m)) else {
        return base_s;
    };
    if !mask_prev || !mask_next {
        return base_s;
    }
    let l_prev = lind
        .get(prev_m)
        .and_then(|row| row.get(idx))
        .copied()
        .unwrap_or(0.0_f64);
    let l_curr = lind
        .get(best_m)
        .and_then(|row| row.get(idx))
        .copied()
        .unwrap_or(0.0_f64);
    let l_next = lind
        .get(next_m)
        .and_then(|row| row.get(idx))
        .copied()
        .unwrap_or(0.0_f64);
    let denom = 2.0_f64.mul_add(-l_curr, l_prev) + l_next;
    if denom >= -1e-12_f64 {
        return base_s;
    }
    let delta = (0.5_f64 * (l_prev - l_next) / denom).clamp(-0.5_f64, 0.5_f64);
    let log_step = (MAX_SCALE_CH / MIN_SCALE_CH).ln() / usize_to_f64(NUM_SCALES.saturating_sub(1));
    delta.mul_add(log_step, base_s.ln()).exp()
}

/// Run the 2-pass multi-scale search, returning `(candidates, continuum, neg_snr)`.
pub(super) fn run_multiscale_search(
    spectrum_y: &[f64],
    spectrum_x: &[f64],
    config: &PeakFinderConfig<'_>,
) -> (Vec<CandidateRegion>, Vec<f64>, Vec<f64>) {
    let len = spectrum_y.len();
    if len < 8 || spectrum_x.len() != len {
        return (Vec::new(), vec![0.0_f64; len], vec![0.0_f64; len]);
    }

    let is_net_or_var = config.variance.is_some() || spectrum_y.iter().any(|&val| val < 0.0_f64);
    let first_nz = if is_net_or_var {
        spectrum_y
            .iter()
            .position(|&val| val != 0.0_f64)
            .unwrap_or(0)
    } else {
        spectrum_y
            .iter()
            .position(|&val| val > 0.0_f64)
            .unwrap_or(0)
    };

    let y_sm3 = smooth_binomial(spectrum_y, 1);
    let var_vec = compute_var_vec(spectrum_y, &y_sm3, config.variance, is_net_or_var);

    let dx = compute_local_dx(spectrum_x);
    let bank = filter_bank();

    // Pass 1: Blind anchor extraction & detector resolution self-calibration.
    let (snr1, lind1) = eval_bank(spectrum_y, &var_vec, first_nz, bank, None);
    let (raw_anchors, _) = extract_multiscale_peaks(
        &snr1,
        &lind1,
        bank,
        spectrum_y,
        &y_sm3,
        ExtractPolicy {
            active_corridor: None,
            first_nz,
            flank_ratio: 0.45_f64,
            is_net_or_var,
            require_unpinned_top: true,
            tau_snr: ANCHOR_MIN_SNR,
        },
    );
    let kept_anchors = dedup_pass1_anchors(raw_anchors, spectrum_x, &dx);
    let has_anchors = !kept_anchors.is_empty();
    let sig_pred = fit_resolution_profile(spectrum_x, &dx, first_nz, &kept_anchors);

    // Pass 2: Pre-smoothed adaptive LLS-SNIP + resolution-corridor-gated search.
    // When Stage 1 found zero anchors, we have no data-derived resolution curve yet:
    // keep all 12 scales open (reusing the ungated raw Pass-1 filter bank) and leave
    // `sigma_pred = None` so a guessed channel-count prior can never blind a real weak peak.
    let bkg = if is_net_or_var || !has_anchors {
        vec![0.0_f64; len]
    } else {
        adaptive_lls_snip(spectrum_y, first_nz, &sig_pred)
    };
    let tau_snr = if config.sensitivity_sigma.is_finite() {
        config.sensitivity_sigma.max(1.5_f64)
    } else {
        4.0_f64
    };
    let (raw_cands, max_snr2) = if has_anchors {
        let u_net: Vec<f64> = spectrum_y
            .iter()
            .zip(bkg.iter())
            .map(|(&yi, &bi)| yi - bi)
            .collect();
        let (active, eval_active) = build_pass2_active_corridor(&sig_pred, bank);
        let (snr2, lind2) = eval_bank(&u_net, &var_vec, first_nz, bank, Some(&eval_active));
        extract_multiscale_peaks(
            &snr2,
            &lind2,
            bank,
            spectrum_y,
            &y_sm3,
            ExtractPolicy {
                active_corridor: Some(&active),
                first_nz,
                flank_ratio: 0.50_f64,
                is_net_or_var,
                require_unpinned_top: false,
                tau_snr,
            },
        )
    } else {
        extract_multiscale_peaks(
            &snr1,
            &lind1,
            bank,
            spectrum_y,
            &y_sm3,
            ExtractPolicy {
                active_corridor: None,
                first_nz,
                flank_ratio: 0.50_f64,
                is_net_or_var,
                require_unpinned_top: false,
                tau_snr,
            },
        )
    };

    let candidates =
        nms_and_build_candidates(raw_cands, &y_sm3, &bkg, &sig_pred, first_nz, has_anchors);
    let neg_snr: Vec<f64> = max_snr2.into_iter().map(|val| -val).collect();
    (candidates, bkg, neg_snr)
}

fn select_best_scale_at(
    snr: &[Vec<f64>],
    lind: &[Vec<f64>],
    active_corridor: Option<&[Vec<bool>; NUM_SCALES]>,
    idx: usize,
    gate: f64,
) -> (Option<usize>, [bool; NUM_SCALES]) {
    let mut sig_mask = [false; NUM_SCALES];
    let mut best_m = None;
    let mut best_lind = f64::NEG_INFINITY;
    for (scale_idx, mask_slot) in sig_mask.iter_mut().enumerate() {
        let is_active = active_corridor.is_none_or(|act| {
            act.get(scale_idx)
                .and_then(|row| row.get(idx))
                .copied()
                .unwrap_or(false)
        });
        if !is_active {
            continue;
        }
        let m_next = scale_idx
            .saturating_add(1)
            .min(NUM_SCALES.saturating_sub(1));
        let snr_curr = snr
            .get(scale_idx)
            .and_then(|row| row.get(idx))
            .copied()
            .unwrap_or(0.0_f64);
        let snr_next = if active_corridor.is_none_or(|act| {
            act.get(m_next)
                .and_then(|row| row.get(idx))
                .copied()
                .unwrap_or(false)
        }) {
            snr.get(m_next)
                .and_then(|row| row.get(idx))
                .copied()
                .unwrap_or(0.0_f64)
        } else {
            0.0_f64
        };
        if snr_curr.max(snr_next) >= gate {
            *mask_slot = true;
            let lind_val = lind
                .get(scale_idx)
                .and_then(|row| row.get(idx))
                .copied()
                .unwrap_or(f64::NEG_INFINITY);
            if lind_val > best_lind {
                best_lind = lind_val;
                best_m = Some(scale_idx);
            }
        }
    }
    (best_m, sig_mask)
}

fn valley_clip_candidate_bounds(
    y_net_sm: &[f64],
    kept: &[(usize, f64)],
    k_idx: usize,
    c_idx: usize,
    s_est: f64,
    first_nz: usize,
) -> (usize, usize) {
    let len = y_net_sm.len();
    let half_win = f64_to_usize_saturating((3.5_f64 * s_est).ceil()).saturating_add(3);
    let mut lo = c_idx.saturating_sub(half_win).max(first_nz.min(c_idx));
    let mut hi = c_idx.saturating_add(half_win).min(len.saturating_sub(1));

    let min_wing = f64_to_usize_saturating((2.0_f64 * s_est).ceil())
        .saturating_add(2)
        .max(3);
    if let Some(prev_idx) = k_idx.checked_sub(1)
        && let Some(&(prev_c, _)) = kept.get(prev_idx)
        && prev_c > lo
        && c_idx > prev_c.saturating_add(2)
    {
        let s_lo = prev_c.saturating_add(1).min(c_idx.saturating_sub(1));
        let s_hi = c_idx
            .saturating_sub(min_wing)
            .max(usize::midpoint(prev_c, c_idx));
        let valley = if s_lo <= s_hi {
            s_lo.saturating_add(
                y_net_sm
                    .get(s_lo..=s_hi)
                    .unwrap_or(&[])
                    .iter()
                    .enumerate()
                    .min_by(|lhs, rhs| lhs.1.total_cmp(rhs.1))
                    .map_or(0, |(off, _)| off),
            )
        } else {
            usize::midpoint(prev_c, c_idx)
        };
        lo = lo.max(valley);
    }
    if let Some(&(next_c, _)) = kept.get(k_idx.saturating_add(1))
        && next_c < hi
        && next_c > c_idx.saturating_add(2)
    {
        let mid_hi = c_idx.saturating_add(next_c).div_ceil(2);
        let s_lo = c_idx.saturating_add(min_wing).min(mid_hi);
        let s_hi = next_c.saturating_sub(1).max(c_idx.saturating_add(1));
        let valley = if s_lo <= s_hi {
            s_lo.saturating_add(
                y_net_sm
                    .get(s_lo..=s_hi)
                    .unwrap_or(&[])
                    .iter()
                    .enumerate()
                    .min_by(|lhs, rhs| lhs.1.total_cmp(rhs.1))
                    .map_or(0, |(off, _)| off),
            )
        } else {
            mid_hi
        };
        hi = hi.min(valley);
    }
    (lo, hi)
}
