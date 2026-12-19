//! Composable ROI peak fitting powered by [`rslmfit`].
//!
//! Supports:
//! - [`FitType::Gaussian`] (`[amplitude, mu, sigma]` — native `sigma`, not `sigma^2`)
//! - [`FitType::SkewedGaussian`] (`[area, mu, sigma, tau]` — Bortel low-energy tail)
//! - [`BkgType::None`], [`BkgType::Linear`], [`BkgType::Quadratic`], and [`BkgType::Stepped`]
//!   (linear continuum plus `ErfcStep` tied to the primary peak)
//! - [`ContinuumMode::Joint`] (default: seeds from `bkg_est_channels` flanks and
//!   optimizes `Peaks + Continuum` jointly for exact peak–background covariance)
//!   and [`ContinuumMode::FlankLocked`] (flank-locked continuum with propagated covariance).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use nalgebra::{DMatrix, DVector};
use rslmfit::models::{
    Bortel, CrystalBall, ErfcStep, Gaussian, Hypermet, Polynomial, Quadratic, Voigt,
};
use rslmfit::{
    CallbackAction, Component, EvalScratch, FitBuilder, FitReport, GaussOrder, Model, Objective,
    Parameters, PoissonFisher, Prior, TerminationReason, Tie, Trf, TrustRegionLm, Weights,
};
use thiserror::Error;

use super::fit_result::{
    BkgType, ContinuumMode, ContinuumShape, Fit, FitQuality, FitType, PeakShape, RoiWeighting,
};
use super::polyfit::{PolyfitError, polyfit_weighted};
use crate::helpers::{polyval, searchsorted_left};

const DEFAULT_FIT_TOLERANCE: f64 = 1e-10;
const FIT_MAX_ITERATIONS: usize = 200;
const SQRT_2PI: f64 = 2.506_628_274_631_000_7;

type BackgroundFitResult = (Option<Vec<f64>>, Option<DMatrix<f64>>, usize);

struct ComposedRoiModel {
    model: Model<f64>,
    peaks: Vec<PeakHandle>,
    continuum: ContinuumHandle,
}

enum ContinuumHandle {
    None,
    Linear(Polynomial),
    Quadratic(Quadratic),
    Stepped(Polynomial, ErfcStep),
}

type ExtractedContinuum = (Option<Vec<f64>>, Option<DMatrix<f64>>, usize, Option<f64>);

/// Error returned by ROI peak fitting.
#[derive(Debug, Error)]
pub enum FitError {
    /// Initial parameter guess contains a degenerate value (`< 1e-8` or non-finite).
    #[error("invalid initial parameters (some value below 1e-8)")]
    InvalidInitialParams,

    /// Fit produced non-physical parameters, sub-bin collapse, or invalid covariance.
    #[error("fit produced non-physical result ({0})")]
    NonPhysical(&'static str),

    /// Propagated from flank continuum seeding ([`polyfit_weighted`]).
    #[error("background fit failed: {0}")]
    Background(#[from] PolyfitError),

    /// Caller provided an empty peak-bounds slice.
    #[error("empty bounds")]
    EmptyBounds,

    /// Fit was cancelled early via a cooperative cancellation flag.
    #[error("fit cancelled")]
    Cancelled,
}

/// Convenience `Result` alias for [`FitError`].
pub type FitterResult<T> = std::result::Result<T, FitError>;

type InitialGuesses = (Vec<(f64, f64, f64)>, Vec<(f64, f64)>);

/// Configuration options controlling [`fit_roi_peaks`].
#[derive(Debug, Clone, Copy)]
pub struct PeakFitOptions {
    /// Peak profile family to fit (Gaussian or Bortel skewed Gaussian).
    pub fit_type: FitType,
    /// Statistical weighting or likelihood objective.
    pub weighting: RoiWeighting,
    /// Whether to scale parameter covariance by reduced `chi²` for least-squares fits.
    pub scale_covar_chi2: bool,
    /// Continuum background model included in the ROI.
    pub bkg_type: BkgType,
    /// Number of flank channels per side used to seed (or lock) the continuum polynomial.
    pub bkg_est_channels: usize,
    /// Whether continuum parameters are jointly optimized or locked to the flank fit.
    pub continuum_mode: ContinuumMode,
    /// Maximum number of nonlinear solver iterations.
    pub max_iter: usize,
    /// Relative parameter/cost convergence tolerance.
    pub tolerance: f64,
    /// Optional Gaussian MAP prior `(mean_sigma, prior_std)` anchoring peak `sigma`
    /// (e.g., from a detector resolution calibration curve) for low-count or blended peaks.
    pub sigma_prior: Option<(f64, f64)>,
    /// Evaluate finite-bin-width Gauss–Legendre averages `(1 / dx) * int_{e_lo}^{e_hi} f(x) dx`
    /// (Baker & Cousins 1984) instead of bin-center point values, eliminating Sheppard's
    /// `dx^2 / 12` width inflation on narrow photopeaks (`sigma <= 1.5 * dx`).
    pub integrate_bins: bool,
}

enum PeakHandle {
    Gaussian(Gaussian),
    Bortel(Bortel),
    Voigt(Voigt),
    CrystalBall(CrystalBall),
    Hypermet(Hypermet),
}

/// Converged ROI peak-fit results returned by [`fit_roi_peaks`].
#[derive(Debug, Clone)]
pub struct RoiFitOutcome {
    /// One [`Fit`] entry per active peak window in the ROI.
    pub fits: Vec<Fit>,
    /// Indicates whether the nonlinear solver converged to a physically valid solution.
    pub converged: bool,
    /// Per-iteration objective cost history recorded across `TrustRegionLm`, `Trf`, and `PoissonFisher`.
    pub cost_history: Vec<f64>,
}

/// Input data and configuration for fitting one or more peaks within a shared ROI.
#[derive(Debug, Clone, Copy)]
pub struct RoiFitRequest<'a> {
    /// Monotonically increasing energy (`keV`) or channel axis.
    pub x_axis: &'a [f64],
    /// Foreground spectrum counts matching `x_axis`.
    pub fg_counts: &'a [f64],
    /// Foreground acquisition live time in seconds (`s`).
    pub fg_live_time: f64,
    /// Optional `(background_counts, background_live_time_s)` for live-time-scaled subtraction or PG-stat.
    pub bg: Option<(&'a [f64], f64)>,
    /// Per-peak `(lower, upper)` window bounds in `x_axis` coordinates.
    pub bounds: &'a [(f64, f64)],
    /// Solver, model, continuum, and weighting options.
    pub options: PeakFitOptions,
}

/// Converts descending polynomial coefficients `[c_n, …, c_0]` to pivoted
/// ascending coefficients `[p0, p1, …]` around `x0`.
fn descending_to_pivoted(desc: &[f64], x0: f64) -> Vec<f64> {
    match desc {
        [c1, c0] => vec![c1.mul_add(x0, *c0), *c1],
        [c2, c1, c0] => vec![
            c2.mul_add(x0, *c1).mul_add(x0, *c0),
            (2.0 * c2).mul_add(x0, *c1),
            *c2,
        ],
        [c0] => vec![*c0],
        _ => vec![0.0],
    }
}

/// Delta-method derived `(fwhm, fwhm_err, mode, mode_err)` values for a single fitted peak.
type PeakDerivedMetrics = (Option<f64>, Option<f64>, Option<f64>, Option<f64>);

#[allow(clippy::too_many_arguments)]
fn evaluate_fitted_peaks(
    fit_type: FitType,
    x_axis: &[f64],
    y_axis: &[f64],
    y_axis_uncert: &[f64],
    x_region: &[f64],
    bounds: &[(f64, f64)],
    peak_flat: &[f64],
    peak_arity: usize,
    param_cov: &DMatrix<f64>,
    bkg_coeffs: Option<&[f64]>,
    bkg_cov: Option<&DMatrix<f64>>,
    poly_order: usize,
    cov_is_pivoted: bool,
    x_mid: f64,
    step_val: Option<f64>,
    bkg_est_channels: usize,
    region_bounds: (f64, f64),
    base_quality: FitQuality,
    per_peak_derived: &[PeakDerivedMetrics],
) -> Vec<Fit> {
    let (region_min, region_max) = region_bounds;
    let n_peaks = peak_flat.len() / peak_arity;
    let mut results = Vec::with_capacity(n_peaks);

    let continuum = match (bkg_coeffs, step_val) {
        (Some(bc), Some(step)) if bc.len() >= 2 => ContinuumShape::Stepped {
            linear_coeffs: [bc[0], bc[1]],
            step,
            center: peak_flat[1],
            sigma: peak_flat[2].max(1e-9),
        },
        (Some(bc), _) if !bc.is_empty() => ContinuumShape::Polynomial {
            coeffs: bc.to_vec(),
        },
        _ => ContinuumShape::None,
    };

    for (i, &(bl, bu)) in bounds.iter().take(n_peaks).enumerate() {
        let lower = bl.min(bu);
        let upper = bl.max(bu);

        let i0 = searchsorted_left(x_axis, lower);
        let i1 = searchsorted_left(x_axis, upper);
        let x_peak = &x_axis[i0..i1];
        let y_peak = &y_axis[i0..i1];

        let base = i * peak_arity;
        let peak_slice = &peak_flat[base..base + peak_arity];
        let errs: Vec<f64> = (0..peak_arity)
            .map(|k| param_cov[(base + k, base + k)].max(0.0).sqrt())
            .collect();

        let peak = match fit_type {
            FitType::SkewedGaussian => PeakShape::SkewedGaussian {
                area: peak_slice[0],
                area_err: errs[0],
                center: peak_slice[1],
                center_err: errs[1],
                sigma: peak_slice[2],
                sigma_err: errs[2],
                tau: peak_slice[3],
                tau_err: errs[3],
            },
            FitType::Voigt => PeakShape::Voigt {
                amplitude: peak_slice[0],
                amplitude_err: errs[0],
                center: peak_slice[1],
                center_err: errs[1],
                sigma: peak_slice[2],
                sigma_err: errs[2],
                gamma: peak_slice[3],
                gamma_err: errs[3],
            },
            FitType::CrystalBall => PeakShape::CrystalBall {
                amplitude: peak_slice[0],
                amplitude_err: errs[0],
                center: peak_slice[1],
                center_err: errs[1],
                sigma: peak_slice[2],
                sigma_err: errs[2],
                alpha: peak_slice[3],
                alpha_err: errs[3],
                n: peak_slice[4],
                n_err: errs[4],
            },
            FitType::Hypermet => PeakShape::Hypermet {
                area: peak_slice[0],
                area_err: errs[0],
                center: peak_slice[1],
                center_err: errs[1],
                sigma: peak_slice[2],
                sigma_err: errs[2],
                tail_fraction: peak_slice[3],
                tail_fraction_err: errs[3],
                tau: peak_slice[4],
                tau_err: errs[4],
                step_amplitude: peak_slice[5],
                step_amplitude_err: errs[5],
            },
            FitType::Gaussian | FitType::None => PeakShape::Gaussian {
                amplitude: peak_slice[0],
                amplitude_err: errs[0],
                center: peak_slice[1],
                center_err: errs[1],
                sigma: peak_slice[2],
                sigma_err: errs[2],
            },
        };

        // For Hypermet, evaluate net photopeak sum excluding the non-integrable Compton step!
        let g_arr = if fit_type == FitType::Hypermet {
            let mut net_buf = vec![0.0; x_region.len()];
            let net_params = [
                peak_slice[0],
                peak_slice[1],
                peak_slice[2],
                peak_slice[3],
                peak_slice[4],
                0.0,
            ];
            Hypermet::new("hm_").eval_into(x_region, &net_params, &mut net_buf);
            net_buf
        } else {
            peak.eval(x_region)
        };
        let peak_area: f64 = g_arr.iter().sum();

        // Gradient of peak_area = sum(g_arr) w.r.t. peak_slice
        let mut grad = DVector::zeros(peak_arity);
        match fit_type {
            FitType::Gaussian | FitType::None => {
                let a = peak_slice[0];
                let mu = peak_slice[1];
                let s = peak_slice[2];
                let inv_s = 1.0 / s;
                for (&gi, &xi) in g_arr.iter().zip(x_region.iter()) {
                    let z = (xi - mu) * inv_s;
                    grad[0] += gi / a;
                    grad[1] = (gi * z).mul_add(inv_s, grad[1]);
                    grad[2] = (gi * z * z).mul_add(inv_s, grad[2]);
                }
            }
            FitType::SkewedGaussian => {
                let mut vals_buf = vec![0.0; x_region.len()];
                let mut jac_buf = vec![0.0; x_region.len() * 4];
                let bortel = Bortel::new("b_");
                bortel.eval_and_jacobian_into(x_region, peak_slice, &mut vals_buf, &mut jac_buf);
                let m = x_region.len();
                for k in 0..4 {
                    grad[k] = jac_buf[k * m..(k + 1) * m].iter().sum();
                }
            }
            FitType::Voigt => {
                let mut vals_buf = vec![0.0; x_region.len()];
                let mut jac_buf = vec![0.0; x_region.len() * 4];
                let voigt = Voigt::new("v_");
                voigt.eval_and_jacobian_into(x_region, peak_slice, &mut vals_buf, &mut jac_buf);
                let m = x_region.len();
                for k in 0..4 {
                    grad[k] = jac_buf[k * m..(k + 1) * m].iter().sum();
                }
            }
            FitType::CrystalBall => {
                let mut vals_buf = vec![0.0; x_region.len()];
                let mut jac_buf = vec![0.0; x_region.len() * 5];
                let cb = CrystalBall::new("cb_");
                cb.eval_and_jacobian_into(x_region, peak_slice, &mut vals_buf, &mut jac_buf);
                let m = x_region.len();
                for k in 0..5 {
                    grad[k] = jac_buf[k * m..(k + 1) * m].iter().sum();
                }
            }
            FitType::Hypermet => {
                let mut vals_buf = vec![0.0; x_region.len()];
                let mut jac_buf = vec![0.0; x_region.len() * 6];
                let net_params = [
                    peak_slice[0],
                    peak_slice[1],
                    peak_slice[2],
                    peak_slice[3],
                    peak_slice[4],
                    0.0,
                ];
                let hm = Hypermet::new("hm_");
                hm.eval_and_jacobian_into(x_region, &net_params, &mut vals_buf, &mut jac_buf);
                let m = x_region.len();
                for k in 0..5 {
                    grad[k] = jac_buf[k * m..(k + 1) * m].iter().sum();
                }
                grad[5] = 0.0;
            }
        }

        let peak_cov: DMatrix<f64> = param_cov
            .view((base, base), (peak_arity, peak_arity))
            .into_owned();
        let peak_var = (grad.transpose() * &peak_cov * &grad)[(0, 0)];
        let peak_std = peak_var.max(0.0).sqrt();

        // G, B, N — raw-data sums over the peak window.
        let g_total: f64 = y_peak.iter().sum();
        let b_total: f64 = continuum.eval(x_peak).iter().sum();
        let n_net = g_total - b_total;

        let n_var_stat: f64 = y_axis_uncert[i0..i1].iter().map(|u| u * u).sum();
        let g_var = n_var_stat;

        let b_var: f64 = match (bkg_coeffs, bkg_cov) {
            (Some(_), Some(pc)) => {
                let n_pk = x_peak.len();
                if cov_is_pivoted {
                    let mut g_bkg = DVector::zeros(poly_order + 1);
                    for &xv in x_peak {
                        let u = xv - x_mid;
                        let mut pow = 1.0;
                        for k in 0..=poly_order {
                            g_bkg[k] += pow;
                            pow *= u;
                        }
                    }
                    (g_bkg.transpose() * pc * &g_bkg)[(0, 0)]
                } else {
                    let mut xp = DMatrix::zeros(n_pk, poly_order + 1);
                    for ii in 0..n_pk {
                        for k in 0..=poly_order {
                            xp[(ii, k)] = x_peak[ii].powi((poly_order - k) as i32);
                        }
                    }
                    let bkg_peak_cov = &xp * pc * xp.transpose();
                    let ones = DVector::from_element(n_pk, 1.0);
                    (ones.transpose() * bkg_peak_cov * &ones)[(0, 0)]
                }
            }
            _ => 0.0,
        };

        let n_uncert = (n_var_stat + b_var).max(0.0).sqrt();
        let g_err = g_var.max(0.0).sqrt();

        let (derived_fwhm, derived_fwhm_err, derived_mode, derived_mode_err) =
            per_peak_derived.get(i).copied().unwrap_or((None, None, None, None));
        let mut quality = base_quality;
        quality.derived_fwhm = derived_fwhm;
        quality.derived_fwhm_err = derived_fwhm_err;
        quality.derived_mode = derived_mode;
        quality.derived_mode_err = derived_mode_err;

        results.push(Fit {
            region_lower: Some(region_min),
            region_upper: Some(region_max),
            lower,
            upper,
            peak,
            continuum: continuum.clone(),
            quality,
            bkg_est_channels: bkg_est_channels as i32,
            g: g_total,
            b: b_total,
            n: n_net,
            peak_area,
            g_err,
            b_err: b_var.max(0.0).sqrt(),
            n_err: n_uncert,
            peak_area_err: peak_std,
        });
    }

    results
}

fn extract_peaks_and_cov(
    spec: &ComposedRoiModel,
    report: &FitReport<f64>,
    x_region: &[f64],
    use_joint_continuum: bool,
    flank_bkg: Option<&[f64]>,
    flank_poly_cov: Option<&DMatrix<f64>>,
    poly_order: usize,
) -> FitterResult<(Vec<f64>, DMatrix<f64>)> {
    let mut all_names: Vec<String> = Vec::new();
    let mut flat: Vec<f64> = Vec::new();

    for handle in &spec.peaks {
        for name in handle.param_names() {
            let val = report
                .value(name.as_str())
                .map_err(|_| FitError::NonPhysical("missing parameter"))?;
            flat.push(val);
            all_names.push(name);
        }
    }

    let name_refs: Vec<&str> = all_names.iter().map(String::as_str).collect();
    let mut cov = sub_covariance(report, &name_refs).unwrap_or_else(|| {
        let mut diag = DMatrix::zeros(flat.len(), flat.len());
        for (i, name) in all_names.iter().enumerate() {
            let se = report.stderr(name.as_str()).unwrap_or(0.0);
            diag[(i, i)] = se * se;
        }
        diag
    });

    // In FlankLocked mode, propagate the flank background covariance into the peak covariance
    // using the exact compiled rslmfit tape Jacobian (supports both Gaussian and SkewedGaussian).
    if !use_joint_continuum && let (Some(_), Some(pc)) = (flank_bkg, flank_poly_cov) {
        cov = propagate_background_covariance(spec, report, x_region, &cov, pc, poly_order)?;
    }

    Ok((flat, cov))
}

#[allow(clippy::too_many_arguments)]
fn fit_and_subtract_background(
    x_axis: &[f64],
    y_axis: &[f64],
    y_axis_uncert: &[f64],
    uncert_floor: f64,
    region_min: f64,
    region_max: f64,
    x_region: &[f64],
    y_region: &mut [f64],
    bkg_type: BkgType,
    bkg_est_channels: usize,
) -> FitterResult<BackgroundFitResult> {
    let order = match bkg_type {
        BkgType::None => return Ok((None, None, 0)),
        BkgType::Linear | BkgType::Stepped => 1,
        BkgType::Quadratic => 2,
    };

    let i_low = searchsorted_left(x_axis, region_min);
    let i_high = searchsorted_left(x_axis, region_max);

    let ext_low = (i_low + bkg_est_channels).min(x_axis.len());
    let ext_high = if i_high >= bkg_est_channels {
        i_high - bkg_est_channels
    } else {
        i_high
    }
    .min(x_axis.len().saturating_sub(1));

    let n_flank = (ext_low - i_low) + (i_high.saturating_sub(ext_high));
    let mut xs = Vec::with_capacity(n_flank);
    let mut ys = Vec::with_capacity(n_flank);
    let mut ws = Vec::with_capacity(n_flank);

    for idx in (i_low..ext_low).chain(ext_high..i_high) {
        xs.push(x_axis[idx]);
        ys.push(y_axis[idx]);
        ws.push(1.0 / y_axis_uncert[idx].max(uncert_floor));
    }

    let poly = polyfit_weighted(&xs, &ys, Some(&ws), order, false)?;
    for (yi, &xi) in y_region.iter_mut().zip(x_region.iter()) {
        *yi -= polyval(&poly.coefficients, xi);
    }

    Ok((Some(poly.coefficients), Some(poly.covariance), order))
}

/// Fits one or more gamma-ray peaks and an optional continuum within a shared ROI.
///
/// Runs a primary unconstrained/lower-bounded fit and automatically retries with
/// Coleman–Li reflective box bounds and a shared peak `sigma` if the primary
/// solution fails physical validation.
///
/// # Errors
///
/// - Returns [`FitError::EmptyBounds`] if `req.bounds` is empty.
/// - Returns [`FitError::InvalidInitialParams`] if the ROI contains no bins or
///   produces degenerate initial peak guesses.
/// - Returns [`FitError::Background`] if flank continuum seeding fails.
/// - Returns [`FitError::NonPhysical`] if both the primary and bounded-retry fits
///   fail to converge or violate physical parameter/covariance checks.
pub fn fit_roi_peaks(req: &RoiFitRequest<'_>) -> FitterResult<RoiFitOutcome> {
    fit_roi_peaks_cancellable(req, None)
}

/// Fits one or more gamma-ray peaks within a shared ROI with optional cooperative cancellation.
///
/// When `cancel` is `Some(flag)` and becomes `true` during optimization, `TrustRegionLm` stops
/// early via `rslmfit::CallbackAction::Stop` and this function returns [`FitError::Cancelled`].
///
/// # Errors
///
/// - Returns [`FitError::Cancelled`] if `cancel` is set to `true` before or during fitting.
/// - Returns [`FitError::EmptyBounds`] if `req.bounds` is empty.
/// - Returns [`FitError::InvalidInitialParams`] if the ROI contains no bins or
///   produces degenerate initial peak guesses.
/// - Returns [`FitError::Background`] if flank continuum seeding fails.
/// - Returns [`FitError::NonPhysical`] if both the primary and bounded-retry fits
///   fail to converge or violate physical parameter/covariance checks.
pub fn fit_roi_peaks_cancellable(
    req: &RoiFitRequest<'_>,
    cancel: Option<Arc<AtomicBool>>,
) -> FitterResult<RoiFitOutcome> {
    if cancel.as_ref().is_some_and(|f| f.load(Ordering::Relaxed)) {
        return Err(FitError::Cancelled);
    }
    let x_axis = req.x_axis;
    let fg_y_axis = req.fg_counts;
    let fg_live_time = req.fg_live_time;
    let (bg_y_axis, bg_live_time) = match req.bg {
        Some((bg, lt)) => (Some(bg), Some(lt)),
        None => (None, None),
    };
    let bounds = req.bounds;
    let opts = req.options;

    if bounds.is_empty() {
        return Err(FitError::EmptyBounds);
    }

    let (y_axis, y_axis_uncert) =
        prepare_fit_data(fg_y_axis, fg_live_time, bg_y_axis, bg_live_time);

    let region_min = bounds
        .iter()
        .fold(f64::INFINITY, |acc, (l, u)| acc.min(*l).min(*u));
    let region_max = bounds
        .iter()
        .fold(f64::NEG_INFINITY, |acc, (l, u)| acc.max(*l).max(*u));

    let i_region_lo = searchsorted_left(x_axis, region_min);
    let i_region_hi = searchsorted_left(x_axis, region_max);
    if i_region_lo >= i_region_hi {
        return Err(FitError::InvalidInitialParams);
    }
    let x_region: Vec<f64> = x_axis[i_region_lo..i_region_hi].to_vec();
    let y_gross_region: Vec<f64> = y_axis[i_region_lo..i_region_hi].to_vec();
    let mut y_net_region: Vec<f64> = y_gross_region.clone();
    let u_region = &y_axis_uncert[i_region_lo..i_region_hi];
    let uncert_floor = region_uncert_floor(u_region);
    let x_mid = 0.5 * (x_region[0] + x_region[x_region.len() - 1]);

    let (flank_coeffs, flank_poly_cov, poly_order) = fit_and_subtract_background(
        x_axis,
        &y_axis,
        &y_axis_uncert,
        uncert_floor,
        region_min,
        region_max,
        &x_region,
        &mut y_net_region,
        opts.bkg_type,
        opts.bkg_est_channels,
    )?;

    let (guesses, active_bounds) =
        initial_peak_guesses(&x_region, &y_net_region, &y_gross_region, bounds)?;
    let n_peaks = guesses.len();

    let dx_reg = if x_region.len() >= 2 {
        ((x_region[x_region.len() - 1] - x_region[0]) / ((x_region.len() - 1) as f64)).max(1e-12)
    } else {
        1.0
    };

    // Determine whether we have enough data points for joint continuum optimization.
    let peak_arity = match opts.fit_type {
        FitType::SkewedGaussian | FitType::Voigt => 4,
        FitType::CrystalBall => 5,
        FitType::Hypermet => 6,
        FitType::Gaussian | FitType::None => 3,
    };
    let continuum_dof = match opts.bkg_type {
        BkgType::None => 0,
        BkgType::Linear => 2,
        BkgType::Quadratic | BkgType::Stepped => 3,
    };
    let use_joint_continuum = (opts.continuum_mode == ContinuumMode::Joint
        || opts.bkg_type == BkgType::Stepped
        || opts.fit_type == FitType::Hypermet
        || opts.weighting == RoiWeighting::PoissonCash)
        && opts.bkg_type != BkgType::None
        && x_region.len() > n_peaks * peak_arity + continuum_dof + 1;

    let y_fit_target: &[f64] = if use_joint_continuum {
        &y_gross_region
    } else {
        &y_net_region
    };

    // Exact Wachter–Cash (1979) On/Off Poisson profile likelihood (`Objective::PoissonWStat`)
    // when raw Poisson foreground and background count spectra with positive live times are present.
    let wstat_bg = if opts.weighting == RoiWeighting::PoissonCash
        && (use_joint_continuum || opts.bkg_type == BkgType::None)
    {
        match (bg_y_axis, bg_live_time) {
            (Some(bg_full), Some(bg_lt)) if fg_live_time > 0.0 && bg_lt > 0.0 => {
                let fg_reg = &fg_y_axis[i_region_lo..i_region_hi];
                let bg_reg = &bg_full[i_region_lo..i_region_hi];
                if fg_reg.iter().all(|&v| v.is_finite() && v >= 0.0)
                    && bg_reg.iter().all(|&v| v.is_finite() && v >= 0.0)
                {
                    let exposure_ratio = fg_live_time / bg_lt;
                    Some((fg_reg, bg_reg.to_vec(), exposure_ratio))
                } else {
                    None
                }
            }
            _ => None,
        }
    } else {
        None
    };

    let use_cash = wstat_bg.is_none()
        && opts.weighting == RoiWeighting::PoissonCash
        && (use_joint_continuum || opts.bkg_type == BkgType::None)
        && y_fit_target.iter().all(|&v| v.is_finite() && v >= 0.0);

    let weights = match opts.weighting {
        RoiWeighting::Unweighted => Weights::Unweighted,
        RoiWeighting::PoissonSigma | RoiWeighting::PoissonCash => {
            let sigma_vec: Vec<f64> = u_region.iter().map(|&u| u.max(uncert_floor)).collect();
            Weights::Sigma(sigma_vec)
        }
    };

    let region_bounds = (region_min, region_max);
    let fit_spec = ComposedRoiModel::build(
        opts.fit_type,
        if use_joint_continuum {
            opts.bkg_type
        } else {
            BkgType::None
        },
        n_peaks,
        x_mid,
        opts.integrate_bins.then_some(dx_reg),
    );

    let seed_pivoted = flank_coeffs
        .as_deref()
        .map(|c| descending_to_pivoted(c, x_mid));

    let require_positive_continuum = use_cash || wstat_bg.is_some();

    let primary_params = fit_spec.make_params(
        &x_region,
        &y_gross_region,
        &guesses,
        &active_bounds,
        seed_pivoted.as_deref(),
        dx_reg,
        false,
        require_positive_continuum,
    )?;

    let max_iter = opts.max_iter.max(1);
    let tol = if opts.tolerance.is_finite() && opts.tolerance > 0.0 {
        opts.tolerance
    } else {
        DEFAULT_FIT_TOLERANCE
    };

    let make_priors = |shared_sigma: bool| -> Vec<Prior> {
        let Some((mean, std)) = opts.sigma_prior else {
            return Vec::new();
        };
        if !mean.is_finite() || mean <= 0.0 || !std.is_finite() || std <= 0.0 {
            return Vec::new();
        }
        let limit = if shared_sigma {
            1
        } else {
            fit_spec.peaks.len()
        };
        fit_spec
            .peaks
            .iter()
            .take(limit)
            .map(|h| Prior::gaussian(h.sigma_name(), mean, std))
            .collect()
    };

    fn attach_cancel_and_history<'a>(
        mut b: FitBuilder<'a, f64>,
        cancel: &Option<Arc<AtomicBool>>,
    ) -> FitBuilder<'a, f64> {
        b = b.record_history(true);
        if let Some(flag) = cancel {
            let flag_cb = Arc::clone(flag);
            b = b.callback(move |_| {
                if flag_cb.load(Ordering::Relaxed) {
                    CallbackAction::Stop
                } else {
                    CallbackAction::Continue
                }
            });
        }
        b
    }

    let run_wls =
        |params: &Parameters, use_trf: bool, priors: &[Prior]| -> rslmfit::Result<FitReport<f64>> {
            let builder = attach_cancel_and_history(
                fit_spec
                    .model
                    .fit(params, &x_region, y_fit_target)
                    .weights(weights.clone())
                    .priors(priors.to_vec())
                    .scale_covar(opts.scale_covar_chi2),
                &cancel,
            );
            if use_trf || opts.fit_type == FitType::Hypermet {
                builder
                    .solver(
                        Trf::default()
                            .with_max_iter(max_iter)
                            .with_tolerances(tol, tol, tol),
                    )
                    .run()
            } else {
                builder
                    .solver(
                        TrustRegionLm::default()
                            .with_max_iter(max_iter)
                            .with_tolerances(tol, tol, tol),
                    )
                    .run()
            }
        };

    let run_solver = |params: &Parameters, use_trf: bool| -> rslmfit::Result<FitReport<f64>> {
        let priors = make_priors(use_trf);
        if let Some((fg_reg, ref bg_counts, exposure_ratio)) = wstat_bg {
            let builder = attach_cancel_and_history(
                fit_spec
                    .model
                    .fit(params, &x_region, fg_reg)
                    .objective(Objective::PoissonWStat {
                        bg_counts: bg_counts.clone(),
                        exposure_ratio,
                    })
                    .priors(priors.clone()),
                &cancel,
            );
            let res = if use_trf {
                builder
                    .solver(
                        Trf::default()
                            .with_max_iter(max_iter)
                            .with_tolerances(tol, tol, tol),
                    )
                    .run()
            } else {
                builder
                    .solver(
                        PoissonFisher::default()
                            .with_max_iter(max_iter)
                            .with_tolerances(tol, tol, tol),
                    )
                    .run()
            };
            res.or_else(|_| run_wls(params, use_trf, &priors))
        } else if use_cash {
            let builder = attach_cancel_and_history(
                fit_spec
                    .model
                    .fit(params, &x_region, y_fit_target)
                    .objective(Objective::PoissonCash)
                    .priors(priors.clone()),
                &cancel,
            );
            builder
                .solver(
                    PoissonFisher::default()
                        .with_max_iter(max_iter)
                        .with_tolerances(tol, tol, tol),
                )
                .run()
                .or_else(|_| {
                    // Fallback to PoissonSigma WLS if an extreme flank slope drives
                    // initial continuum bins <= 0 where Cash log-likelihood is undefined.
                    run_wls(params, use_trf, &priors)
                })
        } else {
            run_wls(params, use_trf, &priors)
        }
    };

    let primary_res = run_solver(&primary_params, false);
    if let Ok(ref rep) = primary_res
        && rep.termination == TerminationReason::UserStopped
    {
        return Err(FitError::Cancelled);
    }
    if cancel.as_ref().is_some_and(|f| f.load(Ordering::Relaxed)) {
        return Err(FitError::Cancelled);
    }
    let primary_report = primary_res.ok().filter(|rep| {
        validate_report(&fit_spec, rep, &x_region, region_bounds, &active_bounds).is_ok()
    });

    let report = match primary_report {
        Some(rep) => rep,
        None => {
            // NOTE: Retry with Coleman–Li reflective box bounds (`Trf`) and a shared
            // sigma across multiplet peaks to prevent width collapse or centroid drift.
            let retry_params = fit_spec.make_params(
                &x_region,
                &y_gross_region,
                &guesses,
                &active_bounds,
                seed_pivoted.as_deref(),
                dx_reg,
                true,
                require_positive_continuum,
            )?;
            let rep = run_solver(&retry_params, true)
                .map_err(|_| FitError::NonPhysical("rslmfit solver failed"))?;
            if rep.termination == TerminationReason::UserStopped {
                return Err(FitError::Cancelled);
            }
            validate_report(&fit_spec, &rep, &x_region, region_bounds, &active_bounds)?;
            rep
        }
    };

    let (bkg_coeffs, bkg_cov_pivoted, bkg_poly_order, step_val) = if use_joint_continuum {
        fit_spec.extract_continuum(&report, x_mid)
    } else {
        (flank_coeffs, flank_poly_cov, poly_order, None)
    };

    let (peak_flat, peak_cov) = extract_peaks_and_cov(
        &fit_spec,
        &report,
        &x_region,
        use_joint_continuum,
        bkg_coeffs.as_deref(),
        bkg_cov_pivoted.as_ref(),
        bkg_poly_order,
    )?;

    let p_value = report
        .kaastra_gof(&x_region)
        .ok()
        .map(|k| k.p_value)
        .filter(|p| p.is_finite())
        .or(report.p_value);

    let diag_y: &[f64] = if matches!(report.objective(), Objective::PoissonWStat { .. }) {
        wstat_bg
            .as_ref()
            .map_or(y_fit_target, |(fg_reg, _, _)| *fg_reg)
    } else {
        y_fit_target
    };
    let diag = report.diagnostics(&x_region, diag_y, &weights).ok();

    let quality = FitQuality {
        reduced_chisq: report.reduced_chisq,
        p_value,
        dof: report.dof,
        durbin_watson: diag
            .as_ref()
            .map(|d| d.durbin_watson)
            .filter(|v| v.is_finite()),
        runs_p_value: diag
            .as_ref()
            .map(|d| d.runs_p_value)
            .filter(|v| v.is_finite()),
        iterations: Some(report.niter),
        derived_fwhm: None,
        derived_fwhm_err: None,
        derived_mode: None,
        derived_mode_err: None,
    };

    let per_peak_derived: Vec<PeakDerivedMetrics> = fit_spec
        .peaks
        .iter()
        .map(|handle| match handle {
            PeakHandle::Bortel(b) => {
                let fwhm = report.derived(b.fwhm()).ok();
                let mode = report.derived(b.mode()).ok();
                (
                    fwhm.map(|d| d.value).filter(|v| v.is_finite() && *v > 0.0),
                    fwhm.map(|d| d.stderr).filter(|v| v.is_finite() && *v >= 0.0),
                    mode.map(|d| d.value).filter(|v| v.is_finite()),
                    mode.map(|d| d.stderr).filter(|v| v.is_finite() && *v >= 0.0),
                )
            }
            PeakHandle::Voigt(v) => {
                let fwhm = report.derived(v.fwhm()).ok();
                (
                    fwhm.map(|d| d.value).filter(|x| x.is_finite() && *x > 0.0),
                    fwhm.map(|d| d.stderr).filter(|x| x.is_finite() && *x >= 0.0),
                    None,
                    None,
                )
            }
            PeakHandle::CrystalBall(cb) => {
                let fwhm = report.derived(cb.fwhm()).ok();
                (
                    fwhm.map(|d| d.value).filter(|x| x.is_finite() && *x > 0.0),
                    fwhm.map(|d| d.stderr).filter(|x| x.is_finite() && *x >= 0.0),
                    None,
                    None,
                )
            }
            PeakHandle::Hypermet(hm) => {
                let fwhm = report.derived(hm.fwhm()).ok();
                (
                    fwhm.map(|d| d.value).filter(|x| x.is_finite() && *x > 0.0),
                    fwhm.map(|d| d.stderr).filter(|x| x.is_finite() && *x >= 0.0),
                    None,
                    None,
                )
            }
            PeakHandle::Gaussian(_) => (None, None, None, None),
        })
        .collect();

    let results = evaluate_fitted_peaks(
        opts.fit_type,
        x_axis,
        &y_axis,
        &y_axis_uncert,
        &x_region,
        &active_bounds,
        &peak_flat,
        peak_arity,
        &peak_cov,
        bkg_coeffs.as_deref(),
        bkg_cov_pivoted.as_ref(),
        bkg_poly_order,
        use_joint_continuum,
        x_mid,
        step_val,
        opts.bkg_est_channels,
        region_bounds,
        quality,
        &per_peak_derived,
    );

    tracing::debug!(
        peaks = results.len(),
        fit_type = ?opts.fit_type,
        bkg_type = ?opts.bkg_type,
        weighting = ?opts.weighting,
        joint_continuum = use_joint_continuum,
        reduced_chisq = ?report.reduced_chisq,
        iterations = report.niter,
        "rslmfit ROI peak fit completed"
    );

    Ok(RoiFitOutcome {
        fits: results,
        converged: true,
        cost_history: report.cost_history,
    })
}

fn initial_peak_guesses(
    x_region: &[f64],
    y_net_region: &[f64],
    y_gross_region: &[f64],
    bounds: &[(f64, f64)],
) -> FitterResult<InitialGuesses> {
    let mut windows: Vec<(f64, f64, usize, usize)> = Vec::with_capacity(bounds.len());
    for &(l, u) in bounds {
        let lower = l.min(u);
        let upper = l.max(u);
        let pk_lo = searchsorted_left(x_region, lower);
        let pk_hi = searchsorted_left(x_region, upper);
        if pk_lo < pk_hi {
            windows.push((lower, upper, pk_lo, pk_hi));
        }
    }
    if windows.is_empty() {
        return Err(FitError::InvalidInitialParams);
    }

    let dx_reg = if x_region.len() >= 2 {
        ((x_region[x_region.len() - 1] - x_region[0]) / ((x_region.len() - 1) as f64)).max(1e-12)
    } else {
        1.0
    };
    let min_sigma = (0.25 * dx_reg).max(1e-9);

    let mut guesses: Vec<(f64, f64, f64)> = Vec::with_capacity(windows.len());
    let mut active_bounds: Vec<(f64, f64)> = Vec::with_capacity(windows.len());

    for (idx_w, &(lower, upper, pk_lo, pk_hi)) in windows.iter().enumerate() {
        let span = upper - lower;
        if span <= 0.0 || !span.is_finite() {
            return Err(FitError::InvalidInitialParams);
        }

        let x_peak = &x_region[pk_lo..pk_hi];
        let y_peak = &y_net_region[pk_lo..pk_hi];
        let y_gross = &y_gross_region[pk_lo..pk_hi];
        let n_pk = x_peak.len();

        let this_mid = 0.5 * (lower + upper);
        let shared_left = windows.iter().enumerate().any(|(j, &(ol, ou, _, _))| {
            j != idx_w && 0.5 * (ol + ou) < this_mid && ou >= 1.5f64.mul_add(-dx_reg, lower)
        });
        let shared_right = windows.iter().enumerate().any(|(j, &(ol, ou, _, _))| {
            j != idx_w && 0.5 * (ol + ou) > this_mid && ol <= 1.5f64.mul_add(dx_reg, upper)
        });

        let (amax_idx, &amax) = y_peak
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .ok_or(FitError::InvalidInitialParams)?;

        let boundary_trapped =
            n_pk >= 3 && ((shared_left && amax_idx <= 1) || (shared_right && amax_idx + 2 >= n_pk));

        let (a0, mu0, s0) = if boundary_trapped {
            let c_lo = usize::from(shared_left).min(n_pk - 1);
            let c_hi = n_pk.saturating_sub(usize::from(shared_right)).max(c_lo + 1);
            let (mut wx_sum, mut w_sum) = (0.0_f64, 0.0_f64);
            for (&xi, &yi) in x_peak[c_lo..c_hi].iter().zip(y_peak[c_lo..c_hi].iter()) {
                let w = yi.max(0.0);
                wx_sum = w.mul_add(xi, wx_sum);
                w_sum += w;
            }
            let raw_mu = if w_sum > 0.0 {
                wx_sum / w_sum
            } else {
                this_mid
            };
            let mu_seeded = raw_mu.clamp(
                0.20f64.mul_add(span, lower),
                (-0.20f64).mul_add(span, upper),
            );
            let near_idx = searchsorted_left(x_peak, mu_seeded).min(n_pk - 1);
            let gross_prom = y_gross.iter().copied().fold(f64::NEG_INFINITY, f64::max)
                - y_gross.iter().copied().fold(f64::INFINITY, f64::min);
            let a_seeded = y_peak[near_idx].max(0.45 * amax).max(0.25 * gross_prom);
            (a_seeded, mu_seeded, span / 4.0)
        } else {
            let max_gross = y_gross.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let min_gross = y_gross.iter().copied().fold(f64::INFINITY, f64::min);
            let a_net = if amax > 1e-8 {
                amax
            } else if max_gross > 1e-8 && (max_gross - min_gross) > 1e-8 {
                0.5 * (max_gross - min_gross)
            } else {
                amax
            };
            let sigma_guess = if shared_left || shared_right {
                span / 4.5
            } else {
                span / 6.0
            };
            (a_net, x_peak[amax_idx], sigma_guess)
        };

        let sigma0 = s0.max(min_sigma);
        if !a0.is_finite() || a0 < 1e-8 || !mu0.is_finite() || !sigma0.is_finite() || sigma0 <= 0.0
        {
            return Err(FitError::InvalidInitialParams);
        }

        guesses.push((a0, mu0, sigma0));
        active_bounds.push((lower, upper));
    }

    Ok((guesses, active_bounds))
}

/// Convert pivoted ascending coefficients `[p0, p1, ...]` around `x0` back to
/// descending polynomial coefficients `[c_n, ..., c_0]` for `polyval`.
fn pivoted_to_descending(piv: &[f64], x0: f64) -> Vec<f64> {
    match piv {
        [p0, p1] => vec![*p1, (-p1).mul_add(x0, *p0)],
        [p0, p1, p2] => vec![
            *p2,
            (-2.0 * p2).mul_add(x0, *p1),
            p2.mul_add(x0 * x0, (-p1).mul_add(x0, *p0)),
        ],
        [p0] => vec![*p0],
        _ => vec![0.0],
    }
}

fn prepare_fit_data(
    fg_y_axis: &[f64],
    fg_live_time: f64,
    bg_y_axis: Option<&[f64]>,
    bg_live_time: Option<f64>,
) -> (Vec<f64>, Vec<f64>) {
    match (bg_y_axis, bg_live_time) {
        (Some(bg), Some(bg_lt)) if fg_live_time > 0.0 && bg_lt > 0.0 => {
            let scale = fg_live_time / bg_lt;
            let scale_sq = scale * scale;
            let y: Vec<f64> = fg_y_axis
                .iter()
                .zip(bg.iter())
                .map(|(&f, &b)| b.mul_add(-scale, f))
                .collect();
            let u: Vec<f64> = fg_y_axis
                .iter()
                .zip(bg.iter())
                .map(|(&f, &b)| b.max(0.0).mul_add(scale_sq, f.max(0.0)).sqrt())
                .collect();
            (y, u)
        }
        _ => {
            let y = fg_y_axis.to_vec();
            let u: Vec<f64> = y.iter().map(|v| v.max(0.0).sqrt()).collect();
            (y, u)
        }
    }
}

fn propagate_background_covariance(
    spec: &ComposedRoiModel,
    report: &FitReport<f64>,
    x_region: &[f64],
    cov: &DMatrix<f64>,
    pc: &DMatrix<f64>,
    poly_order: usize,
) -> FitterResult<DMatrix<f64>> {
    // Compile an unconstrained copy of the peak-only model at the converged parameters
    // to obtain the exact physical-parameter Jacobian J = ∂f/∂θ.
    let mut phys_params = spec
        .model
        .make_params()
        .map_err(|_| FitError::NonPhysical("failed to initialize peak model for propagation"))?;
    for handle in &spec.peaks {
        for name in handle.param_names() {
            let val = report.value(name.as_str()).map_err(|_| {
                FitError::NonPhysical("missing parameter in background propagation")
            })?;
            let entry = phys_params
                .set(name.as_str(), val)
                .map_err(|_| FitError::NonPhysical("failed to set parameter in propagation"))?;
            entry.min = f64::NEG_INFINITY;
            entry.max = f64::INFINITY;
            entry.vary = true;
        }
    }
    let compiled = spec
        .model
        .compile(&phys_params)
        .map_err(|_| FitError::NonPhysical("failed to compile model for background propagation"))?;
    let m = x_region.len();
    let n_p = compiled.n_free();
    if n_p != cov.nrows() {
        return Ok(cov.clone());
    }
    let mut scratch = EvalScratch::new(&compiled, m);
    let (_, jac_flat) = compiled
        .eval_and_jacobian(&mut scratch, x_region, compiled.initial_phi())
        .map_err(|_| FitError::NonPhysical("jacobian evaluation failed in propagation"))?;
    let j = DMatrix::from_fn(m, n_p, |r, c| jac_flat[c * m + r]);
    let jtj = j.transpose() * &j;
    let svd = jtj.svd(true, true);
    let (Some(u), Some(vt)) = (svd.u, svd.v_t) else {
        return Err(FitError::NonPhysical(
            "singular jacobian in background propagation",
        ));
    };
    let s = svd.singular_values;
    let tol = s.iter().copied().fold(0.0_f64, f64::max) * 1e-10;
    let s_inv = DVector::from_iterator(
        s.len(),
        s.iter().map(|&sv| if sv > tol { 1.0 / sv } else { 0.0 }),
    );
    let jtj_inv = vt.transpose() * DMatrix::from_diagonal(&s_inv) * u.transpose();

    let mut xr = DMatrix::zeros(m, poly_order + 1);
    for r in 0..m {
        for k in 0..=poly_order {
            xr[(r, k)] = x_region[r].powi((poly_order - k) as i32);
        }
    }

    let bkg_cov = &xr * pc * xr.transpose();
    let cov_background = &jtj_inv * j.transpose() * bkg_cov * &j * &jtj_inv;
    Ok(cov + cov_background)
}

fn region_uncert_floor(u_region: &[f64]) -> f64 {
    let max_u = u_region
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v > 0.0)
        .fold(0.0_f64, f64::max);
    if max_u >= 1.0 {
        1.0
    } else if max_u > 0.0 {
        (0.05 * max_u).max(1e-6)
    } else {
        1.0
    }
}

fn sub_covariance(report: &FitReport<f64>, names: &[&str]) -> Option<DMatrix<f64>> {
    let cov = &report.covariance;
    if cov.nrows() == 0 || cov.ncols() == 0 {
        return None;
    }
    let n = names.len();
    let mut sub = DMatrix::zeros(n, n);
    let mut indices = Vec::with_capacity(n);
    for &name in names {
        let idx = report.param_names.iter().position(|p| p == name)?;
        indices.push(idx);
    }
    for r in 0..n {
        for c in 0..n {
            sub[(r, c)] = cov[(indices[r], indices[c])];
        }
    }
    Some(sub)
}

fn validate_report(
    spec: &ComposedRoiModel,
    report: &FitReport<f64>,
    x_region: &[f64],
    region_bounds: (f64, f64),
    active_bounds: &[(f64, f64)],
) -> FitterResult<()> {
    let (region_min, region_max) = region_bounds;
    let dx_reg = if x_region.len() >= 2 {
        ((x_region[x_region.len() - 1] - x_region[0]) / ((x_region.len() - 1) as f64)).max(1e-12)
    } else {
        1.0
    };
    let min_sigma = 0.6 * dx_reg;
    let max_sigma = 1.5 * (region_max - region_min).max(dx_reg);

    let mut mus = Vec::with_capacity(spec.peaks.len());
    for (handle, &(lo, hi)) in spec.peaks.iter().zip(active_bounds.iter()) {
        let names = handle.param_names();
        let a = report
            .value(names[0].as_str())
            .map_err(|_| FitError::NonPhysical("missing amplitude"))?;
        let mu = report
            .value(names[1].as_str())
            .map_err(|_| FitError::NonPhysical("missing center"))?;
        let sigma = report
            .value(names[2].as_str())
            .map_err(|_| FitError::NonPhysical("missing sigma"))?;

        if !a.is_finite() || a <= 0.0 {
            return Err(FitError::NonPhysical("non-positive amplitude"));
        }
        if !mu.is_finite() || mu < region_min || mu > region_max {
            return Err(FitError::NonPhysical("centroid outside fit region"));
        }
        if !sigma.is_finite() || sigma < min_sigma || sigma > max_sigma {
            return Err(FitError::NonPhysical("non-physical width"));
        }
        let margin = 0.25 * (hi - lo).max(dx_reg);
        if active_bounds.len() > 1 && (mu < lo - margin || mu > hi + margin) {
            return Err(FitError::NonPhysical("multiplet centroid escaped sub-ROI"));
        }
        mus.push(mu);
    }

    // Reject collapsed multiplet centroids (two peaks merged onto one line)
    for i in 0..mus.len() {
        for j in (i + 1)..mus.len() {
            if (mus[i] - mus[j]).abs() < 0.25 * dx_reg {
                return Err(FitError::NonPhysical("collapsed multiplet centroids"));
            }
        }
    }

    // Verify finite positive diagonal variances for peak parameters
    for handle in &spec.peaks {
        for name in handle.param_names() {
            let se = report
                .stderr(name.as_str())
                .map_err(|_| FitError::NonPhysical("missing covariance"))?;
            if !se.is_finite() {
                return Err(FitError::NonPhysical("non-finite parameter stderr"));
            }
        }
    }

    Ok(())
}

impl ComposedRoiModel {
    fn build(
        fit_type: FitType,
        bkg_type: BkgType,
        n_peaks: usize,
        x_mid: f64,
        bin_width: Option<f64>,
    ) -> Self {
        let mut peaks = Vec::with_capacity(n_peaks);
        let mut model: Option<Model<f64>> = None;

        for i in 0..n_peaks {
            let prefix = format!("p{i}_");
            let (handle, comp_model) = match fit_type {
                FitType::SkewedGaussian => {
                    let b = Bortel::new(prefix);
                    let m = Model::from(b.clone());
                    (PeakHandle::Bortel(b), m)
                }
                FitType::Voigt => {
                    let v = Voigt::new(prefix);
                    let m = Model::from(v.clone());
                    (PeakHandle::Voigt(v), m)
                }
                FitType::CrystalBall => {
                    let cb = CrystalBall::new(prefix);
                    let m = Model::from(cb.clone());
                    (PeakHandle::CrystalBall(cb), m)
                }
                FitType::Hypermet => {
                    let hm = Hypermet::new(prefix);
                    let m = Model::from(hm.clone());
                    (PeakHandle::Hypermet(hm), m)
                }
                FitType::Gaussian | FitType::None => {
                    let g = Gaussian::new(prefix);
                    let m = Model::from(g.clone());
                    (PeakHandle::Gaussian(g), m)
                }
            };
            peaks.push(handle);
            model = Some(match model {
                None => comp_model,
                Some(acc) => acc + comp_model,
            });
        }

        let mut model = model.expect("at least one peak");
        let continuum = match bkg_type {
            BkgType::None => ContinuumHandle::None,
            BkgType::Linear => {
                let lin = Polynomial::new("bkg_", 1).with_pivot(x_mid);
                model += lin.clone();
                ContinuumHandle::Linear(lin)
            }
            BkgType::Quadratic => {
                let quad = Quadratic::new("bkg_").with_pivot(x_mid);
                model += quad.clone();
                ContinuumHandle::Quadratic(quad)
            }
            BkgType::Stepped => {
                let lin = Polynomial::new("bkg_", 1).with_pivot(x_mid);
                let step = ErfcStep::new("step_");
                model += lin.clone();
                model += step.clone();
                ContinuumHandle::Stepped(lin, step)
            }
        };

        // Optional Baker & Cousins (1984) finite-bin-width Gauss-Legendre averaging:
        // (1 / dx) * int_{x_i - dx/2}^{x_i + dx/2} f(x) dx preserves counts-per-bin units while
        // eliminating Sheppard's dx^2 / 12 width inflation on narrow peaks.
        if let Some(dx) = bin_width
            && dx.is_finite()
            && dx > 0.0
            && let Ok(integrated) = model.clone().integrate_bins(dx, GaussOrder::Five)
        {
            model = integrated;
        }

        Self {
            model,
            peaks,
            continuum,
        }
    }

    fn extract_continuum(&self, report: &FitReport<f64>, x_mid: f64) -> ExtractedContinuum {
        match &self.continuum {
            ContinuumHandle::None => (None, None, 0, None),
            ContinuumHandle::Linear(lin) => {
                let c0 = report.value(lin.coeff(0)).unwrap_or(0.0);
                let c1 = report.value(lin.coeff(1)).unwrap_or(0.0);
                let coeffs = pivoted_to_descending(&[c0, c1], x_mid);
                let cov = sub_covariance(report, &[lin.coeff(0).as_str(), lin.coeff(1).as_str()]);
                (Some(coeffs), cov, 1, None)
            }
            ContinuumHandle::Quadratic(quad) => {
                let c0 = report.value(quad.c0()).unwrap_or(0.0);
                let c1 = report.value(quad.c1()).unwrap_or(0.0);
                let c2 = report.value(quad.c2()).unwrap_or(0.0);
                let coeffs = pivoted_to_descending(&[c0, c1, c2], x_mid);
                let cov = sub_covariance(
                    report,
                    &[quad.c0().as_str(), quad.c1().as_str(), quad.c2().as_str()],
                );
                (Some(coeffs), cov, 2, None)
            }
            ContinuumHandle::Stepped(lin, step) => {
                let c0 = report.value(lin.coeff(0)).unwrap_or(0.0);
                let c1 = report.value(lin.coeff(1)).unwrap_or(0.0);
                let s_val = report.value(step.step()).unwrap_or(0.0);
                let coeffs = pivoted_to_descending(&[c0, c1], x_mid);
                let cov = sub_covariance(report, &[lin.coeff(0).as_str(), lin.coeff(1).as_str()]);
                (Some(coeffs), cov, 1, Some(s_val))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn make_params(
        &self,
        x_region: &[f64],
        y_gross_region: &[f64],
        guesses: &[(f64, f64, f64)],
        active_bounds: &[(f64, f64)],
        seed_pivoted: Option<&[f64]>,
        dx_reg: f64,
        bounded_shared_sigma: bool,
        require_positive_continuum: bool,
    ) -> FitterResult<Parameters> {
        let mut params = self
            .model
            .make_params()
            .map_err(|_| FitError::InvalidInitialParams)?;

        let sigma_floor = (0.65 * dx_reg).max(1e-9);
        let max_span = active_bounds
            .iter()
            .map(|(l, u)| (u - l).abs())
            .fold(dx_reg, f64::max);
        let sigma_cap = (0.65 * max_span).max(sigma_floor * 4.0);

        let shared_s0 = if bounded_shared_sigma {
            let mean_s: f64 =
                guesses.iter().map(|(_, _, s)| *s).sum::<f64>() / (guesses.len() as f64);
            mean_s.clamp(sigma_floor * 1.05, sigma_cap * 0.95)
        } else {
            0.0
        };

        let first_sigma_name = self.peaks[0].sigma_name();
        let is_hypermet = matches!(self.peaks.first(), Some(PeakHandle::Hypermet(_)));
        let region_lo_all = active_bounds
            .iter()
            .fold(f64::INFINITY, |acc, &(l, _)| acc.min(l));
        let region_hi_all = active_bounds
            .iter()
            .fold(f64::NEG_INFINITY, |acc, &(_, u)| acc.max(u));
        let full_span = (region_hi_all - region_lo_all).max(dx_reg);
        let flank_step_est = seed_pivoted
            .and_then(|s| s.get(1).copied())
            .map_or(0.0, |c1| (-c1 * full_span).max(0.0));

        for (i, ((handle, &(a0, mu0, s0)), &(lo, hi))) in self
            .peaks
            .iter()
            .zip(guesses.iter())
            .zip(active_bounds.iter())
            .enumerate()
        {
            let span = (hi - lo).max(dx_reg);
            match handle {
                PeakHandle::Gaussian(g) => {
                    if bounded_shared_sigma {
                        let a_lo = (0.05 * a0).max(1e-8);
                        let a_hi = (6.0 * a0).max(a_lo * 10.0);
                        let mu_lo = 0.08f64.mul_add(span, lo);
                        let mu_hi = (-0.08f64).mul_add(span, hi);
                        params
                            .set(g.amplitude(), a0.clamp(a_lo, a_hi))
                            .and_then(|p| p.bounds(a_lo, a_hi))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        params
                            .set(g.center(), mu0.clamp(mu_lo, mu_hi))
                            .and_then(|p| p.bounds(mu_lo, mu_hi))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        if i == 0 {
                            params
                                .set(g.sigma(), shared_s0)
                                .and_then(|p| p.bounds(sigma_floor, sigma_cap))
                                .map_err(|_| FitError::InvalidInitialParams)?;
                        } else {
                            params
                                .tie(g.sigma(), Tie::alias(first_sigma_name.as_str()))
                                .map_err(|_| FitError::InvalidInitialParams)?;
                        }
                    } else {
                        params
                            .set(g.amplitude(), a0)
                            .and_then(|p| p.min(1e-12))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        params
                            .set(g.center(), mu0)
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        params
                            .set(g.sigma(), s0.max(0.25 * dx_reg))
                            .and_then(|p| p.min(0.25 * dx_reg))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                    }
                }
                PeakHandle::Bortel(b) => {
                    let s_init = (0.5 * s0).max(0.5 * dx_reg);
                    let area0 = (a0 * s_init * SQRT_2PI).max(1e-8);
                    let tau0 = (0.25 * s_init).max(0.1 * dx_reg);
                    if bounded_shared_sigma {
                        let mu_lo = 0.08f64.mul_add(span, lo);
                        let mu_hi = (-0.08f64).mul_add(span, hi);
                        params
                            .set(b.area(), area0)
                            .and_then(|p| p.min(1e-12))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        params
                            .set(b.center(), mu0.clamp(mu_lo, mu_hi))
                            .and_then(|p| p.bounds(mu_lo, mu_hi))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        if i == 0 {
                            params
                                .set(b.sigma(), shared_s0)
                                .and_then(|p| p.bounds(sigma_floor, sigma_cap))
                                .map_err(|_| FitError::InvalidInitialParams)?;
                        } else {
                            params
                                .tie(b.sigma(), Tie::alias(first_sigma_name.as_str()))
                                .map_err(|_| FitError::InvalidInitialParams)?;
                        }
                        params
                            .set(b.tau(), tau0)
                            .and_then(|p| p.bounds(1e-5 * dx_reg, 3.0 * sigma_cap))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                    } else {
                        params
                            .set(b.area(), area0)
                            .and_then(|p| p.min(1e-12))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        params
                            .set(b.center(), mu0)
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        params
                            .set(b.sigma(), s_init.max(0.25 * dx_reg))
                            .and_then(|p| p.min(0.25 * dx_reg))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        params
                            .set(b.tau(), tau0)
                            .and_then(|p| p.min(1e-5 * dx_reg))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                    }
                }
                PeakHandle::Voigt(v) => {
                    let s_init = (0.8 * s0).max(0.5 * dx_reg);
                    let gamma0 = (0.25 * s_init).max(0.1 * dx_reg);
                    let amp0 = (a0 * s_init * SQRT_2PI).max(1e-8);
                    if bounded_shared_sigma {
                        let mu_lo = 0.08f64.mul_add(span, lo);
                        let mu_hi = (-0.08f64).mul_add(span, hi);
                        params
                            .set(v.area(), amp0)
                            .and_then(|p| p.min(1e-12))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        params
                            .set(v.center(), mu0.clamp(mu_lo, mu_hi))
                            .and_then(|p| p.bounds(mu_lo, mu_hi))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        if i == 0 {
                            params
                                .set(v.sigma(), shared_s0)
                                .and_then(|p| p.bounds(sigma_floor, sigma_cap))
                                .map_err(|_| FitError::InvalidInitialParams)?;
                        } else {
                            params
                                .tie(v.sigma(), Tie::alias(first_sigma_name.as_str()))
                                .map_err(|_| FitError::InvalidInitialParams)?;
                        }
                        params
                            .set(v.gamma(), gamma0)
                            .and_then(|p| p.bounds(1e-5 * dx_reg, 3.0 * sigma_cap))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                    } else {
                        params
                            .set(v.area(), amp0)
                            .and_then(|p| p.min(1e-12))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        params
                            .set(v.center(), mu0)
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        params
                            .set(v.sigma(), s_init.max(0.25 * dx_reg))
                            .and_then(|p| p.min(0.25 * dx_reg))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        params
                            .set(v.gamma(), gamma0)
                            .and_then(|p| p.min(1e-5 * dx_reg))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                    }
                }
                PeakHandle::CrystalBall(cb) => {
                    if bounded_shared_sigma {
                        let a_lo = (0.05 * a0).max(1e-8);
                        let a_hi = (6.0 * a0).max(a_lo * 10.0);
                        let mu_lo = 0.08f64.mul_add(span, lo);
                        let mu_hi = (-0.08f64).mul_add(span, hi);
                        params
                            .set(cb.amplitude(), a0.clamp(a_lo, a_hi))
                            .and_then(|p| p.bounds(a_lo, a_hi))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        params
                            .set(cb.center(), mu0.clamp(mu_lo, mu_hi))
                            .and_then(|p| p.bounds(mu_lo, mu_hi))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        if i == 0 {
                            params
                                .set(cb.sigma(), shared_s0)
                                .and_then(|p| p.bounds(sigma_floor, sigma_cap))
                                .map_err(|_| FitError::InvalidInitialParams)?;
                        } else {
                            params
                                .tie(cb.sigma(), Tie::alias(first_sigma_name.as_str()))
                                .map_err(|_| FitError::InvalidInitialParams)?;
                        }
                        params
                            .set(cb.alpha(), 1.5)
                            .and_then(|p| p.bounds(0.1, 10.0))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        params
                            .set(cb.n(), 3.0)
                            .and_then(|p| p.bounds(1.05, 50.0))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                    } else {
                        params
                            .set(cb.amplitude(), a0)
                            .and_then(|p| p.min(1e-12))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        params
                            .set(cb.center(), mu0)
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        params
                            .set(cb.sigma(), s0.max(0.25 * dx_reg))
                            .and_then(|p| p.min(0.25 * dx_reg))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        params
                            .set(cb.alpha(), 1.5)
                            .and_then(|p| p.bounds(0.1, 10.0))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        params
                            .set(cb.n(), 3.0)
                            .and_then(|p| p.bounds(1.05, 50.0))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                    }
                }
                PeakHandle::Hypermet(hm) => {
                    let pk_lo = searchsorted_left(x_region, lo);
                    let pk_hi = searchsorted_left(x_region, hi);
                    let tau_hi = (0.5 * span).max(4.0 * dx_reg);
                    let (mut area0, mut s_init, mut tau0, mut step0) = (
                        (a0 * (0.35 * s0).max(0.5 * dx_reg) * SQRT_2PI).max(1e-8),
                        (0.35 * s0).max(0.5 * dx_reg),
                        (0.25 * s0).max(0.2 * dx_reg),
                        if i == 0 && flank_step_est > 0.0 {
                            flank_step_est / (self.peaks.len() as f64)
                        } else {
                            (0.02 * a0).max(0.0)
                        },
                    );
                    if pk_hi.saturating_sub(pk_lo) >= 5 {
                        hm.guess(
                            &x_region[pk_lo..pk_hi],
                            &y_gross_region[pk_lo..pk_hi],
                            &mut params,
                        );
                        if let Some(v) = params.get(hm.area()).map(|e| e.value)
                            && v.is_finite()
                            && v > 1e-8
                        {
                            area0 = v;
                        }
                        if let Some(v) = params.get(hm.sigma()).map(|e| e.value)
                            && v.is_finite()
                            && v > 0.0
                        {
                            s_init = v.clamp(0.25 * dx_reg, sigma_cap);
                        }
                        if let Some(v) = params.get(hm.tau()).map(|e| e.value)
                            && v.is_finite()
                            && v > 0.0
                        {
                            tau0 = v.clamp(0.05 * dx_reg, 0.9 * tau_hi);
                        }
                        if let Some(v) = params.get(hm.step_amplitude()).map(|e| e.value)
                            && v.is_finite()
                            && v >= 0.0
                        {
                            step0 = v / (self.peaks.len() as f64);
                        }
                    }
                    if bounded_shared_sigma {
                        let mu_lo = 0.08f64.mul_add(span, lo);
                        let mu_hi = (-0.08f64).mul_add(span, hi);
                        params
                            .set(hm.area(), area0)
                            .and_then(|p| p.min(1e-12))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        params
                            .set(hm.center(), mu0.clamp(mu_lo, mu_hi))
                            .and_then(|p| p.bounds(mu_lo, mu_hi))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        if i == 0 {
                            params
                                .set(hm.sigma(), shared_s0)
                                .and_then(|p| p.bounds(sigma_floor, sigma_cap))
                                .map_err(|_| FitError::InvalidInitialParams)?;
                        } else {
                            params
                                .tie(hm.sigma(), Tie::alias(first_sigma_name.as_str()))
                                .map_err(|_| FitError::InvalidInitialParams)?;
                        }
                        params
                            .set(hm.tail_fraction(), 0.15)
                            .and_then(|p| p.bounds(0.0, 0.85))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        params
                            .set(hm.tau(), tau0.min(0.9 * tau_hi))
                            .and_then(|p| p.bounds(0.05 * dx_reg, tau_hi))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        params
                            .set(hm.step_amplitude(), step0)
                            .and_then(|p| p.bounds(0.0, 2.0 * a0.max(1.0)))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                    } else {
                        params
                            .set(hm.area(), area0)
                            .and_then(|p| p.min(1e-12))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        params
                            .set(hm.center(), mu0)
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        params
                            .set(hm.sigma(), s_init.max(0.25 * dx_reg))
                            .and_then(|p| p.min(0.25 * dx_reg))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        params
                            .set(hm.tail_fraction(), 0.15)
                            .and_then(|p| p.bounds(0.0, 0.85))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        params
                            .set(hm.tau(), tau0.min(0.9 * tau_hi))
                            .and_then(|p| p.bounds(0.05 * dx_reg, tau_hi))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                        params
                            .set(hm.step_amplitude(), step0)
                            .and_then(|p| p.min(0.0))
                            .map_err(|_| FitError::InvalidInitialParams)?;
                    }
                }
            }
        }

        match &self.continuum {
            ContinuumHandle::None => {}
            ContinuumHandle::Linear(lin) => {
                let raw_c0 = seed_pivoted.and_then(|s| s.first().copied()).unwrap_or(0.0);
                let raw_c1 = seed_pivoted.and_then(|s| s.get(1).copied()).unwrap_or(0.0);
                // When Hypermet carries its own low-energy Compton step, anchor the initial
                // linear continuum at the high-energy (right) flank with zero initial slope
                // so the linear slope does not steal the Compton step height.
                let (c0, c1) = if is_hypermet && raw_c1 < 0.0 {
                    ((0.5 * full_span).mul_add(raw_c1, raw_c0), 0.0)
                } else {
                    (raw_c0, raw_c1)
                };
                if require_positive_continuum {
                    // INVARIANT: Poisson Cash / PG-stat log-likelihood requires strictly
                    // positive model predictions at every ROI bin; clamping `|c1| <= 0.95 * c0 / half_span`
                    // guarantees `c0 + c1 * (x - x_mid) > 0` across the entire fit span.
                    let region_lo = active_bounds
                        .iter()
                        .fold(f64::INFINITY, |acc, &(l, _)| acc.min(l));
                    let region_hi = active_bounds
                        .iter()
                        .fold(f64::NEG_INFINITY, |acc, &(_, u)| acc.max(u));
                    let half_span = (0.5 * (region_hi - region_lo)).max(dx_reg);
                    let c0_pos = c0.max(1e-3);
                    let max_slope = 0.95 * c0_pos / half_span;
                    params
                        .set(lin.coeff(0), c0_pos)
                        .and_then(|p| p.min(1e-6))
                        .map_err(|_| FitError::InvalidInitialParams)?;
                    params
                        .set(lin.coeff(1), c1.clamp(-max_slope, max_slope))
                        .and_then(|p| p.bounds(-max_slope, max_slope))
                        .map_err(|_| FitError::InvalidInitialParams)?;
                } else {
                    params
                        .set(lin.coeff(0), c0)
                        .map_err(|_| FitError::InvalidInitialParams)?;
                    params
                        .set(lin.coeff(1), c1)
                        .map_err(|_| FitError::InvalidInitialParams)?;
                }
            }
            ContinuumHandle::Quadratic(quad) => {
                let c0 = seed_pivoted.and_then(|s| s.first().copied()).unwrap_or(0.0);
                let c1 = seed_pivoted.and_then(|s| s.get(1).copied()).unwrap_or(0.0);
                let c2 = seed_pivoted.and_then(|s| s.get(2).copied()).unwrap_or(0.0);
                params
                    .set(quad.c0(), c0)
                    .map_err(|_| FitError::InvalidInitialParams)?;
                params
                    .set(quad.c1(), c1)
                    .map_err(|_| FitError::InvalidInitialParams)?;
                params
                    .set(quad.c2(), c2)
                    .map_err(|_| FitError::InvalidInitialParams)?;
            }
            ContinuumHandle::Stepped(lin, step) => {
                let c0 = seed_pivoted.and_then(|s| s.first().copied()).unwrap_or(0.0);
                let c1 = seed_pivoted.and_then(|s| s.get(1).copied()).unwrap_or(0.0);
                params
                    .set(lin.coeff(0), c0)
                    .map_err(|_| FitError::InvalidInitialParams)?;
                params
                    .set(lin.coeff(1), c1)
                    .map_err(|_| FitError::InvalidInitialParams)?;
                params
                    .set(step.step(), 0.0)
                    .map_err(|_| FitError::InvalidInitialParams)?;
                params
                    .tie(
                        step.center(),
                        Tie::alias(self.peaks[0].center_name().as_str()),
                    )
                    .map_err(|_| FitError::InvalidInitialParams)?;
                params
                    .tie(
                        step.sigma(),
                        Tie::alias(self.peaks[0].sigma_name().as_str()),
                    )
                    .map_err(|_| FitError::InvalidInitialParams)?;
            }
        }

        Ok(params)
    }
}

impl Default for PeakFitOptions {
    fn default() -> Self {
        Self {
            fit_type: FitType::Gaussian,
            weighting: RoiWeighting::Unweighted,
            scale_covar_chi2: true,
            bkg_type: BkgType::Linear,
            bkg_est_channels: 3,
            continuum_mode: ContinuumMode::Joint,
            max_iter: FIT_MAX_ITERATIONS,
            tolerance: DEFAULT_FIT_TOLERANCE,
            sigma_prior: None,
            integrate_bins: false,
        }
    }
}

impl PeakHandle {
    fn center_name(&self) -> String {
        match self {
            Self::Gaussian(g) => g.center().as_str().to_owned(),
            Self::Bortel(b) => b.center().as_str().to_owned(),
            Self::Voigt(v) => v.center().as_str().to_owned(),
            Self::CrystalBall(cb) => cb.center().as_str().to_owned(),
            Self::Hypermet(hm) => hm.center().as_str().to_owned(),
        }
    }

    fn param_names(&self) -> Vec<String> {
        match self {
            Self::Gaussian(g) => vec![
                g.amplitude().as_str().to_owned(),
                g.center().as_str().to_owned(),
                g.sigma().as_str().to_owned(),
            ],
            Self::Bortel(b) => vec![
                b.area().as_str().to_owned(),
                b.center().as_str().to_owned(),
                b.sigma().as_str().to_owned(),
                b.tau().as_str().to_owned(),
            ],
            Self::Voigt(v) => vec![
                v.area().as_str().to_owned(),
                v.center().as_str().to_owned(),
                v.sigma().as_str().to_owned(),
                v.gamma().as_str().to_owned(),
            ],
            Self::CrystalBall(cb) => vec![
                cb.amplitude().as_str().to_owned(),
                cb.center().as_str().to_owned(),
                cb.sigma().as_str().to_owned(),
                cb.alpha().as_str().to_owned(),
                cb.n().as_str().to_owned(),
            ],
            Self::Hypermet(hm) => vec![
                hm.area().as_str().to_owned(),
                hm.center().as_str().to_owned(),
                hm.sigma().as_str().to_owned(),
                hm.tail_fraction().as_str().to_owned(),
                hm.tau().as_str().to_owned(),
                hm.step_amplitude().as_str().to_owned(),
            ],
        }
    }

    fn sigma_name(&self) -> String {
        match self {
            Self::Gaussian(g) => g.sigma().as_str().to_owned(),
            Self::Bortel(b) => b.sigma().as_str().to_owned(),
            Self::Voigt(v) => v.sigma().as_str().to_owned(),
            Self::CrystalBall(cb) => cb.sigma().as_str().to_owned(),
            Self::Hypermet(hm) => hm.sigma().as_str().to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req<'a>(
        x_axis: &'a [f64],
        fg_counts: &'a [f64],
        fg_live_time: f64,
        bg: Option<(&'a [f64], f64)>,
        bounds: &'a [(f64, f64)],
        options: PeakFitOptions,
    ) -> RoiFitRequest<'a> {
        RoiFitRequest {
            x_axis,
            fg_counts,
            fg_live_time,
            bg,
            bounds,
            options,
        }
    }

    #[test]
    fn test_fit_roi_peaks_synthetic_peaks_and_errors() {
        let x: Vec<f64> = (0..100).map(|i| i as f64).collect();
        let fg: Vec<f64> = x
            .iter()
            .map(|&xi| {
                let d = xi - 50.0;
                200.0f64.mul_add((-0.5 * d * d / 9.0).exp(), 0.1f64.mul_add(xi, 10.0))
            })
            .collect();
        let bg: Vec<f64> = x.iter().map(|&xi| 0.05f64.mul_add(xi, 5.0)).collect();

        let out = fit_roi_peaks(&req(
            &x,
            &fg,
            10.0,
            None,
            &[(40.0, 60.0)],
            PeakFitOptions {
                weighting: RoiWeighting::Unweighted,
                scale_covar_chi2: true,
                bkg_type: BkgType::Linear,
                bkg_est_channels: 3,
                ..PeakFitOptions::default()
            },
        ))
        .unwrap();
        assert_eq!(out.fits.len(), 1);
        assert!((out.fits[0].mu() - 50.0).abs() < 0.05);
        assert!((out.fits[0].sigma() - 3.0).abs() < 0.05);
        assert!(out.fits[0].quality.dof > 0);

        let pure_fg: Vec<f64> = x
            .iter()
            .map(|&xi| {
                let d = xi - 50.0;
                200.0 * (-0.5 * d * d / 9.0).exp()
            })
            .collect();
        let zero_bg = vec![0.0; 100];
        let out_bg = fit_roi_peaks(&req(
            &x,
            &pure_fg,
            10.0,
            Some((&zero_bg, 10.0)),
            &[(40.0, 60.0)],
            PeakFitOptions {
                weighting: RoiWeighting::PoissonSigma,
                scale_covar_chi2: false,
                bkg_type: BkgType::None,
                bkg_est_channels: 0,
                ..PeakFitOptions::default()
            },
        ))
        .unwrap();
        assert_eq!(out_bg.fits.len(), 1);
        assert!((out_bg.fits[0].mu() - 50.0).abs() < 0.05);

        let out_none = fit_roi_peaks(&req(
            &x,
            &pure_fg,
            10.0,
            None,
            &[(40.0, 60.0)],
            PeakFitOptions {
                weighting: RoiWeighting::Unweighted,
                scale_covar_chi2: false,
                bkg_type: BkgType::None,
                bkg_est_channels: 0,
                ..PeakFitOptions::default()
            },
        ))
        .unwrap();
        assert_eq!(out_none.fits.len(), 1);

        let out_quad = fit_roi_peaks(&req(
            &x,
            &fg,
            10.0,
            Some((&bg, 10.0)),
            &[(40.0, 60.0)],
            PeakFitOptions {
                weighting: RoiWeighting::Unweighted,
                scale_covar_chi2: false,
                bkg_type: BkgType::Quadratic,
                bkg_est_channels: 4,
                ..PeakFitOptions::default()
            },
        ));
        assert!(out_quad.is_ok());

        assert!(matches!(
            fit_roi_peaks(&req(
                &x,
                &fg,
                10.0,
                None,
                &[],
                PeakFitOptions {
                    bkg_type: BkgType::None,
                    bkg_est_channels: 0,
                    ..PeakFitOptions::default()
                },
            )),
            Err(FitError::EmptyBounds)
        ));

        let zeros = vec![0.0; 100];
        assert!(matches!(
            fit_roi_peaks(&req(
                &x,
                &zeros,
                10.0,
                None,
                &[(40.0, 60.0), (200.0, 210.0)],
                PeakFitOptions {
                    bkg_type: BkgType::None,
                    bkg_est_channels: 0,
                    ..PeakFitOptions::default()
                },
            )),
            Err(FitError::InvalidInitialParams)
        ));

        let tiny_res = fit_roi_peaks(&req(
            &x,
            &fg,
            10.0,
            None,
            &[(0.0, 3.0)],
            PeakFitOptions {
                bkg_est_channels: 10,
                ..PeakFitOptions::default()
            },
        ));
        drop(tiny_res);
    }

    #[test]
    fn test_high_continuum_peak_with_poisson_weights_and_negative_net_wings() {
        let x: Vec<f64> = (0..60).map(f64::from).collect();
        let offsets = [-55.0_f64, 48.0, -62.0, 58.0, -45.0, 51.0];
        let fg: Vec<f64> = x
            .iter()
            .enumerate()
            .map(|(i, &xi)| {
                let bkg = (-2.5_f64).mul_add(xi, 5000.0);
                let z = (xi - 30.0) / 3.0;
                let sig = 300.0 * (-0.5 * z * z).exp();
                let jitter = if !(15..=45).contains(&i) {
                    0.0
                } else {
                    offsets[i % offsets.len()]
                };
                (bkg + sig + jitter).max(1.0)
            })
            .collect();

        let out = fit_roi_peaks(&req(
            &x,
            &fg,
            60.0,
            None,
            &[(12.0, 48.0)],
            PeakFitOptions {
                weighting: RoiWeighting::PoissonSigma,
                scale_covar_chi2: false,
                bkg_type: BkgType::Linear,
                bkg_est_channels: 4,
                ..PeakFitOptions::default()
            },
        ))
        .expect("Poisson-weighted fit with negative y_net wing bins should succeed");

        assert!(
            (out.fits[0].mu() - 30.0).abs() < 0.6,
            "mu={}",
            out.fits[0].mu()
        );
        assert!(
            (out.fits[0].a() - 300.0).abs() < 45.0,
            "a={}",
            out.fits[0].a()
        );
        assert!(
            (out.fits[0].sigma() - 3.0).abs() < 0.6,
            "sigma={}",
            out.fits[0].sigma()
        );
        assert!(
            out.fits[0].a_err() > 5.0 && out.fits[0].a_err() < 100.0,
            "a_err={}",
            out.fits[0].a_err()
        );
    }

    #[test]
    fn test_narrow_hpge_peak_and_mev_axis_sigma_guess() {
        let x_ch: Vec<f64> = (0..40).map(f64::from).collect();
        let sigma_ch = 0.9_f64;
        let fg_ch: Vec<f64> = x_ch
            .iter()
            .map(|&xi| {
                let z = (xi - 20.0) / sigma_ch;
                800.0f64.mul_add((-0.5 * z * z).exp(), 15.0)
            })
            .collect();
        let opts = PeakFitOptions {
            weighting: RoiWeighting::PoissonSigma,
            scale_covar_chi2: false,
            bkg_type: BkgType::Linear,
            bkg_est_channels: 3,
            ..PeakFitOptions::default()
        };
        let out_ch = fit_roi_peaks(&req(&x_ch, &fg_ch, 100.0, None, &[(15.0, 25.0)], opts))
            .expect("narrow HPGe peak should converge");
        assert!((out_ch.fits[0].mu() - 20.0).abs() < 0.05);
        assert!((out_ch.fits[0].sigma() - sigma_ch).abs() < 0.05);

        let dx_mev = 1.8e-4_f64;
        let x_mev: Vec<f64> = (0..40).map(|i| f64::from(i).mul_add(dx_mev, 0.5)).collect();
        let mu_mev = x_mev[20];
        let sigma_mev = sigma_ch * dx_mev;
        let out_mev = fit_roi_peaks(&req(
            &x_mev,
            &fg_ch,
            100.0,
            None,
            &[(x_mev[15], x_mev[25])],
            opts,
        ))
        .expect("MeV-calibrated narrow HPGe peak should converge");
        assert!((out_mev.fits[0].mu() - mu_mev).abs() < 0.05 * dx_mev);
        assert!((out_mev.fits[0].sigma() - sigma_mev).abs() < 0.05 * sigma_mev);
    }

    #[test]
    fn test_poisson_cash_with_background_uses_pg_stat() {
        let x: Vec<f64> = (620..=700).map(|i| i as f64).collect();
        // Background measured for 2x live time (scale = 0.5), with some flank bins
        // slightly exceeding foreground so naive subtraction produces negative bins.
        let bg: Vec<f64> = x
            .iter()
            .enumerate()
            .map(|(i, _)| if i % 5 == 0 { 16.0 } else { 10.0 })
            .collect();
        let fg: Vec<f64> = x
            .iter()
            .map(|&xi| {
                let z = (xi - 661.7) / 2.1;
                let source = 80.0f64.mul_add((-0.5 * z * z).exp(), 2.0);
                source + 5.0
            })
            .collect();

        let out = fit_roi_peaks(&req(
            &x,
            &fg,
            100.0,
            Some((&bg, 200.0)),
            &[(648.0, 676.0)],
            PeakFitOptions {
                fit_type: FitType::Gaussian,
                weighting: RoiWeighting::PoissonCash,
                scale_covar_chi2: false,
                bkg_type: BkgType::Linear,
                bkg_est_channels: 4,
                continuum_mode: ContinuumMode::Joint,
                ..PeakFitOptions::default()
            },
        ))
        .expect("PG-stat ROI fit with background spectrum should converge");

        assert!(out.converged);
        assert_eq!(out.fits.len(), 1);
        let fit = &out.fits[0];
        assert!((fit.mu() - 661.7).abs() < 0.15, "mu={}", fit.mu());
        assert!((fit.sigma() - 2.1).abs() < 0.15, "sigma={}", fit.sigma());
        assert!(fit.mu_err().is_finite() && fit.mu_err() > 0.0);
        assert!(fit.quality.reduced_chisq.is_some());
        assert!(fit.quality.durbin_watson.is_some());
        assert!(fit.quality.runs_p_value.is_some());
    }

    #[test]
    fn test_prepare_fit_data_and_cps_mode_poisson_weights() {
        let fg = [120.0, 250.0, 100.0];
        let bg = [40.0, 60.0, 40.0];
        let (y_cnt, u_cnt) = prepare_fit_data(&fg, 10.0, Some(&bg), Some(20.0));
        assert!((y_cnt[0] - 100.0).abs() < 1e-12);
        assert!((y_cnt[1] - 220.0).abs() < 1e-12);
        assert!((u_cnt[0] - 130.0_f64.sqrt()).abs() < 1e-12);

        let x: Vec<f64> = (0..50).map(f64::from).collect();
        let fg_cps: Vec<f64> = x
            .iter()
            .map(|&xi| {
                let z = (xi - 25.0) / 2.5;
                0.50_f64.mul_add((-0.5 * z * z).exp(), 0.02)
            })
            .collect();
        let out_cps = fit_roi_peaks(&req(
            &x,
            &fg_cps,
            1.0,
            None,
            &[(15.0, 35.0)],
            PeakFitOptions {
                weighting: RoiWeighting::PoissonSigma,
                scale_covar_chi2: true,
                bkg_type: BkgType::Linear,
                bkg_est_channels: 3,
                ..PeakFitOptions::default()
            },
        ))
        .expect("CPS-scaled Poisson-weighted fit should succeed");
        assert!((out_cps.fits[0].mu() - 25.0).abs() < 0.1);
        assert!((out_cps.fits[0].a() - 0.50).abs() < 0.02);
        assert!((out_cps.fits[0].sigma() - 2.5).abs() < 0.1);
    }

    #[test]
    fn test_sigma_map_prior_regularizes_peak_width() {
        let x: Vec<f64> = (630..=690).map(|i| i as f64).collect();
        let fg: Vec<f64> = x
            .iter()
            .map(|&xi| {
                let z = (xi - 661.7) / 2.6;
                60.0f64.mul_add((-0.5 * z * z).exp(), 5.0)
            })
            .collect();

        let out_unregularized = fit_roi_peaks(&req(
            &x,
            &fg,
            10.0,
            None,
            &[(650.0, 674.0)],
            PeakFitOptions {
                weighting: RoiWeighting::PoissonSigma,
                ..PeakFitOptions::default()
            },
        ))
        .unwrap();

        let out_prior = fit_roi_peaks(&req(
            &x,
            &fg,
            10.0,
            None,
            &[(650.0, 674.0)],
            PeakFitOptions {
                weighting: RoiWeighting::PoissonSigma,
                sigma_prior: Some((2.0, 0.15)),
                ..PeakFitOptions::default()
            },
        ))
        .unwrap();

        // Tight Gaussian MAP prior centered at 2.0 pulls fitted sigma toward 2.0.
        assert!(out_prior.fits[0].sigma() < out_unregularized.fits[0].sigma() - 0.1);
        assert!(out_prior.fits[0].quality.durbin_watson.is_some());
    }

    #[test]
    fn test_single_bin_spike_never_yields_sub_bin_width() {
        let dx = 0.182_981_f64;
        let roi_y = [
            1311.0, 1289.0, 1341.0, 1413.0, 1393.0, 1498.0, 1661.0, 1782.0, 1979.0, 2005.0, 2301.0,
            2356.0, 2518.0,
        ];
        let pad = 8usize;
        let n = roi_y.len() + 2 * pad;
        let x: Vec<f64> = (0..n)
            .map(|k| (k as f64 - pad as f64).mul_add(dx, 103.157_664))
            .collect();
        let fg: Vec<f64> = (0..n)
            .map(|k| roi_y[k.saturating_sub(pad).min(roi_y.len() - 1)])
            .collect();
        for weighting in [RoiWeighting::Unweighted, RoiWeighting::PoissonSigma] {
            let res = fit_roi_peaks(&req(
                &x,
                &fg,
                2638.8,
                None,
                &[(103.0, 105.5)],
                PeakFitOptions {
                    weighting,
                    scale_covar_chi2: true,
                    bkg_type: BkgType::Linear,
                    bkg_est_channels: 3,
                    ..PeakFitOptions::default()
                },
            ));
            if let Ok(out) = res {
                for f in &out.fits {
                    assert!(
                        f.sigma() >= 0.6 * dx,
                        "weighting={weighting:?}: accepted sub-bin width collapse: sigma = {:.4} ({:.2} ch)",
                        f.sigma(),
                        f.sigma() / dx
                    );
                }
            }
        }
    }

    #[test]
    fn test_skewed_gaussian_stepped_continuum_flank_locked_and_poisson_cash() {
        let x: Vec<f64> = (0..80).map(|i| (i as f64).mul_add(0.8, 630.0)).collect();
        let mut bortel_y = vec![0.0; x.len()];
        let mut step_y = vec![0.0; x.len()];
        Bortel::new("b_").eval_into(&x, &[4000.0, 661.7, 1.5, 1.0], &mut bortel_y);
        ErfcStep::new("s_").eval_into(&x, &[30.0, 661.7, 1.5], &mut step_y);
        let fg: Vec<f64> = x
            .iter()
            .enumerate()
            .map(|(i, &xi)| bortel_y[i] + step_y[i] + (-0.03f64).mul_add(xi, 40.0))
            .collect();

        let out = fit_roi_peaks(&req(
            &x,
            &fg,
            100.0,
            None,
            &[(642.0, 680.0)],
            PeakFitOptions {
                fit_type: FitType::SkewedGaussian,
                weighting: RoiWeighting::Unweighted,
                scale_covar_chi2: false,
                bkg_type: BkgType::Stepped,
                bkg_est_channels: 4,
                continuum_mode: ContinuumMode::Joint,
                ..PeakFitOptions::default()
            },
        ))
        .expect("SkewedGaussian + Stepped continuum should converge");
        assert_eq!(out.fits.len(), 1);
        let f = &out.fits[0];
        assert!((f.mu() - 661.7).abs() < 0.05, "mu={}", f.mu());
        assert!((f.sigma() - 1.5).abs() < 0.05, "sigma={}", f.sigma());
        assert!((f.tau().unwrap() - 1.0).abs() < 0.05, "tau={:?}", f.tau());
        assert!(
            matches!(f.continuum, ContinuumShape::Stepped { step, .. } if (step - 30.0).abs() < 1.0),
            "expected Stepped continuum with step ~ 30, got {:?}",
            f.continuum
        );

        // FlankLocked mode works for both Gaussian and SkewedGaussian
        for fit_type in [FitType::Gaussian, FitType::SkewedGaussian] {
            let out_flank = fit_roi_peaks(&req(
                &x,
                &fg,
                100.0,
                None,
                &[(642.0, 680.0)],
                PeakFitOptions {
                    fit_type,
                    weighting: RoiWeighting::Unweighted,
                    scale_covar_chi2: false,
                    bkg_type: BkgType::Linear,
                    bkg_est_channels: 4,
                    continuum_mode: ContinuumMode::FlankLocked,
                    ..PeakFitOptions::default()
                },
            ))
            .expect("FlankLocked mode should succeed");
            assert_eq!(out_flank.fits.len(), 1);
        }

        // Low-count PoissonCash mode recovers exact peak with goodness-of-fit p_value
        let fg_low: Vec<f64> = x
            .iter()
            .map(|&xi| {
                let z = (xi - 661.7) / 1.8;
                12.0f64.mul_add((-0.5 * z * z).exp(), 1.5)
            })
            .collect();
        let out_cash = fit_roi_peaks(&req(
            &x,
            &fg_low,
            10.0,
            None,
            &[(650.0, 674.0)],
            PeakFitOptions {
                fit_type: FitType::Gaussian,
                weighting: RoiWeighting::PoissonCash,
                scale_covar_chi2: false,
                bkg_type: BkgType::Linear,
                bkg_est_channels: 4,
                continuum_mode: ContinuumMode::Joint,
                ..PeakFitOptions::default()
            },
        ))
        .expect("PoissonCash ROI fit should converge");
        assert!((out_cash.fits[0].mu() - 661.7).abs() < 0.05);
        let kaastra_p = out_cash.fits[0]
            .quality
            .p_value
            .expect("Kaastra GoF p_value");
        assert!(
            kaastra_p.is_finite() && (0.0..=1.0).contains(&kaastra_p),
            "expected finite Kaastra p_value in [0, 1], got {kaastra_p}"
        );
    }

    #[test]
    fn test_unimodal_sub_sparrow_doublet_seeding_and_stability() {
        let x: Vec<f64> = (0..160).map(|i| f64::from(i).mul_add(2.5, 900.0)).collect();
        let sigma = 27.0_f64;
        let mu1 = 1085.8_f64;
        let mu2 = 1112.1_f64;
        let fg: Vec<f64> = x
            .iter()
            .map(|&e| {
                let bkg = (-0.08_f64).mul_add(e - 900.0, 65.0);
                let g1 = 95.0 * (-0.5 * ((e - mu1) / sigma).powi(2)).exp();
                let g2 = 85.0 * (-0.5 * ((e - mu2) / sigma).powi(2)).exp();
                bkg + g1 + g2
            })
            .collect();

        let m = searchsorted_left(&x, 0.5 * (mu1 + mu2));
        let l1 = searchsorted_left(&x, (-2.5_f64).mul_add(sigma, mu1)).saturating_sub(3);
        let r2 = (searchsorted_left(&x, 2.5_f64.mul_add(sigma, mu2)) + 3).min(x.len() - 1);
        let bounds = [(x[l1], x[m + 1]), (x[m], x[r2])];

        let out = fit_roi_peaks(&req(
            &x,
            &fg,
            300.0,
            None,
            &bounds,
            PeakFitOptions {
                weighting: RoiWeighting::PoissonSigma,
                scale_covar_chi2: false,
                bkg_type: BkgType::Linear,
                bkg_est_channels: 3,
                ..PeakFitOptions::default()
            },
        ))
        .expect("unimodal sub-Sparrow 2-ROI blend should converge");

        assert!(out.converged);
        assert_eq!(out.fits.len(), 2);
        let mut mus = [out.fits[0].mu(), out.fits[1].mu()];
        mus.sort_by(f64::total_cmp);
        assert!((mus[0] - mu1).abs() < 6.0, "mu0={}", mus[0]);
        assert!((mus[1] - mu2).abs() < 6.0, "mu1={}", mus[1]);
        for f in &out.fits {
            assert!(f.a() > 20.0 && f.a().is_finite());
            assert!((f.sigma() - sigma).abs() < 8.0, "sigma={}", f.sigma());
            assert!(f.peak_area_err.is_finite() && f.peak_area_err > 0.0);
        }

        let mut seed: u64 = 0xDEAD_BEEF_CAFE_1234;
        let fg_noisy: Vec<f64> = fg
            .iter()
            .map(|&lam| {
                let mut sum = 0.0_f64;
                for _ in 0..6 {
                    seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                    sum += ((seed >> 33) as f64) / ((1u64 << 31) as f64);
                }
                let z = (sum - 3.0) * std::f64::consts::SQRT_2;
                z.mul_add(lam.sqrt(), lam).max(1.0)
            })
            .collect();

        let out_noisy = fit_roi_peaks(&req(
            &x,
            &fg_noisy,
            300.0,
            None,
            &bounds,
            PeakFitOptions {
                weighting: RoiWeighting::PoissonSigma,
                scale_covar_chi2: true,
                bkg_type: BkgType::Linear,
                bkg_est_channels: 3,
                ..PeakFitOptions::default()
            },
        ))
        .expect("noisy sub-Sparrow blend should remain stable");
        assert_eq!(out_noisy.fits.len(), 2);
        for f in &out_noisy.fits {
            assert!(f.a() > 10.0 && f.a().is_finite());
            assert!(f.mu() >= x[l1] && f.mu() <= x[r2]);
            assert!(f.sigma() > 12.0 && f.sigma() < 45.0);
            assert!(f.peak_area_err.is_finite() && f.peak_area_err > 0.0);
        }
    }

    #[test]
    fn test_hpge_k40_linear_continuum_not_trapped_above_right_flank() {
        // Real HPGe K-40 ROI (DetX_Th_Cyklotron, 1454.53..1467.76 keV):
        // left baseline ~22 counts, right baseline ~15 counts, peak ~629 counts with low-energy tail.
        let roi_y: [f64; 72] = [
            26.0, 20.0, 22.0, 24.0, 18.0, 20.0, 11.0, 25.0, 22.0, 24.0, 24.0, 30.0, 28.0, 27.0,
            29.0, 32.0, 46.0, 48.0, 57.0, 63.0, 71.0, 92.0, 100.0, 114.0, 150.0, 181.0, 221.0,
            256.0, 309.0, 364.0, 431.0, 530.0, 535.0, 556.0, 623.0, 629.0, 615.0, 525.0, 517.0,
            445.0, 355.0, 308.0, 246.0, 187.0, 125.0, 87.0, 70.0, 51.0, 28.0, 23.0, 14.0, 14.0,
            15.0, 16.0, 14.0, 15.0, 10.0, 19.0, 18.0, 14.0, 12.0, 12.0, 15.0, 13.0, 16.0, 20.0,
            14.0, 20.0, 19.0, 20.0, 10.0, 22.0,
        ];
        let x0 = 1_454.642_480_963_514_8_f64;
        let dx = 0.183_126_874_284_602_f64;
        let pad = 4usize;
        let n = roi_y.len() + 2 * pad;
        let x: Vec<f64> = (0..n)
            .map(|k| ((k as f64) - (pad as f64)).mul_add(dx, x0))
            .collect();
        let fg: Vec<f64> = (0..n)
            .map(|k| {
                if k < pad {
                    roi_y[0]
                } else if k >= pad + roi_y.len() {
                    roi_y[roi_y.len() - 1]
                } else {
                    roi_y[k - pad]
                }
            })
            .collect();

        // 1. Joint mode must satisfy unweighted normal equations (zero residual sum & first moment)
        //    and must not get trapped with an upward-sloping baseline above the right flank.
        let out_joint = fit_roi_peaks(&req(
            &x,
            &fg,
            100.0,
            None,
            &[(1454.53, 1467.76)],
            PeakFitOptions {
                fit_type: FitType::Gaussian,
                weighting: RoiWeighting::Unweighted,
                bkg_type: BkgType::Linear,
                bkg_est_channels: 1,
                continuum_mode: ContinuumMode::Joint,
                tolerance: 1e-6,
                ..PeakFitOptions::default()
            },
        ))
        .expect("joint linear fit should succeed");
        let fit_joint = &out_joint.fits[0];
        let x_roi = &x[pad..pad + roi_y.len()];
        let cont_joint = fit_joint.eval_continuum(x_roi);
        let peak_joint = fit_joint.eval_peak(x_roi);
        let x_mid = 0.5 * (x_roi[0] + x_roi[x_roi.len() - 1]);
        let res_sum: f64 = roi_y
            .iter()
            .zip(peak_joint.iter().zip(cont_joint.iter()))
            .map(|(&y, (&p, &c))| y - (p + c))
            .sum();
        let moment_sum: f64 = x_roi
            .iter()
            .zip(roi_y.iter())
            .zip(peak_joint.iter().zip(cont_joint.iter()))
            .map(|((&xi, &y), (&p, &c))| (xi - x_mid) * (y - (p + c)))
            .sum();
        assert!(
            res_sum.abs() < 1e-1,
            "joint unweighted fit violated sum(r)=0: res_sum={res_sum:.3}, cont_lo={:.2}, cont_hi={:.2}",
            cont_joint[0],
            cont_joint[cont_joint.len() - 1],
        );
        assert!(
            moment_sum.abs() < 1.0,
            "joint unweighted fit violated sum((x-x_mid)*r)=0: moment_sum={moment_sum:.3}, cont_lo={:.2}, cont_hi={:.2}",
            cont_joint[0],
            cont_joint[cont_joint.len() - 1],
        );
        assert!(
            cont_joint[cont_joint.len() - 1] < cont_joint[0],
            "expected downward-sloping continuum on Compton-stepped peak, got lo={:.2}, hi={:.2}",
            cont_joint[0],
            cont_joint[cont_joint.len() - 1],
        );

        // 2. FlankLocked mode must anchor directly to the ROI edge channels.
        let out_flank = fit_roi_peaks(&req(
            &x,
            &fg,
            100.0,
            None,
            &[(1454.53, 1467.76)],
            PeakFitOptions {
                fit_type: FitType::Gaussian,
                weighting: RoiWeighting::Unweighted,
                bkg_type: BkgType::Linear,
                bkg_est_channels: 1,
                continuum_mode: ContinuumMode::FlankLocked,
                tolerance: 1e-6,
                ..PeakFitOptions::default()
            },
        ))
        .expect("flank-locked linear fit should succeed");
        let cont_flank = out_flank.fits[0].eval_continuum(x_roi);
        assert!(
            (cont_flank[0] - roi_y[0]).abs() < 1e-6
                && (cont_flank[cont_flank.len() - 1] - roi_y[roi_y.len() - 1]).abs() < 1e-6,
            "flank-locked continuum should anchor to ROI edge channels: got ({:.2}, {:.2}), expected ({:.2}, {:.2})",
            cont_flank[0],
            cont_flank[cont_flank.len() - 1],
            roi_y[0],
            roi_y[roi_y.len() - 1],
        );
    }

    mod prop_tests {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(24))]
            #[test]
            fn prop_gaussian_fitter_recovers_synthetic_peak_and_anchors_flank_continuum(
                amp in 200.0_f64..5000.0_f64,
                mu in 40.0_f64..60.0_f64,
                sigma in 1.5_f64..3.5_f64,
                bkg_c0 in 20.0_f64..200.0_f64,
                bkg_slope in -0.5_f64..0.5_f64,
            ) {
                let x: Vec<f64> = (0..100).map(|i| i as f64).collect();
                let y: Vec<f64> = x
                    .iter()
                    .map(|&xi| {
                        let bkg = bkg_slope.mul_add(xi - 50.0, bkg_c0).max(1.0);
                        let g = amp * (-0.5 * ((xi - mu) / sigma).powi(2)).exp();
                        bkg + g
                    })
                    .collect();

                let out = fit_roi_peaks(&req(
                    &x,
                    &y,
                    1.0,
                    None,
                    &[(20.0, 80.0)],
                    PeakFitOptions {
                        fit_type: FitType::Gaussian,
                        weighting: RoiWeighting::Unweighted,
                        bkg_type: BkgType::Linear,
                        bkg_est_channels: 3,
                        continuum_mode: ContinuumMode::FlankLocked,
                        tolerance: 1e-6,
                        ..PeakFitOptions::default()
                    },
                ))
                .unwrap();
                let fit = &out.fits[0];
                prop_assert!(fit.mu().is_finite() && fit.sigma().is_finite() && fit.a().is_finite());
                prop_assert!((fit.mu() - mu).abs() < 0.25, "mu={}, got {}", mu, fit.mu());
                prop_assert!((fit.sigma() - sigma).abs() < 0.25, "sigma={}, got {}", sigma, fit.sigma());
            }
        }
    }

    #[test]
    fn test_rslmfit_03_bortel_exact_fwhm_voigt_crystalball_and_cancel() {
        let x: Vec<f64> = (0..120).map(|i| 600.0 + (i as f64)).collect();

        // 1. Bortel exact derived FWHM (> Gaussian core) & shifted mode (< mu) + cost_history
        {
            let mut y = vec![0.0; x.len()];
            Bortel::new("b_").eval_into(&x, &[8000.0, 662.0, 2.5, 4.0], &mut y);
            for yi in &mut y {
                *yi += 15.0;
            }
            let out = fit_roi_peaks(&req(
                &x,
                &y,
                1.0,
                None,
                &[(625.0, 685.0)],
                PeakFitOptions {
                    fit_type: FitType::SkewedGaussian,
                    bkg_type: BkgType::Linear,
                    ..PeakFitOptions::default()
                },
            ))
            .unwrap();
            let fit = &out.fits[0];
            assert!(fit.quality.iterations.unwrap_or(0) > 0);
            assert!(!out.cost_history.is_empty());
            assert!(fit.quality.derived_fwhm.is_some());
            assert!(fit.quality.derived_mode.is_some());
            let gauss_core_fwhm = 2.354_820_045_030_949_3 * fit.sigma();
            assert!(
                fit.fwhm() > gauss_core_fwhm * 1.15,
                "Bortel FWHM {} should exceed Gaussian core {}",
                fit.fwhm(),
                gauss_core_fwhm
            );
            assert!(fit.mode() < fit.mu());
        }

        // 2. Voigt profile fit + exact derived FWHM
        {
            let mut y = vec![0.0; x.len()];
            Voigt::new("v_").eval_into(&x, &[4000.0, 661.7, 2.0, 1.5], &mut y);
            for yi in &mut y {
                *yi += 20.0;
            }
            let out = fit_roi_peaks(&req(
                &x,
                &y,
                1.0,
                None,
                &[(625.0, 695.0)],
                PeakFitOptions {
                    fit_type: FitType::Voigt,
                    bkg_type: BkgType::Linear,
                    ..PeakFitOptions::default()
                },
            ))
            .unwrap();
            let fit = &out.fits[0];
            assert!((fit.mu() - 661.7).abs() < 0.05);
            assert!((fit.gamma().unwrap() - 1.5).abs() < 0.05);
            assert!(fit.quality.derived_fwhm.is_some());
        }

        // 3. CrystalBall profile fit
        {
            let mut y = vec![0.0; x.len()];
            CrystalBall::new("cb_").eval_into(&x, &[500.0, 662.0, 2.5, 1.2, 3.0], &mut y);
            for yi in &mut y {
                *yi += 10.0;
            }
            let out = fit_roi_peaks(&req(
                &x,
                &y,
                1.0,
                None,
                &[(620.0, 690.0)],
                PeakFitOptions {
                    fit_type: FitType::CrystalBall,
                    bkg_type: BkgType::Linear,
                    ..PeakFitOptions::default()
                },
            ))
            .unwrap();
            let fit = &out.fits[0];
            assert!((fit.mu() - 662.0).abs() < 0.05);
            assert!((fit.sigma() - 2.5).abs() < 0.05);
            assert!(fit.quality.derived_fwhm.is_some());
        }

        // 4. Cooperative cancellation returns FitError::Cancelled
        {
            let y: Vec<f64> = x
                .iter()
                .map(|&xi| 500.0_f64.mul_add((-0.5 * ((xi - 661.7) / 2.2).powi(2)).exp(), 10.0))
                .collect();
            let flag = Arc::new(AtomicBool::new(true));
            let err = fit_roi_peaks_cancellable(
                &req(
                    &x,
                    &y,
                    1.0,
                    None,
                    &[(640.0, 680.0)],
                    PeakFitOptions::default(),
                ),
                Some(flag),
            )
            .unwrap_err();
            assert!(matches!(err, FitError::Cancelled));
        }
    }

    #[test]
    fn test_rslmfit_04_hypermet_wstat_on_off_and_finite_bin_integration() {
        let x: Vec<f64> = (0..180).map(|i| (i as f64).mul_add(0.6, 610.0)).collect();

        // 1. Phillips-Marlow Hypermet HPGe photopeak fit (net photopeak area excludes Compton step)
        {
            let mut y = vec![0.0; x.len()];
            let true_area = 2_400.0_f64;
            Hypermet::new("hm_").eval_into(
                &x,
                &[true_area, 661.7, 1.8, 0.18, 2.6, 14.0],
                &mut y,
            );
            for yi in &mut y {
                *yi += 25.0;
            }
            let out = fit_roi_peaks(&req(
                &x,
                &y,
                1.0,
                None,
                &[(630.0, 695.0)],
                PeakFitOptions {
                    fit_type: FitType::Hypermet,
                    bkg_type: BkgType::Linear,
                    ..PeakFitOptions::default()
                },
            ))
            .unwrap();
            let fit = &out.fits[0];
            assert!((fit.mu() - 661.7).abs() < 0.05);
            assert!((fit.sigma() - 1.8).abs() < 0.05);
            assert!(
                (fit.a() - true_area).abs() < 0.03 * true_area,
                "got peak={:?}, continuum={:?}",
                fit.peak,
                fit.continuum
            );
            assert!(fit.quality.derived_fwhm.is_some());
            assert!(!out.cost_history.is_empty());
        }

        // 2. Wachter-Cash PoissonWStat On/Off low-count background-profiled fit + cost_history
        {
            // Foreground exposure 100 s, background exposure 500 s (exposure_ratio = 0.2).
            // True background rate creates 10 counts per bin in 500 s (2 counts in 100 s, with 0-count bins).
            let bg_counts: Vec<f64> = (0..x.len())
                .map(|i| if i % 7 == 0 { 0.0 } else { 10.0 })
                .collect();
            let fg_counts: Vec<f64> = x
                .iter()
                .zip(bg_counts.iter())
                .map(|(&xi, &bi)| {
                    let sig = 35.0 * (-0.5 * ((xi - 661.7) / 2.1).powi(2)).exp();
                    0.2f64.mul_add(bi, sig + 1.5).round()
                })
                .collect();
            let out = fit_roi_peaks(&req(
                &x,
                &fg_counts,
                100.0,
                Some((&bg_counts, 500.0)),
                &[(635.0, 690.0)],
                PeakFitOptions {
                    fit_type: FitType::Gaussian,
                    weighting: RoiWeighting::PoissonCash,
                    bkg_type: BkgType::Linear,
                    ..PeakFitOptions::default()
                },
            ))
            .unwrap();
            assert!((out.fits[0].mu() - 661.7).abs() < 0.15);
            assert!(!out.cost_history.is_empty());
        }

        // 3. Baker-Cousins finite-bin integration eliminates Sheppard's dx^2 / 12 width inflation
        {
            // Coarse 1.0 keV bins with narrow true sigma = 0.85 keV
            let x_coarse: Vec<f64> = (640..=684).map(f64::from).collect();
            let true_sig = 0.85_f64;
            let true_amp = 1_000.0_f64;
            // Generate exact bin-averaged histogram counts via erf difference
            let y_binned: Vec<f64> = x_coarse
                .iter()
                .map(|&xc| {
                    let z_hi = (xc + 0.5 - 661.7) / (std::f64::consts::SQRT_2 * true_sig);
                    let z_lo = (xc - 0.5 - 661.7) / (std::f64::consts::SQRT_2 * true_sig);
                    let bin_avg = true_amp
                        * 0.5
                        * std::f64::consts::TAU.sqrt()
                        * true_sig
                        * (rslmfit::special::erf(z_hi) - rslmfit::special::erf(z_lo));
                    bin_avg + 15.0
                })
                .collect();

            let point_fit = fit_roi_peaks(&req(
                &x_coarse,
                &y_binned,
                1.0,
                None,
                &[(645.0, 678.0)],
                PeakFitOptions {
                    integrate_bins: false,
                    ..PeakFitOptions::default()
                },
            ))
            .unwrap();
            let int_fit = fit_roi_peaks(&req(
                &x_coarse,
                &y_binned,
                1.0,
                None,
                &[(645.0, 678.0)],
                PeakFitOptions {
                    integrate_bins: true,
                    ..PeakFitOptions::default()
                },
            ))
            .unwrap();

            let err_point = (point_fit.fits[0].sigma() - true_sig).abs();
            let err_int = (int_fit.fits[0].sigma() - true_sig).abs();
            assert!(
                err_int < 1e-4 && err_int < 0.02 * err_point,
                "integrate_bins should eliminate Sheppard width inflation: int_err={err_int}, point_err={err_point}"
            );
        }
    }
}
