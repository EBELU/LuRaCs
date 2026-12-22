//! Shared 1D spectral signal helpers for peak detection:
//! binomial smoothing, local bin spacing, LLD onset/valley detection,
//! Skellam fallback variance estimation, input validation, and
//! edge-anchored linear baseline estimation.

use super::peak_search::PeakFinderError;
use crate::helpers::median;

/// Number of channels averaged at each ROI edge for linear baseline estimation.
#[cfg(test)]
const BASELINE_EDGE_POINTS: usize = 3;

/// Conversion factor from Gaussian standard deviation `σ` to FWHM: `2 * sqrt(2 * ln 2)`.
pub(super) const FWHM_PER_SIGMA: f64 = 2.354_820_045_030_949_3;

/// Consistency factor converting MAD to a Gaussian standard deviation (`Φ⁻¹(3/4)`).
const MAD_NORMAL_SCALE: f64 = 0.6745;

/// Local channel spacing `dx[i] > 0` for arbitrary monotonic `spectrum_x`.
pub(super) fn compute_local_dx(x_axis: &[f64]) -> Vec<f64> {
    let len = x_axis.len();
    if len == 0 {
        return Vec::new();
    }
    if len == 1 {
        return vec![1.0_f64];
    }
    let mut dx = vec![1.0_f64; len];
    if let (Some(dst0), Some(&x0), Some(&x1)) = (dx.first_mut(), x_axis.first(), x_axis.get(1)) {
        *dst0 = (x1 - x0).abs().max(1e-12_f64);
    }
    if let Some(mid_dx) = dx.get_mut(1..len.saturating_sub(1)) {
        for (dst, win) in mid_dx.iter_mut().zip(x_axis.windows(3)) {
            if let [x_prev, _, x_next] = *win {
                *dst = (0.5_f64 * (x_next - x_prev)).abs().max(1e-12_f64);
            }
        }
    }
    if let (Some(dst_last), Some(&x_last), Some(&x_prev)) = (
        dx.last_mut(),
        x_axis.last(),
        len.checked_sub(2).and_then(|idx| x_axis.get(idx)),
    ) {
        *dst_last = (x_last - x_prev).abs().max(1e-12_f64);
    }
    dx
}

/// Estimate a linear baseline `slope * x + intercept` anchored to the mean of
/// the first and last `BASELINE_EDGE_POINTS` channels of the ROI.
#[cfg(test)]
pub(super) fn estimate_linear_baseline(x_axis: &[f64], counts: &[f64]) -> (f64, f64) {
    let len = x_axis.len();
    let edge = if len >= 2 * BASELINE_EDGE_POINTS {
        BASELINE_EDGE_POINTS
    } else {
        1
    };
    let edge_f = usize_to_f64(edge);
    let tail_start = len.saturating_sub(edge);
    let x_lo = x_axis.get(..edge).unwrap_or(&[]).iter().sum::<f64>() / edge_f;
    let y_lo = counts.get(..edge).unwrap_or(&[]).iter().sum::<f64>() / edge_f;
    let x_hi = x_axis.get(tail_start..).unwrap_or(&[]).iter().sum::<f64>() / edge_f;
    let y_hi = counts.get(tail_start..).unwrap_or(&[]).iter().sum::<f64>() / edge_f;

    let dx = x_hi - x_lo;
    if dx.abs() < 1e-12_f64 {
        (0.0_f64, f64::midpoint(y_lo, y_hi))
    } else {
        let slope = (y_hi - y_lo) / dx;
        let intercept = slope.mul_add(-x_lo, y_lo);
        (slope, intercept)
    }
}

/// Robust per-channel variance fallback for background-subtracted (Skellam) spectra
/// when no explicit variance array is provided, estimated from first-difference MAD.
pub(super) fn estimate_skellam_fallback_variance(counts: &[f64], y_sm3: &[f64]) -> Vec<f64> {
    let len = counts.len();
    if len < 3 {
        return counts.iter().map(|&val| val.abs().max(1.0_f64)).collect();
    }
    let diffs: Vec<f64> = counts
        .windows(2)
        .filter_map(|win| match *win {
            [left, right] => Some((right - left).abs()),
            _ => None,
        })
        .collect();
    let mad_diff = median(&diffs) / MAD_NORMAL_SCALE;
    let base_var = (0.5_f64 * mad_diff * mad_diff).max(1e-6_f64);
    counts
        .iter()
        .zip(y_sm3.iter())
        .map(|(&yi, &ys)| base_var.max(yi.abs()).max(ys.abs()))
        .collect()
}

/// Saturating IEEE-754 conversion from `f64` to `usize` (floors non-negative finite values).
#[inline]
pub(super) fn f64_to_usize_saturating(val: f64) -> usize {
    if val.is_nan() || val <= 0.0_f64 {
        return 0;
    }
    if val.is_infinite() {
        return usize::MAX;
    }
    let bits = val.to_bits();
    let biased_exp = (bits >> 52_u32) & 0x7FF_u64;
    if biased_exp < 1023_u64 {
        return 0;
    }
    let exp = biased_exp.saturating_sub(1023_u64);
    if exp >= 64_u64 {
        return usize::MAX;
    }
    let mantissa = (bits & 0x000F_FFFF_FFFF_FFFF_u64) | (1_u64 << 52_u32);
    let val_u64 = if exp >= 52_u64 {
        mantissa << u32::try_from(exp.saturating_sub(52_u64)).unwrap_or(0)
    } else {
        mantissa >> u32::try_from(52_u64.saturating_sub(exp)).unwrap_or(0)
    };
    usize::try_from(val_u64).unwrap_or(usize::MAX)
}

/// Index of the first channel above the lower-level discriminator (LLD) cutoff
/// for raw Poisson spectra (`y[i] > 1.0`), or `0` for background-subtracted/WLS spectra.
pub(super) fn find_lld_end(counts: &[f64], is_poisson: bool) -> usize {
    if !is_poisson {
        return 0;
    }
    counts
        .iter()
        .position(|&val| val > 1.0_f64)
        .unwrap_or(counts.len())
}

/// Returns `true` when `y_sm[start..apex]` contains a genuine post-LLD spike and
/// intervening valley (`local_peak -> valley_min -> y_sm[apex]`) rather than a monotonic
/// LLD turn-on ramp.
pub(super) fn has_prior_left_valley(y_sm: &[f64], start: usize, apex: usize) -> bool {
    let Some(&y_ap) = y_sm.get(apex) else {
        return false;
    };
    if apex <= start.saturating_add(2) {
        return false;
    }
    let Some(prefix) = y_sm.get(start..apex) else {
        return false;
    };
    let mut local_peak = 0.0_f64;
    let mut in_valley = false;
    let mut valley_min = f64::INFINITY;
    let mut max_since_val = 0.0_f64;

    for &val in prefix {
        if !in_valley {
            if val >= local_peak {
                local_peak = val;
            } else if local_peak >= 20.0_f64 {
                let drop_req = 4.0_f64 * val.abs().max(1.0_f64).sqrt();
                if local_peak - val >= drop_req && val <= 0.92_f64 * local_peak {
                    in_valley = true;
                    valley_min = val;
                    max_since_val = val;
                }
            }
        } else if val <= valley_min {
            valley_min = val;
            max_since_val = val;
        } else {
            max_since_val = max_since_val.max(val);
            let drop_req = 4.0_f64 * val.abs().max(1.0_f64).sqrt();
            if max_since_val >= 20.0_f64
                && max_since_val - val >= drop_req
                && val <= 0.92_f64 * max_since_val
            {
                local_peak = max_since_val;
                valley_min = val;
                max_since_val = val;
            }
        }
    }

    if !in_valley {
        return false;
    }
    let rise_req = (6.0_f64 * valley_min.abs().max(1.0_f64).sqrt()).max(0.12_f64 * valley_min);
    y_ap - valley_min >= rise_req && max_since_val <= 1.05_f64 * y_ap
}

/// Apply `passes` iterations of the 3-point `[0.25, 0.5, 0.25]` binomial smoother
/// with Neumann (replicated) boundary conditions.
#[expect(
    clippy::suboptimal_flops,
    reason = "avoid scalar libm::fma calls inside multi-pass 16k-channel smoothing loop"
)]
pub(super) fn smooth_binomial(counts: &[f64], passes: usize) -> Vec<f64> {
    let len = counts.len();
    if len < 2 || passes == 0 {
        return counts.to_vec();
    }
    let mut cur = counts.to_vec();
    let mut nxt = vec![0.0_f64; len];
    let mid_end = len.saturating_sub(1);
    let prev_last_idx = len.saturating_sub(2);
    for _ in 0..passes {
        if let (Some(dst0), Some(&cur0), Some(&cur1)) = (nxt.first_mut(), cur.first(), cur.get(1)) {
            *dst0 = 0.75_f64 * cur0 + 0.25_f64 * cur1;
        }
        if let Some(mid_nxt) = nxt.get_mut(1..mid_end) {
            for (dst, win) in mid_nxt.iter_mut().zip(cur.windows(3)) {
                if let [left, center, right] = *win {
                    *dst = 0.25_f64 * (left + right) + 0.5_f64 * center;
                }
            }
        }
        if let (Some(dst_last), Some(&cur_prev), Some(&cur_last)) =
            (nxt.last_mut(), cur.get(prev_last_idx), cur.last())
        {
            *dst_last = 0.25_f64 * cur_prev + 0.75_f64 * cur_last;
        }
        std::mem::swap(&mut cur, &mut nxt);
    }
    cur
}

/// Lossless (up to `u32::MAX`) conversion from `usize` to `f64`.
#[inline]
pub(super) fn usize_to_f64(val: usize) -> f64 {
    u32::try_from(val).map_or_else(
        |_| {
            let val_u64 = u64::try_from(val).unwrap_or(u64::MAX);
            let high = u32::try_from(val_u64 >> 32_u32).unwrap_or(u32::MAX);
            let low = u32::try_from(val_u64 & 0xFFFF_FFFF_u64).unwrap_or(u32::MAX);
            f64::from(high).mul_add(f64::from(u32::MAX) + 1.0_f64, f64::from(low))
        },
        f64::from,
    )
}

/// Validate spectrum inputs at the public peak-finder boundary.
pub(super) fn validate_spectrum_inputs(
    spectrum_y: &[f64],
    spectrum_x: &[f64],
    variance: Option<&[f64]>,
) -> Result<(), PeakFinderError> {
    if spectrum_y.len() != spectrum_x.len() {
        return Err(PeakFinderError::LengthMismatch {
            y_len: spectrum_y.len(),
            x_len: spectrum_x.len(),
        });
    }
    if let Some(var_slice) = variance
        && var_slice.len() != spectrum_y.len()
    {
        return Err(PeakFinderError::VarianceLengthMismatch {
            variance_len: var_slice.len(),
            spectrum_len: spectrum_y.len(),
        });
    }
    if spectrum_y.iter().any(|val| !val.is_finite()) {
        return Err(PeakFinderError::NonFiniteInput {
            field: "spectrum_y",
        });
    }
    if spectrum_x.iter().any(|val| !val.is_finite()) {
        return Err(PeakFinderError::NonFiniteInput {
            field: "spectrum_x",
        });
    }
    if let Some(var_slice) = variance
        && var_slice.iter().any(|val| !val.is_finite())
    {
        return Err(PeakFinderError::NonFiniteInput { field: "variance" });
    }
    if let Some(var_slice) = variance
        && var_slice.iter().any(|&val| val < 0.0_f64)
    {
        return Err(PeakFinderError::NegativeVariance);
    }
    if spectrum_x.windows(2).any(|win| match *win {
        [prev, next] => next <= prev,
        _ => false,
    }) {
        return Err(PeakFinderError::NonMonotonicX);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn prop_compute_local_dx_always_strictly_positive(
            steps in prop::collection::vec(1e-3_f64..100.0_f64, 1..64)
        ) {
            let mut x_axis = Vec::with_capacity(steps.len().saturating_add(1));
            let mut cur = 0.0_f64;
            x_axis.push(cur);
            for step in steps {
                cur += step;
                x_axis.push(cur);
            }
            let dx = compute_local_dx(&x_axis);
            prop_assert_eq!(dx.len(), x_axis.len());
            prop_assert!(dx.iter().all(|&delta| delta > 0.0_f64 && delta.is_finite()));
        }

        #[test]
        fn prop_estimate_skellam_variance_strictly_positive(
            counts in prop::collection::vec(-1e4_f64..1e4_f64, 1..64)
        ) {
            let sm = smooth_binomial(&counts, 1);
            let var = estimate_skellam_fallback_variance(&counts, &sm);
            prop_assert_eq!(var.len(), counts.len());
            prop_assert!(var.iter().all(|&val| val > 0.0_f64 && val.is_finite()));
        }

        #[test]
        fn prop_smooth_binomial_preserves_constant_signal_and_total_sum(
            const_val in -1e4_f64..1e4_f64,
            len in 2_usize..64_usize,
            passes in 0_usize..6_usize,
        ) {
            let counts = vec![const_val; len];
            let sm = smooth_binomial(&counts, passes);
            prop_assert_eq!(sm.len(), len);
            for &val in &sm {
                prop_assert!((val - const_val).abs() <= 1e-9_f64 * const_val.abs().max(1.0_f64));
            }
        }
    }

    #[test]
    fn signal_utils_edge_cases() {
        assert_eq!(compute_local_dx(&[]), Vec::<f64>::new());
        assert_eq!(compute_local_dx(&[5.0_f64]), vec![1.0_f64]);
        assert_eq!(smooth_binomial(&[42.0_f64], 3), vec![42.0_f64]);
        assert_eq!(
            smooth_binomial(&[1.0_f64, 2.0_f64, 3.0_f64], 0),
            vec![1.0_f64, 2.0_f64, 3.0_f64]
        );
        assert_eq!(
            estimate_skellam_fallback_variance(&[-2.0_f64, 0.5_f64], &[-2.0_f64, 0.5_f64]),
            vec![2.0_f64, 1.0_f64]
        );
        let sk = estimate_skellam_fallback_variance(
            &[10.0_f64, 12.0_f64, 8.0_f64, 11.0_f64],
            &[10.0_f64, 10.5_f64, 10.0_f64, 10.5_f64],
        );
        assert_eq!(sk.len(), 4);
        assert!(sk.iter().all(|&val| val > 0.0_f64));
        assert!(!has_prior_left_valley(&[1.0_f64, 2.0_f64, 3.0_f64], 0, 1));
        assert!(!has_prior_left_valley(&[1.0_f64, 2.0_f64, 3.0_f64], 0, 5));
        assert_eq!(
            estimate_linear_baseline(&[5.0_f64, 5.0_f64], &[2.0_f64, 4.0_f64]),
            (0.0_f64, 3.0_f64)
        );
        assert_eq!(
            estimate_linear_baseline(&[0.0_f64, 2.0_f64], &[1.0_f64, 5.0_f64]),
            (2.0_f64, 1.0_f64)
        );
    }
}
