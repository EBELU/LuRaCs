//! Shared Y-axis ±15% padding helpers for `rsplot::Plot1D` graphs.

use rsplot::{DataMargins, Plot1D};

/// Fractional Y-axis margin applied above `y_max` and below `y_min` (`15%`).
pub const Y_LIMIT_PADDING_FRACTION: f64 = 0.15;

/// Configure `rsplot::DataMargins` on a 1D plot so automatic refits and Reset Zoom
/// apply ±15% Y-axis padding (linear and log10) while leaving X-axis margins at `0.0`.
pub fn apply_default_y_margins(plot: &mut Plot1D) {
    plot.plot_mut().set_data_margins(DataMargins {
        x_min: 0.0,
        x_max: 0.0,
        y_min: Y_LIMIT_PADDING_FRACTION,
        y_max: Y_LIMIT_PADDING_FRACTION,
    });
}

/// Compute padded `(y_lo, y_hi)` bounds with ±15% margin around `[y_min, y_max]`.
/// - Linear mode: expands both ends by `0.15 * span` (or `0.15 * y_max.abs().max(1.0)` if flat).
/// - Log10 mode: expands both ends by `0.15 * log_span` in log10 space (guaranteed strictly positive `> 0.0`).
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

/// Compute padded `(y_lo, y_hi)` bounds from an iterator of Y values.
///
/// Filters to finite values (and strictly positive values when `log_scale == true`),
/// returning `None` if no valid samples remain.
#[must_use]
pub fn padded_y_bounds_from_iter(
    iter: impl IntoIterator<Item = f64>,
    log_scale: bool,
) -> Option<(f64, f64)> {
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

    if !any {
        return None;
    }
    padded_y_bounds(y_min, y_max, log_scale)
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
