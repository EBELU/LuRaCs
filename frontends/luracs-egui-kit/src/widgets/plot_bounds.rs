//! Shared Y-axis padding helpers for `rsplot::Plot1D` graphs.
//!
//! * Line graphs use ±15% padding on both top and bottom (`apply_default_y_margins`,
//!   `padded_y_bounds`, `padded_y_bounds_from_iter`).
//! * Bar charts and histograms use +15% padding in the positive direction only
//!   (`apply_histogram_y_margins`, `padded_histogram_y_bounds`,
//!   `padded_histogram_y_bounds_from_iter`).

use rsplot::{DataMargins, Plot1D};

/// Fractional Y-axis margin applied (`15%`).
pub const Y_LIMIT_PADDING_FRACTION: f64 = 0.15;

/// Configures `rsplot::DataMargins` on a 1D line graph so automatic refits and Reset Zoom
/// apply ±15% Y-axis padding (linear and log10) while leaving X-axis margins at `0.0`.
pub fn apply_default_y_margins(plot: &mut Plot1D) {
    plot.plot_mut().set_data_margins(DataMargins {
        x_min: 0.0_f64,
        x_max: 0.0_f64,
        y_min: Y_LIMIT_PADDING_FRACTION,
        y_max: Y_LIMIT_PADDING_FRACTION,
    });
}

/// Configures `rsplot::DataMargins` on a 1D bar chart / histogram so automatic refits and
/// Reset Zoom apply +15% Y-axis padding on top only (`y_min = 0.0`, `y_max = 0.15`).
pub fn apply_histogram_y_margins(plot: &mut Plot1D) {
    plot.plot_mut().set_data_margins(DataMargins {
        x_min: 0.0_f64,
        x_max: 0.0_f64,
        y_min: 0.0_f64,
        y_max: Y_LIMIT_PADDING_FRACTION,
    });
}

/// Computes padded `(y_lo, y_hi)` bounds for a bar chart / histogram with +15% headroom
/// in the positive direction only (no bottom padding).
///
/// - Linear mode: anchors `y_lo` at `0.0` (or `y_min` if negative) and expands `y_hi` by
///   `+15%` of the span (falling back to `1.0` when `y_max <= 0.0`).
/// - Log10 mode: anchors `y_lo` at `y_min.max(1e-6)` and expands `y_hi` by `+15%` of
///   the log10 span in the positive direction only.
///
/// # Examples
///
/// ```
/// use luracs_egui_kit::widgets::padded_histogram_y_bounds;
///
/// let (lo, hi) = padded_histogram_y_bounds(0.0, 100.0, false).unwrap();
/// assert_eq!(lo, 0.0);
/// assert!((hi - 115.0).abs() < 1e-12);
/// ```
#[must_use]
pub fn padded_histogram_y_bounds(y_min: f64, y_max: f64, log_scale: bool) -> Option<(f64, f64)> {
    if !y_min.is_finite() || !y_max.is_finite() {
        return None;
    }
    let (y_min, y_max) = if y_min <= y_max {
        (y_min, y_max)
    } else {
        (y_max, y_min)
    };

    // INVARIANT: Histograms never pad below the baseline (0 in linear mode,
    // `y_min.max(1e-6)` in log10 mode) so bars remain grounded at the bottom axis.
    if log_scale {
        let lo_pos = y_min.max(1e-6_f64);
        let hi_pos = y_max.max(lo_pos);
        let log_lo = lo_pos.log10();
        let log_hi = hi_pos.log10();
        let log_span = (log_hi - log_lo).max(1.0_f64);
        let log_pad = log_span * Y_LIMIT_PADDING_FRACTION;
        let hi = 10_f64.powf(log_hi + log_pad);
        Some((lo_pos, hi))
    } else {
        let lo = y_min.min(0.0_f64);
        let span = y_max - lo;
        let hi = if span > 1e-12_f64 {
            span.mul_add(Y_LIMIT_PADDING_FRACTION, y_max)
        } else {
            1.0_f64
        };
        Some((lo, hi))
    }
}

/// Computes histogram `(y_lo, y_hi)` bounds (+15% top only) from an iterator of Y values.
///
/// Filters to finite values (and strictly positive values when `log_scale == true`),
/// returning `None` if no valid samples remain.
#[must_use]
pub fn padded_histogram_y_bounds_from_iter<I: IntoIterator<Item = f64>>(
    iter: I,
    log_scale: bool,
) -> Option<(f64, f64)> {
    let (y_min, y_max) = finite_y_extrema(iter, log_scale)?;
    padded_histogram_y_bounds(y_min, y_max, log_scale)
}

/// Computes padded `(y_lo, y_hi)` bounds with ±15% margin around `[y_min, y_max]`.
///
/// - Linear mode: expands both ends by `0.15 * span` (or `0.15 * y_max.abs().max(1.0)` if flat).
/// - Log10 mode: expands both ends by `0.15 * log_span` in log10 space (guaranteed strictly positive `> 0.0`).
///
/// # Examples
///
/// ```
/// use luracs_egui_kit::widgets::padded_y_bounds;
///
/// let (lo, hi) = padded_y_bounds(0.0, 100.0, false).unwrap();
/// assert!((lo - (-15.0)).abs() < 1e-12);
/// assert!((hi - 115.0).abs() < 1e-12);
/// ```
#[must_use]
pub fn padded_y_bounds(y_min: f64, y_max: f64, log_scale: bool) -> Option<(f64, f64)> {
    if !y_min.is_finite() || !y_max.is_finite() {
        return None;
    }
    let (y_min, y_max) = if y_min <= y_max {
        (y_min, y_max)
    } else {
        (y_max, y_min)
    };

    // INVARIANT: In log10 mode, clamp the lower bound to >= 1e-12 so `rsplot`
    // never evaluates `log10(<= 0.0)`.
    if log_scale {
        let lo_pos = y_min.max(1e-6_f64);
        let hi_pos = y_max.max(lo_pos);
        let log_lo = lo_pos.log10();
        let log_hi = hi_pos.log10();
        let log_span = (log_hi - log_lo).max(1.0_f64);
        let log_pad = log_span * Y_LIMIT_PADDING_FRACTION;
        let lo = 10_f64.powf(log_lo - log_pad).max(1e-12_f64);
        let hi = 10_f64.powf(log_hi + log_pad);
        Some((lo, hi))
    } else {
        let span = y_max - y_min;
        let pad = if span > 1e-12_f64 {
            span * Y_LIMIT_PADDING_FRACTION
        } else {
            y_max.abs().max(1.0_f64) * Y_LIMIT_PADDING_FRACTION
        };
        Some((y_min - pad, y_max + pad))
    }
}

/// Computes padded `(y_lo, y_hi)` bounds from an iterator of Y values.
///
/// Filters to finite values (and strictly positive values when `log_scale == true`),
/// returning `None` if no valid samples remain.
#[must_use]
pub fn padded_y_bounds_from_iter<I: IntoIterator<Item = f64>>(
    iter: I,
    log_scale: bool,
) -> Option<(f64, f64)> {
    let (y_min, y_max) = finite_y_extrema(iter, log_scale)?;
    padded_y_bounds(y_min, y_max, log_scale)
}

pub(super) fn f32_to_usize_saturating(val: f32) -> usize {
    if val.is_nan() || val <= 0.0_f32 {
        return 0_usize;
    }
    f64_to_usize_saturating(f64::from(val))
}

pub(super) fn f64_to_f32(val: f64) -> f32 {
    if val == 0.0_f64 {
        return if val.is_sign_negative() {
            -0.0_f32
        } else {
            0.0_f32
        };
    }
    if val.is_nan() {
        return f32::NAN;
    }
    if val.is_infinite() {
        return if val.is_sign_negative() {
            f32::NEG_INFINITY
        } else {
            f32::INFINITY
        };
    }
    let bits = val.to_bits();
    let sign = u32::try_from((bits >> 63_u32) & 1_u64).unwrap_or(0_u32) << 31_u32;
    let exp64 = i32::try_from((bits >> 52_u32) & 0x7FF_u64).unwrap_or(0_i32);
    if exp64 == 0_i32 {
        return f32::from_bits(sign);
    }
    let sig = (bits & 0x000F_FFFF_FFFF_FFFF_u64) | (1_u64 << 52_u32);
    let exp32 = exp64.saturating_sub(1023_i32).saturating_add(127_i32);
    if exp32 >= 255_i32 {
        return f32::from_bits(sign | 0x7F80_0000_u32);
    }
    if exp32 <= 0_i32 {
        return round_subnormal_f32(sign, sig, exp32);
    }
    let truncated = sig >> 29_u32;
    let round_bit = (sig >> 28_u32) & 1_u64;
    let sticky = (sig & 0x0FFF_FFFF_u64) != 0_u64;
    let inc = u64::from(round_bit == 1_u64 && (sticky || (truncated & 1_u64) != 0_u64));
    let rounded = truncated.saturating_add(inc);
    let (final_exp, mant) = if rounded >= (1_u64 << 24_u32) {
        (exp32.saturating_add(1_i32), 0_u32)
    } else {
        (
            exp32,
            u32::try_from(rounded & 0x007F_FFFF_u64).unwrap_or(0_u32),
        )
    };
    if final_exp >= 255_i32 {
        return f32::from_bits(sign | 0x7F80_0000_u32);
    }
    let exp_bits = u32::try_from(final_exp).unwrap_or(0_u32) << 23_u32;
    f32::from_bits(sign | exp_bits | mant)
}

pub(super) fn f64_to_i64_saturating(val: f64) -> i64 {
    if val.is_nan() {
        return 0_i64;
    }
    let bits = val.to_bits();
    let is_neg = (bits >> 63_u32) != 0_u64;
    let biased_exp = (bits >> 52_u32) & 0x7FF_u64;
    if biased_exp < 1023_u64 {
        return 0_i64;
    }
    let exp = biased_exp.saturating_sub(1023_u64);
    if exp >= 63_u64 {
        return if is_neg { i64::MIN } else { i64::MAX };
    }
    let mantissa = (bits & 0x000F_FFFF_FFFF_FFFF_u64) | (1_u64 << 52_u32);
    let mag = if exp >= 52_u64 {
        mantissa << u32::try_from(exp.saturating_sub(52_u64)).unwrap_or(0_u32)
    } else {
        mantissa >> u32::try_from(52_u64.saturating_sub(exp)).unwrap_or(0_u32)
    };
    let mag_i64 = i64::try_from(mag).unwrap_or(i64::MAX);
    if is_neg {
        mag_i64.saturating_neg()
    } else {
        mag_i64
    }
}

pub(super) fn f64_to_u64_saturating(val: f64) -> u64 {
    if val.is_nan() || val <= 0.0_f64 {
        return 0_u64;
    }
    let bits = val.to_bits();
    let biased_exp = (bits >> 52_u32) & 0x7FF_u64;
    if biased_exp < 1023_u64 {
        return 0_u64;
    }
    let exp = biased_exp.saturating_sub(1023_u64);
    if exp >= 64_u64 {
        return u64::MAX;
    }
    let mantissa = (bits & 0x000F_FFFF_FFFF_FFFF_u64) | (1_u64 << 52_u32);
    if exp >= 52_u64 {
        mantissa << u32::try_from(exp.saturating_sub(52_u64)).unwrap_or(0_u32)
    } else {
        mantissa >> u32::try_from(52_u64.saturating_sub(exp)).unwrap_or(0_u32)
    }
}

pub(super) fn f64_to_usize_saturating(val: f64) -> usize {
    usize::try_from(f64_to_u64_saturating(val)).unwrap_or(usize::MAX)
}

fn finite_y_extrema<I: IntoIterator<Item = f64>>(iter: I, log_scale: bool) -> Option<(f64, f64)> {
    let mut y_min = f64::INFINITY;
    let mut y_max = f64::NEG_INFINITY;
    let mut any = false;

    for val in iter {
        if val.is_finite() && (!log_scale || val > 0.0_f64) {
            any = true;
            if val < y_min {
                y_min = val;
            }
            if val > y_max {
                y_max = val;
            }
        }
    }

    any.then_some((y_min, y_max))
}

fn round_subnormal_f32(sign: u32, sig: u64, exp32: i32) -> f32 {
    let shift = u32::try_from(30_i32.saturating_sub(exp32)).unwrap_or(64_u32);
    if shift >= 54_u32 {
        return f32::from_bits(sign);
    }
    let shifted = sig >> shift;
    let round_bit = (sig >> shift.saturating_sub(1_u32)) & 1_u64;
    let sticky_mask = (1_u64 << shift.saturating_sub(1_u32)).saturating_sub(1_u64);
    let sticky = (sig & sticky_mask) != 0_u64;
    let inc = u64::from(round_bit == 1_u64 && (sticky || (shifted & 1_u64) != 0_u64));
    let rounded = shifted.saturating_add(inc);
    let mant = u32::try_from(rounded).unwrap_or(0_u32);
    f32::from_bits(sign | mant)
}

pub(super) fn u64_to_f64(val: u64) -> f64 {
    let hi = u32::try_from(val >> 32_u32).unwrap_or(0_u32);
    let lo = u32::try_from(val & 0xFFFF_FFFF_u64).unwrap_or(0_u32);
    f64::from(hi).mul_add(4_294_967_296.0_f64, f64::from(lo))
}

pub(super) fn usize_to_f32(val: usize) -> f32 {
    f64_to_f32(usize_to_f64(val))
}

pub(super) fn usize_to_f64(val: usize) -> f64 {
    u64_to_f64(u64::try_from(val).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_default_y_margins_item_exists() {
        let helper: fn(&mut Plot1D) = apply_default_y_margins;
        assert!(size_of_val(&helper) > 0_usize);
    }

    #[test]
    fn histogram_iter_helper_filters_and_delegates() {
        let (lo, hi) = padded_histogram_y_bounds_from_iter(
            [f64::NAN, 10.0_f64, 100.0_f64, f64::INFINITY],
            false,
        )
        .unwrap();
        assert!((lo - 0.0_f64).abs() < f64::EPSILON);
        assert!((hi - 115.0_f64).abs() < 1e-12_f64);

        assert!(padded_histogram_y_bounds_from_iter(std::iter::empty(), false).is_none());
    }

    #[test]
    fn histogram_linear_pads_positive_direction_only() {
        let (lo, hi) = padded_histogram_y_bounds(0.0_f64, 100.0_f64, false).unwrap();
        assert!((lo - 0.0_f64).abs() < f64::EPSILON);
        assert!((hi - 115.0_f64).abs() < 1e-12_f64);

        // Positive baseline still anchors bars at 0.0.
        let (lo2, hi2) = padded_histogram_y_bounds(20.0_f64, 100.0_f64, false).unwrap();
        assert!((lo2 - 0.0_f64).abs() < f64::EPSILON);
        assert!((hi2 - 115.0_f64).abs() < 1e-12_f64);

        // All-zero histogram falls back to [0.0, 1.0].
        let (zlo, zhi) = padded_histogram_y_bounds(0.0_f64, 0.0_f64, false).unwrap();
        assert!((zlo - 0.0_f64).abs() < f64::EPSILON);
        assert!((zhi - 1.0_f64).abs() < 1e-12_f64);

        // Sub-unit CPS keeps tight +15% headroom instead of clamping up to 1.0.
        let (slo, shi) = padded_histogram_y_bounds(0.0_f64, 0.05_f64, false).unwrap();
        assert!((slo - 0.0_f64).abs() < f64::EPSILON);
        assert!((shi - 0.0575_f64).abs() < 1e-12_f64);
    }

    #[test]
    fn histogram_log_pads_positive_direction_only() {
        let (lo, hi) = padded_histogram_y_bounds(1.0_f64, 1000.0_f64, true).unwrap();
        assert!((lo - 1.0_f64).abs() < 1e-12_f64);
        assert!((hi.log10() - 3.45_f64).abs() < 1e-12_f64);

        let (slo, shi) = padded_histogram_y_bounds(0.1_f64, 0.2_f64, true).unwrap();
        assert!((slo - 0.1_f64).abs() < 1e-12_f64);
        assert!(shi > 0.2_f64);
    }

    #[test]
    fn iter_helper_filters_and_delegates() {
        let (lo, hi) =
            padded_y_bounds_from_iter([f64::NAN, 10.0_f64, 30.0_f64, f64::INFINITY], false)
                .unwrap();
        // [10, 30] -> span 20, pad 3 -> [7, 33]
        assert!((lo - 7.0_f64).abs() < 1e-12_f64);
        assert!((hi - 33.0_f64).abs() < 1e-12_f64);

        let (llo, lhi) =
            padded_y_bounds_from_iter([-5.0_f64, 0.0_f64, 10.0_f64, 100.0_f64], true).unwrap();
        // positive range [10, 100] -> log10 [1, 2], pad 0.15 -> [10^0.85, 10^2.15]
        assert!((llo.log10() - 0.85_f64).abs() < 1e-12_f64);
        assert!((lhi.log10() - 2.15_f64).abs() < 1e-12_f64);
    }

    #[test]
    fn linear_flat_uses_magnitude_or_unit_fallback() {
        let (lo, hi) = padded_y_bounds(10.0_f64, 10.0_f64, false).unwrap();
        assert!((lo - 8.5_f64).abs() < 1e-12_f64);
        assert!((hi - 11.5_f64).abs() < 1e-12_f64);

        let (z_lo, z_hi) = padded_y_bounds(0.0_f64, 0.0_f64, false).unwrap();
        assert!((z_lo - (-0.15_f64)).abs() < 1e-12_f64);
        assert!((z_hi - 0.15_f64).abs() < 1e-12_f64);
    }

    #[test]
    fn linear_negative_to_positive_pads_symmetrically() {
        let (lo, hi) = padded_y_bounds(-20.0_f64, 60.0_f64, false).unwrap();
        // span = 80, pad = 12 -> [-32, 72]
        assert!((lo - (-32.0_f64)).abs() < 1e-12_f64);
        assert!((hi - 72.0_f64).abs() < 1e-12_f64);
    }

    #[test]
    fn linear_normal_applies_fifteen_percent_padding() {
        let (lo, hi) = padded_y_bounds(0.0_f64, 100.0_f64, false).unwrap();
        assert!((lo - (-15.0_f64)).abs() < 1e-12_f64);
        assert!((hi - 115.0_f64).abs() < 1e-12_f64);

        // Swapped bounds produce identical result.
        let (lo_s, hi_s) = padded_y_bounds(100.0_f64, 0.0_f64, false).unwrap();
        assert!((lo_s - lo).abs() < 1e-12_f64);
        assert!((hi_s - hi).abs() < 1e-12_f64);
    }

    #[test]
    fn log_normal_expands_in_log10_space() {
        let (lo, hi) = padded_y_bounds(1.0_f64, 1000.0_f64, true).unwrap();
        // log10 range [0, 3], span = 3, pad = 0.45 -> [10^-0.45, 10^3.45]
        assert!(lo > 0.0_f64);
        assert!((lo.log10() - (-0.45_f64)).abs() < 1e-12_f64);
        assert!((hi.log10() - 3.45_f64).abs() < 1e-12_f64);
    }

    #[test]
    fn log_sub_unit_cps_stays_strictly_positive() {
        let (lo, hi) = padded_y_bounds(0.1_f64, 0.2_f64, true).unwrap();
        assert!(lo > 0.0_f64 && lo < 0.1_f64);
        assert!(hi > 0.2_f64);

        // Even non-positive inputs in log mode stay strictly positive.
        let (lo2, hi2) = padded_y_bounds(0.0_f64, 1e-9_f64, true).unwrap();
        assert!(lo2 >= 1e-12_f64 && lo2 < hi2);
    }

    #[test]
    fn non_finite_and_empty_inputs_return_none() {
        assert!(padded_y_bounds(f64::NAN, 10.0_f64, false).is_none());
        assert!(padded_y_bounds(0.0_f64, f64::INFINITY, false).is_none());
        assert!(padded_y_bounds(f64::NEG_INFINITY, 1.0_f64, true).is_none());

        assert!(padded_y_bounds_from_iter(std::iter::empty(), false).is_none());
        assert!(padded_y_bounds_from_iter([f64::NAN, f64::INFINITY], false).is_none());
        assert!(padded_y_bounds_from_iter([0.0_f64, -5.0_f64, f64::NAN], true).is_none());
    }
}
