//! Polynomial energy-axis calibration.
//!
//! Direct port of `calibrate_x_axis`, with two design differences:
//!
//! 1. The `return_reference_points` flag is replaced by a struct that
//!    *always* returns the reference points. Callers that don't need them
//!    simply ignore `.reference_channels` / `.reference_energies`.
//! 2. `np.polyfit` is not in std; the fit is done with SVD-based least
//!    squares via `nalgebra`, which is more robust than `np.polyfit` for
//!    high-degree fits because it does not need the internal x-scaling that
//!    NumPy performs. For typical degrees (1–3) and 4096-channel axes the
//!    two approaches agree to ~1e-12.
//!
//! Coefficient order matches `np.polyfit` / `np.polyval`: **highest degree
//! first**. `coefficients[0] * x^n + … + coefficients[n]`.

use ndarray::Array1;
use rslmfit::models::Polynomial;
use rslmfit::{Model, OdrBuilder, OdrMethod, TrustRegionLm, Weights};
use thiserror::Error;

use super::curve_fitting::ConfidenceBand;
use crate::fitting::polyfit::{PolyfitError, polyfit_weighted};
use crate::helpers::{interp, is_monotonic_increasing, polyval};

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug, Error)]
pub enum CalibrationError {
    #[error(
        "ref_channel_points and ref_energy_points must have the same length \
         ({channels} vs {energies})"
    )]
    LengthMismatch { channels: usize, energies: usize },

    #[error("need at least {needed} reference points for a degree-{degree} fit, got {got}")]
    TooFewPoints {
        degree: usize,
        needed: usize,
        got: usize,
    },

    #[error("current_x_axis length ({axis}) does not match axis_len ({axis_len})")]
    AxisLengthMismatch { axis: usize, axis_len: usize },

    #[error("current_x_axis must be monotonically non-decreasing")]
    NonMonotonicAxis,

    #[error("polynomial fit failed (matrix is rank-deficient relative to tolerance)")]
    FitFailed,
}

pub type CalibrationnResult<T> = std::result::Result<T, CalibrationError>;

// ---------------------------------------------------------------------------
// Result
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct CalibrationResult {
    /// New energy axis, length `axis_len`.
    pub x_axis: Array1<f64>,

    /// Polynomial coefficients, highest degree first
    /// (`[a_n, a_{n-1}, …, a_0]`), matching `np.polyfit`.
    pub coefficients: Vec<f64>,

    /// Reference channel coordinates actually used for the fit. If a
    /// `current_x_axis` was passed in, these are the interpolated
    /// (raw-channel) values rather than the original energy values.
    pub reference_channels: Vec<f64>,

    /// Reference energies, unchanged from the input.
    pub reference_energies: Vec<f64>,

    /// Optional 95% pointwise confidence band `(lower, upper)` over channel coordinates,
    /// populated when `reference_channels.len() > polynomial_degree + 1`.
    pub confidence_band: Option<ConfidenceBand>,
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

/// Calibrate an energy axis from reference peaks.
///
/// # Arguments
/// * `ref_channel_points` - measured centroids (channels, or energies if
///   `current_x_axis` is `Some`).
/// * `ref_energy_points` - reference emission energies, in keV.
/// * `polynomial_degree` - degree of the fitted polynomial.
/// * `axis_len` - number of channels in the returned axis.
/// * `current_x_axis` - if the `ref_channel_points` were measured on an
///   already-calibrated axis, pass that axis so they can be mapped back to
///   channel indices. `None` if the points are already in channel space.
pub fn calibrate_x_axis(
    ref_channel_points: &[f64],
    ref_energy_points: &[f64],
    polynomial_degree: usize,
    axis_len: usize,
    current_x_axis: Option<&[f64]>,
) -> CalibrationnResult<CalibrationResult> {
    calibrate_x_axis_with_uncertainties(
        ref_channel_points,
        ref_energy_points,
        None,
        polynomial_degree,
        axis_len,
        current_x_axis,
    )
}

/// Calibrate an energy axis from reference peaks, optionally accounting for
/// measured centroid uncertainties `ref_channel_sigmas` via Orthogonal Distance
/// Regression (`rslmfit::OdrBuilder`).
pub fn calibrate_x_axis_with_uncertainties(
    ref_channel_points: &[f64],
    ref_energy_points: &[f64],
    ref_channel_sigmas: Option<&[f64]>,
    polynomial_degree: usize,
    axis_len: usize,
    current_x_axis: Option<&[f64]>,
) -> CalibrationnResult<CalibrationResult> {
    if ref_channel_points.len() != ref_energy_points.len() {
        return Err(CalibrationError::LengthMismatch {
            channels: ref_channel_points.len(),
            energies: ref_energy_points.len(),
        });
    }
    if let Some(sigmas) = ref_channel_sigmas
        && sigmas.len() != ref_channel_points.len()
    {
        return Err(CalibrationError::LengthMismatch {
            channels: sigmas.len(),
            energies: ref_energy_points.len(),
        });
    }

    // If the reference points were measured against an already-calibrated
    // axis, map them (and any centroid uncertainties) back to raw channel indices.
    let (effective_channels, effective_sigmas): (Vec<f64>, Option<Vec<f64>>) = match current_x_axis
    {
        Some(current) => {
            if current.len() != axis_len {
                return Err(CalibrationError::AxisLengthMismatch {
                    axis: current.len(),
                    axis_len,
                });
            }
            if !is_monotonic_increasing(current) {
                return Err(CalibrationError::NonMonotonicAxis);
            }
            let fp: Vec<f64> = (0..axis_len).map(|i| i as f64).collect();
            let mapped_ch: Vec<f64> = ref_channel_points
                .iter()
                .map(|&x| interp(x, current, &fp))
                .collect();
            let mapped_sigmas = ref_channel_sigmas.map(|sigmas| {
                ref_channel_points
                    .iter()
                    .zip(sigmas.iter())
                    .map(|(&x, &sx)| {
                        let h = sx.abs().max(1e-6);
                        let ch_hi = interp(x + h, current, &fp);
                        let ch_lo = interp(x - h, current, &fp);
                        let dch_de = ((ch_hi - ch_lo) / (2.0 * h)).abs();
                        if dch_de > 0.0 && dch_de.is_finite() {
                            sx * dch_de
                        } else {
                            sx
                        }
                    })
                    .collect()
            });
            (mapped_ch, mapped_sigmas)
        }
        None => (
            ref_channel_points.to_vec(),
            ref_channel_sigmas.map(<[f64]>::to_vec),
        ),
    };

    let seed_coeffs = polyfit_weighted(
        &effective_channels,
        ref_energy_points,
        None,
        polynomial_degree,
        false,
    )
    .map_err(|err| match err {
        PolyfitError::TooFewPoints {
            degree,
            got,
            needed,
        } => CalibrationError::TooFewPoints {
            degree,
            needed,
            got,
        },
        PolyfitError::SizeMismatch { nx, ny } => CalibrationError::LengthMismatch {
            channels: nx,
            energies: ny,
        },
        PolyfitError::SvdFailed => CalibrationError::FitFailed,
    })?
    .coefficients;

    let band_grid: Vec<f64> = if axis_len >= 2 {
        let n_grid = axis_len.min(256);
        let max_ch = (axis_len - 1) as f64;
        (0..n_grid)
            .map(|i| (i as f64) * max_ch / ((n_grid - 1) as f64))
            .collect()
    } else {
        Vec::new()
    };

    let valid_odr_sigmas = effective_sigmas
        .as_deref()
        .filter(|sx| sx.iter().all(|&s| s.is_finite() && s > 0.0));

    let (coefficients, confidence_band) = fit_calibration_with_rslmfit(
        &effective_channels,
        ref_energy_points,
        valid_odr_sigmas,
        polynomial_degree,
        &seed_coeffs,
        &band_grid,
    )
    .unwrap_or((seed_coeffs, None));

    let x_axis: Array1<f64> =
        Array1::from_iter((0..axis_len).map(|i| polyval(&coefficients, i as f64)));

    tracing::debug!(
        degree = polynomial_degree,
        points = ref_channel_points.len(),
        odr = valid_odr_sigmas.is_some(),
        axis_len,
        "Calibrated energy axis"
    );

    Ok(CalibrationResult {
        x_axis,
        coefficients,
        reference_channels: effective_channels,
        reference_energies: ref_energy_points.to_vec(),
        confidence_band,
    })
}

/// Refine a polynomial energy calibration via `rslmfit` (using errors-in-$x$ ODR when
/// `sigma_x` is provided) and compute a 95% pointwise confidence band on `band_grid`.
fn fit_calibration_with_rslmfit(
    channels: &[f64],
    energies: &[f64],
    sigma_x: Option<&[f64]>,
    degree: usize,
    seed_high_first: &[f64],
    band_grid: &[f64],
) -> Option<(Vec<f64>, Option<ConfidenceBand>)> {
    let n = channels.len();
    if n <= degree + 1 {
        return None;
    }

    let poly = Polynomial::new("cal_", degree);
    let model = Model::from(poly.clone());
    let mut params = model.make_params().ok()?;
    for k in 0..=degree {
        let seed_c = seed_high_first.get(degree - k).copied().unwrap_or(0.0);
        params.set(poly.coeff(k), seed_c).ok()?;
    }

    let report = if let Some(sx) = sigma_x {
        // Nuclear reference energies are effectively exact compared to channel centroids.
        let sy = vec![1e-4_f64; n];
        OdrBuilder::new(model, &params, channels, energies, sx, &sy)
            .method(OdrMethod::EffectiveVariance)
            .max_iter(200)
            .scale_covar(true)
            .run()
            .ok()?
            .report
    } else {
        model
            .fit(&params, channels, energies)
            .weights(Weights::Unweighted)
            .scale_covar(true)
            .solver(TrustRegionLm::default().with_max_iter(64))
            .run()
            .ok()?
    };

    let mut coeffs_high_first = Vec::with_capacity(degree + 1);
    for k in (0..=degree).rev() {
        let c = report.value(poly.coeff(k)).ok()?;
        if !c.is_finite() {
            return None;
        }
        coeffs_high_first.push(c);
    }

    let band = if !band_grid.is_empty() && report.dof > 0 {
        report
            .eval_confidence_band(band_grid, 0.95)
            .ok()
            .filter(|(lo, hi)| lo.iter().all(|v| v.is_finite()) && hi.iter().all(|v| v.is_finite()))
            .map(|(lower, upper)| ConfidenceBand {
                x: band_grid.to_vec(),
                lower,
                upper,
            })
    } else {
        None
    };

    Some((coeffs_high_first, band))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calibrate_x_axis_direct_linear_fit() {
        let res = calibrate_x_axis(&[0.0, 50.0, 100.0], &[10.0, 110.0, 210.0], 1, 5, None).unwrap();

        assert_eq!(res.x_axis.len(), 5);
        assert!((res.x_axis[0] - 10.0).abs() < 1e-9);
        assert!((res.x_axis[4] - 18.0).abs() < 1e-9);
        assert!((res.coefficients[0] - 2.0).abs() < 1e-9);
        assert!((res.coefficients[1] - 10.0).abs() < 1e-9);
    }

    #[test]
    fn calibrate_x_axis_remaps_from_existing_calibrated_axis() {
        let current = [0.0, 10.0, 20.0, 30.0, 40.0];

        let res = calibrate_x_axis(&[10.0, 30.0], &[100.0, 300.0], 1, 5, Some(&current)).unwrap();

        assert!((res.reference_channels[0] - 1.0).abs() < 1e-9);
        assert!((res.reference_channels[1] - 3.0).abs() < 1e-9);
        assert!((res.x_axis[2] - 200.0).abs() < 1e-9);
    }

    #[test]
    fn calibrate_x_axis_rejects_invalid_inputs() {
        assert!(matches!(
            calibrate_x_axis(&[1.0], &[1.0, 2.0], 1, 5, None),
            Err(CalibrationError::LengthMismatch {
                channels: 1,
                energies: 2
            })
        ));
        assert!(matches!(
            calibrate_x_axis(&[1.0], &[1.0], 2, 5, None),
            Err(CalibrationError::TooFewPoints {
                degree: 2,
                needed: 3,
                got: 1
            })
        ));
        assert!(matches!(
            calibrate_x_axis(&[1.0, 2.0], &[10.0, 20.0], 1, 5, Some(&[0.0, 1.0])),
            Err(CalibrationError::AxisLengthMismatch {
                axis: 2,
                axis_len: 5
            })
        ));
        assert!(matches!(
            calibrate_x_axis(&[1.0, 2.0], &[10.0, 20.0], 1, 3, Some(&[0.0, 5.0, 2.0])),
            Err(CalibrationError::NonMonotonicAxis)
        ));
    }

    #[test]
    fn calibrate_x_axis_odr_downweights_noisy_centroid_and_computes_band() {
        // True line: E = 2.0 * ch + 10.0, with one noisy outlier centroid at ch = 250.
        let ch = [100.0, 250.0 + 15.0, 400.0, 600.0];
        let en = [210.0, 510.0, 810.0, 1210.0];
        let sx = [0.05, 25.0, 0.05, 0.05];

        let odr = calibrate_x_axis_with_uncertainties(&ch, &en, Some(&sx), 1, 1024, None).unwrap();
        let unweighted = calibrate_x_axis(&ch, &en, 1, 1024, None).unwrap();

        assert!(
            (odr.coefficients[0] - 2.0).abs() < (unweighted.coefficients[0] - 2.0).abs(),
            "ODR slope {} should beat unweighted {}",
            odr.coefficients[0],
            unweighted.coefficients[0]
        );
        assert!((odr.coefficients[0] - 2.0).abs() < 1e-2);
        let band = odr.confidence_band.expect("95% band should be populated");
        assert_eq!(band.x.len(), 256);
        assert!(
            band.lower
                .iter()
                .zip(band.upper.iter())
                .all(|(l, u)| l <= u)
        );

        // Exercise sigma length mismatch and remapping sigmas onto an already-calibrated axis.
        assert!(matches!(
            calibrate_x_axis_with_uncertainties(&[10.0, 20.0], &[100.0, 200.0], Some(&[0.1]), 1, 100, None),
            Err(CalibrationError::LengthMismatch { .. })
        ));
        let prev_axis: Vec<f64> = (0..100).map(|i| 1.5_f64.mul_add(i as f64, 5.0)).collect();
        let remapped = calibrate_x_axis_with_uncertainties(
            &[20.0, 50.0, 80.0],
            &[100.0, 300.0, 500.0],
            Some(&[0.2, 0.2, 0.2]),
            1,
            100,
            Some(&prev_axis),
        )
        .unwrap();
        assert_eq!(remapped.x_axis.len(), 100);
    }

    mod prop_tests {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(32))]
            #[test]
            fn prop_calibrate_x_axis_recovers_exact_linear_map(
                slope in 0.2_f64..10.0_f64,
                offset in -50.0_f64..50.0_f64,
            ) {
                let chs = [10.0, 50.0, 120.0, 200.0];
                let energies: Vec<f64> = chs.iter().map(|&c| slope.mul_add(c, offset)).collect();
                let res = calibrate_x_axis(&chs, &energies, 1, 256, None).unwrap();
                prop_assert!((res.coefficients[0] - slope).abs() < 1e-6);
                prop_assert!((res.coefficients[1] - offset).abs() < 1e-5);
            }
        }
    }
}
