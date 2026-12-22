//! Statistical background comparison, detection-limit envelopes, matched-filter
//! peak excess, anchor scaling, and gain-drift alignment for gamma-ray spectra.
//!
//! # References
//! - Li, T.-P., & Ma, Y.-Q. (1983), *"Analysis methods for results in gamma-ray
//!   astronomy"*, *Astrophysical Journal* 272, 317–324
//!   (<https://doi.org/10.1086/161295>).
//! - Currie, L. A. (1968), *"Limits for qualitative detection and quantitative
//!   determination. Application to radiochemistry"*, *Anal. Chem.* 40(3), 586–593
//!   (<https://doi.org/10.1021/ac60259a007>).
//! - Mariscotti, M. A. (1967), *"A method for automatic identification of peaks in
//!   the presence of background and its application to spectrum analysis"*,
//!   *Nucl. Instrum. Methods* 50(2), 309–320
//!   (<https://doi.org/10.1016/0029-554X(67)90058-4>).

/// Result of affine energy gain-drift alignment of a background spectrum onto a foreground.
#[derive(Debug, Clone, PartialEq)]
pub struct GainDriftAlignment {
    /// Background spectrum resampled conservatively onto the foreground grid.
    pub aligned_bg: Vec<f64>,
    /// Peak normalized cross-correlation achieved in `[-1.0, 1.0]`.
    pub correlation: f64,
    /// Multiplicative gain scale factor (`1.0` means no stretch).
    pub gain_factor: f64,
    /// Additive energy/channel offset (`0.0` means no shift).
    pub offset: f64,
}

/// Computes per-channel signed Li & Ma (1983, Eq. 17) statistical significance in standard deviations.
///
/// Compares Poisson foreground counts `fg_counts` against Poisson background counts
/// `bg_counts` with live-time exposure ratio `alpha = t_fg / t_bg > 0`.
///
/// Positive values indicate excess counts above background; negative values indicate
/// deficits. Non-finite inputs or `alpha <= 0` yield `0.0`.
#[must_use]
pub fn li_ma_significance(fg_counts: &[f64], bg_counts: &[f64], alpha: f64) -> Vec<f64> {
    let n = fg_counts.len().min(bg_counts.len());
    if n == 0 || !alpha.is_finite() || alpha <= 0.0_f64 {
        return vec![0.0_f64; n];
    }
    let mut out = Vec::with_capacity(n);
    for (&n_on, &n_off) in fg_counts.iter().zip(bg_counts.iter()) {
        if !n_on.is_finite() || !n_off.is_finite() || n_on < 0.0_f64 || n_off < 0.0_f64 {
            out.push(0.0_f64);
            continue;
        }
        let total = n_on + n_off;
        if total <= 0.0_f64 {
            out.push(0.0_f64);
            continue;
        }
        let excess = alpha.mul_add(-n_off, n_on);
        if excess.abs() <= 1e-15_f64 {
            out.push(0.0_f64);
            continue;
        }
        let term_on = if n_on > 0.0_f64 {
            let ratio = ((1.0_f64 + alpha) / alpha) * (n_on / total);
            if ratio > 0.0_f64 {
                n_on * ratio.ln()
            } else {
                0.0_f64
            }
        } else {
            0.0_f64
        };
        let term_off = if n_off > 0.0_f64 {
            let ratio = (1.0_f64 + alpha) * (n_off / total);
            if ratio > 0.0_f64 {
                n_off * ratio.ln()
            } else {
                0.0_f64
            }
        } else {
            0.0_f64
        };
        let llr = 2.0_f64 * (term_on + term_off);
        let mag = if llr > 0.0_f64 { llr.sqrt() } else { 0.0_f64 };
        out.push(if excess >= 0.0_f64 { mag } else { -mag });
    }
    out
}

/// Computes per-channel signed Poisson Z-score `(fg - baseline) / sqrt(max(baseline, 1))`
/// against a known or continuum-estimated baseline `baseline`.
#[must_use]
pub fn poisson_z_score(fg_counts: &[f64], baseline: &[f64]) -> Vec<f64> {
    let n = fg_counts.len().min(baseline.len());
    let mut out = Vec::with_capacity(n);
    for (&fg_val, &base_val) in fg_counts.iter().zip(baseline.iter()) {
        if !fg_val.is_finite() || !base_val.is_finite() {
            out.push(0.0_f64);
            continue;
        }
        let denom = base_val.max(1.0_f64).sqrt();
        out.push((fg_val - base_val) / denom);
    }
    out
}

/// Standardizes a spectrum to zero mean and unit standard deviation: `z_i = (y_i - mean) / std`.
///
/// Non-finite channels or constant spectra (`std <= 1e-12`) yield `0.0`.
#[must_use]
pub fn standard_z_score(y: &[f64]) -> Vec<f64> {
    let mut sum = 0.0_f64;
    let mut count = 0_usize;
    let mut count_f = 0.0_f64;
    for &val in y {
        if val.is_finite() {
            sum += val;
            count = count.saturating_add(1);
            count_f += 1.0_f64;
        }
    }
    if count < 2 {
        return vec![0.0_f64; y.len()];
    }
    let mean = sum / count_f;
    let mut var_sum = 0.0_f64;
    for &val in y {
        if val.is_finite() {
            let delta = val - mean;
            var_sum = delta.mul_add(delta, var_sum);
        }
    }
    let std = (var_sum / count_f).sqrt();
    if std <= 1e-12_f64 {
        return vec![0.0_f64; y.len()];
    }
    let inv_std = 1.0_f64 / std;
    y.iter()
        .map(|&val| {
            if val.is_finite() {
                (val - mean) * inv_std
            } else {
                0.0_f64
            }
        })
        .collect()
}

fn sorted_median(sorted: &[f64]) -> f64 {
    let mid = sorted.len() / 2;
    if sorted.len().is_multiple_of(2) {
        let lo = sorted
            .get(mid.saturating_sub(1))
            .copied()
            .unwrap_or(0.0_f64);
        let hi = sorted.get(mid).copied().unwrap_or(0.0_f64);
        f64::midpoint(lo, hi)
    } else {
        sorted.get(mid).copied().unwrap_or(0.0_f64)
    }
}

/// Computes the modified robust Z-score `0.6745 * (y_i - median) / MAD` (Iglewicz & Hoaglin 1993).
///
/// Resistant to strong photopeaks inflating the mean and standard deviation; falls back
/// to [`standard_z_score`] if `MAD == 0` (e.g. sparse spectra with >50% identical bins).
#[must_use]
pub fn robust_z_score(y: &[f64]) -> Vec<f64> {
    const MAD_SCALE: f64 = 0.674_489_750_196_081_7;
    let mut finite: Vec<f64> = y.iter().copied().filter(|val| val.is_finite()).collect();
    if finite.len() < 2 {
        return vec![0.0_f64; y.len()];
    }
    finite.sort_by(f64::total_cmp);
    let median = sorted_median(&finite);
    let mut abs_devs: Vec<f64> = finite.iter().map(|&val| (val - median).abs()).collect();
    abs_devs.sort_by(f64::total_cmp);
    let mad = sorted_median(&abs_devs);
    if mad <= 1e-12_f64 {
        return standard_z_score(y);
    }
    let inv = MAD_SCALE / mad;
    y.iter()
        .map(|&val| {
            if val.is_finite() {
                (val - median) * inv
            } else {
                0.0_f64
            }
        })
        .collect()
}

/// Computes channel-by-channel foreground-to-background ratio `fg / max(bg, min_bg_floor)`.
///
/// Channels where `bg < min_bg_floor` return `1.0` when `fg < min_bg_floor`, preventing
/// division-by-zero spikes in empty high-energy tails.
#[must_use]
pub fn fg_bg_ratio(fg: &[f64], bg: &[f64], min_bg_floor: f64) -> Vec<f64> {
    let n = fg.len().min(bg.len());
    let floor = if min_bg_floor.is_finite() && min_bg_floor > 0.0_f64 {
        min_bg_floor
    } else {
        1e-6_f64
    };
    let mut out = Vec::with_capacity(n);
    for (&fg_val, &bg_val) in fg.iter().zip(bg.iter()) {
        if !fg_val.is_finite() || !bg_val.is_finite() {
            out.push(1.0_f64);
        } else if bg_val < floor {
            if fg_val < floor {
                out.push(1.0_f64);
            } else {
                out.push((fg_val / floor).min(1e4_f64));
            }
        } else {
            out.push((fg_val / bg_val).clamp(0.0_f64, 1e4_f64));
        }
    }
    out
}

/// Computes the $\pm k\sigma$ Poisson counting-uncertainty envelope `(lower, upper)` around
/// a displayed background curve `bg_display`.
///
/// `counts_per_unit` converts displayed units back to raw background counts (`1.0` when
/// `bg_display` is raw counts, or `bg_live_time_s / scale` when `bg_display` is scaled CPS).
/// Lower bounds are clamped to `>= 0.0`.
#[must_use]
pub fn background_uncertainty_band(
    bg_display: &[f64],
    counts_per_unit: f64,
    sigma_mult: f64,
) -> (Vec<f64>, Vec<f64>) {
    let n = bg_display.len();
    let sigma_k = if sigma_mult.is_finite() && sigma_mult > 0.0_f64 {
        sigma_mult
    } else {
        1.0_f64
    };
    let cpu = if counts_per_unit.is_finite() && counts_per_unit > 0.0_f64 {
        counts_per_unit
    } else {
        1.0_f64
    };
    let mut lower = Vec::with_capacity(n);
    let mut upper = Vec::with_capacity(n);
    for &bg_val in bg_display {
        if !bg_val.is_finite() || bg_val <= 0.0_f64 {
            lower.push(0.0_f64);
            upper.push(0.0_f64);
            continue;
        }
        let raw_counts = (bg_val * cpu).max(0.0_f64);
        let sigma_display = raw_counts.sqrt() / cpu;
        lower.push(f64::mul_add(sigma_k, -sigma_display, bg_val).max(0.0_f64));
        upper.push(f64::mul_add(sigma_k, sigma_display, bg_val));
    }
    (lower, upper)
}

/// Computes the per-channel Currie (1968) 95% confidence Critical Limit (`L_C`) envelope
/// above the displayed background curve `bg_display`:
///
/// `L_C = B + 1.645 * sqrt(B * (1 + alpha))`.
///
/// Here `alpha_exposure_ratio` is `t_fg / t_bg` for a paired measured
/// background (use `0.0` for a well-known continuum baseline), and `counts_per_unit`
/// converts displayed units to raw foreground-equivalent counts (`1.0` for raw counts,
/// `fg_live_time_s` for CPS).
#[must_use]
pub fn currie_critical_limit(
    bg_display: &[f64],
    counts_per_unit: f64,
    alpha_exposure_ratio: f64,
) -> Vec<f64> {
    const Z_95: f64 = 1.644_853_626_951_472_2;
    let cpu = if counts_per_unit.is_finite() && counts_per_unit > 0.0_f64 {
        counts_per_unit
    } else {
        1.0_f64
    };
    let alpha = if alpha_exposure_ratio.is_finite() && alpha_exposure_ratio >= 0.0_f64 {
        alpha_exposure_ratio
    } else {
        0.0_f64
    };
    let factor = Z_95 * (1.0_f64 + alpha).sqrt();
    bg_display
        .iter()
        .map(|&bg_val| {
            if !bg_val.is_finite() || bg_val < 0.0_f64 {
                return 0.0_f64;
            }
            let raw_b = bg_val * cpu;
            let lc_raw = factor.mul_add(raw_b.max(1.0_f64).sqrt(), raw_b);
            lc_raw / cpu
        })
        .collect()
}

/// Computes the Mariscotti (1967) zero-area generalized second-difference significance
/// spectrum `Z_i = -S_i(w, z) / F_i(w, z)`.
///
/// Convolving the raw spectrum with a zero-area smoothed second-difference kernel cancels
/// any constant or linear continuum to identically zero while normalizing positive
/// photopeaks to their approximate signal-to-noise ratio in $\sigma$.
#[must_use]
pub fn mariscotti_significance(counts: &[f64], width: usize, iterations: usize) -> Vec<f64> {
    let n = counts.len();
    if n < 5 {
        return vec![0.0_f64; n];
    }
    let clamped_w = width.clamp(1, (n / 4).max(1));
    let iters = iterations.clamp(1, 5);

    // Build exact generalized second-difference kernel by iteratively boxcar-averaging
    // the discrete second difference [1, -2, 1].
    let mut kernel = vec![1.0_f64, -2.0_f64, 1.0_f64];
    let box_len = clamped_w.saturating_mul(2).saturating_add(1);
    let inv_box = 1.0_f64 / f64::from(u32::try_from(box_len).unwrap_or(u32::MAX));
    for _ in 0..iters {
        let next_len = kernel.len().saturating_add(box_len).saturating_sub(1);
        let mut next = vec![0.0_f64; next_len];
        for (idx, &kv) in kernel.iter().enumerate() {
            if let Some(window) = next.get_mut(idx..idx.saturating_add(box_len)) {
                for slot in window {
                    *slot = f64::mul_add(kv, inv_box, *slot);
                }
            }
        }
        kernel = next;
    }

    let half = kernel.len() / 2;
    let mut out = vec![0.0_f64; n];
    for (idx, slot) in out.iter_mut().enumerate() {
        if idx < half || idx.saturating_add(half) >= n {
            continue;
        }
        let Some(window) = counts.get(idx.saturating_sub(half)..=idx.saturating_add(half)) else {
            continue;
        };
        let mut sum_val = 0.0_f64;
        let mut var = 0.0_f64;
        for (&kv, &y_val) in kernel.iter().zip(window.iter()) {
            if y_val.is_finite() {
                sum_val = f64::mul_add(kv, y_val, sum_val);
                var = f64::mul_add(kv * kv, y_val.max(1.0_f64), var);
            }
        }
        let norm = var.sqrt();
        if norm > 0.0_f64 {
            // Negate because peaks have negative second derivative.
            *slot = -sum_val / norm;
        }
    }
    out
}

/// Computes an anchor-window background scale factor
/// $\alpha = \sum_{x \in [x_{\text{lo}}, x_{\text{hi}}]} \text{fg}_i / \sum \text{bg}_i$.
///
/// Returns `None` if no channels fall inside `[lo_x, hi_x]` or the background sum is `<= 0`.
#[must_use]
pub fn compute_anchor_scale(
    x: &[f64],
    fg: &[f64],
    bg: &[f64],
    lo_x: f64,
    hi_x: f64,
) -> Option<f64> {
    let n = x.len().min(fg.len()).min(bg.len());
    if n == 0 || !lo_x.is_finite() || !hi_x.is_finite() {
        return None;
    }
    let (lo, hi) = if lo_x <= hi_x {
        (lo_x, hi_x)
    } else {
        (hi_x, lo_x)
    };
    let mut fg_sum = 0.0_f64;
    let mut bg_sum = 0.0_f64;
    let mut count = 0_usize;
    for (&xi, (&fg_val, &bg_val)) in x.iter().zip(fg.iter().zip(bg.iter())).take(n) {
        if xi >= lo && xi <= hi && fg_val.is_finite() && bg_val.is_finite() {
            fg_sum += fg_val.max(0.0_f64);
            bg_sum += bg_val.max(0.0_f64);
            count = count.saturating_add(1);
        }
    }
    if count == 0 || bg_sum <= 1e-12_f64 {
        return None;
    }
    Some(fg_sum / bg_sum)
}

fn resample_affine_inner(
    x: &[f64],
    bg: &[f64],
    gain_factor: f64,
    offset: f64,
    clamp_non_negative: bool,
) -> Vec<f64> {
    let n = x.len().min(bg.len());
    let bg_prefix = bg.get(..n).unwrap_or(bg);
    if n < 2 || !gain_factor.is_finite() || gain_factor <= 0.0_f64 || !offset.is_finite() {
        return bg_prefix.to_vec();
    }
    let x_prefix = x.get(..n).unwrap_or(x);
    let x_min = x_prefix.first().copied().unwrap_or(0.0_f64);
    let x_max = x_prefix.last().copied().unwrap_or(0.0_f64);
    let inv_gain = 1.0_f64 / gain_factor;
    let mut out = vec![0.0_f64; n];

    for (&x_val, out_slot) in x_prefix.iter().zip(out.iter_mut()) {
        let x_src = (x_val - offset) * inv_gain;
        if x_src < x_min || x_src > x_max {
            continue;
        }
        let pos = x_prefix.partition_point(|&val| val < x_src);
        let val = if pos == 0 {
            bg_prefix.first().copied().unwrap_or(0.0_f64)
        } else if pos >= n {
            bg_prefix.last().copied().unwrap_or(0.0_f64)
        } else {
            let prev = pos.saturating_sub(1);
            let x0 = x_prefix.get(prev).copied().unwrap_or(0.0_f64);
            let x1 = x_prefix.get(pos).copied().unwrap_or(0.0_f64);
            let y0 = bg_prefix.get(prev).copied().unwrap_or(0.0_f64);
            let y1 = bg_prefix.get(pos).copied().unwrap_or(0.0_f64);
            let dx = x1 - x0;
            if dx.abs() <= 1e-12_f64 {
                y1
            } else {
                let frac = (x_src - x0) / dx;
                frac.mul_add(y1 - y0, y0)
            }
        };
        let scaled = val * inv_gain;
        *out_slot = if clamp_non_negative {
            scaled.max(0.0_f64)
        } else {
            scaled
        };
    }
    out
}

/// Resamples a spectrum `bg` defined on axis `x` under an affine energy warp.
///
/// Uses $x_{\text{src}} = (x - \text{offset}) / \text{gain\_factor}$ with linear
/// interpolation scaled by `1 / gain_factor` to preserve integrated counts per unit energy.
#[must_use]
pub fn resample_affine_spectrum(x: &[f64], bg: &[f64], gain_factor: f64, offset: f64) -> Vec<f64> {
    resample_affine_inner(x, bg, gain_factor, offset, true)
}

/// Estimates a bounded affine gain/offset drift between `bg` and `fg` and returns the
/// aligned background spectrum.
///
/// Searches `gain_factor` within `[0.95, 1.05]` and `offset` within `±3%` of span by
/// maximizing normalized cross-correlation of Mariscotti high-pass filtered spectra.
/// Designed to cancel scintillator temperature-induced gain drift (e.g. $^{40}\text{K}$
/// 1461 keV dipole artifacts) before background overlay or subtraction.
#[must_use]
pub fn align_background_gain(x: &[f64], fg: &[f64], bg: &[f64]) -> GainDriftAlignment {
    let n = x.len().min(fg.len()).min(bg.len());
    let bg_prefix = bg.get(..n).unwrap_or(bg);
    let fg_prefix = fg.get(..n).unwrap_or(fg);
    let x_prefix = x.get(..n).unwrap_or(x);
    if n < 16 {
        return GainDriftAlignment {
            aligned_bg: bg_prefix.to_vec(),
            correlation: 0.0_f64,
            gain_factor: 1.0_f64,
            offset: 0.0_f64,
        };
    }

    let filter_w = (n / 128).clamp(2, 6);
    let fg_hp = mariscotti_significance(fg_prefix, filter_w, 2);
    let bg_hp = mariscotti_significance(bg_prefix, filter_w, 2);

    let fg_norm = fg_hp.iter().map(|val| val * val).sum::<f64>().sqrt();
    if fg_norm <= 1e-12_f64 {
        return GainDriftAlignment {
            aligned_bg: bg_prefix.to_vec(),
            correlation: 0.0_f64,
            gain_factor: 1.0_f64,
            offset: 0.0_f64,
        };
    }

    let x_first = x_prefix.first().copied().unwrap_or(0.0_f64);
    let x_last = x_prefix.last().copied().unwrap_or(0.0_f64);
    let span = (x_last - x_first).abs().max(1.0_f64);
    let max_offset = (0.025_f64 * span).min(30.0_f64);

    let eval_corr = |gain: f64, off: f64| -> f64 {
        let warped = resample_affine_inner(x_prefix, &bg_hp, gain, off, false);
        let mut dot = 0.0_f64;
        let mut b_norm_sq = 0.0_f64;
        for (&fg_val, &warp_val) in fg_hp.iter().zip(warped.iter()) {
            dot = fg_val.mul_add(warp_val, dot);
            b_norm_sq = warp_val.mul_add(warp_val, b_norm_sq);
        }
        let denom = fg_norm * b_norm_sq.sqrt();
        if denom > 1e-12_f64 {
            dot / denom
        } else {
            0.0_f64
        }
    };

    // Coarse grid search over gain in [0.95, 1.05] and offset in [-max_offset, +max_offset].
    let mut best_gain = 1.0_f64;
    let mut best_off = 0.0_f64;
    let mut best_corr = eval_corr(1.0_f64, 0.0_f64);

    for gi in -10_i32..=10_i32 {
        let gain = f64::from(gi).mul_add(0.005_f64, 1.0_f64);
        for oi in -6_i32..=6_i32 {
            let off = (f64::from(oi) / 6.0_f64) * max_offset;
            let corr = eval_corr(gain, off);
            if corr > best_corr {
                best_corr = corr;
                best_gain = gain;
                best_off = off;
            }
        }
    }

    // Fine coordinate refinement around the coarse optimum.
    let mut dg = 0.0025_f64;
    let mut doff = max_offset / 12.0_f64;
    for _ in 0_i32..5_i32 {
        let mut improved = false;
        for &(step_gain, step_off) in &[
            (dg, 0.0_f64),
            (-dg, 0.0_f64),
            (0.0_f64, doff),
            (0.0_f64, -doff),
            (dg, doff),
            (-dg, -doff),
            (dg, -doff),
            (-dg, doff),
        ] {
            let gain = (best_gain + step_gain).clamp(0.95_f64, 1.05_f64);
            let off = (best_off + step_off).clamp(-max_offset, max_offset);
            let corr = eval_corr(gain, off);
            if corr > best_corr + 1e-6_f64 {
                best_corr = corr;
                best_gain = gain;
                best_off = off;
                improved = true;
            }
        }
        if !improved {
            dg *= 0.5_f64;
            doff *= 0.5_f64;
        }
    }

    let aligned_bg = resample_affine_spectrum(x_prefix, bg_prefix, best_gain, best_off);
    GainDriftAlignment {
        aligned_bg,
        correlation: best_corr,
        gain_factor: best_gain,
        offset: best_off,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn li_ma_matches_published_reference_and_sign() {
        // Li & Ma (1983) classic benchmark: N_on = 100, N_off = 50, alpha = 1.0 -> S ≈ 4.119
        let sig = li_ma_significance(
            &[100.0_f64, 50.0_f64, 20.0_f64],
            &[50.0_f64, 50.0_f64, 50.0_f64],
            1.0_f64,
        );
        let s0 = sig.first().copied().unwrap();
        let s1 = sig.get(1).copied().unwrap();
        let s2 = sig.get(2).copied().unwrap();
        assert!((s0 - 4.119_f64).abs() < 0.01_f64, "got {s0}");
        assert!(s1.abs() < 1e-12_f64);
        assert!(s2 < -3.0_f64);
    }

    #[test]
    fn poisson_z_and_fg_bg_ratio_handle_edge_cases() {
        let pz = poisson_z_score(
            &[110.0_f64, 0.0_f64, f64::NAN],
            &[100.0_f64, 0.0_f64, 10.0_f64],
        );
        assert!((pz.first().copied().unwrap() - 1.0_f64).abs() < 1e-12_f64);
        assert_eq!(pz.get(1).copied().unwrap(), 0.0_f64);
        assert_eq!(pz.get(2).copied().unwrap(), 0.0_f64);

        let ratio = fg_bg_ratio(
            &[20.0_f64, 0.0_f64, 5.0_f64],
            &[10.0_f64, 0.0_f64, 0.0_f64],
            0.5_f64,
        );
        assert!((ratio.first().copied().unwrap() - 2.0_f64).abs() < 1e-12_f64);
        assert!((ratio.get(1).copied().unwrap() - 1.0_f64).abs() < 1e-12_f64);
        assert!((ratio.get(2).copied().unwrap() - 10.0_f64).abs() < 1e-12_f64);
    }

    #[test]
    fn currie_lc_and_uncertainty_band_behave_monotonically() {
        let bg = vec![100.0_f64, 400.0_f64, 0.0_f64];
        let lc = currie_critical_limit(&bg, 1.0_f64, 1.0_f64);
        // 100 + 1.64485 * sqrt(200) ≈ 123.26
        let lc0 = lc.first().copied().unwrap();
        let lc1 = lc.get(1).copied().unwrap();
        assert!((lc0 - 123.26_f64).abs() < 0.1_f64, "got {lc0}");
        assert!(lc1 > 400.0_f64);

        let (lo, hi) = background_uncertainty_band(&bg, 1.0_f64, 2.0_f64);
        assert!((lo.first().copied().unwrap() - 80.0_f64).abs() < 1e-9_f64);
        assert!((hi.first().copied().unwrap() - 120.0_f64).abs() < 1e-9_f64);
        assert_eq!(lo.get(2).copied().unwrap(), 0.0_f64);
    }

    #[test]
    fn mariscotti_cancels_linear_continuum_and_highlights_peak() {
        let n = 128_i32;
        let mut spec = Vec::with_capacity(128);
        for idx in 0_i32..n {
            let x_val = f64::from(idx);
            let cont = 0.8_f64.mul_add(-x_val, 200.0_f64);
            let peak = 300.0_f64 * (-0.5_f64 * ((x_val - 64.0_f64) / 3.0_f64).powi(2)).exp();
            spec.push(cont + peak);
        }
        let z_scores = mariscotti_significance(&spec, 2, 2);
        // Pure linear region far from peak should be ~0
        let z20 = z_scores.get(20).copied().unwrap();
        let z64 = z_scores.get(64).copied().unwrap();
        assert!(
            z20.abs() < 1e-6_f64,
            "linear region should cancel, got {z20}"
        );
        // Peak center should have strong positive significance
        assert!(z64 > 8.0_f64, "expected strong peak Z, got {z64}");
    }

    #[test]
    fn anchor_scale_and_gain_drift_alignment_recover_injected_drift() {
        let x: Vec<f64> = (0_i32..512_i32)
            .map(|idx| f64::from(idx) * 4.0_f64)
            .collect(); // 0..2044 keV
        let make_spec = |gain: f64, off: f64| -> Vec<f64> {
            x.iter()
                .map(|&energy| {
                    let e_eff = (energy - off) / gain;
                    let cont = 50.0_f64 * (-e_eff / 1000.0_f64).exp();
                    let p1 =
                        400.0_f64 * (-0.5_f64 * ((e_eff - 511.0_f64) / 14.0_f64).powi(2)).exp();
                    let p2 =
                        600.0_f64 * (-0.5_f64 * ((e_eff - 1461.0_f64) / 22.0_f64).powi(2)).exp();
                    cont + p1 + p2
                })
                .collect()
        };
        let bg = make_spec(1.0_f64, 0.0_f64);
        // Foreground drifted by +2.5% gain and +6 keV offset
        let fg = make_spec(1.025_f64, 6.0_f64);

        let aligned = align_background_gain(&x, &fg, &bg);
        assert!(
            (aligned.gain_factor - 1.025_f64).abs() < 0.005_f64,
            "expected gain ~1.025, got {}",
            aligned.gain_factor
        );
        assert!(
            (aligned.offset - 6.0_f64).abs() < 4.0_f64,
            "expected offset ~6.0, got {}",
            aligned.offset
        );
        assert!(
            aligned.correlation > 0.95_f64,
            "corr = {}",
            aligned.correlation
        );

        let scale =
            compute_anchor_scale(&x, &fg, &aligned.aligned_bg, 1380.0_f64, 1540.0_f64).unwrap();
        assert!((scale - 1.0_f64).abs() < 0.1_f64, "scale = {scale}");
    }

    #[test]
    fn standard_and_robust_z_scores_normalize_and_highlight_peaks() {
        let mut spec = vec![
            10.0_f64, 11.0_f64, 9.0_f64, 10.0_f64, 12.0_f64, 8.0_f64, 10.0_f64, 11.0_f64, 9.0_f64,
            10.0_f64,
        ];
        if let Some(slot) = spec.get_mut(5) {
            *slot = 200.0_f64; // strong photopeak
        }

        let zs = standard_z_score(&spec);
        let mean: f64 = zs.iter().sum::<f64>() / 10.0_f64;
        assert!(mean.abs() < 1e-10_f64);
        assert!(zs.get(5).copied().unwrap() > 2.5_f64);

        let zr = robust_z_score(&spec);
        let zr0 = zr.first().copied().unwrap();
        let zr5 = zr.get(5).copied().unwrap();
        assert!(
            zr5 > 50.0_f64,
            "robust Z-score should strongly highlight peak: {zr5}"
        );
        assert!(zr0.abs() < 1.0_f64);

        // Constant spectrum yields all zeros cleanly
        assert_eq!(standard_z_score(&[5.0_f64; 6]), vec![0.0_f64; 6]);
        assert_eq!(robust_z_score(&[5.0_f64; 6]), vec![0.0_f64; 6]);
    }
}
