//! Detector efficiency and energy-resolution calibration curve fitting
//! powered by [`rslmfit`].

use rslmfit::models::{BSpline, Exponential, LogPolynomial, PowerLaw};
use rslmfit::{AutoSmoothConfig, FitReport, Model, Prior, SandwichKind, TrustRegionLm, Weights};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::physics_models::{EfficiencySignature, ResolutionSignature};

/// Converged detector calibration curve parameters and goodness-of-fit diagnostics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CalibrationCurveFit {
    /// Best-fit model parameters in the order expected by the curve signature.
    pub params: Vec<f64>,
    /// 1σ parameter standard errors matching [`Self::params`].
    pub param_errs: Vec<f64>,
    /// Small-sample HC3 Huber–White heteroscedasticity-robust 1σ parameter standard errors.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub robust_param_errs: Vec<f64>,
    /// Total weighted sum of squared residuals (`chi²`).
    pub chisq: f64,
    /// Coefficient of determination (`R²`).
    pub r_squared: f64,
    /// Reduced chi-squared (`chi² / dof`), if `dof > 0`.
    pub reduced_chisq: Option<f64>,
    /// Upper-tail chi-squared p-value, if `dof > 0`.
    pub p_value: Option<f64>,
    /// Degrees of freedom (`n_points - n_free_params`).
    pub dof: usize,
    /// Optional pointwise confidence band evaluated on the caller's energy grid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence_band: Option<ConfidenceBand>,
    /// Optional pointwise prediction band (expected scatter of new observations) on the caller's energy grid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prediction_band: Option<ConfidenceBand>,
}

/// Error returned by detector calibration curve fitting.
#[derive(Debug, Error)]
pub enum CalibrationFitError {
    /// Energy, value, or uncertainty slices have unequal lengths.
    #[error("input length mismatch ({xs} energies vs {ys} values)")]
    LengthMismatch {
        /// Number of energy points.
        xs: usize,
        /// Number of values or uncertainty entries.
        ys: usize,
    },
    /// Fewer data points were supplied than the model requires.
    #[error("need at least {needed} data points to fit model, got {got}")]
    TooFewPoints {
        /// Minimum number of points required by the model.
        needed: usize,
        /// Actual number of points supplied.
        got: usize,
    },
    /// Input contains non-finite, non-positive, or degenerate values.
    #[error("calibration inputs must be finite and positive where required")]
    InvalidData,
    /// Nonlinear least-squares solver failed to converge or construct the model.
    #[error("curve fit failed: {0}")]
    Solver(#[from] rslmfit::FitError),
}

/// Pointwise confidence band `(lower, upper)` evaluated on a grid `x`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfidenceBand {
    /// Evaluation coordinates (`keV` or channel indices, depending on the caller).
    pub x: Vec<f64>,
    /// Lower confidence bound at each coordinate in [`Self::x`].
    pub lower: Vec<f64>,
    /// Upper confidence bound at each coordinate in [`Self::x`].
    pub upper: Vec<f64>,
}

/// Penalized cubic B-spline (P-spline) efficiency curve fitted in log-log space.
///
/// Models `ln(eps(ln E)) = sum_k c_k B_{k,3}(ln E)` to capture detectors with a
/// sharp low-energy attenuation knee.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PSplineEfficiencyFit {
    /// Knot vector in `ln(E / keV)` coordinates.
    pub knots_ln_e: Vec<f64>,
    /// Fitted B-spline basis coefficients in log-efficiency space.
    pub coeffs: Vec<f64>,
    /// Query energies (`keV`) at which [`Self::eval_efficiencies`] were evaluated.
    pub eval_energies: Vec<f64>,
    /// Evaluated efficiencies at [`Self::eval_energies`].
    pub eval_efficiencies: Vec<f64>,
    /// Optional pointwise confidence band exponentiated back to efficiency space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence_band: Option<ConfidenceBand>,
    /// Weighted sum of squared residuals in log-efficiency space.
    pub chisq: f64,
    /// Coefficient of determination (`R²`) in log-efficiency space.
    pub r_squared: f64,
    /// Degrees of freedom of the fitted spline.
    pub dof: usize,
    /// Effective degrees of freedom $\operatorname{tr}(\Sigma_{\phi,\text{unscaled}} J_{\text{data}}^T J_{\text{data}})$
    /// under smoothness regularization (strictly less than `coeffs.len()` when `smoothing_lambda > 0`).
    #[serde(default)]
    pub effective_dof: f64,
    /// Active second-difference roughness penalty weight $\lambda \ge 0$ (fixed or REML-selected).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smoothing_lambda: Option<f64>,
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

fn compute_prediction_band(
    report: &FitReport<f64>,
    band_grid: Option<&[f64]>,
    confidence: f64,
) -> Option<ConfidenceBand> {
    let xs = band_grid.filter(|g| !g.is_empty())?;
    let (lower, upper) = report.eval_prediction_band(xs, confidence).ok()?;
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

fn compute_hc3_stderrs(
    report: &FitReport<f64>,
    x: &[f64],
    y: &[f64],
    weights: &Weights,
    param_names: &[&str],
) -> Vec<f64> {
    let Ok(cov_hc3) =
        report.sandwich_covariance_hc(x, y, weights, report.loss(), SandwichKind::Hc3)
    else {
        return Vec::new();
    };
    param_names
        .iter()
        .map(|name| {
            report
                .param_names
                .iter()
                .position(|p| p == name)
                .map_or(0.0, |idx| cov_hc3[(idx, idx)].max(0.0).sqrt())
        })
        .collect()
}

/// Fits an intrinsic efficiency calibration curve for `signature`.
///
/// When `efficiency_sigmas` is `Some(s)`, uses relative uncertainties
/// `s_i / max(eff_i, 1e-30)` for [`EfficiencySignature::ExpPoly`] (matching
/// log-space inverse-variance weighting) and direct `s_i` for
/// [`EfficiencySignature::ExpAtten`].
///
/// # Errors
///
/// - Returns [`CalibrationFitError::LengthMismatch`] if input slices differ in length.
/// - Returns [`CalibrationFitError::TooFewPoints`] if fewer points are supplied than
///   `signature.expected_params()`.
/// - Returns [`CalibrationFitError::InvalidData`] if any energy or efficiency is
///   non-finite or non-positive.
/// - Returns [`CalibrationFitError::Solver`] if the nonlinear least-squares solver fails.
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

/// Fits an intrinsic efficiency calibration curve and optionally evaluates a confidence band.
///
/// Evaluates the pointwise band on `band_grid` at coverage `confidence` (e.g., `0.95`).
///
/// # Errors
///
/// - Returns [`CalibrationFitError::LengthMismatch`] if input slices differ in length.
/// - Returns [`CalibrationFitError::TooFewPoints`] if fewer points are supplied than
///   `signature.expected_params()`.
/// - Returns [`CalibrationFitError::InvalidData`] if any energy or efficiency is
///   non-finite or non-positive.
/// - Returns [`CalibrationFitError::Solver`] if the nonlinear least-squares solver fails.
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
                .weights(weights.clone())
                .solver(TrustRegionLm::default().with_max_iter(200))
                .run()?;

            let fitted_params: Vec<f64> = (0..4)
                .map(|k| rep.value(comp.coeff(k)).unwrap_or(0.0))
                .collect();
            let fitted_errs: Vec<f64> = (0..4)
                .map(|k| rep.stderr(comp.coeff(k)).unwrap_or(0.0))
                .collect();
            let coeff_ids: Vec<_> = (0..4).map(|k| comp.coeff(k)).collect();
            let coeff_refs: Vec<&str> = coeff_ids.iter().map(|id| id.as_str()).collect();
            let robust_param_errs =
                compute_hc3_stderrs(&rep, energies_kev, efficiencies, &weights, &coeff_refs);

            let confidence_band = compute_band(&rep, band_grid, confidence);
            let prediction_band = compute_prediction_band(&rep, band_grid, confidence);

            Ok(CalibrationCurveFit {
                params: fitted_params,
                param_errs: fitted_errs,
                robust_param_errs,
                chisq: rep.chisq,
                r_squared: rep.r_squared,
                reduced_chisq: rep.reduced_chisq,
                p_value: rep.p_value,
                dof: rep.dof,
                confidence_band,
                prediction_band,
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
                .weights(weights.clone())
                .solver(TrustRegionLm::default().with_max_iter(200))
                .run()?;

            let robust_param_errs = compute_hc3_stderrs(
                &rep,
                energies_kev,
                efficiencies,
                &weights,
                &[comp.amplitude().as_str(), comp.decay().as_str()],
            );
            let confidence_band = compute_band(&rep, band_grid, confidence);
            let prediction_band = compute_prediction_band(&rep, band_grid, confidence);

            Ok(CalibrationCurveFit {
                params: vec![
                    rep.value(comp.amplitude()).unwrap_or(0.0),
                    rep.value(comp.decay()).unwrap_or(0.0),
                ],
                param_errs: vec![
                    rep.stderr(comp.amplitude()).unwrap_or(0.0),
                    rep.stderr(comp.decay()).unwrap_or(0.0),
                ],
                robust_param_errs,
                chisq: rep.chisq,
                r_squared: rep.r_squared,
                reduced_chisq: rep.reduced_chisq,
                p_value: rep.p_value,
                dof: rep.dof,
                confidence_band,
                prediction_band,
            })
        }
    }
}

/// Fits a penalized cubic B-spline (P-spline) efficiency curve in log-log space.
///
/// Uses `rslmfit::models::BSpline` with a second-difference roughness prior
/// (`Prior::smoothness_l2`). Requires at least 4 positive `(energy, efficiency)`
/// points; `n_basis` is clamped to `[4, energies_kev.len().min(12)]`, and
/// `smoothing_lambda >= 0` controls regularization strength.
///
/// # Errors
///
/// - Returns [`CalibrationFitError::LengthMismatch`] if `energies_kev`,
///   `efficiencies`, or `efficiency_sigmas` (when `Some`) differ in length.
/// - Returns [`CalibrationFitError::TooFewPoints`] if fewer than 4 points are provided.
/// - Returns [`CalibrationFitError::InvalidData`] if any energy/efficiency is
///   non-finite or non-positive, if `smoothing_lambda` is negative or non-finite,
///   or if all energies are identical (`x_min >= x_max`).
/// - Returns [`CalibrationFitError::Solver`] if B-spline construction, fitting,
///   or evaluation fails.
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

    // INVARIANT: A cubic B-spline requires at least 4 basis functions. When smoothness
    // regularization is active (`smoothing_lambda > 0`), `rslmfit 0.3` supports dense
    // P-splines with `k > n` via augmented QR/SVD; without regularization `k <= n`.
    let k = if smoothing_lambda > 0.0 {
        n_basis.clamp(4, 16)
    } else {
        n_basis.clamp(4, n.min(12))
    };
    let spline = BSpline::cubic_uniform("ps_", x_min, x_max, k)?;
    let model = Model::from(spline.clone());
    let mut params = model.make_params()?;
    model.guess(&ln_e, &ln_eff, &mut params);

    // NOTE: Propagate linear efficiency sigma into log-efficiency space via d(ln y) = dy / y.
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

    // INVARIANT: Clamp query coordinates to the spline knot support [x_min, x_max]
    // because cubic B-splines evaluate to zero outside their boundary knots.
    let eval_ln_e: Vec<f64> = eval_energies
        .iter()
        .map(|&e| e.ln().clamp(x_min, x_max))
        .collect();
    let eval_efficiencies: Vec<f64> = if eval_ln_e.is_empty() {
        Vec::new()
    } else {
        rep.eval(&eval_ln_e)?.into_iter().map(f64::exp).collect()
    };

    let has_band_dof = rep.dof > 0
        || (smoothing_lambda > 0.0 && (n as f64) > rep.effective_dof + 0.5);
    let confidence_band = if !eval_ln_e.is_empty() && has_band_dof {
        let band = if rep.dof > 0 {
            rep.eval_confidence_band(&eval_ln_e, confidence).ok()
        } else {
            // For penalized k >= N splines where raw dof == 0, compute the exact two-sided
            // normal critical value via Newton inversion of `rslmfit::special::erf`.
            let target = confidence.clamp(1e-6, 1.0 - 1e-12);
            let mut z = 1.959_963_984_540_054_f64;
            let inv_sqrt_2 = std::f64::consts::FRAC_1_SQRT_2;
            let two_over_sqrt_pi = std::f64::consts::FRAC_2_SQRT_PI;
            for _ in 0..8 {
                let u = z * inv_sqrt_2;
                let f = rslmfit::special::erf(u) - target;
                let df = two_over_sqrt_pi * (-u * u).exp() * inv_sqrt_2;
                if df <= 1e-30 {
                    break;
                }
                z = (z - f / df).max(0.0);
            }
            rep.eval_uncertainty_band(&eval_ln_e, z).ok()
        };
        band.filter(|(lo, hi)| lo.iter().all(|v| v.is_finite()) && hi.iter().all(|v| v.is_finite()))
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
        effective_dof: rep.effective_dof,
        smoothing_lambda: Some(smoothing_lambda),
    })
}

/// Fits a penalized cubic B-spline (P-spline) efficiency curve in log-log space with
/// automatic Wood & Fasiolo (2017) Fellner–Schall Restricted Maximum Likelihood (`REML`)
/// smoothing-parameter selection (`FitBuilder::fit_auto_smooth`).
///
/// Eliminates manual tuning of `smoothing_lambda` across detectors and source counts while
/// supporting overparameterized (`n_basis >= energies_kev.len()`) knot grids.
///
/// # Errors
///
/// - Returns [`CalibrationFitError::LengthMismatch`] if `energies_kev`,
///   `efficiencies`, or `efficiency_sigmas` (when `Some`) differ in length.
/// - Returns [`CalibrationFitError::TooFewPoints`] if fewer than 4 points are provided.
/// - Returns [`CalibrationFitError::InvalidData`] if any energy/efficiency is
///   non-finite or non-positive, or if all energies are identical (`x_min >= x_max`).
/// - Returns [`CalibrationFitError::Solver`] if B-spline construction, REML fitting,
///   or evaluation fails.
pub fn fit_efficiency_pspline_auto(
    energies_kev: &[f64],
    efficiencies: &[f64],
    efficiency_sigmas: Option<&[f64]>,
    eval_energies: &[f64],
    n_basis: usize,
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

    let k = n_basis.clamp(4, 16);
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

    let auto_rep = model
        .fit(&params, &ln_e, &ln_eff)
        .weights(weights)
        .prior(Prior::smoothness_l2(spline.coeffs(), 2, 1.0))
        .solver(TrustRegionLm::default().with_max_iter(200))
        .fit_auto_smooth(&AutoSmoothConfig::default())?;

    let selected_lambda = auto_rep.lambdas.first().copied().unwrap_or(1.0);
    let rep = auto_rep.report;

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

    let has_band_dof = rep.dof > 0 || (n as f64) > rep.effective_dof + 0.5;
    let confidence_band = if !eval_ln_e.is_empty() && has_band_dof {
        let band = if rep.dof > 0 {
            rep.eval_confidence_band(&eval_ln_e, confidence).ok()
        } else {
            let target = confidence.clamp(1e-6, 1.0 - 1e-12);
            let mut z = 1.959_963_984_540_054_f64;
            let inv_sqrt_2 = std::f64::consts::FRAC_1_SQRT_2;
            let two_over_sqrt_pi = std::f64::consts::FRAC_2_SQRT_PI;
            for _ in 0..8 {
                let u = z * inv_sqrt_2;
                let f = rslmfit::special::erf(u) - target;
                let df = two_over_sqrt_pi * (-u * u).exp() * inv_sqrt_2;
                if df <= 1e-30 {
                    break;
                }
                z = (z - f / df).max(0.0);
            }
            rep.eval_uncertainty_band(&eval_ln_e, z).ok()
        };
        band.filter(|(lo, hi)| lo.iter().all(|v| v.is_finite()) && hi.iter().all(|v| v.is_finite()))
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
        effective_dof: rep.effective_dof,
        smoothing_lambda: Some(selected_lambda),
    })
}

/// Fits an energy-resolution calibration curve for `signature`.
///
/// # Errors
///
/// - Returns [`CalibrationFitError::LengthMismatch`] if input slices differ in length.
/// - Returns [`CalibrationFitError::TooFewPoints`] if fewer points are supplied than
///   `signature.expected_params()`.
/// - Returns [`CalibrationFitError::InvalidData`] if any energy or resolution is
///   non-finite or non-positive.
/// - Returns [`CalibrationFitError::Solver`] if the nonlinear least-squares solver fails.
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

/// Fits an energy-resolution calibration curve and optionally evaluates a confidence band.
///
/// Evaluates the pointwise band on `band_grid` at coverage `confidence` (e.g., `0.95`).
///
/// # Errors
///
/// - Returns [`CalibrationFitError::LengthMismatch`] if input slices differ in length.
/// - Returns [`CalibrationFitError::TooFewPoints`] if fewer points are supplied than
///   `signature.expected_params()`.
/// - Returns [`CalibrationFitError::InvalidData`] if any energy or resolution is
///   non-finite or non-positive.
/// - Returns [`CalibrationFitError::Solver`] if the nonlinear least-squares solver fails.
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
                .weights(weights.clone())
                .solver(TrustRegionLm::default().with_max_iter(200))
                .run()?;

            let robust_param_errs = compute_hc3_stderrs(
                &rep,
                energies_kev,
                resolutions,
                &weights,
                &[pw.amplitude().as_str()],
            );
            let confidence_band = compute_band(&rep, band_grid, confidence);
            let prediction_band = compute_prediction_band(&rep, band_grid, confidence);

            Ok(CalibrationCurveFit {
                params: vec![rep.value(pw.amplitude()).unwrap_or(0.0)],
                param_errs: vec![rep.stderr(pw.amplitude()).unwrap_or(0.0)],
                robust_param_errs,
                chisq: rep.chisq,
                r_squared: rep.r_squared,
                reduced_chisq: rep.reduced_chisq,
                p_value: rep.p_value,
                dof: rep.dof,
                confidence_band,
                prediction_band,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn rslmfit_03_pspline_edf_overparameterized_prediction_band_and_hc3() {
        // 1. Dense P-spline with k = 12 basis functions on N = 8 calibration points (k > N)
        let energies = [45.0_f64, 60.0, 81.0, 122.0, 244.0, 344.0, 661.7, 1332.5];
        let effs: Vec<f64> = energies
            .iter()
            .map(|&e| {
                let atten = 1.0 - (-((e / 75.0).powi(2))).exp();
                0.08 * atten * (e / 100.0).powf(-0.75)
            })
            .collect();
        let grid = [60.0, 122.0, 661.7, 1332.5];

        let ps = fit_efficiency_pspline(&energies, &effs, None, &grid, 12, 2.0, 0.95).unwrap();
        assert_eq!(ps.coeffs.len(), 12);
        assert!(
            ps.effective_dof > 1.0 && ps.effective_dof < (energies.len() as f64),
            "expected 1 < effective_dof < N ({}), got {}",
            energies.len(),
            ps.effective_dof
        );
        assert!(ps.confidence_band.is_some());

        // 2. Prediction band & HC3 robust SEs on noisy resolution curve
        let res_e = [100.0_f64, 250.0, 500.0, 800.0, 1173.2, 1332.5];
        let res_y: Vec<f64> = res_e
            .iter()
            .enumerate()
            .map(|(i, &e)| 1.8 / e.sqrt() + if i % 2 == 0 { 0.004 } else { -0.004 })
            .collect();
        let res_fit = fit_resolution_curve_with_band(
            ResolutionSignature::KOverSqrtE,
            &res_e,
            &res_y,
            None,
            Some(&res_e),
            0.95,
        )
        .unwrap();
        assert_eq!(res_fit.robust_param_errs.len(), 1);
        assert!(res_fit.robust_param_errs[0].is_finite() && res_fit.robust_param_errs[0] > 0.0);
        let cb = res_fit.confidence_band.as_ref().unwrap();
        let pb = res_fit.prediction_band.as_ref().unwrap();
        for i in 0..res_e.len() {
            assert!(pb.upper[i] >= cb.upper[i]);
            assert!(pb.lower[i] <= cb.lower[i]);
        }

        // 3. Wood & Fasiolo (2017) Fellner-Schall REML auto-smoothed P-spline (k = 12 > N = 8)
        let ps_auto = fit_efficiency_pspline_auto(&energies, &effs, None, &grid, 12, 0.95).unwrap();
        assert_eq!(ps_auto.coeffs.len(), 12);
        let lam = ps_auto.smoothing_lambda.unwrap();
        assert!(lam.is_finite() && lam > 0.0);
        assert!(
            ps_auto.effective_dof > 1.5 && ps_auto.effective_dof < (energies.len() as f64),
            "auto-smoothed REML EDF should lie strictly between 1.5 and N: {}",
            ps_auto.effective_dof
        );
        assert!(ps_auto.confidence_band.is_some());
    }
}
