//! Shared 1D spectral signal helpers for peak detection:
//! binomial smoothing, local bin spacing, LLD onset/valley detection,
//! Skellam fallback variance estimation, input validation, and
//! edge-anchored linear baseline estimation.

use super::peak_search::PeakFinderError;
use crate::helpers::median;

/// Conversion factor from Gaussian standard deviation `σ` to FWHM: `2 * sqrt(2 * ln 2)`.
pub(super) const FWHM_PER_SIGMA: f64 = 2.354_820_045_030_949_3;

/// Consistency factor converting MAD to a Gaussian standard deviation (`Φ⁻¹(3/4)`).
const MAD_NORMAL_SCALE: f64 = 0.6745;

/// Number of channels averaged at each ROI edge for linear baseline estimation.
#[cfg(test)]
const BASELINE_EDGE_POINTS: usize = 3;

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
    if let Some(v) = variance
        && v.len() != spectrum_y.len()
    {
        return Err(PeakFinderError::VarianceLengthMismatch {
            variance_len: v.len(),
            spectrum_len: spectrum_y.len(),
        });
    }
    if spectrum_y.iter().any(|v| !v.is_finite()) {
        return Err(PeakFinderError::NonFiniteInput {
            field: "spectrum_y",
        });
    }
    if spectrum_x.iter().any(|v| !v.is_finite()) {
        return Err(PeakFinderError::NonFiniteInput {
            field: "spectrum_x",
        });
    }
    if let Some(v) = variance
        && v.iter().any(|val| !val.is_finite())
    {
        return Err(PeakFinderError::NonFiniteInput { field: "variance" });
    }
    if let Some(v) = variance
        && v.iter().any(|&val| val < 0.0)
    {
        return Err(PeakFinderError::NegativeVariance);
    }
    // INVARIANT: Downstream searchsorted_left and positive local_dx require strictly increasing x.
    if spectrum_x.windows(2).any(|w| w[1] <= w[0]) {
        return Err(PeakFinderError::NonMonotonicX);
    }
    Ok(())
}

/// Robust per-channel variance fallback for background-subtracted (Skellam) spectra
/// when no explicit variance array is provided, estimated from first-difference MAD.
pub(super) fn estimate_skellam_fallback_variance(y: &[f64], y_sm3: &[f64]) -> Vec<f64> {
    let n = y.len();
    if n < 3 {
        return y.iter().map(|&v| v.abs().max(1.0)).collect();
    }
    let diffs: Vec<f64> = y.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
    let mad_diff = median(&diffs) / MAD_NORMAL_SCALE;
    // NOTE: For uncorrelated noise, Var(y[i+1] - y[i]) = 2 * Var(y), hence the 0.5 factor.
    let base_var = (0.5 * mad_diff * mad_diff).max(1e-6);
    y.iter()
        .zip(y_sm3.iter())
        .map(|(&yi, &ys)| base_var.max(yi.abs()).max(ys.abs()))
        .collect()
}

/// Apply `passes` iterations of the 3-point `[0.25, 0.5, 0.25]` binomial smoother
/// with Neumann (replicated) boundary conditions.
#[expect(
    clippy::suboptimal_flops,
    reason = "avoid scalar libm::fma calls inside multi-pass 16k-channel smoothing loop"
)]
pub(super) fn smooth_binomial(y: &[f64], passes: usize) -> Vec<f64> {
    let n = y.len();
    if n < 2 || passes == 0 {
        return y.to_vec();
    }
    let mut cur = y.to_vec();
    let mut nxt = vec![0.0; n];
    for _ in 0..passes {
        nxt[0] = 0.75 * cur[0] + 0.25 * cur[1];
        for i in 1..(n - 1) {
            nxt[i] = 0.25 * (cur[i - 1] + cur[i + 1]) + 0.5 * cur[i];
        }
        nxt[n - 1] = 0.25 * cur[n - 2] + 0.75 * cur[n - 1];
        std::mem::swap(&mut cur, &mut nxt);
    }
    cur
}

/// Local channel spacing `dx[i] > 0` for arbitrary monotonic `spectrum_x`.
pub(super) fn compute_local_dx(x: &[f64]) -> Vec<f64> {
    let n = x.len();
    if n == 0 {
        return Vec::new();
    }
    if n == 1 {
        return vec![1.0];
    }
    let mut dx = vec![1.0; n];
    dx[0] = (x[1] - x[0]).abs().max(1e-12);
    for i in 1..(n - 1) {
        dx[i] = (0.5 * (x[i + 1] - x[i - 1])).abs().max(1e-12);
    }
    dx[n - 1] = (x[n - 1] - x[n - 2]).abs().max(1e-12);
    dx
}

/// Returns `true` when `y_sm[start..apex]` contains a genuine post-LLD spike and
/// intervening valley (`local_peak -> val -> y_sm[apex]`) rather than a monotonic
/// LLD turn-on ramp.
pub(super) fn has_prior_left_valley(y_sm: &[f64], start: usize, apex: usize) -> bool {
    if apex <= start + 2 || apex >= y_sm.len() {
        return false;
    }
    let y_ap = y_sm[apex];
    let mut local_peak = 0.0_f64;
    let mut in_valley = false;
    let mut val = f64::INFINITY;
    let mut max_since_val = 0.0_f64;

    for &v in &y_sm[start..apex] {
        if !in_valley {
            if v >= local_peak {
                local_peak = v;
            } else if local_peak >= 20.0 {
                let drop_req = 4.0 * v.abs().max(1.0).sqrt();
                if local_peak - v >= drop_req && v <= 0.92 * local_peak {
                    in_valley = true;
                    val = v;
                    max_since_val = v;
                }
            }
        } else if v <= val {
            val = v;
            max_since_val = v;
        } else {
            max_since_val = max_since_val.max(v);
            let drop_req = 4.0 * v.abs().max(1.0).sqrt();
            if max_since_val >= 20.0 && max_since_val - v >= drop_req && v <= 0.92 * max_since_val {
                local_peak = max_since_val;
                val = v;
                max_since_val = v;
            }
        }
    }

    if !in_valley {
        return false;
    }
    let rise_req = (6.0 * val.abs().max(1.0).sqrt()).max(0.12 * val);
    y_ap - val >= rise_req && max_since_val <= 1.05 * y_ap
}

/// Index of the first channel above the lower-level discriminator (LLD) cutoff
/// for raw Poisson spectra (`y[i] > 1.0`), or `0` for background-subtracted/WLS spectra.
pub(super) fn find_lld_end(y: &[f64], is_poisson: bool) -> usize {
    if !is_poisson {
        return 0;
    }
    let mut idx = 0usize;
    while idx < y.len() && y[idx] <= 1.0 {
        idx += 1;
    }
    idx
}

/// Estimate a linear baseline `slope * x + intercept` anchored to the mean of
/// the first and last `BASELINE_EDGE_POINTS` channels of the ROI.
#[cfg(test)]
pub(super) fn estimate_linear_baseline(x: &[f64], y: &[f64]) -> (f64, f64) {
    let n = x.len();
    let edge = if n >= 2 * BASELINE_EDGE_POINTS {
        BASELINE_EDGE_POINTS
    } else {
        1
    };
    let edge_f = edge as f64;
    let x_lo = x[..edge].iter().sum::<f64>() / edge_f;
    let y_lo = y[..edge].iter().sum::<f64>() / edge_f;
    let x_hi = x[n - edge..].iter().sum::<f64>() / edge_f;
    let y_hi = y[n - edge..].iter().sum::<f64>() / edge_f;

    let dx = x_hi - x_lo;
    if dx.abs() < 1e-12 {
        (0.0, 0.5 * (y_lo + y_hi))
    } else {
        let slope = (y_hi - y_lo) / dx;
        let intercept = slope.mul_add(-x_lo, y_lo);
        (slope, intercept)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn test_signal_utils_edge_cases() {
        assert_eq!(compute_local_dx(&[]), Vec::<f64>::new());
        assert_eq!(compute_local_dx(&[5.0]), vec![1.0]);
        assert_eq!(smooth_binomial(&[42.0], 3), vec![42.0]);
        assert_eq!(smooth_binomial(&[1.0, 2.0, 3.0], 0), vec![1.0, 2.0, 3.0]);
        assert_eq!(estimate_skellam_fallback_variance(&[-2.0, 0.5], &[-2.0, 0.5]), vec![2.0, 1.0]);
        let sk = estimate_skellam_fallback_variance(&[10.0, 12.0, 8.0, 11.0], &[10.0, 10.5, 10.0, 10.5]);
        assert_eq!(sk.len(), 4);
        assert!(sk.iter().all(|&v| v > 0.0));
        assert!(!has_prior_left_valley(&[1.0, 2.0, 3.0], 0, 1));
        assert!(!has_prior_left_valley(&[1.0, 2.0, 3.0], 0, 5));
        assert_eq!(estimate_linear_baseline(&[5.0, 5.0], &[2.0, 4.0]), (0.0, 3.0));
        assert_eq!(estimate_linear_baseline(&[0.0, 2.0], &[1.0, 5.0]), (2.0, 1.0));
    }

    proptest! {
        #[test]
        fn prop_smooth_binomial_preserves_constant_signal_and_total_sum(
            c in -1e4_f64..1e4_f64,
            n in 2_usize..64_usize,
            passes in 0_usize..6_usize,
        ) {
            let y = vec![c; n];
            let sm = smooth_binomial(&y, passes);
            prop_assert_eq!(sm.len(), n);
            for &v in &sm {
                prop_assert!((v - c).abs() <= 1e-9 * c.abs().max(1.0));
            }
        }

        #[test]
        fn prop_compute_local_dx_always_strictly_positive(
            steps in prop::collection::vec(1e-3_f64..100.0_f64, 1..64)
        ) {
            let mut x = Vec::with_capacity(steps.len() + 1);
            let mut cur = 0.0_f64;
            x.push(cur);
            for s in steps {
                cur += s;
                x.push(cur);
            }
            let dx = compute_local_dx(&x);
            prop_assert_eq!(dx.len(), x.len());
            prop_assert!(dx.iter().all(|&d| d > 0.0 && d.is_finite()));
        }

        #[test]
        fn prop_estimate_skellam_variance_strictly_positive(
            y in prop::collection::vec(-1e4_f64..1e4_f64, 1..64)
        ) {
            let sm = smooth_binomial(&y, 1);
            let var = estimate_skellam_fallback_variance(&y, &sm);
            prop_assert_eq!(var.len(), y.len());
            prop_assert!(var.iter().all(|&v| v > 0.0 && v.is_finite()));
        }
    }
}
