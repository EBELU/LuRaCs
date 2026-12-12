//! Detector efficiency and energy-resolution calibration curve fitting
//! powered by [`rslmfit`].

use rslmfit::models::{BSpline, Exponential, LogPolynomial, PowerLaw};
use rslmfit::{FitReport, Model, Prior, TrustRegionLm, Weights};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::physics_models::{EfficiencySignature, ResolutionSignature};

/// Error returned by detector calibration curve fitting.
#[derive(Debug, Error)]
pub enum CalibrationFitError {
    #[error("input length mismatch ({xs} energies vs {ys} values)")]
    LengthMismatch { xs: usize, ys: usize },
    #[error("need at least {needed} data points to fit model, got {got}")]
    TooFewPoints { needed: usize, got: usize },
    #[error("calibration inputs must be finite and positive where required")]
    InvalidData,
    #[error("curve fit failed: {0}")]
    Solver(#[from] rslmfit::FitError),
}

/// Pointwise confidence band `(lower, upper)` evaluated on a grid `x`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfidenceBand {
    pub x: Vec<f64>,
    pub lower: Vec<f64>,
    pub upper: Vec<f64>,
}

/// Converged detector calibration curve parameters and goodness-of-fit diagnostics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CalibrationCurveFit {
    pub params: Vec<f64>,
    pub param_errs: Vec<f64>,
    pub chisq: f64,
    pub r_squared: f64,
    pub reduced_chisq: Option<f64>,
    pub p_value: Option<f64>,
    pub dof: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence_band: Option<ConfidenceBand>,
}

fn compute_band(
    report: &FitReport<f64>,
    band_grid: Option<&[f64]>,
    confidence: f64,
) -> Option<ConfidenceBand> {
    let xs = band_grid.filter(|g| !g.is_empty())?;
    let (lower, upper) = report.eval_confidence_band(xs, confidence).ok()?;
    if lower.iter().all(|v| v.is_finite()) && upper.iter().all(|v| v.is_finite()) {
        Some(ConfidenceBand {
            x: xs.to_vec(),
            lower,
            upper,
        })
    } else {
        None
    }
}

/// Fit an intrinsic efficiency calibration curve for `signature`.
///
/// When `efficiency_sigmas` is `Some(s)`, uses relative uncertainties
/// `s_i / max(eff_i, 1e-30)` for [`EfficiencySignature::ExpPoly`] (matching
/// log-space inverse-variance weighting) and direct `s_i` for
/// [`EfficiencySignature::ExpAtten`].
pub fn fit_efficiency_curve(
    signature: EfficiencySignature,
    energies_kev: &[f64],
    efficiencies: &[f64],
    efficiency_sigmas: Option<&[f64]>,
) -> Result<CalibrationCurveFit, CalibrationFitError> {
    fit_efficiency_curve_with_band(
        signature,
        energies_kev,
        efficiencies,
        efficiency_sigmas,
        None,
        0.95,
    )
}

/// Fit an intrinsic efficiency calibration curve for `signature` and optionally
/// evaluate a pointwise confidence band on `band_grid` at coverage `confidence` (e.g. `0.95`).
pub fn fit_efficiency_curve_with_band(
    signature: EfficiencySignature,
    energies_kev: &[f64],
    efficiencies: &[f64],
    efficiency_sigmas: Option<&[f64]>,
    band_grid: Option<&[f64]>,
    confidence: f64,
) -> Result<CalibrationCurveFit, CalibrationFitError> {
    let n = energies_kev.len();
    if n != efficiencies.len() {
        return Err(CalibrationFitError::LengthMismatch {
            xs: n,
            ys: efficiencies.len(),
        });
    }
    if let Some(s) = efficiency_sigmas
        && s.len() != n
    {
        return Err(CalibrationFitError::LengthMismatch { xs: n, ys: s.len() });
    }
    let needed = signature.expected_params();
    if n < needed {
        return Err(CalibrationFitError::TooFewPoints { needed, got: n });
    }
    if energies_kev.iter().any(|v| !v.is_finite() || *v <= 0.0)
        || efficiencies.iter().any(|v| !v.is_finite() || *v <= 0.0)
    {
        return Err(CalibrationFitError::InvalidData);
    }

    match signature {
        EfficiencySignature::ExpPoly => {
            let comp = LogPolynomial::new("eff_", 3);
            let model = Model::from(comp.clone());
            let mut params = model.make_params()?;
            model.guess(energies_kev, efficiencies, &mut params);

            let weights = efficiency_sigmas.map_or(Weights::Unweighted, |sigmas| {
                let rel: Vec<f64> = efficiencies
                    .iter()
                    .zip(sigmas.iter())
                    .map(|(&y, &s)| (s.abs() / y.max(1e-30)).max(1e-12))
                    .collect();
                Weights::Sigma(rel)
            });

            let rep = model
                .fit(&params, energies_kev, efficiencies)
                .weights(weights)
                .solver(TrustRegionLm::default().with_max_iter(200))
                .run()?;

            let fitted_params: Vec<f64> = (0..4)
                .map(|k| rep.value(comp.coeff(k)).unwrap_or(0.0))
                .collect();
            let fitted_errs: Vec<f64> = (0..4)
                .map(|k| rep.stderr(comp.coeff(k)).unwrap_or(0.0))
                .collect();

            let confidence_band = compute_band(&rep, band_grid, confidence);

            Ok(CalibrationCurveFit {
                params: fitted_params,
                param_errs: fitted_errs,
                chisq: rep.chisq,
                r_squared: rep.r_squared,
                reduced_chisq: rep.reduced_chisq,
                p_value: rep.p_value,
                dof: rep.dof,
                confidence_band,
            })
        }
        EfficiencySignature::ExpAtten => {
            let comp = Exponential::new("eff_");
            let model = Model::from(comp.clone());
            let mut params = model.make_params()?;
            model.guess(energies_kev, efficiencies, &mut params);

            let weights = efficiency_sigmas.map_or(Weights::Unweighted, |sigmas| {
                Weights::Sigma(sigmas.iter().map(|&s| s.abs().max(1e-12)).collect())
            });

            let rep = model
                .fit(&params, energies_kev, efficiencies)
                .weights(weights)
                .solver(TrustRegionLm::default().with_max_iter(200))
                .run()?;

            let confidence_band = compute_band(&rep, band_grid, confidence);

            Ok(CalibrationCurveFit {
                params: vec![
                    rep.value(comp.amplitude()).unwrap_or(0.0),
                    rep.value(comp.decay()).unwrap_or(0.0),
                ],
                param_errs: vec![
                    rep.stderr(comp.amplitude()).unwrap_or(0.0),
                    rep.stderr(comp.decay()).unwrap_or(0.0),
                ],
                chisq: rep.chisq,
                r_squared: rep.r_squared,
                reduced_chisq: rep.reduced_chisq,
                p_value: rep.p_value,
                dof: rep.dof,
                confidence_band,
            })
        }
    }
}

/// Fit an energy-resolution calibration curve for `signature`.
pub fn fit_resolution_curve(
    signature: ResolutionSignature,
    energies_kev: &[f64],
    resolutions: &[f64],
    resolution_sigmas: Option<&[f64]>,
) -> Result<CalibrationCurveFit, CalibrationFitError> {
    fit_resolution_curve_with_band(
        signature,
        energies_kev,
        resolutions,
        resolution_sigmas,
        None,
        0.95,
    )
}

/// Fit an energy-resolution calibration curve for `signature` and optionally
/// evaluate a pointwise confidence band on `band_grid` at coverage `confidence` (e.g. `0.95`).
pub fn fit_resolution_curve_with_band(
    signature: ResolutionSignature,
    energies_kev: &[f64],
    resolutions: &[f64],
    resolution_sigmas: Option<&[f64]>,
    band_grid: Option<&[f64]>,
    confidence: f64,
) -> Result<CalibrationCurveFit, CalibrationFitError> {
    let n = energies_kev.len();
    if n != resolutions.len() {
        return Err(CalibrationFitError::LengthMismatch {
            xs: n,
            ys: resolutions.len(),
        });
    }
    if let Some(s) = resolution_sigmas
        && s.len() != n
    {
        return Err(CalibrationFitError::LengthMismatch { xs: n, ys: s.len() });
    }
    let needed = signature.expected_params();
    if n < needed {
        return Err(CalibrationFitError::TooFewPoints { needed, got: n });
    }
    if energies_kev.iter().any(|v| !v.is_finite() || *v <= 0.0)
        || resolutions.iter().any(|v| !v.is_finite() || *v <= 0.0)
    {
        return Err(CalibrationFitError::InvalidData);
    }

    let weights = resolution_sigmas.map_or(Weights::Unweighted, |sigmas| {
        Weights::Sigma(sigmas.iter().map(|&s| s.abs().max(1e-12)).collect())
    });

    match signature {
        ResolutionSignature::KOverSqrtE => {
            let pw = PowerLaw::new("res_");
            let model = Model::from(pw.clone());
            let mut params = model.make_params()?;
            let k_seed = energies_kev
                .iter()
                .zip(resolutions.iter())
                .map(|(&e, &r)| r * e.sqrt())
                .sum::<f64>()
                / (n as f64);
            params.set(pw.amplitude(), k_seed.max(1e-6))?;
            params.fix(pw.exponent(), -0.5)?;

            let rep = model
                .fit(&params, energies_kev, resolutions)
                .weights(weights)
                .solver(TrustRegionLm::default().with_max_iter(200))
                .run()?;

            let confidence_band = compute_band(&rep, band_grid, confidence);

            Ok(CalibrationCurveFit {
                params: vec![rep.value(pw.amplitude()).unwrap_or(0.0)],
                param_errs: vec![rep.stderr(pw.amplitude()).unwrap_or(0.0)],
                chisq: rep.chisq,
                r_squared: rep.r_squared,
                reduced_chisq: rep.reduced_chisq,
                p_value: rep.p_value,
                dof: rep.dof,
                confidence_band,
            })
        }
    }
}

/// Penalized cubic B-spline (P-spline) efficiency curve fitted in log-log space
/// ($\ln \varepsilon(\ln E) = \sum_k c_k B_{k,3}(\ln E)$) for detectors with a
/// sharp low-energy attenuation knee.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PSplineEfficiencyFit {
    pub knots_ln_e: Vec<f64>,
    pub coeffs: Vec<f64>,
    pub eval_energies: Vec<f64>,
    pub eval_efficiencies: Vec<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence_band: Option<ConfidenceBand>,
    pub chisq: f64,
    pub r_squared: f64,
    pub dof: usize,
}

/// Fit a penalized cubic B-spline (P-spline) intrinsic efficiency curve in log-log
/// space using `rslmfit::models::BSpline` and `Prior::smoothness_l2`.
///
/// Requires at least 4 positive `(energy, efficiency)` points. `n_basis` is clamped
/// to `[4, energies_kev.len().min(12)]`; `smoothing_lambda >= 0` controls second-difference
/// roughness regularization.
pub fn fit_efficiency_pspline(
    energies_kev: &[f64],
    efficiencies: &[f64],
    efficiency_sigmas: Option<&[f64]>,
    eval_energies: &[f64],
    n_basis: usize,
    smoothing_lambda: f64,
    confidence: f64,
) -> Result<PSplineEfficiencyFit, CalibrationFitError> {
    let n = energies_kev.len();
    if n != efficiencies.len() {
        return Err(CalibrationFitError::LengthMismatch {
            xs: n,
            ys: efficiencies.len(),
        });
    }
    if let Some(s) = efficiency_sigmas
        && s.len() != n
    {
        return Err(CalibrationFitError::LengthMismatch { xs: n, ys: s.len() });
    }
    if n < 4 {
        return Err(CalibrationFitError::TooFewPoints { needed: 4, got: n });
    }
    if energies_kev.iter().any(|v| !v.is_finite() || *v <= 0.0)
        || efficiencies.iter().any(|v| !v.is_finite() || *v <= 0.0)
        || eval_energies.iter().any(|v| !v.is_finite() || *v <= 0.0)
        || !smoothing_lambda.is_finite()
        || smoothing_lambda < 0.0
    {
        return Err(CalibrationFitError::InvalidData);
    }

    let ln_e: Vec<f64> = energies_kev.iter().map(|&e| e.ln()).collect();
    let ln_eff: Vec<f64> = efficiencies.iter().map(|&y| y.ln()).collect();
    let x_min = ln_e.iter().copied().fold(f64::INFINITY, f64::min);
    let x_max = ln_e.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if x_min >= x_max {
        return Err(CalibrationFitError::InvalidData);
    }

    let k = n_basis.clamp(4, n.min(12));
    let spline = BSpline::cubic_uniform("ps_", x_min, x_max, k)?;
    let model = Model::from(spline.clone());
    let mut params = model.make_params()?;
    model.guess(&ln_e, &ln_eff, &mut params);

    let weights = efficiency_sigmas.map_or(Weights::Unweighted, |sigmas| {
        let rel: Vec<f64> = efficiencies
            .iter()
            .zip(sigmas.iter())
            .map(|(&y, &s)| (s.abs() / y.max(1e-30)).max(1e-12))
            .collect();
        Weights::Sigma(rel)
    });

    let mut builder = model
        .fit(&params, &ln_e, &ln_eff)
        .weights(weights)
        .solver(TrustRegionLm::default().with_max_iter(200));
    if smoothing_lambda > 0.0 {
        builder = builder.prior(Prior::smoothness_l2(spline.coeffs(), 2, smoothing_lambda));
    }
    let rep = builder.run()?;

    let coeffs: Vec<f64> = spline
        .coeffs()
        .into_iter()
        .map(|id| rep.value(id).unwrap_or(0.0))
        .collect();

    let eval_ln_e: Vec<f64> = eval_energies
        .iter()
        .map(|&e| e.ln().clamp(x_min, x_max))
        .collect();
    let eval_efficiencies: Vec<f64> = if eval_ln_e.is_empty() {
        Vec::new()
    } else {
        rep.eval(&eval_ln_e)?.into_iter().map(f64::exp).collect()
    };

    let confidence_band = if !eval_ln_e.is_empty() && rep.dof > 0 {
        rep.eval_confidence_band(&eval_ln_e, confidence)
            .ok()
            .filter(|(lo, hi)| lo.iter().all(|v| v.is_finite()) && hi.iter().all(|v| v.is_finite()))
            .map(|(lo, hi)| ConfidenceBand {
                x: eval_energies.to_vec(),
                lower: lo.into_iter().map(f64::exp).collect(),
                upper: hi.into_iter().map(f64::exp).collect(),
            })
    } else {
        None
    };

    Ok(PSplineEfficiencyFit {
        knots_ln_e: spline.knots().to_vec(),
        coeffs,
        eval_energies: eval_energies.to_vec(),
        eval_efficiencies,
        confidence_band,
        chisq: rep.chisq,
        r_squared: rep.r_squared,
        dof: rep.dof,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_efficiency_exp_poly_and_exp_atten_recover_exact_parameters() {
        let energies = [60.0_f64, 122.0, 244.0, 344.0, 661.7, 1173.2, 1332.5];
        let true_poly = [-1.2_f64, 0.35, -0.18, 0.012];
        let eff_poly: Vec<f64> = energies
            .iter()
            .map(|&e| {
                let le = e.ln();
                true_poly[3]
                    .mul_add(
                        le.powi(3),
                        (true_poly[2] * le).mul_add(le, true_poly[1].mul_add(le, true_poly[0])),
                    )
                    .exp()
            })
            .collect();

        let fit_poly =
            fit_efficiency_curve(EfficiencySignature::ExpPoly, &energies, &eff_poly, None).unwrap();
        assert_eq!(fit_poly.params.len(), 4);
        for (got, want) in fit_poly.params.iter().zip(true_poly.iter()) {
            assert!((got - want).abs() < 1e-6, "got {got} vs {want}");
        }
        assert!((fit_poly.r_squared - 1.0).abs() < 1e-9);

        let eff_atten: Vec<f64> = energies
            .iter()
            .map(|&e| 0.42 * (-0.0015 * e).exp())
            .collect();
        let fit_atten =
            fit_efficiency_curve(EfficiencySignature::ExpAtten, &energies, &eff_atten, None)
                .unwrap();
        assert!((fit_atten.params[0] - 0.42).abs() < 1e-6);
        assert!((fit_atten.params[1] - 0.0015).abs() < 1e-7);
    }

    #[test]
    fn fit_resolution_k_over_sqrt_e_recovers_exact_constant() {
        let energies = [100.0_f64, 500.0, 1000.0, 1500.0];
        let k_true = 1.8_f64;
        let res_obs: Vec<f64> = energies.iter().map(|e| k_true / e.sqrt()).collect();

        let fit = fit_resolution_curve(ResolutionSignature::KOverSqrtE, &energies, &res_obs, None)
            .unwrap();
        assert_eq!(fit.params.len(), 1);
        assert!((fit.params[0] - k_true).abs() < 1e-9);
        assert!((fit.r_squared - 1.0).abs() < 1e-9);
        assert_eq!(fit.dof, 3);
    }

    #[test]
    fn calibration_curve_fitters_reject_invalid_inputs() {
        assert!(matches!(
            fit_efficiency_curve(
                EfficiencySignature::ExpPoly,
                &[100.0, 200.0],
                &[0.1, 0.05],
                None
            ),
            Err(CalibrationFitError::TooFewPoints { needed: 4, got: 2 })
        ));
        assert!(matches!(
            fit_resolution_curve(ResolutionSignature::KOverSqrtE, &[100.0], &[0.1, 0.2], None),
            Err(CalibrationFitError::LengthMismatch { xs: 1, ys: 2 })
        ));
        assert!(matches!(
            fit_resolution_curve(
                ResolutionSignature::KOverSqrtE,
                &[0.0, 100.0],
                &[0.1, 0.05],
                None
            ),
            Err(CalibrationFitError::InvalidData)
        ));
    }

    #[test]
    fn calibration_confidence_bands_and_pspline_efficiency_fit() {
        let energies = [
            45.0_f64, 60.0, 81.0, 122.0, 244.0, 344.0, 661.7, 1173.2, 1332.5,
        ];
        // Synthetic HPGe-like efficiency curve with a sharp low-energy knee around 100 keV.
        let effs: Vec<f64> = energies
            .iter()
            .map(|&e| {
                let atten = 1.0 - (-((e / 75.0).powi(2))).exp();
                0.08 * atten * (e / 100.0).powf(-0.75)
            })
            .collect();
        let grid = [60.0, 122.0, 661.7, 1332.5];

        let poly = fit_efficiency_curve_with_band(
            EfficiencySignature::ExpPoly,
            &energies,
            &effs,
            None,
            Some(&grid),
            0.95,
        )
        .unwrap();
        let band = poly.confidence_band.expect("95% band should be populated");
        assert_eq!(band.x.len(), grid.len());
        for (lo, hi) in band.lower.iter().zip(band.upper.iter()) {
            assert!(lo <= hi);
        }

        let ps = fit_efficiency_pspline(&energies, &effs, None, &grid, 6, 1e-2, 0.95).unwrap();
        assert_eq!(ps.eval_efficiencies.len(), grid.len());
        assert!(ps.r_squared > 0.99, "r2={}", ps.r_squared);
        for (&got, &want) in ps
            .eval_efficiencies
            .iter()
            .zip([effs[1], effs[3], effs[6], effs[8]].iter())
        {
            assert!((got - want).abs() / want < 0.05, "got {got} vs {want}");
        }
    }
}
