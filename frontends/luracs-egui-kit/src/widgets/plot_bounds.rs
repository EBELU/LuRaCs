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
        x_min: 0.0,
        x_max: 0.0,
        y_min: Y_LIMIT_PADDING_FRACTION,
        y_max: Y_LIMIT_PADDING_FRACTION,
    });
}

/// Configures `rsplot::DataMargins` on a 1D bar chart / histogram so automatic refits and
/// Reset Zoom apply +15% Y-axis padding on top only (`y_min = 0.0`, `y_max = 0.15`).
pub fn apply_histogram_y_margins(plot: &mut Plot1D) {
    plot.plot_mut().set_data_margins(DataMargins {
        x_min: 0.0,
        x_max: 0.0,
        y_min: 0.0,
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
        let lo_pos = y_min.max(1e-6);
        let hi_pos = y_max.max(lo_pos);
        let log_lo = lo_pos.log10();
        let log_hi = hi_pos.log10();
        let log_span = (log_hi - log_lo).max(1.0);
        let log_pad = log_span * Y_LIMIT_PADDING_FRACTION;
        let hi = 10f64.powf(log_hi + log_pad);
        Some((lo_pos, hi))
    } else {
        let lo = y_min.min(0.0);
        let span = y_max - lo;
        let hi = if span > 1e-12 {
            span.mul_add(Y_LIMIT_PADDING_FRACTION, y_max)
        } else {
            1.0
        };
        Some((lo, hi))
    }
}

/// Computes histogram `(y_lo, y_hi)` bounds (+15% top only) from an iterator of Y values.
///
/// Filters to finite values (and strictly positive values when `log_scale == true`),
/// returning `None` if no valid samples remain.
#[must_use]
pub fn padded_histogram_y_bounds_from_iter(
    iter: impl IntoIterator<Item = f64>,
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
        let lo_pos = y_min.max(1e-6);
        let hi_pos = y_max.max(lo_pos);
        let log_lo = lo_pos.log10();
        let log_hi = hi_pos.log10();
        let log_span = (log_hi - log_lo).max(1.0);
        let log_pad = log_span * Y_LIMIT_PADDING_FRACTION;
        let lo = 10f64.powf(log_lo - log_pad).max(1e-12);
        let hi = 10f64.powf(log_hi + log_pad);
        Some((lo, hi))
    } else {
        let span = y_max - y_min;
        let pad = if span > 1e-12 {
            span * Y_LIMIT_PADDING_FRACTION
        } else {
            y_max.abs().max(1.0) * Y_LIMIT_PADDING_FRACTION
        };
        Some((y_min - pad, y_max + pad))
    }
}

/// Computes padded `(y_lo, y_hi)` bounds from an iterator of Y values.
///
/// Filters to finite values (and strictly positive values when `log_scale == true`),
/// returning `None` if no valid samples remain.
#[must_use]
pub fn padded_y_bounds_from_iter(
    iter: impl IntoIterator<Item = f64>,
    log_scale: bool,
) -> Option<(f64, f64)> {
    let (y_min, y_max) = finite_y_extrema(iter, log_scale)?;
    padded_y_bounds(y_min, y_max, log_scale)
}

fn finite_y_extrema(iter: impl IntoIterator<Item = f64>, log_scale: bool) -> Option<(f64, f64)> {
    let mut y_min = f64::INFINITY;
    let mut y_max = f64::NEG_INFINITY;
    let mut any = false;

    for v in iter {
        if v.is_finite() && (!log_scale || v > 0.0) {
            any = true;
            if v < y_min {
                y_min = v;
            }
            if v > y_max {
                y_max = v;
            }
        }
    }

    any.then_some((y_min, y_max))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iter_helper_filters_and_delegates() {
        let (lo, hi) =
            padded_y_bounds_from_iter([f64::NAN, 10.0, 30.0, f64::INFINITY], false).unwrap();
        // [10, 30] -> span 20, pad 3 -> [7, 33]
        assert!((lo - 7.0).abs() < 1e-12);
        assert!((hi - 33.0).abs() < 1e-12);

        let (llo, lhi) = padded_y_bounds_from_iter([-5.0, 0.0, 10.0, 100.0], true).unwrap();
        // positive range [10, 100] -> log10 [1, 2], pad 0.15 -> [10^0.85, 10^2.15]
        assert!((llo.log10() - 0.85).abs() < 1e-12);
        assert!((lhi.log10() - 2.15).abs() < 1e-12);
    }

    #[test]
    fn linear_flat_uses_magnitude_or_unit_fallback() {
        let (lo, hi) = padded_y_bounds(10.0, 10.0, false).unwrap();
        assert!((lo - 8.5).abs() < 1e-12);
        assert!((hi - 11.5).abs() < 1e-12);

        let (z_lo, z_hi) = padded_y_bounds(0.0, 0.0, false).unwrap();
        assert!((z_lo - (-0.15)).abs() < 1e-12);
        assert!((z_hi - 0.15).abs() < 1e-12);
    }

    #[test]
    fn linear_negative_to_positive_pads_symmetrically() {
        let (lo, hi) = padded_y_bounds(-20.0, 60.0, false).unwrap();
        // span = 80, pad = 12 -> [-32, 72]
        assert!((lo - (-32.0)).abs() < 1e-12);
        assert!((hi - 72.0).abs() < 1e-12);
    }

    #[test]
    fn linear_normal_applies_fifteen_percent_padding() {
        let (lo, hi) = padded_y_bounds(0.0, 100.0, false).unwrap();
        assert!((lo - (-15.0)).abs() < 1e-12);
        assert!((hi - 115.0).abs() < 1e-12);

        // Swapped bounds produce identical result.
        let (lo_s, hi_s) = padded_y_bounds(100.0, 0.0, false).unwrap();
        assert!((lo_s - lo).abs() < 1e-12);
        assert!((hi_s - hi).abs() < 1e-12);
    }

    #[test]
    fn log_normal_expands_in_log10_space() {
        let (lo, hi) = padded_y_bounds(1.0, 1000.0, true).unwrap();
        // log10 range [0, 3], span = 3, pad = 0.45 -> [10^-0.45, 10^3.45]
        assert!(lo > 0.0);
        assert!((lo.log10() - (-0.45)).abs() < 1e-12);
        assert!((hi.log10() - 3.45).abs() < 1e-12);
    }

    #[test]
    fn log_sub_unit_cps_stays_strictly_positive() {
        let (lo, hi) = padded_y_bounds(0.1, 0.2, true).unwrap();
        assert!(lo > 0.0 && lo < 0.1);
        assert!(hi > 0.2);

        // Even non-positive inputs in log mode stay strictly positive.
        let (lo2, hi2) = padded_y_bounds(0.0, 1e-9, true).unwrap();
        assert!(lo2 >= 1e-12 && lo2 < hi2);
    }

    #[test]
    fn non_finite_and_empty_inputs_return_none() {
        assert!(padded_y_bounds(f64::NAN, 10.0, false).is_none());
        assert!(padded_y_bounds(0.0, f64::INFINITY, false).is_none());
        assert!(padded_y_bounds(f64::NEG_INFINITY, 1.0, true).is_none());

        assert!(padded_y_bounds_from_iter(std::iter::empty(), false).is_none());
        assert!(padded_y_bounds_from_iter([f64::NAN, f64::INFINITY], false).is_none());
        assert!(padded_y_bounds_from_iter([0.0, -5.0, f64::NAN], true).is_none());
    }

    #[test]
    fn histogram_linear_pads_positive_direction_only() {
        let (lo, hi) = padded_histogram_y_bounds(0.0, 100.0, false).unwrap();
        assert_eq!(lo, 0.0);
        assert!((hi - 115.0).abs() < 1e-12);

        // Positive baseline still anchors bars at 0.0.
        let (lo2, hi2) = padded_histogram_y_bounds(20.0, 100.0, false).unwrap();
        assert_eq!(lo2, 0.0);
        assert!((hi2 - 115.0).abs() < 1e-12);

        // All-zero histogram falls back to [0.0, 1.0].
        let (zlo, zhi) = padded_histogram_y_bounds(0.0, 0.0, false).unwrap();
        assert_eq!(zlo, 0.0);
        assert!((zhi - 1.0).abs() < 1e-12);

        // Sub-unit CPS keeps tight +15% headroom instead of clamping up to 1.0.
        let (slo, shi) = padded_histogram_y_bounds(0.0, 0.05, false).unwrap();
        assert_eq!(slo, 0.0);
        assert!((shi - 0.0575).abs() < 1e-12);
    }

    #[test]
    fn histogram_log_pads_positive_direction_only() {
        let (lo, hi) = padded_histogram_y_bounds(1.0, 1000.0, true).unwrap();
        assert!((lo - 1.0).abs() < 1e-12);
        assert!((hi.log10() - 3.45).abs() < 1e-12);

        let (slo, shi) = padded_histogram_y_bounds(0.1, 0.2, true).unwrap();
        assert!((slo - 0.1).abs() < 1e-12);
        assert!(shi > 0.2);
    }

    #[test]
    fn histogram_iter_helper_filters_and_delegates() {
        let (lo, hi) =
            padded_histogram_y_bounds_from_iter([f64::NAN, 10.0, 100.0, f64::INFINITY], false)
                .unwrap();
        assert_eq!(lo, 0.0);
        assert!((hi - 115.0).abs() < 1e-12);

        assert!(padded_histogram_y_bounds_from_iter(std::iter::empty(), false).is_none());
    }
}
