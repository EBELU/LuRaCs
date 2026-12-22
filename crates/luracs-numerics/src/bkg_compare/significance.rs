//! Per-channel significance metrics, Z-scores, and foreground-to-background ratios.

fn li_ma_log_term(counts: f64, ratio: f64) -> f64 {
    if counts > 0.0_f64 && ratio > 0.0_f64 {
        counts * ratio.ln()
    } else {
        0.0_f64
    }
}

fn li_ma_channel_significance(n_on: f64, n_off: f64, alpha: f64) -> f64 {
    if !n_on.is_finite() || !n_off.is_finite() || n_on < 0.0_f64 || n_off < 0.0_f64 {
        return 0.0_f64;
    }
    let total = n_on + n_off;
    if total <= 0.0_f64 {
        return 0.0_f64;
    }
    let excess = alpha.mul_add(-n_off, n_on);
    if excess.abs() <= 1e-15_f64 {
        return 0.0_f64;
    }
    let term_on = li_ma_log_term(n_on, ((1.0_f64 + alpha) / alpha) * (n_on / total));
    let term_off = li_ma_log_term(n_off, (1.0_f64 + alpha) * (n_off / total));
    let llr = 2.0_f64 * (term_on + term_off);
    let mag = if llr > 0.0_f64 { llr.sqrt() } else { 0.0_f64 };
    if excess >= 0.0_f64 { mag } else { -mag }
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
    fg_counts
        .iter()
        .zip(bg_counts.iter())
        .map(|(&n_on, &n_off)| li_ma_channel_significance(n_on, n_off, alpha))
        .collect()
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
