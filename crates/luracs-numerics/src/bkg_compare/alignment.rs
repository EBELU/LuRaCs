//! Anchor-window background scaling, affine energy resampling, and gain-drift alignment.

use rslmfit::models::{Constant, Linear};
use rslmfit::{Extrapolation, FixedCurve, Model, TrustRegionLm};

use super::envelopes::mariscotti_significance;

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

fn interpolate_at(x_prefix: &[f64], bg_prefix: &[f64], x_src: f64) -> f64 {
    let n = x_prefix.len();
    let pos = x_prefix.partition_point(|&val| val < x_src);
    if pos == 0 {
        return bg_prefix.first().copied().unwrap_or(0.0_f64);
    }
    if pos >= n {
        return bg_prefix.last().copied().unwrap_or(0.0_f64);
    }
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
}

fn resample_affine_into(
    x: &[f64],
    bg: &[f64],
    gain_factor: f64,
    offset: f64,
    clamp_non_negative: bool,
    out: &mut [f64],
) {
    let n = x.len().min(bg.len()).min(out.len());
    let bg_prefix = bg.get(..n).unwrap_or(bg);
    let Some(out_prefix) = out.get_mut(..n) else {
        return;
    };
    if n < 2 || !gain_factor.is_finite() || gain_factor <= 0.0_f64 || !offset.is_finite() {
        out_prefix.copy_from_slice(bg_prefix);
        return;
    }
    let x_prefix = x.get(..n).unwrap_or(x);
    let x_min = x_prefix.first().copied().unwrap_or(0.0_f64);
    let x_max = x_prefix.last().copied().unwrap_or(0.0_f64);
    let inv_gain = 1.0_f64 / gain_factor;

    for (&x_val, out_slot) in x_prefix.iter().zip(out_prefix.iter_mut()) {
        let x_src = (x_val - offset) * inv_gain;
        if x_src < x_min || x_src > x_max {
            *out_slot = 0.0_f64;
            continue;
        }
        let val = interpolate_at(x_prefix, bg_prefix, x_src);
        let scaled = val * inv_gain;
        *out_slot = if clamp_non_negative {
            scaled.max(0.0_f64)
        } else {
            scaled
        };
    }
}

/// Resamples a spectrum `bg` defined on axis `x` under an affine energy warp.
///
/// Uses $x_{\text{src}} = (x - \text{offset}) / \text{gain\_factor}$ with linear
/// interpolation scaled by `1 / gain_factor` to preserve integrated counts per unit energy.
#[must_use]
pub fn resample_affine_spectrum(x: &[f64], bg: &[f64], gain_factor: f64, offset: f64) -> Vec<f64> {
    let n = x.len().min(bg.len());
    let mut out = vec![0.0_f64; n];
    resample_affine_into(x, bg, gain_factor, offset, true, &mut out);
    out
}

fn warped_correlation(
    x_prefix: &[f64],
    fg_hp: &[f64],
    bg_hp: &[f64],
    fg_norm: f64,
    gain: f64,
    off: f64,
    warp_buf: &mut [f64],
) -> f64 {
    resample_affine_into(x_prefix, bg_hp, gain, off, false, warp_buf);
    let mut dot = 0.0_f64;
    let mut b_norm_sq = 0.0_f64;
    for (&fg_val, &warp_val) in fg_hp.iter().zip(warp_buf.iter()) {
        dot = fg_val.mul_add(warp_val, dot);
        b_norm_sq = warp_val.mul_add(warp_val, b_norm_sq);
    }
    let denom = fg_norm * b_norm_sq.sqrt();
    if denom > 1e-12_f64 {
        dot / denom
    } else {
        0.0_f64
    }
}

fn coarse_gain_search(
    x_prefix: &[f64],
    fg_hp: &[f64],
    bg_hp: &[f64],
    fg_norm: f64,
    max_offset: f64,
    warp_buf: &mut [f64],
) -> (f64, f64, f64) {
    let mut best_gain = 1.0_f64;
    let mut best_off = 0.0_f64;
    let mut best_corr =
        warped_correlation(x_prefix, fg_hp, bg_hp, fg_norm, 1.0_f64, 0.0_f64, warp_buf);

    for gi in -10_i32..=10_i32 {
        let gain = f64::from(gi).mul_add(0.005_f64, 1.0_f64);
        for oi in -6_i32..=6_i32 {
            let off = (f64::from(oi) / 6.0_f64) * max_offset;
            let corr = warped_correlation(x_prefix, fg_hp, bg_hp, fg_norm, gain, off, warp_buf);
            if corr > best_corr {
                best_corr = corr;
                best_gain = gain;
                best_off = off;
            }
        }
    }
    (best_gain, best_off, best_corr)
}

/// Continuously refines `(gain_factor, offset)` to sub-channel precision using `rslmfit`'s
/// monotone PCHIP [`FixedCurve`] composed with [`Model::warp_x`] and [`TrustRegionLm`].
fn refine_gain_with_rslmfit(
    x_prefix: &[f64],
    fg_hp: &[f64],
    bg_hp: &[f64],
    fg_norm: f64,
    max_offset: f64,
    initial: (f64, f64, f64),
    warp_buf: &mut [f64],
) -> (f64, f64, f64) {
    let (init_gain, init_off, init_corr) = initial;
    let Ok(curve) = FixedCurve::from_xy("bg_", x_prefix, bg_hp, Extrapolation::Zero) else {
        return initial;
    };
    let scale = Constant::new("s_");
    let warp = Linear::new("w_");
    let Ok(warped) = Model::leaf(curve).warp_x(Model::leaf(warp.clone())) else {
        return initial;
    };
    let model = std::ops::Mul::mul(Model::leaf(scale.clone()), warped);
    let Ok(mut params) = model.make_params() else {
        return initial;
    };

    let inv_gain_init = 1.0_f64 / init_gain;
    let inv_gain_lo = 1.0_f64 / 1.05_f64;
    let inv_gain_hi = 1.0_f64 / 0.95_f64;
    let intercept_bound = max_offset * inv_gain_hi;
    let init_intercept = (-init_off * inv_gain_init).clamp(-intercept_bound, intercept_bound);

    let bg_norm = bg_hp.iter().map(|val| val * val).sum::<f64>().sqrt();
    let init_scale = if bg_norm > 1e-12_f64 {
        (fg_norm / bg_norm).max(1e-6_f64)
    } else {
        1.0_f64
    };

    if params
        .set(scale.c0(), init_scale)
        .and_then(|param| param.min(0.0_f64))
        .is_err()
        || params
            .set(warp.slope(), inv_gain_init.clamp(inv_gain_lo, inv_gain_hi))
            .and_then(|param| param.bounds(inv_gain_lo, inv_gain_hi))
            .is_err()
        || params
            .set(warp.intercept(), init_intercept)
            .and_then(|param| param.bounds(-intercept_bound, intercept_bound))
            .is_err()
    {
        return initial;
    }

    let solver = TrustRegionLm::default()
        .with_max_iter(25)
        .with_tolerances(1e-7_f64, 1e-7_f64, 1e-7_f64);
    let Ok(report) = model.fit(&params, x_prefix, fg_hp).solver(solver).run() else {
        return initial;
    };
    let Ok(slope) = report.value(warp.slope()) else {
        return initial;
    };
    let Ok(intercept) = report.value(warp.intercept()) else {
        return initial;
    };
    if !slope.is_finite() || slope <= 0.0_f64 || !intercept.is_finite() {
        return initial;
    }

    let refined_gain = (1.0_f64 / slope).clamp(0.95_f64, 1.05_f64);
    let refined_off = (-intercept * refined_gain).clamp(-max_offset, max_offset);
    let refined_corr = warped_correlation(
        x_prefix,
        fg_hp,
        bg_hp,
        fg_norm,
        refined_gain,
        refined_off,
        warp_buf,
    );
    if refined_corr > init_corr {
        (refined_gain, refined_off, refined_corr)
    } else {
        initial
    }
}

/// Estimates a bounded affine gain/offset drift between `bg` and `fg` and returns the
/// aligned background spectrum.
///
/// Searches `gain_factor` within `[0.95, 1.05]` and `offset` within `±3%` of span by
/// maximizing normalized cross-correlation of Mariscotti high-pass filtered spectra, then
/// refines `(gain_factor, offset)` continuously via `rslmfit`'s PCHIP [`FixedCurve`] and
/// [`Model::warp_x`].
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

    let mut warp_buf = vec![0.0_f64; n];
    let coarse = coarse_gain_search(x_prefix, &fg_hp, &bg_hp, fg_norm, max_offset, &mut warp_buf);
    let (best_gain, best_off, best_corr) = refine_gain_with_rslmfit(
        x_prefix,
        &fg_hp,
        &bg_hp,
        fg_norm,
        max_offset,
        coarse,
        &mut warp_buf,
    );

    let aligned_bg = resample_affine_spectrum(x_prefix, bg_prefix, best_gain, best_off);
    GainDriftAlignment {
        aligned_bg,
        correlation: best_corr,
        gain_factor: best_gain,
        offset: best_off,
    }
}
