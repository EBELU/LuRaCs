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
    /// Total weighted sum of squared residuals (`chi²`).
    pub chisq: f64,
    /// Optional pointwise confidence band evaluated on the caller's energy grid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence_band: Option<ConfidenceBand>,
    /// Degrees of freedom (`n_points - n_free_params`).
    pub dof: usize,
    /// Upper-tail chi-squared p-value, if `dof > 0`.
    pub p_value: Option<f64>,
    /// 1σ parameter standard errors matching [`Self::params`].
    pub param_errs: Vec<f64>,
    /// Best-fit model parameters in the order expected by the curve signature.
    pub params: Vec<f64>,
    /// Optional pointwise prediction band (expected scatter of new observations) on the caller's energy grid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prediction_band: Option<ConfidenceBand>,
    /// Coefficient of determination (`R²`).
    pub r_squared: f64,
    /// Reduced chi-squared (`chi² / dof`), if `dof > 0`.
    pub reduced_chisq: Option<f64>,
    /// Small-sample HC3 Huber–White heteroscedasticity-robust 1σ parameter standard errors.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub robust_param_errs: Vec<f64>,
}

/// Error returned by detector calibration curve fitting.
#[derive(Debug, Error)]
pub enum CalibrationFitError {
    /// Input contains non-finite, non-positive, or degenerate values.
    #[error("calibration inputs must be finite and positive where required")]
    InvalidData,
    /// Energy, value, or uncertainty slices have unequal lengths.
    #[error("input length mismatch ({xs} energies vs {ys} values)")]
    LengthMismatch {
        /// Number of energy points.
        xs: usize,
        /// Number of values or uncertainty entries.
        ys: usize,
    },
    /// Nonlinear least-squares solver failed to converge or construct the model.
    #[error("curve fit failed: {0}")]
    Solver(#[from] rslmfit::FitError),
    /// Fewer data points were supplied than the model requires.
    #[error("need at least {needed} data points to fit model, got {got}")]
    TooFewPoints {
        /// Actual number of points supplied.
        got: usize,
        /// Minimum number of points required by the model.
        needed: usize,
    },
}

/// Pointwise confidence band `(lower, upper)` evaluated on a grid `x`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfidenceBand {
    /// Lower confidence bound at each coordinate in [`Self::x`].
    pub lower: Vec<f64>,
    /// Upper confidence bound at each coordinate in [`Self::x`].
    pub upper: Vec<f64>,
    /// Evaluation coordinates (`keV` or channel indices, depending on the caller).
    pub x: Vec<f64>,
}

/// Penalized cubic B-spline (P-spline) efficiency curve fitted in log-log space.
///
/// Models `ln(eps(ln E)) = sum_k c_k B_{k,3}(ln E)` to capture detectors with a
/// sharp low-energy attenuation knee.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PSplineEfficiencyFit {
    /// Weighted sum of squared residuals in log-efficiency space.
    pub chisq: f64,
    /// Fitted B-spline basis coefficients in log-efficiency space.
    pub coeffs: Vec<f64>,
    /// Optional pointwise confidence band exponentiated back to efficiency space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence_band: Option<ConfidenceBand>,
    /// Degrees of freedom of the fitted spline.
    pub dof: usize,
    /// Effective degrees of freedom $\operatorname{tr}(\Sigma_{\phi,\text{unscaled}} J_{\text{data}}^T J_{\text{data}})$
    /// under smoothness regularization (strictly less than `coeffs.len()` when `smoothing_lambda > 0`).
    #[serde(default)]
    pub effective_dof: f64,
    /// Evaluated efficiencies at [`Self::eval_energies`].
    pub eval_efficiencies: Vec<f64>,
    /// Query energies (`keV`) at which [`Self::eval_efficiencies`] were evaluated.
    pub eval_energies: Vec<f64>,
    /// Knot vector in `ln(E / keV)` coordinates.
    pub knots_ln_e: Vec<f64>,
    /// Coefficient of determination (`R²`) in log-efficiency space.
    pub r_squared: f64,
    /// Active second-difference roughness penalty weight $\lambda \ge 0$ (fixed or REML-selected).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smoothing_lambda: Option<f64>,
}

#[inline]
fn usize_to_f64(val: usize) -> f64 {
    f64::from(u32::try_from(val).unwrap_or(u32::MAX))
}

fn validate_positive_inputs(
    energies_kev: &[f64],
    values: &[f64],
    sigmas: Option<&[f64]>,
    needed: usize,
) -> Result<(), CalibrationFitError> {
    let n = energies_kev.len();
    if n != values.len() {
        return Err(CalibrationFitError::LengthMismatch {
            xs: n,
            ys: values.len(),
        });
    }
    if let Some(sigma_slice) = sigmas
        && sigma_slice.len() != n
    {
        return Err(CalibrationFitError::LengthMismatch {
            xs: n,
            ys: sigma_slice.len(),
        });
    }
    if n < needed {
        return Err(CalibrationFitError::TooFewPoints { got: n, needed });
    }
    if energies_kev
        .iter()
        .any(|val| !val.is_finite() || *val <= 0.0_f64)
        || values.iter().any(|val| !val.is_finite() || *val <= 0.0_f64)
    {
        return Err(CalibrationFitError::InvalidData);
    }
    Ok(())
}

fn relative_log_weights(efficiencies: &[f64], efficiency_sigmas: Option<&[f64]>) -> Weights {
    efficiency_sigmas.map_or(Weights::Unweighted, |sigmas| {
        let rel: Vec<f64> = efficiencies
            .iter()
            .zip(sigmas.iter())
            .map(|(&eff, &sigma)| (sigma.abs() / eff.max(1e-30)).max(1e-12))
            .collect();
        Weights::Sigma(rel)
    })
}

fn compute_band(
    report: &FitReport<f64>,
    band_grid: Option<&[f64]>,
    confidence: f64,
) -> Option<ConfidenceBand> {
    let xs = band_grid.filter(|grid| !grid.is_empty())?;
    let (lower, upper) = report.eval_confidence_band(xs, confidence).ok()?;
    (lower.iter().all(|val| val.is_finite()) && upper.iter().all(|val| val.is_finite())).then(
        || ConfidenceBand {
            lower,
            upper,
            x: xs.to_vec(),
        },
    )
}

fn compute_prediction_band(
    report: &FitReport<f64>,
    band_grid: Option<&[f64]>,
    confidence: f64,
) -> Option<ConfidenceBand> {
    let xs = band_grid.filter(|grid| !grid.is_empty())?;
    let (lower, upper) = report.eval_prediction_band(xs, confidence).ok()?;
    (lower.iter().all(|val| val.is_finite()) && upper.iter().all(|val| val.is_finite())).then(
        || ConfidenceBand {
            lower,
            upper,
            x: xs.to_vec(),
        },
    )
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
                .position(|param| param == name)
                .and_then(|idx| cov_hc3.get((idx, idx)).copied())
                .map_or(0.0_f64, |diag| diag.max(0.0_f64).sqrt())
        })
        .collect()
}

fn normal_critical_value(confidence: f64) -> f64 {
    let target = confidence.clamp(1e-6, 1.0 - 1e-12);
    let mut z = 1.959_963_984_540_054_f64;
    let inv_sqrt_2 = std::f64::consts::FRAC_1_SQRT_2;
    let two_over_sqrt_pi = std::f64::consts::FRAC_2_SQRT_PI;
    for _ in 0_i32..8_i32 {
        let scaled = z * inv_sqrt_2;
        let residual = rslmfit::special::erf(scaled) - target;
        let deriv = two_over_sqrt_pi * (-scaled * scaled).exp() * inv_sqrt_2;
        if deriv <= 1e-30_f64 {
            break;
        }
        z = (z - residual / deriv).max(0.0);
    }
    z
}

fn eval_pspline_band(
    rep: &FitReport<f64>,
    eval_ln_e: &[f64],
    eval_energies: &[f64],
    point_count: usize,
    has_smoothing: bool,
    confidence: f64,
) -> Option<ConfidenceBand> {
    let has_band_dof =
        rep.dof > 0 || (has_smoothing && usize_to_f64(point_count) > rep.effective_dof + 0.5_f64);
    if eval_ln_e.is_empty() || !has_band_dof {
        return None;
    }

    let band = if rep.dof > 0 {
        rep.eval_confidence_band(eval_ln_e, confidence).ok()
    } else {
        // For penalized k >= N splines where raw dof == 0, compute the exact two-sided
        // normal critical value via Newton inversion of `rslmfit::special::erf`.
        rep.eval_uncertainty_band(eval_ln_e, normal_critical_value(confidence))
            .ok()
    };

    band.filter(|(lo, hi)| {
        lo.iter().all(|val| val.is_finite()) && hi.iter().all(|val| val.is_finite())
    })
    .map(|(lo, hi)| ConfidenceBand {
        lower: lo.into_iter().map(f64::exp).collect(),
        upper: hi.into_iter().map(f64::exp).collect(),
        x: eval_energies.to_vec(),
    })
}

fn fit_exp_poly_efficiency(
    energies_kev: &[f64],
    efficiencies: &[f64],
    efficiency_sigmas: Option<&[f64]>,
    band_grid: Option<&[f64]>,
    confidence: f64,
) -> Result<CalibrationCurveFit, CalibrationFitError> {
    let comp = LogPolynomial::new("eff_", 3);
    let model = Model::from(comp.clone());
    let mut params = model.make_params()?;
    model.guess(energies_kev, efficiencies, &mut params);

    let weights = relative_log_weights(efficiencies, efficiency_sigmas);
    let rep = model
        .fit(&params, energies_kev, efficiencies)
        .weights(weights.clone())
        .solver(TrustRegionLm::default().with_max_iter(200))
        .run()?;

    let fitted_params: Vec<f64> = (0..4)
        .map(|deg_idx| rep.value(comp.coeff(deg_idx)).unwrap_or(0.0_f64))
        .collect();
    let fitted_errs: Vec<f64> = (0..4)
        .map(|deg_idx| rep.stderr(comp.coeff(deg_idx)).unwrap_or(0.0_f64))
        .collect();
    let coeff_ids: Vec<_> = (0..4).map(|deg_idx| comp.coeff(deg_idx)).collect();
    let coeff_refs: Vec<&str> = coeff_ids.iter().map(rslmfit::ParamId::as_str).collect();
    let robust_param_errs =
        compute_hc3_stderrs(&rep, energies_kev, efficiencies, &weights, &coeff_refs);

    Ok(CalibrationCurveFit {
        chisq: rep.chisq,
        confidence_band: compute_band(&rep, band_grid, confidence),
        dof: rep.dof,
        p_value: rep.p_value,
        param_errs: fitted_errs,
        params: fitted_params,
        prediction_band: compute_prediction_band(&rep, band_grid, confidence),
        r_squared: rep.r_squared,
        reduced_chisq: rep.reduced_chisq,
        robust_param_errs,
    })
}

fn fit_exp_atten_efficiency(
    energies_kev: &[f64],
    efficiencies: &[f64],
    efficiency_sigmas: Option<&[f64]>,
    band_grid: Option<&[f64]>,
    confidence: f64,
) -> Result<CalibrationCurveFit, CalibrationFitError> {
    let comp = Exponential::new("eff_");
    let model = Model::from(comp.clone());
    let mut params = model.make_params()?;
    model.guess(energies_kev, efficiencies, &mut params);

    let weights = efficiency_sigmas.map_or(Weights::Unweighted, |sigmas| {
        Weights::Sigma(sigmas.iter().map(|&sigma| sigma.abs().max(1e-12)).collect())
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

    Ok(CalibrationCurveFit {
        chisq: rep.chisq,
        confidence_band: compute_band(&rep, band_grid, confidence),
        dof: rep.dof,
        p_value: rep.p_value,
        param_errs: vec![
            rep.stderr(comp.amplitude()).unwrap_or(0.0),
            rep.stderr(comp.decay()).unwrap_or(0.0),
        ],
        params: vec![
            rep.value(comp.amplitude()).unwrap_or(0.0),
            rep.value(comp.decay()).unwrap_or(0.0),
        ],
        prediction_band: compute_prediction_band(&rep, band_grid, confidence),
        r_squared: rep.r_squared,
        reduced_chisq: rep.reduced_chisq,
        robust_param_errs,
    })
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
    validate_positive_inputs(
        energies_kev,
        efficiencies,
        efficiency_sigmas,
        signature.expected_params(),
    )?;

    match signature {
        EfficiencySignature::ExpPoly => fit_exp_poly_efficiency(
            energies_kev,
            efficiencies,
            efficiency_sigmas,
            band_grid,
            confidence,
        ),
        EfficiencySignature::ExpAtten => fit_exp_atten_efficiency(
            energies_kev,
            efficiencies,
            efficiency_sigmas,
            band_grid,
            confidence,
        ),
    }
}

fn prepare_pspline_log_data(
    energies_kev: &[f64],
    efficiencies: &[f64],
    efficiency_sigmas: Option<&[f64]>,
    eval_energies: &[f64],
) -> Result<(Vec<f64>, Vec<f64>, f64, f64), CalibrationFitError> {
    validate_positive_inputs(energies_kev, efficiencies, efficiency_sigmas, 4)?;
    if eval_energies
        .iter()
        .any(|val| !val.is_finite() || *val <= 0.0_f64)
    {
        return Err(CalibrationFitError::InvalidData);
    }

    let ln_e: Vec<f64> = energies_kev.iter().map(|&energy| energy.ln()).collect();
    let ln_eff: Vec<f64> = efficiencies.iter().map(|&eff| eff.ln()).collect();
    let x_min = ln_e.iter().copied().fold(f64::INFINITY, f64::min);
    let x_max = ln_e.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if x_min >= x_max {
        return Err(CalibrationFitError::InvalidData);
    }
    Ok((ln_e, ln_eff, x_min, x_max))
}

fn build_pspline_result(
    spline: &BSpline,
    rep: &FitReport<f64>,
    eval_energies: &[f64],
    bounds: (f64, f64),
    point_count: usize,
    smoothing_lambda: f64,
    confidence: f64,
) -> Result<PSplineEfficiencyFit, CalibrationFitError> {
    let (x_min, x_max) = bounds;
    let coeffs: Vec<f64> = spline
        .coeffs()
        .into_iter()
        .map(|id| rep.value(id).unwrap_or(0.0_f64))
        .collect();

    // INVARIANT: Clamp query coordinates to the spline knot support [x_min, x_max]
    // because cubic B-splines evaluate to zero outside their boundary knots.
    let eval_ln_e: Vec<f64> = eval_energies
        .iter()
        .map(|&energy| energy.ln().clamp(x_min, x_max))
        .collect();
    let eval_efficiencies: Vec<f64> = if eval_ln_e.is_empty() {
        Vec::new()
    } else {
        rep.eval(&eval_ln_e)?.into_iter().map(f64::exp).collect()
    };

    let confidence_band = eval_pspline_band(
        rep,
        &eval_ln_e,
        eval_energies,
        point_count,
        smoothing_lambda > 0.0_f64,
        confidence,
    );

    Ok(PSplineEfficiencyFit {
        chisq: rep.chisq,
        coeffs,
        confidence_band,
        dof: rep.dof,
        effective_dof: rep.effective_dof,
        eval_efficiencies,
        eval_energies: eval_energies.to_vec(),
        knots_ln_e: spline.knots().to_vec(),
        r_squared: rep.r_squared,
        smoothing_lambda: Some(smoothing_lambda),
    })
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
    if !smoothing_lambda.is_finite() || smoothing_lambda < 0.0_f64 {
        return Err(CalibrationFitError::InvalidData);
    }

    let (ln_e, ln_eff, x_min, x_max) =
        prepare_pspline_log_data(energies_kev, efficiencies, efficiency_sigmas, eval_energies)?;
    let n = energies_kev.len();

    // INVARIANT: A cubic B-spline requires at least 4 basis functions. When smoothness
    // regularization is active (`smoothing_lambda > 0`), `rslmfit 0.3` supports dense
    // P-splines with `k > n` via augmented QR/SVD; without regularization `k <= n`.
    let basis_count = if smoothing_lambda > 0.0_f64 {
        n_basis.clamp(4, 16)
    } else {
        n_basis.clamp(4, n.min(12))
    };
    let spline = BSpline::cubic_uniform("ps_", x_min, x_max, basis_count)?;
    let model = Model::from(spline.clone());
    let mut params = model.make_params()?;
    model.guess(&ln_e, &ln_eff, &mut params);

    // NOTE: Propagate linear efficiency sigma into log-efficiency space via d(ln y) = dy / y.
    let weights = relative_log_weights(efficiencies, efficiency_sigmas);
    let mut builder = model
        .fit(&params, &ln_e, &ln_eff)
        .weights(weights)
        .solver(TrustRegionLm::default().with_max_iter(200));
    if smoothing_lambda > 0.0_f64 {
        builder = builder.prior(Prior::smoothness_l2(spline.coeffs(), 2, smoothing_lambda));
    }
    let rep = builder.run()?;

    build_pspline_result(
        &spline,
        &rep,
        eval_energies,
        (x_min, x_max),
        n,
        smoothing_lambda,
        confidence,
    )
}

/// Fits a penalized cubic B-spline efficiency curve with automatic REML smoothing selection.
///
/// Uses Wood & Fasiolo (2017) Fellner–Schall Restricted Maximum Likelihood (`REML`)
/// via `FitBuilder::fit_auto_smooth`, eliminating manual tuning of `smoothing_lambda`
/// across detectors and source counts while supporting overparameterized
/// (`n_basis >= energies_kev.len()`) knot grids.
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
    let (ln_e, ln_eff, x_min, x_max) =
        prepare_pspline_log_data(energies_kev, efficiencies, efficiency_sigmas, eval_energies)?;

    let basis_count = n_basis.clamp(4, 16);
    let spline = BSpline::cubic_uniform("ps_", x_min, x_max, basis_count)?;
    let model = Model::from(spline.clone());
    let mut params = model.make_params()?;
    model.guess(&ln_e, &ln_eff, &mut params);

    let weights = relative_log_weights(efficiencies, efficiency_sigmas);
    let auto_rep = model
        .fit(&params, &ln_e, &ln_eff)
        .weights(weights)
        .prior(Prior::smoothness_l2(spline.coeffs(), 2, 1.0))
        .solver(TrustRegionLm::default().with_max_iter(200))
        .fit_auto_smooth(&AutoSmoothConfig::default())?;

    let selected_lambda = auto_rep.lambdas.first().copied().unwrap_or(1.0_f64);
    build_pspline_result(
        &spline,
        &auto_rep.report,
        eval_energies,
        (x_min, x_max),
        energies_kev.len(),
        selected_lambda,
        confidence,
    )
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
    validate_positive_inputs(
        energies_kev,
        resolutions,
        resolution_sigmas,
        signature.expected_params(),
    )?;

    let weights = resolution_sigmas.map_or(Weights::Unweighted, |sigmas| {
        Weights::Sigma(sigmas.iter().map(|&sigma| sigma.abs().max(1e-12)).collect())
    });

    match signature {
        ResolutionSignature::KOverSqrtE => {
            let pw = PowerLaw::new("res_");
            let model = Model::from(pw.clone());
            let mut params = model.make_params()?;
            let k_seed = energies_kev
                .iter()
                .zip(resolutions.iter())
                .map(|(&energy, &res)| res * energy.sqrt())
                .sum::<f64>()
                / usize_to_f64(energies_kev.len());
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

            Ok(CalibrationCurveFit {
                chisq: rep.chisq,
                confidence_band: compute_band(&rep, band_grid, confidence),
                dof: rep.dof,
                p_value: rep.p_value,
                param_errs: vec![rep.stderr(pw.amplitude()).unwrap_or(0.0)],
                params: vec![rep.value(pw.amplitude()).unwrap_or(0.0)],
                prediction_band: compute_prediction_band(&rep, band_grid, confidence),
                r_squared: rep.r_squared,
                reduced_chisq: rep.reduced_chisq,
                robust_param_errs,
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
            45.0_f64,
            60.0_f64,
            81.0_f64,
            122.0_f64,
            244.0_f64,
            344.0_f64,
            661.7_f64,
            1_173.2_f64,
            1_332.5_f64,
        ];
        // Synthetic HPGe-like efficiency curve with a sharp low-energy knee around 100 keV.
        let effs: Vec<f64> = energies
            .iter()
            .map(|&energy| {
                let atten = 1.0_f64 - (-((energy / 75.0).powi(2))).exp();
                0.08_f64 * atten * (energy / 100.0).powf(-0.75)
            })
            .collect();
        let grid = [60.0_f64, 122.0_f64, 661.7_f64, 1_332.5_f64];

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
        assert!(ps.r_squared > 0.99_f64, "r2={}", ps.r_squared);
        let expected_pts = [
            effs.get(1).copied().unwrap(),
            effs.get(3).copied().unwrap(),
            effs.get(6).copied().unwrap(),
            effs.get(8).copied().unwrap(),
        ];
        for (&got, &want) in ps.eval_efficiencies.iter().zip(expected_pts.iter()) {
            assert!((got - want).abs() / want < 0.05_f64, "got {got} vs {want}");
        }
    }

    #[test]
    fn calibration_curve_fitters_reject_invalid_inputs() {
        assert!(matches!(
            fit_efficiency_curve(
                EfficiencySignature::ExpPoly,
                &[100.0_f64, 200.0_f64],
                &[0.1_f64, 0.05_f64],
                None
            ),
            Err(CalibrationFitError::TooFewPoints { got: 2, needed: 4 })
        ));
        assert!(matches!(
            fit_resolution_curve(
                ResolutionSignature::KOverSqrtE,
                &[100.0_f64],
                &[0.1_f64, 0.2_f64],
                None
            ),
            Err(CalibrationFitError::LengthMismatch { xs: 1, ys: 2 })
        ));
        assert!(matches!(
            fit_resolution_curve(
                ResolutionSignature::KOverSqrtE,
                &[0.0_f64, 100.0_f64],
                &[0.1_f64, 0.05_f64],
                None
            ),
            Err(CalibrationFitError::InvalidData)
        ));
    }

    #[test]
    fn fit_efficiency_exp_poly_and_exp_atten_recover_exact_parameters() {
        let energies = [
            60.0_f64,
            122.0_f64,
            244.0_f64,
            344.0_f64,
            661.7_f64,
            1_173.2_f64,
            1_332.5_f64,
        ];
        let true_poly = [-1.2_f64, 0.35_f64, -0.18_f64, 0.012_f64];
        let eff_poly: Vec<f64> = energies
            .iter()
            .map(|&energy| {
                let le = energy.ln();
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
            assert!((got - want).abs() < 1e-6_f64, "got {got} vs {want}");
        }
        assert!((fit_poly.r_squared - 1.0).abs() < 1e-9_f64);

        let eff_atten: Vec<f64> = energies
            .iter()
            .map(|&energy| 0.42_f64 * (-0.0015 * energy).exp())
            .collect();
        let fit_atten =
            fit_efficiency_curve(EfficiencySignature::ExpAtten, &energies, &eff_atten, None)
                .unwrap();
        assert!((fit_atten.params.first().copied().unwrap() - 0.42).abs() < 1e-6_f64);
        assert!((fit_atten.params.get(1).copied().unwrap() - 0.0015).abs() < 1e-7_f64);
    }

    #[test]
    fn fit_resolution_k_over_sqrt_e_recovers_exact_constant() {
        let energies = [100.0_f64, 500.0_f64, 1_000.0_f64, 1_500.0_f64];
        let k_true = 1.8_f64;
        let res_obs: Vec<f64> = energies
            .iter()
            .map(|energy| k_true / energy.sqrt())
            .collect();

        let fit = fit_resolution_curve(ResolutionSignature::KOverSqrtE, &energies, &res_obs, None)
            .unwrap();
        assert_eq!(fit.params.len(), 1);
        assert!((fit.params.first().copied().unwrap() - k_true).abs() < 1e-9_f64);
        assert!((fit.r_squared - 1.0).abs() < 1e-9_f64);
        assert_eq!(fit.dof, 3);
    }

    #[test]
    fn rslmfit_03_pspline_edf_overparameterized_prediction_band_and_hc3() {
        // 1. Dense P-spline with k = 12 basis functions on N = 8 calibration points (k > N)
        let energies = [
            45.0_f64,
            60.0_f64,
            81.0_f64,
            122.0_f64,
            244.0_f64,
            344.0_f64,
            661.7_f64,
            1_332.5_f64,
        ];
        let effs: Vec<f64> = energies
            .iter()
            .map(|&energy| {
                let atten = 1.0_f64 - (-((energy / 75.0).powi(2))).exp();
                0.08_f64 * atten * (energy / 100.0).powf(-0.75)
            })
            .collect();
        let grid = [60.0_f64, 122.0_f64, 661.7_f64, 1_332.5_f64];

        let ps = fit_efficiency_pspline(&energies, &effs, None, &grid, 12, 2.0, 0.95).unwrap();
        assert_eq!(ps.coeffs.len(), 12);
        let n_points = usize_to_f64(energies.len());
        assert!(
            ps.effective_dof > 1.0_f64 && ps.effective_dof < n_points,
            "expected 1 < effective_dof < N ({}), got {}",
            energies.len(),
            ps.effective_dof
        );
        assert!(ps.confidence_band.is_some());

        // 2. Prediction band & HC3 robust SEs on noisy resolution curve
        let res_e = [
            100.0_f64,
            250.0_f64,
            500.0_f64,
            800.0_f64,
            1_173.2_f64,
            1_332.5_f64,
        ];
        let res_y: Vec<f64> = res_e
            .iter()
            .enumerate()
            .map(|(idx, &energy)| {
                1.8_f64 / energy.sqrt() + if idx % 2 == 0 { 0.004_f64 } else { -0.004_f64 }
            })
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
        let se0 = res_fit.robust_param_errs.first().copied().unwrap();
        assert!(se0.is_finite() && se0 > 0.0_f64);
        let cb = res_fit.confidence_band.as_ref().unwrap();
        let pb = res_fit.prediction_band.as_ref().unwrap();
        for ((pb_hi, cb_hi), (pb_lo, cb_lo)) in pb
            .upper
            .iter()
            .zip(cb.upper.iter())
            .zip(pb.lower.iter().zip(cb.lower.iter()))
        {
            assert!(pb_hi >= cb_hi);
            assert!(pb_lo <= cb_lo);
        }

        // 3. Wood & Fasiolo (2017) Fellner-Schall REML auto-smoothed P-spline (k = 12 > N = 8)
        let ps_auto = fit_efficiency_pspline_auto(&energies, &effs, None, &grid, 12, 0.95).unwrap();
        assert_eq!(ps_auto.coeffs.len(), 12);
        let lam = ps_auto.smoothing_lambda.unwrap();
        assert!(lam.is_finite() && lam > 0.0_f64);
        assert!(
            ps_auto.effective_dof > 1.5_f64 && ps_auto.effective_dof < n_points,
            "auto-smoothed REML EDF should lie strictly between 1.5 and N: {}",
            ps_auto.effective_dof
        );
        assert!(ps_auto.confidence_band.is_some());
    }
}
