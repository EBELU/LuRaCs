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

mod continuum;
mod model;
mod params;
mod postprocess;
mod seeding;
mod solver;
#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use thiserror::Error;

use super::fit_result::{BkgType, ContinuumMode, Fit, FitType, RoiWeighting};
use super::polyfit::PolyfitError;
use crate::helpers::searchsorted_left;
use continuum::{
    FlankBackgroundInput, descending_to_pivoted, fit_and_subtract_background,
    should_use_joint_continuum,
};
use postprocess::{AssembleOutcomeInput, assemble_roi_outcome};
use seeding::initial_peak_guesses;
use solver::{SolveStageInput, build_and_run_solver, build_weights, build_wstat_bg};

pub(super) const DEFAULT_FIT_TOLERANCE: f64 = 1e-10_f64;
const FIT_MAX_ITERATIONS: usize = 200;
pub(super) const SQRT_2PI: f64 = 2.506_628_274_631_000_7;

/// Convenience `Result` alias for [`FitError`].
pub type FitterResult<T> = Result<T, FitError>;

/// Error returned by ROI peak fitting.
#[derive(Debug, Clone, Copy, Error)]
pub enum FitError {
    /// Propagated from flank continuum seeding ([`super::polyfit::polyfit_weighted`]).
    #[error("background fit failed: {0}")]
    Background(#[from] PolyfitError),

    /// Fit was cancelled early via a cooperative cancellation flag.
    #[error("fit cancelled")]
    Cancelled,

    /// Caller provided an empty peak-bounds slice.
    #[error("empty bounds")]
    EmptyBounds,

    /// Initial parameter guess contains a degenerate value (`< 1e-8` or non-finite).
    #[error("invalid initial parameters (some value below 1e-8)")]
    InvalidInitialParams,

    /// Fit produced non-physical parameters, sub-bin collapse, or invalid covariance.
    #[error("fit produced non-physical result ({0})")]
    NonPhysical(&'static str),
}

/// Configuration options controlling [`fit_roi_peaks`].
#[derive(Debug, Clone, Copy)]
pub struct PeakFitOptions {
    /// Number of flank channels per side used to seed (or lock) the continuum polynomial.
    pub bkg_est_channels: usize,
    /// Continuum background model included in the ROI.
    pub bkg_type: BkgType,
    /// Whether continuum parameters are jointly optimized or locked to the flank fit.
    pub continuum_mode: ContinuumMode,
    /// Peak profile family to fit (Gaussian or Bortel skewed Gaussian).
    pub fit_type: FitType,
    /// Evaluate finite-bin-width Gauss–Legendre averages `(1 / dx) * int_{e_lo}^{e_hi} f(x) dx`
    /// (Baker & Cousins 1984) instead of bin-center point values, eliminating Sheppard's
    /// `dx^2 / 12` width inflation on narrow photopeaks (`sigma <= 1.5 * dx`).
    pub integrate_bins: bool,
    /// Maximum number of nonlinear solver iterations.
    pub max_iter: usize,
    /// Whether to scale parameter covariance by reduced `chi²` for least-squares fits.
    pub scale_covar_chi2: bool,
    /// Optional Gaussian MAP prior `(mean_sigma, prior_std)` anchoring peak `sigma`
    /// (e.g., from a detector resolution calibration curve) for low-count or blended peaks.
    pub sigma_prior: Option<(f64, f64)>,
    /// Relative parameter/cost convergence tolerance.
    pub tolerance: f64,
    /// Statistical weighting or likelihood objective.
    pub weighting: RoiWeighting,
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

/// Converged ROI peak-fit results returned by [`fit_roi_peaks`].
#[derive(Debug, Clone)]
pub struct RoiFitOutcome {
    /// Indicates whether the nonlinear solver converged to a physically valid solution.
    pub converged: bool,
    /// Per-iteration objective cost history recorded across `TrustRegionLm`, `Trf`, and `PoissonFisher`.
    pub cost_history: Vec<f64>,
    /// One [`Fit`] entry per active peak window in the ROI.
    pub fits: Vec<Fit>,
}

/// Input data and configuration for fitting one or more peaks within a shared ROI.
#[derive(Debug, Clone, Copy)]
pub struct RoiFitRequest<'req> {
    /// Optional `(background_counts, background_live_time_s)` for live-time-scaled subtraction or PG-stat.
    pub bg: Option<(&'req [f64], f64)>,
    /// Per-peak `(lower, upper)` window bounds in `x_axis` coordinates.
    pub bounds: &'req [(f64, f64)],
    /// Foreground spectrum counts matching `x_axis`.
    pub fg_counts: &'req [f64],
    /// Foreground acquisition live time in seconds (`s`).
    pub fg_live_time: f64,
    /// Solver, model, continuum, and weighting options.
    pub options: PeakFitOptions,
    /// Monotonically increasing energy (`keV`) or channel axis.
    pub x_axis: &'req [f64],
}

pub(super) struct RoiRegions<'data> {
    pub(super) uncert: &'data [f64],
    pub(super) x_vals: Vec<f64>,
    pub(super) y_gross: Vec<f64>,
    pub(super) y_net: Vec<f64>,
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
    validate_fit_request(req, cancel.as_ref())?;

    let opts = req.options;
    let (bg_y_axis, bg_live_time) = match req.bg {
        Some((bg_slice, live_time)) => (Some(bg_slice), Some(live_time)),
        None => (None, None),
    };
    let (y_axis, y_axis_uncert) =
        prepare_fit_data(req.fg_counts, req.fg_live_time, bg_y_axis, bg_live_time);

    let region_bounds = bounds_extent(req.bounds);
    let (region_min, region_max) = region_bounds;
    let i_region_lo = searchsorted_left(req.x_axis, region_min);
    let i_region_hi = searchsorted_left(req.x_axis, region_max);
    let mut regions = extract_roi_regions(
        req.x_axis,
        &y_axis,
        &y_axis_uncert,
        i_region_lo,
        i_region_hi,
    )?;
    let uncert_floor = region_uncert_floor(regions.uncert);
    let x_mid = region_midpoint(&regions.x_vals);

    let (flank_coeffs, flank_poly_cov, poly_order) = fit_and_subtract_background(
        &FlankBackgroundInput {
            bkg_est_channels: opts.bkg_est_channels,
            bkg_type: opts.bkg_type,
            region_max,
            region_min,
            uncert_floor,
            x_axis: req.x_axis,
            x_region: &regions.x_vals,
            y_axis: &y_axis,
            y_axis_uncert: &y_axis_uncert,
        },
        &mut regions.y_net,
    )?;

    let (guesses, active_bounds) = initial_peak_guesses(
        &regions.x_vals,
        &regions.y_net,
        &regions.y_gross,
        req.bounds,
    )?;
    let dx_reg = region_dx(&regions.x_vals);
    let peak_arity = fit_type_arity(opts.fit_type);
    let use_joint_continuum =
        should_use_joint_continuum(opts, guesses.len(), peak_arity, regions.x_vals.len());
    let y_fit_target: &[f64] = if use_joint_continuum {
        &regions.y_gross
    } else {
        &regions.y_net
    };

    let wstat_bg = build_wstat_bg(req, (i_region_lo, i_region_hi), use_joint_continuum);
    let weights = build_weights(opts.weighting, regions.uncert, uncert_floor);
    let seed_pivoted = flank_coeffs
        .as_deref()
        .map(|coeffs| descending_to_pivoted(coeffs, x_mid));
    let (fit_spec, report) = build_and_run_solver(SolveStageInput {
        active_bounds: &active_bounds,
        cancel,
        dx_reg,
        guesses: &guesses,
        options: opts,
        region_bounds,
        regions: &regions,
        seed_pivoted: seed_pivoted.as_deref(),
        use_joint_continuum,
        weights: &weights,
        wstat_bg: wstat_bg.as_ref(),
        x_mid,
        y_fit_target,
    })?;

    assemble_roi_outcome(
        &fit_spec,
        AssembleOutcomeInput {
            active_bounds: &active_bounds,
            flank_coeffs,
            flank_poly_cov,
            peak_arity,
            poly_order,
            region_bounds,
            report,
            req,
            use_joint_continuum,
            weights: &weights,
            wstat_bg: wstat_bg.as_ref(),
            x_mid,
            x_region: &regions.x_vals,
            y_axis: &y_axis,
            y_axis_uncert: &y_axis_uncert,
            y_fit_target,
        },
    )
}

pub(super) fn bounds_extent(bounds: &[(f64, f64)]) -> (f64, f64) {
    let min_val = bounds
        .iter()
        .fold(f64::INFINITY, |acc, &(lo, hi)| acc.min(lo).min(hi));
    let max_val = bounds
        .iter()
        .fold(f64::NEG_INFINITY, |acc, &(lo, hi)| acc.max(lo).max(hi));
    (min_val, max_val)
}

fn extract_roi_regions<'data>(
    x_axis: &[f64],
    y_axis: &[f64],
    y_axis_uncert: &'data [f64],
    i_region_lo: usize,
    i_region_hi: usize,
) -> FitterResult<RoiRegions<'data>> {
    let x_vals = x_axis
        .get(i_region_lo..i_region_hi)
        .filter(|slice| !slice.is_empty())
        .ok_or(FitError::InvalidInitialParams)?
        .to_vec();
    let y_gross = y_axis
        .get(i_region_lo..i_region_hi)
        .ok_or(FitError::InvalidInitialParams)?
        .to_vec();
    let y_net = y_gross.clone();
    let uncert = y_axis_uncert
        .get(i_region_lo..i_region_hi)
        .ok_or(FitError::InvalidInitialParams)?;
    if !x_vals.iter().all(|val| val.is_finite())
        || !y_gross.iter().all(|val| val.is_finite())
        || !uncert.iter().all(|val| val.is_finite())
    {
        return Err(FitError::InvalidInitialParams);
    }
    Ok(RoiRegions {
        uncert,
        x_vals,
        y_gross,
        y_net,
    })
}

const fn fit_type_arity(fit_type: FitType) -> usize {
    match fit_type {
        FitType::SkewedGaussian | FitType::Voigt => 4,
        FitType::CrystalBall => 5,
        FitType::Hypermet => 6,
        FitType::Gaussian | FitType::None => 3,
    }
}

pub(super) fn prepare_fit_data(
    fg_y_axis: &[f64],
    fg_live_time: f64,
    bg_y_axis: Option<&[f64]>,
    bg_live_time: Option<f64>,
) -> (Vec<f64>, Vec<f64>) {
    match (bg_y_axis, bg_live_time) {
        (Some(bg_slice), Some(bg_lt)) if fg_live_time > 0.0_f64 && bg_lt > 0.0_f64 => {
            let scale = fg_live_time / bg_lt;
            let scale_sq = scale * scale;
            let net_counts: Vec<f64> = fg_y_axis
                .iter()
                .zip(bg_slice.iter())
                .map(|(&fg_val, &bg_val)| bg_val.mul_add(-scale, fg_val))
                .collect();
            let uncerts: Vec<f64> = fg_y_axis
                .iter()
                .zip(bg_slice.iter())
                .map(|(&fg_val, &bg_val)| {
                    bg_val
                        .max(0.0_f64)
                        .mul_add(scale_sq, fg_val.max(0.0_f64))
                        .sqrt()
                })
                .collect();
            (net_counts, uncerts)
        }
        _ => {
            let counts = fg_y_axis.to_vec();
            let uncerts: Vec<f64> = counts.iter().map(|val| val.max(0.0_f64).sqrt()).collect();
            (counts, uncerts)
        }
    }
}

pub(super) fn region_dx(x_region: &[f64]) -> f64 {
    if let (Some(&first), Some(&last)) = (x_region.first(), x_region.last())
        && x_region.len() >= 2
    {
        let span = last - first;
        let denom = usize_to_f64(x_region.len().saturating_sub(1));
        (span / denom).max(1e-12_f64)
    } else {
        1.0_f64
    }
}

pub(super) const fn region_midpoint(x_region: &[f64]) -> f64 {
    match (x_region.first(), x_region.last()) {
        (Some(&first), Some(&last)) => f64::midpoint(first, last),
        _ => 0.0_f64,
    }
}

fn region_uncert_floor(u_region: &[f64]) -> f64 {
    let max_u = u_region
        .iter()
        .copied()
        .filter(|val| val.is_finite() && *val > 0.0_f64)
        .fold(0.0_f64, f64::max);
    if max_u >= 1.0_f64 {
        1.0_f64
    } else if max_u > 0.0_f64 {
        (0.05_f64 * max_u).max(1e-6_f64)
    } else {
        1.0_f64
    }
}

pub(super) fn usize_to_f64(val: usize) -> f64 {
    f64::from(u32::try_from(val).unwrap_or(u32::MAX))
}

fn validate_fit_request(
    req: &RoiFitRequest<'_>,
    cancel: Option<&Arc<AtomicBool>>,
) -> FitterResult<()> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(FitError::Cancelled);
    }
    if req.bounds.is_empty() {
        return Err(FitError::EmptyBounds);
    }
    if !req.fg_live_time.is_finite()
        || !req
            .bounds
            .iter()
            .all(|&(lo, hi)| lo.is_finite() && hi.is_finite())
    {
        return Err(FitError::InvalidInitialParams);
    }
    Ok(())
}
