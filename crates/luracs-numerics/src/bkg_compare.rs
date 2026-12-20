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
    /// Multiplicative gain scale factor (`1.0` means no stretch).
    pub gain_factor: f64,
    /// Additive energy/channel offset (`0.0` means no shift).
    pub offset: f64,
    /// Peak normalized cross-correlation achieved in `[-1.0, 1.0]`.
    pub correlation: f64,
    /// Background spectrum resampled conservatively onto the foreground grid.
    pub aligned_bg: Vec<f64>,
}

/// Computes per-channel signed Li & Ma (1983, Eq. 17) statistical significance
/// (in standard deviations) comparing Poisson foreground counts `fg_counts`
/// against Poisson background counts `bg_counts` with live-time exposure ratio
/// `alpha = t_fg / t_bg > 0`.
///
/// Positive values indicate excess counts above background; negative values indicate
/// deficits. Non-finite inputs or `alpha <= 0` yield `0.0`.
#[must_use]
pub fn li_ma_significance(fg_counts: &[f64], bg_counts: &[f64], alpha: f64) -> Vec<f64> {
    let n = fg_counts.len().min(bg_counts.len());
    if n == 0 || !alpha.is_finite() || alpha <= 0.0 {
        return vec![0.0; n];
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let n_on = fg_counts[i];
        let n_off = bg_counts[i];
        if !n_on.is_finite() || !n_off.is_finite() || n_on < 0.0 || n_off < 0.0 {
            out.push(0.0);
            continue;
        }
        let total = n_on + n_off;
        if total <= 0.0 {
            out.push(0.0);
            continue;
        }
        let excess = alpha.mul_add(-n_off, n_on);
        if excess.abs() <= 1e-15 {
            out.push(0.0);
            continue;
        }
        let term_on = if n_on > 0.0 {
            let ratio = ((1.0 + alpha) / alpha) * (n_on / total);
            if ratio > 0.0 { n_on * ratio.ln() } else { 0.0 }
        } else {
            0.0
        };
        let term_off = if n_off > 0.0 {
            let ratio = (1.0 + alpha) * (n_off / total);
            if ratio > 0.0 { n_off * ratio.ln() } else { 0.0 }
        } else {
            0.0
        };
        let llr = 2.0 * (term_on + term_off);
        let mag = if llr > 0.0 { llr.sqrt() } else { 0.0 };
        out.push(if excess >= 0.0 { mag } else { -mag });
    }
    out
}

/// Computes per-channel signed Poisson Z-score `(fg - baseline) / sqrt(max(baseline, 1))`
/// against a known or continuum-estimated baseline `baseline`.
#[must_use]
pub fn poisson_z_score(fg_counts: &[f64], baseline: &[f64]) -> Vec<f64> {
    let n = fg_counts.len().min(baseline.len());
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let y = fg_counts[i];
        let b = baseline[i];
        if !y.is_finite() || !b.is_finite() {
            out.push(0.0);
            continue;
        }
        let denom = b.max(1.0).sqrt();
        out.push((y - b) / denom);
    }
    out
}

/// Standardizes a spectrum to zero mean and unit standard deviation: `z_i = (y_i - mean) / std`.
///
/// Non-finite channels or constant spectra (`std <= 1e-12`) yield `0.0`.
#[must_use]
pub fn standard_z_score(y: &[f64]) -> Vec<f64> {
    let mut sum = 0.0;
    let mut count = 0usize;
    for &v in y {
        if v.is_finite() {
            sum += v;
            count += 1;
        }
    }
    if count < 2 {
        return vec![0.0; y.len()];
    }
    let mean = sum / (count as f64);
    let mut var_sum = 0.0;
    for &v in y {
        if v.is_finite() {
            let d = v - mean;
            var_sum = d.mul_add(d, var_sum);
        }
    }
    let std = (var_sum / (count as f64)).sqrt();
    if std <= 1e-12 {
        return vec![0.0; y.len()];
    }
    let inv_std = 1.0 / std;
    y.iter()
        .map(|&v| if v.is_finite() { (v - mean) * inv_std } else { 0.0 })
        .collect()
}

/// Computes the modified robust Z-score `0.6745 * (y_i - median) / MAD` (Iglewicz & Hoaglin 1993).
///
/// Resistant to strong photopeaks inflating the mean and standard deviation; falls back
/// to [`standard_z_score`] if `MAD == 0` (e.g. sparse spectra with >50% identical bins).
#[must_use]
pub fn robust_z_score(y: &[f64]) -> Vec<f64> {
    const MAD_SCALE: f64 = 0.674_489_750_196_081_7;
    let mut finite: Vec<f64> = y.iter().copied().filter(|v| v.is_finite()).collect();
    if finite.len() < 2 {
        return vec![0.0; y.len()];
    }
    finite.sort_by(f64::total_cmp);
    let mid = finite.len() / 2;
    let median = if finite.len().is_multiple_of(2) {
        0.5 * (finite[mid - 1] + finite[mid])
    } else {
        finite[mid]
    };
    let mut abs_devs: Vec<f64> = finite.iter().map(|&v| (v - median).abs()).collect();
    abs_devs.sort_by(f64::total_cmp);
    let mad = if abs_devs.len().is_multiple_of(2) {
        0.5 * (abs_devs[mid - 1] + abs_devs[mid])
    } else {
        abs_devs[mid]
    };
    if mad <= 1e-12 {
        return standard_z_score(y);
    }
    let inv = MAD_SCALE / mad;
    y.iter()
        .map(|&v| {
            if v.is_finite() {
                (v - median) * inv
            } else {
                0.0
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
    let floor = if min_bg_floor.is_finite() && min_bg_floor > 0.0 {
        min_bg_floor
    } else {
        1e-6
    };
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let f = fg[i];
        let b = bg[i];
        if !f.is_finite() || !b.is_finite() {
            out.push(1.0);
        } else if b < floor {
            if f < floor {
                out.push(1.0);
            } else {
                out.push((f / floor).min(1e4));
            }
        } else {
            out.push((f / b).clamp(0.0, 1e4));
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
    let k = if sigma_mult.is_finite() && sigma_mult > 0.0 {
        sigma_mult
    } else {
        1.0
    };
    let cpu = if counts_per_unit.is_finite() && counts_per_unit > 0.0 {
        counts_per_unit
    } else {
        1.0
    };
    let mut lower = Vec::with_capacity(n);
    let mut upper = Vec::with_capacity(n);
    for &b in bg_display {
        if !b.is_finite() || b <= 0.0 {
            lower.push(0.0);
            upper.push(0.0);
            continue;
        }
        let raw_counts = (b * cpu).max(0.0);
        let sigma_display = raw_counts.sqrt() / cpu;
        lower.push(f64::mul_add(k, -sigma_display, b).max(0.0));
        upper.push(f64::mul_add(k, sigma_display, b));
    }
    (lower, upper)
}

/// Computes the per-channel Currie (1968) 95% confidence Critical Limit (`L_C`) envelope
/// above the displayed background curve `bg_display`:
///
/// `L_C = B + 1.645 * sqrt(B * (1 + alpha))`
///
/// where `alpha_exposure_ratio` is `t_fg / t_bg` for a paired measured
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
    let cpu = if counts_per_unit.is_finite() && counts_per_unit > 0.0 {
        counts_per_unit
    } else {
        1.0
    };
    let alpha = if alpha_exposure_ratio.is_finite() && alpha_exposure_ratio >= 0.0 {
        alpha_exposure_ratio
    } else {
        0.0
    };
    let factor = Z_95 * (1.0 + alpha).sqrt();
    bg_display
        .iter()
        .map(|&b| {
            if !b.is_finite() || b < 0.0 {
                return 0.0;
            }
            let raw_b = b * cpu;
            let lc_raw = factor.mul_add(raw_b.max(1.0).sqrt(), raw_b);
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
        return vec![0.0; n];
    }
    let w = width.clamp(1, (n / 4).max(1));
    let iters = iterations.clamp(1, 5);

    // Build exact generalized second-difference kernel by iteratively boxcar-averaging
    // the discrete second difference [1, -2, 1].
    let mut kernel = vec![1.0_f64, -2.0, 1.0];
    let box_len = 2 * w + 1;
    let inv_box = 1.0 / (box_len as f64);
    for _ in 0..iters {
        let next_len = kernel.len() + box_len - 1;
        let mut next = vec![0.0_f64; next_len];
        for (i, &kv) in kernel.iter().enumerate() {
            for j in 0..box_len {
                next[i + j] = f64::mul_add(kv, inv_box, next[i + j]);
            }
        }
        kernel = next;
    }

    let half = kernel.len() / 2;
    let mut out = vec![0.0_f64; n];
    for (i, slot) in out.iter_mut().enumerate() {
        if i < half || i + half >= n {
            continue;
        }
        let mut s = 0.0;
        let mut var = 0.0;
        for (k, &kv) in kernel.iter().enumerate() {
            let y = counts[i + k - half];
            if y.is_finite() {
                s = f64::mul_add(kv, y, s);
                var = f64::mul_add(kv * kv, y.max(1.0), var);
            }
        }
        let f = var.sqrt();
        if f > 0.0 {
            // Negate because peaks have negative second derivative.
            *slot = -s / f;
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
    let (a, b) = if lo_x <= hi_x {
        (lo_x, hi_x)
    } else {
        (hi_x, lo_x)
    };
    let mut fg_sum = 0.0;
    let mut bg_sum = 0.0;
    let mut count = 0usize;
    for i in 0..n {
        let xi = x[i];
        if xi >= a && xi <= b && fg[i].is_finite() && bg[i].is_finite() {
            fg_sum += fg[i].max(0.0);
            bg_sum += bg[i].max(0.0);
            count += 1;
        }
    }
    if count == 0 || bg_sum <= 1e-12 {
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
    if n < 2 || !gain_factor.is_finite() || gain_factor <= 0.0 || !offset.is_finite() {
        return bg[..n].to_vec();
    }
    let x_min = x[0];
    let x_max = x[n - 1];
    let inv_gain = 1.0 / gain_factor;
    let mut out = vec![0.0_f64; n];

    for i in 0..n {
        let x_src = (x[i] - offset) * inv_gain;
        if x_src < x_min || x_src > x_max {
            continue;
        }
        let pos = x.partition_point(|&v| v < x_src);
        let val = if pos == 0 {
            bg[0]
        } else if pos >= n {
            bg[n - 1]
        } else {
            let x0 = x[pos - 1];
            let x1 = x[pos];
            let dx = x1 - x0;
            if dx.abs() <= 1e-12 {
                bg[pos]
            } else {
                let t = (x_src - x0) / dx;
                t.mul_add(bg[pos] - bg[pos - 1], bg[pos - 1])
            }
        };
        let scaled = val * inv_gain;
        out[i] = if clamp_non_negative {
            scaled.max(0.0)
        } else {
            scaled
        };
    }
    out
}

/// Resamples a spectrum `bg` defined on axis `x` under the affine warp
/// $x_{\text{src}} = (x - \text{offset}) / \text{gain\_factor}$ using linear interpolation
/// scaled by `1 / gain_factor` to preserve integrated counts per unit energy.
#[must_use]
pub fn resample_affine_spectrum(x: &[f64], bg: &[f64], gain_factor: f64, offset: f64) -> Vec<f64> {
    resample_affine_inner(x, bg, gain_factor, offset, true)
}

/// Estimates a bounded affine gain/offset drift (`gain_factor` within `[0.95, 1.05]`,
/// `offset` within `±3%` of span) between `bg` and `fg` by maximizing normalized
/// cross-correlation of Mariscotti high-pass filtered spectra, then returns the aligned
/// background spectrum.
///
/// Designed to cancel scintillator temperature-induced gain drift (e.g. $^{40}\text{K}$
/// 1461 keV dipole artifacts) before background overlay or subtraction.
#[must_use]
pub fn align_background_gain(x: &[f64], fg: &[f64], bg: &[f64]) -> GainDriftAlignment {
    let n = x.len().min(fg.len()).min(bg.len());
    if n < 16 {
        return GainDriftAlignment {
            gain_factor: 1.0,
            offset: 0.0,
            correlation: 0.0,
            aligned_bg: bg[..n].to_vec(),
        };
    }

    let filter_w = (n / 128).clamp(2, 6);
    let fg_hp = mariscotti_significance(&fg[..n], filter_w, 2);
    let bg_hp = mariscotti_significance(&bg[..n], filter_w, 2);

    let fg_norm = fg_hp.iter().map(|v| v * v).sum::<f64>().sqrt();
    if fg_norm <= 1e-12 {
        return GainDriftAlignment {
            gain_factor: 1.0,
            offset: 0.0,
            correlation: 0.0,
            aligned_bg: bg[..n].to_vec(),
        };
    }

    let span = (x[n - 1] - x[0]).abs().max(1.0);
    let max_offset = (0.025 * span).min(30.0);

    let eval_corr = |gain: f64, off: f64| -> f64 {
        let warped = resample_affine_inner(&x[..n], &bg_hp, gain, off, false);
        let mut dot = 0.0;
        let mut b_norm_sq = 0.0;
        for i in 0..n {
            dot = fg_hp[i].mul_add(warped[i], dot);
            b_norm_sq = warped[i].mul_add(warped[i], b_norm_sq);
        }
        let denom = fg_norm * b_norm_sq.sqrt();
        if denom > 1e-12 { dot / denom } else { 0.0 }
    };

    // Coarse grid search over gain in [0.95, 1.05] and offset in [-max_offset, +max_offset].
    let mut best_gain = 1.0;
    let mut best_off = 0.0;
    let mut best_corr = eval_corr(1.0, 0.0);

    for gi in -10..=10 {
        let g = (gi as f64).mul_add(0.005, 1.0);
        for oi in -6..=6 {
            let o = (oi as f64 / 6.0) * max_offset;
            let c = eval_corr(g, o);
            if c > best_corr {
                best_corr = c;
                best_gain = g;
                best_off = o;
            }
        }
    }

    // Fine coordinate refinement around the coarse optimum.
    let mut dg = 0.0025;
    let mut doff = max_offset / 12.0;
    for _ in 0..5 {
        let mut improved = false;
        for &(sg, so) in &[
            (dg, 0.0),
            (-dg, 0.0),
            (0.0, doff),
            (0.0, -doff),
            (dg, doff),
            (-dg, -doff),
            (dg, -doff),
            (-dg, doff),
        ] {
            let g = (best_gain + sg).clamp(0.95, 1.05);
            let o = (best_off + so).clamp(-max_offset, max_offset);
            let c = eval_corr(g, o);
            if c > best_corr + 1e-6 {
                best_corr = c;
                best_gain = g;
                best_off = o;
                improved = true;
            }
        }
        if !improved {
            dg *= 0.5;
            doff *= 0.5;
        }
    }

    let aligned_bg = resample_affine_spectrum(&x[..n], &bg[..n], best_gain, best_off);
    GainDriftAlignment {
        gain_factor: best_gain,
        offset: best_off,
        correlation: best_corr,
        aligned_bg,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn li_ma_matches_published_reference_and_sign() {
        // Li & Ma (1983) classic benchmark: N_on = 100, N_off = 50, alpha = 1.0 -> S ≈ 4.119
        let sig = li_ma_significance(&[100.0, 50.0, 20.0], &[50.0, 50.0, 50.0], 1.0);
        assert!((sig[0] - 4.119).abs() < 0.01, "got {}", sig[0]);
        assert!(sig[1].abs() < 1e-12);
        assert!(sig[2] < -3.0);
    }

    #[test]
    fn currie_lc_and_uncertainty_band_behave_monotonically() {
        let bg = vec![100.0, 400.0, 0.0];
        let lc = currie_critical_limit(&bg, 1.0, 1.0);
        // 100 + 1.64485 * sqrt(200) ≈ 123.26
        assert!((lc[0] - 123.26).abs() < 0.1, "got {}", lc[0]);
        assert!(lc[1] > 400.0);

        let (lo, hi) = background_uncertainty_band(&bg, 1.0, 2.0);
        assert!((lo[0] - 80.0).abs() < 1e-9);
        assert!((hi[0] - 120.0).abs() < 1e-9);
        assert_eq!(lo[2], 0.0);
    }

    #[test]
    fn mariscotti_cancels_linear_continuum_and_highlights_peak() {
        let n = 128;
        let mut spec = Vec::with_capacity(n);
        for i in 0..n {
            let x = i as f64;
            let cont = 0.8f64.mul_add(-x, 200.0);
            let peak = 300.0 * (-0.5 * ((x - 64.0) / 3.0).powi(2)).exp();
            spec.push(cont + peak);
        }
        let z = mariscotti_significance(&spec, 2, 2);
        // Pure linear region far from peak should be ~0
        assert!(z[20].abs() < 1e-6, "linear region should cancel, got {}", z[20]);
        // Peak center should have strong positive significance
        assert!(z[64] > 8.0, "expected strong peak Z, got {}", z[64]);
    }

    #[test]
    fn anchor_scale_and_gain_drift_alignment_recover_injected_drift() {
        let n = 512;
        let x: Vec<f64> = (0..n).map(|i| i as f64 * 4.0).collect(); // 0..2044 keV
        let make_spec = |gain: f64, off: f64| -> Vec<f64> {
            x.iter()
                .map(|&e| {
                    let e_eff = (e - off) / gain;
                    let cont = 50.0 * (-e_eff / 1000.0).exp();
                    let p1 = 400.0 * (-0.5 * ((e_eff - 511.0) / 14.0).powi(2)).exp();
                    let p2 = 600.0 * (-0.5 * ((e_eff - 1461.0) / 22.0).powi(2)).exp();
                    cont + p1 + p2
                })
                .collect()
        };
        let bg = make_spec(1.0, 0.0);
        // Foreground drifted by +2.5% gain and +6 keV offset
        let fg = make_spec(1.025, 6.0);

        let aligned = align_background_gain(&x, &fg, &bg);
        assert!(
            (aligned.gain_factor - 1.025).abs() < 0.005,
            "expected gain ~1.025, got {}",
            aligned.gain_factor
        );
        assert!(
            (aligned.offset - 6.0).abs() < 4.0,
            "expected offset ~6.0, got {}",
            aligned.offset
        );
        assert!(aligned.correlation > 0.95, "corr = {}", aligned.correlation);

        let scale = compute_anchor_scale(&x, &fg, &aligned.aligned_bg, 1380.0, 1540.0).unwrap();
        assert!((scale - 1.0).abs() < 0.1, "scale = {scale}");
    }

    #[test]
    fn standard_and_robust_z_scores_normalize_and_highlight_peaks() {
        let mut spec = vec![10.0, 11.0, 9.0, 10.0, 12.0, 8.0, 10.0, 11.0, 9.0, 10.0];
        spec[5] = 200.0; // strong photopeak

        let zs = standard_z_score(&spec);
        let mean: f64 = zs.iter().sum::<f64>() / (zs.len() as f64);
        assert!(mean.abs() < 1e-10);
        assert!(zs[5] > 2.5);

        let zr = robust_z_score(&spec);
        assert!(zr[5] > 50.0, "robust Z-score should strongly highlight peak: {}", zr[5]);
        assert!(zr[0].abs() < 1.0);

        // Constant spectrum yields all zeros cleanly
        assert_eq!(standard_z_score(&[5.0; 6]), vec![0.0; 6]);
        assert_eq!(robust_z_score(&[5.0; 6]), vec![0.0; 6]);
    }
}
