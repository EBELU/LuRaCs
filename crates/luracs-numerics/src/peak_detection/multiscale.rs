//! Multi-scale zero-area Mexican-hat matched-filter search, blind resolution
//! self-calibration, and pre-smoothed adaptive LLS-SNIP continuum estimation.

use std::sync::OnceLock;

use super::peak_search::PeakFinderConfig;
use super::resolution::fit_resolution_profile;
use super::signal_utils::{
    compute_local_dx, estimate_skellam_fallback_variance, has_prior_left_valley, smooth_binomial,
};
use crate::helpers::median;

/// Number of logarithmic scales in the static matched-filter bank.
const NUM_SCALES: usize = 12;
/// Narrowest Gaussian scale `σ` in channels (covers 2-ch FWHM `HPGe` peaks).
const MIN_SCALE_CH: f64 = 0.75;
/// Widest Gaussian scale `σ` in channels (covers ~60-ch FWHM high-E `NaI` peaks).
const MAX_SCALE_CH: f64 = 26.0;
/// L1-cache tile width for SIMD-vectorized symmetric correlation.
const CONV_TILE: usize = 256;
/// Minimum SNR for Pass-1 blind resolution anchors.
const ANCHOR_MIN_SNR: f64 = 6.5;
/// Minimum core-window gross counts for non-background-subtracted spectra.
const CORE_MIN_COUNTS: f64 = 5.0;
/// Pass-2 resolution corridor lower/upper scale factors relative to `σ_pred`.
const CORRIDOR_MIN_FACTOR: f64 = 0.50;
const CORRIDOR_MAX_FACTOR: f64 = 1.95;
/// Non-maximum suppression separation multipliers (in units of `min(σ_a, σ_b)`).
const ANCHOR_SEP_SIGMA: f64 = 2.5;
const CANDIDATE_SEP_SIGMA: f64 = 1.6;

/// Extraction policy shared between Pass-1 anchor search and Pass-2 candidate search.
#[derive(Clone, Copy)]
struct ExtractPolicy<'a> {
    first_nz: usize,
    is_net_or_var: bool,
    tau_snr: f64,
    flank_ratio: f64,
    require_unpinned_top: bool,
    active_corridor: Option<&'a [Vec<bool>; NUM_SCALES]>,
}

/// Candidate peak region produced by the search stage.
#[derive(Debug, Clone, Copy)]
pub(super) struct CandidateRegion {
    pub left: usize,
    pub centre: usize,
    pub right: usize,
    pub sigma_est: Option<f64>,
    pub sigma_pred: Option<f64>,
}

struct ScaleKernel {
    sigma: f64,
    radius: usize,
    /// Symmetric half-kernel `w[0..=radius]` (`w[0]` = centre, `w[k]` = `±k` offset).
    w_half: Vec<f64>,
    /// Squared half-kernel `w_half[k]^2` for propagated Poisson/Gaussian variance.
    w2_half: Vec<f64>,
    /// Lindeberg `γ = 3/4` scale-normalization factor `1 / (||w||_2 * sigma)`.
    inv_lindeberg: f64,
}

struct FilterBank {
    kernels: [ScaleKernel; NUM_SCALES],
    max_radius: usize,
}

static FILTER_BANK: OnceLock<FilterBank> = OnceLock::new();

fn filter_bank() -> &'static FilterBank {
    FILTER_BANK.get_or_init(|| {
        let ratio = MAX_SCALE_CH / MIN_SCALE_CH;
        let mut max_radius = 0usize;
        let kernels = std::array::from_fn(|m| {
            let frac = m as f64 / (NUM_SCALES - 1) as f64;
            let sigma = MIN_SCALE_CH * ratio.powf(frac);
            let radius = ((3.5 * sigma).ceil() as usize).max(3);
            max_radius = max_radius.max(radius);

            // Closed-form bin-integrated Mexican hat:
            // ∫_{k-1/2}^{k+1/2} (1 - u^2/s^2) exp(-u^2/(2 s^2)) du = b exp(-b^2/2s^2) - a exp(-a^2/2s^2)
            let full_len = 2 * radius + 1;
            let inv_2s2 = 0.5 / (sigma * sigma);
            let mut psi_half = Vec::with_capacity(radius + 1);
            let mut sum_full = 0.0_f64;
            for offset in 0..=radius {
                let k = offset as f64;
                let a = k - 0.5;
                let b = k + 0.5;
                let val = a.mul_add(-(-a * a * inv_2s2).exp(), b * (-b * b * inv_2s2).exp());
                psi_half.push(val);
                sum_full += if offset == 0 { val } else { 2.0 * val };
            }

            // Discrete mean subtraction guarantees exact ∑ w_k = 0 and ∑ k w_k = 0.
            let mean = sum_full / full_len as f64;
            let w_half: Vec<f64> = psi_half.into_iter().map(|v| v - mean).collect();
            let w2_half: Vec<f64> = w_half.iter().map(|&w| w * w).collect();
            let norm_sq = 2.0f64.mul_add(w2_half[1..].iter().sum::<f64>(), w2_half[0]);
            let inv_lindeberg = 1.0 / (norm_sq.sqrt() * sigma);

            ScaleKernel {
                sigma,
                radius,
                w_half,
                w2_half,
                inv_lindeberg,
            }
        });

        FilterBank {
            kernels,
            max_radius,
        }
    })
}

fn build_padded(src: &[f64], first_nz: usize, pad: usize) -> Vec<f64> {
    let n = src.len();
    let mut out = vec![0.0; n + 2 * pad];
    if n == 0 {
        return out;
    }
    // NOTE: Replicate src[first_nz] across the zero-count LLD region so the LLD cutoff
    // does not inject a synthetic step edge into the Mexican-hat response.
    let clamp_idx = first_nz.min(n - 1);
    let left_val = src[clamp_idx];
    let right_val = src[n - 1];
    for slot in &mut out[..pad + clamp_idx] {
        *slot = left_val;
    }
    out[pad + clamp_idx..pad + n].copy_from_slice(&src[clamp_idx..]);
    for slot in &mut out[pad + n..] {
        *slot = right_val;
    }
    out
}

/// Evaluate one scale kernel across `n` channels using L1-cache tiling.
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
    n: usize,
    kernel: &ScaleKernel,
    active: Option<&[bool]>,
    snr_out: &mut [f64],
    lind_out: &mut [f64],
) {
    let r = kernel.radius;
    let base = max_pad;
    let mut acc_num = [0.0_f64; CONV_TILE];
    let mut acc_den = [0.0_f64; CONV_TILE];

    let mut t0 = 0usize;
    while t0 < n {
        let t1 = (t0 + CONV_TILE).min(n);
        let len = t1 - t0;

        if let Some(act) = active
            && !act[t0..t1].iter().any(|&b| b)
        {
            snr_out[t0..t1].fill(0.0);
            lind_out[t0..t1].fill(0.0);
            t0 = t1;
            continue;
        }

        let w0 = kernel.w_half[0];
        let w2_0 = kernel.w2_half[0];
        let u_mid = &u_pad[base + t0..base + t1];
        let v_mid = &v_pad[base + t0..base + t1];
        for j in 0..len {
            acc_num[j] = w0 * u_mid[j];
            acc_den[j] = w2_0 * v_mid[j];
        }

        for off in 1..=r {
            let wk = kernel.w_half[off];
            let w2k = kernel.w2_half[off];
            let u_lo = &u_pad[base + t0 - off..base + t1 - off];
            let u_hi = &u_pad[base + t0 + off..base + t1 + off];
            let v_lo = &v_pad[base + t0 - off..base + t1 - off];
            let v_hi = &v_pad[base + t0 + off..base + t1 + off];
            for j in 0..len {
                acc_num[j] += wk * (u_lo[j] + u_hi[j]);
                acc_den[j] += w2k * (v_lo[j] + v_hi[j]);
            }
        }

        let inv_lind = kernel.inv_lindeberg;
        for j in 0..len {
            let is_on = active.is_none_or(|act| act[t0 + j]);
            if is_on {
                let num = acc_num[j];
                let den = acc_den[j].max(1e-12).sqrt();
                snr_out[t0 + j] = num / den;
                lind_out[t0 + j] = num * inv_lind;
            } else {
                snr_out[t0 + j] = 0.0;
                lind_out[t0 + j] = 0.0;
            }
        }

        t0 = t1;
    }
}

fn eval_bank(
    u: &[f64],
    v: &[f64],
    first_nz: usize,
    bank: &FilterBank,
    active_per_scale: Option<&[Vec<bool>; NUM_SCALES]>,
) -> (Vec<Vec<f64>>, Vec<Vec<f64>>) {
    let n = u.len();
    let u_pad = build_padded(u, first_nz, bank.max_radius);
    let v_pad = build_padded(v, first_nz, bank.max_radius);

    let mut snr = vec![vec![0.0; n]; NUM_SCALES];
    let mut lind = vec![vec![0.0; n]; NUM_SCALES];

    for m in 0..NUM_SCALES {
        let act = active_per_scale.map(|a| a[m].as_slice());
        eval_scale_row(
            &u_pad,
            &v_pad,
            bank.max_radius,
            n,
            &bank.kernels[m],
            act,
            &mut snr[m],
            &mut lind[m],
        );
    }
    (snr, lind)
}

fn refine_scale_parabolic(
    bank: &FilterBank,
    lind: &[Vec<f64>],
    best_m: usize,
    i: usize,
    sig_mask: &[bool; NUM_SCALES],
) -> f64 {
    let base_s = bank.kernels[best_m].sigma;
    if best_m == 0 || best_m + 1 >= NUM_SCALES || !sig_mask[best_m - 1] || !sig_mask[best_m + 1] {
        return base_s;
    }
    let l_prev = lind[best_m - 1][i];
    let l_curr = lind[best_m][i];
    let l_next = lind[best_m + 1][i];
    let denom = 2.0f64.mul_add(-l_curr, l_prev) + l_next;
    if denom >= -1e-12 {
        return base_s;
    }
    let delta = (0.5 * (l_prev - l_next) / denom).clamp(-0.5, 0.5);
    let log_step = (MAX_SCALE_CH / MIN_SCALE_CH).ln() / (NUM_SCALES - 1) as f64;
    delta.mul_add(log_step, base_s.ln()).exp()
}

/// Pre-smoothed decreasing-window LLS-SNIP with channel-adaptive half-width `M(i)`.
fn adaptive_lls_snip(y: &[f64], first_nz: usize, sig_pred: &[f64]) -> Vec<f64> {
    let n = y.len();
    if first_nz >= n {
        return vec![0.0; n];
    }
    let med_sig = median(&sig_pred[first_nz..]);
    let smooth_passes = (0.6 * med_sig).round().clamp(1.0, 6.0) as usize;
    let y_sm = smooth_binomial(&y[first_nz..], smooth_passes);
    let n_sub = y_sm.len();

    // NOTE: LLS transform v = ln(ln(sqrt(y + 1) + 1) + 1) compresses peak dynamic range;
    // decreasing half-width p from p_max down to 1 clips narrow peaks without eroding continuum.
    let mut v: Vec<f64> = y_sm
        .iter()
        .map(|&yi| (yi.max(0.0) + 1.0).sqrt().ln_1p().ln_1p())
        .collect();
    let m_win: Vec<usize> = sig_pred[first_nz..]
        .iter()
        .map(|&s| (3.0 * s).ceil().clamp(4.0, 46.0) as usize)
        .collect();
    let p_max = m_win.iter().copied().max().unwrap_or(4);

    let mut nxt = v.clone();
    for p in (1..=p_max).rev() {
        for i in 0..n_sub {
            if m_win[i] >= p {
                let lo = i.saturating_sub(p);
                let hi = (i + p).min(n_sub - 1);
                let avg = 0.5 * (v[lo] + v[hi]);
                nxt[i] = v[i].min(avg);
            } else {
                nxt[i] = v[i];
            }
        }
        std::mem::swap(&mut v, &mut nxt);
    }

    let mut bkg = vec![0.0; n];
    for (dst, &vi) in bkg[first_nz..].iter_mut().zip(v.iter()) {
        let e1 = vi.exp_m1();
        let e2 = e1.exp_m1();
        *dst = e2.mul_add(e2, -1.0).max(0.0);
    }
    bkg
}

fn passes_lld_and_counts_guard(
    y: &[f64],
    y_sm3: &[f64],
    first_nz: usize,
    i: usize,
    s_est: f64,
    is_net_or_var: bool,
    flank_ratio: f64,
) -> bool {
    let n = y.len();
    if !is_net_or_var {
        let r_core = (s_est.ceil() as usize).max(1);
        let lo_c = i.saturating_sub(r_core);
        let hi_c = (i + r_core).min(n - 1);
        let core_sum: f64 = y[lo_c..=hi_c].iter().sum();
        if core_sum < CORE_MIN_COUNTS {
            return false;
        }

        let guard_span = (4.0 * s_est).ceil() as usize;
        if i.saturating_sub(first_nz) <= guard_span && !has_prior_left_valley(y_sm3, first_nz, i) {
            let r_end = (i + (3.0 * s_est).ceil() as usize).min(n - 1);
            if r_end <= i {
                return false;
            }
            let right_min = y_sm3[i + 1..=r_end]
                .iter()
                .copied()
                .fold(f64::INFINITY, f64::min);
            if right_min > flank_ratio * y_sm3[i] {
                return false;
            }
        }
    }
    true
}

fn extract_multiscale_peaks(
    snr: &[Vec<f64>],
    lind: &[Vec<f64>],
    bank: &FilterBank,
    y: &[f64],
    y_sm3: &[f64],
    policy: ExtractPolicy<'_>,
) -> (Vec<(usize, f64, f64)>, Vec<f64>) {
    let n = y.len();
    let mut max_snr = vec![0.0_f64; n];

    for (i, out_s) in max_snr.iter_mut().enumerate() {
        let mut best = 0.0_f64;
        for (m, snr_m) in snr.iter().enumerate() {
            if policy.active_corridor.is_none_or(|act| act[m][i]) && snr_m[i] > best {
                best = snr_m[i];
            }
        }
        *out_s = best;
    }

    let start_i = (policy.first_nz + 3).max(4);
    let end_i = n.saturating_sub(4);
    let mut raw = Vec::new();

    for i in start_i..end_i {
        let peak_snr = max_snr[i];
        if peak_snr < policy.tau_snr {
            continue;
        }
        // Evaluate neighbor SNR over channel `i`'s own active scale set so discrete
        // scale-corridor boundaries never create step-function fake local maxima.
        let mut prev_snr = 0.0_f64;
        let mut next_snr = 0.0_f64;
        for (m, snr_m) in snr.iter().enumerate() {
            if policy.active_corridor.is_none_or(|act| act[m][i]) {
                prev_snr = prev_snr.max(snr_m[i - 1]);
                next_snr = next_snr.max(snr_m[i + 1]);
            }
        }
        if peak_snr <= prev_snr || peak_snr < next_snr {
            continue;
        }
        let gate = (0.85 * policy.tau_snr).max(0.55 * peak_snr);
        let mut sig_mask = [false; NUM_SCALES];
        let mut best_m = None;
        let mut best_lind = f64::NEG_INFINITY;
        for m in 0..NUM_SCALES {
            if !policy.active_corridor.is_none_or(|act| act[m][i]) {
                continue;
            }
            let m_next = (m + 1).min(NUM_SCALES - 1);
            let snr_next = if policy.active_corridor.is_none_or(|act| act[m_next][i]) {
                snr[m_next][i]
            } else {
                0.0
            };
            if snr[m][i].max(snr_next) >= gate {
                sig_mask[m] = true;
                if lind[m][i] > best_lind {
                    best_lind = lind[m][i];
                    best_m = Some(m);
                }
            }
        }
        let Some(bm) = best_m else {
            continue;
        };
        if policy.require_unpinned_top && bm + 1 >= NUM_SCALES {
            continue;
        }
        let s_est = refine_scale_parabolic(bank, lind, bm, i, &sig_mask);
        if !passes_lld_and_counts_guard(
            y,
            y_sm3,
            policy.first_nz,
            i,
            s_est,
            policy.is_net_or_var,
            policy.flank_ratio,
        ) {
            continue;
        }
        raw.push((i, s_est, peak_snr));
    }

    (raw, max_snr)
}

/// Run the 2-pass multi-scale search, returning `(candidates, continuum, neg_snr)`.
pub(super) fn run_multiscale_search(
    spectrum_y: &[f64],
    spectrum_x: &[f64],
    config: &PeakFinderConfig<'_>,
) -> (Vec<CandidateRegion>, Vec<f64>, Vec<f64>) {
    let n = spectrum_y.len();
    if n < 8 || spectrum_x.len() != n {
        return (Vec::new(), vec![0.0; n], vec![0.0; n]);
    }

    let is_net_or_var = config.variance.is_some() || spectrum_y.iter().any(|&v| v < 0.0);
    let first_nz = if is_net_or_var {
        spectrum_y.iter().position(|&v| v != 0.0).unwrap_or(0)
    } else {
        spectrum_y.iter().position(|&v| v > 0.0).unwrap_or(0)
    };

    let y_sm3 = smooth_binomial(spectrum_y, 1);
    let var_vec: Vec<f64> = match config.variance {
        Some(v) if v.len() == n => v
            .iter()
            .map(|&vi| if vi.is_finite() { vi.max(1e-6) } else { 1.0 })
            .collect(),
        _ if is_net_or_var => estimate_skellam_fallback_variance(spectrum_y, &y_sm3),
        _ => spectrum_y
            .iter()
            .zip(y_sm3.iter())
            .map(|(&yi, &ys)| yi.max(ys).max(1.0))
            .collect(),
    };

    let dx = compute_local_dx(spectrum_x);
    let bank = filter_bank();

    // Pass 1: Blind anchor extraction & detector resolution self-calibration.
    let (snr1, lind1) = eval_bank(spectrum_y, &var_vec, first_nz, bank, None);
    let (mut raw_anchors, _) = extract_multiscale_peaks(
        &snr1,
        &lind1,
        bank,
        spectrum_y,
        &y_sm3,
        ExtractPolicy {
            first_nz,
            is_net_or_var,
            tau_snr: ANCHOR_MIN_SNR,
            flank_ratio: 0.45,
            require_unpinned_top: true,
            active_corridor: None,
        },
    );
    raw_anchors.sort_by(|a, b| b.2.total_cmp(&a.2));
    let mut kept_anchors: Vec<(usize, f64, f64, f64)> = Vec::new();
    for (idx, s_est, _) in raw_anchors {
        if kept_anchors
            .iter()
            .all(|&(ki, _, _, ks)| (idx.abs_diff(ki) as f64) > ANCHOR_SEP_SIGMA * s_est.min(ks))
        {
            kept_anchors.push((idx, spectrum_x[idx], s_est * dx[idx], s_est));
        }
    }
    let has_anchors = !kept_anchors.is_empty();
    let sig_pred = fit_resolution_profile(spectrum_x, &dx, first_nz, &kept_anchors);

    // Pass 2: Pre-smoothed adaptive LLS-SNIP + resolution-corridor-gated search.
    // When Stage 1 found zero anchors, we have no data-derived resolution curve yet:
    // keep all 12 scales open (reusing the ungated raw Pass-1 filter bank) and leave
    // `sigma_pred = None` so a guessed channel-count prior can never blind a real weak peak.
    let bkg = if is_net_or_var || !has_anchors {
        vec![0.0; n]
    } else {
        adaptive_lls_snip(spectrum_y, first_nz, &sig_pred)
    };
    let tau_snr = if config.sensitivity_sigma.is_finite() {
        config.sensitivity_sigma.max(1.5)
    } else {
        4.0
    };
    let (mut raw_cands, max_snr2) = if has_anchors {
        let u_net: Vec<f64> = spectrum_y
            .iter()
            .zip(bkg.iter())
            .map(|(&yi, &bi)| yi - bi)
            .collect();

        let mut active: [Vec<bool>; NUM_SCALES] = std::array::from_fn(|_| vec![false; n]);
        for i in 0..n {
            let sp = sig_pred[i];
            let mut any_on = false;
            let mut nearest_m = 0usize;
            let mut best_dist = f64::INFINITY;
            for m in 0..NUM_SCALES {
                let sm = bank.kernels[m].sigma;
                let dist = (sm - sp).abs();
                if dist < best_dist {
                    best_dist = dist;
                    nearest_m = m;
                }
                if sm >= CORRIDOR_MIN_FACTOR * sp && sm <= CORRIDOR_MAX_FACTOR * sp {
                    active[m][i] = true;
                    any_on = true;
                }
            }
            if !any_on {
                active[nearest_m][i] = true;
            }
        }
        // 1-channel dilation ensures `snr2[m][i - 1]` and `snr2[m][i + 1]` are populated
        // whenever scale `m` is active at `i`.
        let eval_active: [Vec<bool>; NUM_SCALES] = std::array::from_fn(|m| {
            (0..n)
                .map(|i| {
                    active[m][i] || (i > 0 && active[m][i - 1]) || (i + 1 < n && active[m][i + 1])
                })
                .collect()
        });

        let (snr2, lind2) = eval_bank(&u_net, &var_vec, first_nz, bank, Some(&eval_active));
        extract_multiscale_peaks(
            &snr2,
            &lind2,
            bank,
            spectrum_y,
            &y_sm3,
            ExtractPolicy {
                first_nz,
                is_net_or_var,
                tau_snr,
                flank_ratio: 0.50,
                require_unpinned_top: false,
                active_corridor: Some(&active),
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
                first_nz,
                is_net_or_var,
                tau_snr,
                flank_ratio: 0.50,
                require_unpinned_top: false,
                active_corridor: None,
            },
        )
    };

    raw_cands.sort_by(|a, b| b.2.total_cmp(&a.2));
    let mut kept: Vec<(usize, f64)> = Vec::new();
    for (idx, s_est, _) in raw_cands {
        if kept
            .iter()
            .all(|&(ki, ks)| (idx.abs_diff(ki) as f64) > CANDIDATE_SEP_SIGMA * s_est.min(ks))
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
        let hw = (3.5 * s_est).ceil() as usize + 3;
        let mut lo = c_idx.saturating_sub(hw).max(first_nz.min(c_idx));
        let mut hi = (c_idx + hw).min(n - 1);

        let min_wing = ((2.0 * s_est).ceil() as usize + 2).max(3);
        if k_idx > 0 {
            let prev_c = kept[k_idx - 1].0;
            if prev_c > lo && c_idx > prev_c + 2 {
                let s_lo = (prev_c + 1).min(c_idx - 1);
                let s_hi = c_idx.saturating_sub(min_wing).max((prev_c + c_idx) / 2);
                let v = if s_lo <= s_hi {
                    s_lo + y_net_sm[s_lo..=s_hi]
                        .iter()
                        .enumerate()
                        .min_by(|a, b| a.1.total_cmp(b.1))
                        .map_or(0, |(off, _)| off)
                } else {
                    (prev_c + c_idx) / 2
                };
                lo = lo.max(v);
            }
        }
        if k_idx + 1 < kept.len() {
            let next_c = kept[k_idx + 1].0;
            if next_c < hi && next_c > c_idx + 2 {
                let s_lo = (c_idx + min_wing).min((c_idx + next_c).div_ceil(2));
                let s_hi = (next_c - 1).max(c_idx + 1);
                let v = if s_lo <= s_hi {
                    s_lo + y_net_sm[s_lo..=s_hi]
                        .iter()
                        .enumerate()
                        .min_by(|a, b| a.1.total_cmp(b.1))
                        .map_or(0, |(off, _)| off)
                } else {
                    (c_idx + next_c).div_ceil(2)
                };
                hi = hi.min(v);
            }
        }

        candidates.push(CandidateRegion {
            left: lo,
            centre: c_idx,
            right: hi,
            sigma_est: Some(s_est),
            sigma_pred: has_anchors.then_some(sig_pred[c_idx]),
        });
    }

    let neg_snr: Vec<f64> = max_snr2.into_iter().map(|v| -v).collect();
    (candidates, bkg, neg_snr)
}
