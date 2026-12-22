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

use std::ops::{Add, AddAssign};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use nalgebra::{DMatrix, DVector};
use rslmfit::models::{
    Bortel, CrystalBall, ErfcStep, Gaussian, Hypermet, Polynomial, Quadratic, Voigt,
};
use rslmfit::{
    CallbackAction, Component as _, EvalScratch, FitBuilder, FitReport, GaussOrder, Model,
    Objective, Parameters, PoissonFisher, Prior, TerminationReason, Tie, Trf, TrustRegionLm,
    Weights,
};
use thiserror::Error;

use super::fit_result::{
    BkgType, ContinuumMode, ContinuumShape, Fit, FitQuality, FitType, PeakShape, RoiWeighting,
};
use super::polyfit::{PolyfitError, polyfit_weighted};
use crate::helpers::{polyval, searchsorted_left};

const DEFAULT_FIT_TOLERANCE: f64 = 1e-10_f64;
const FIT_MAX_ITERATIONS: usize = 200;
const SQRT_2PI: f64 = 2.506_628_274_631_000_7;

type BackgroundFitResult = (Option<Vec<f64>>, Option<DMatrix<f64>>, usize);
type ExtractedContinuum = (Option<Vec<f64>>, Option<DMatrix<f64>>, usize, Option<f64>);
type InitialGuesses = (Vec<(f64, f64, f64)>, Vec<(f64, f64)>);
/// Delta-method derived `(fwhm, fwhm_err, mode, mode_err)` values for a single fitted peak.
type PeakDerivedMetrics = (Option<f64>, Option<f64>, Option<f64>, Option<f64>);

/// Convenience `Result` alias for [`FitError`].
pub type FitterResult<T> = Result<T, FitError>;

/// Error returned by ROI peak fitting.
#[derive(Debug, Clone, Copy, Error)]
pub enum FitError {
    /// Propagated from flank continuum seeding ([`polyfit_weighted`]).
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

enum ContinuumHandle {
    Linear(Polynomial),
    None,
    Quadratic(Quadratic),
    Stepped(Polynomial, ErfcStep),
}

enum PeakHandle {
    Bortel(Bortel),
    CrystalBall(CrystalBall),
    Gaussian(Gaussian),
    Hypermet(Hypermet),
    Voigt(Voigt),
}

struct AssembleOutcomeInput<'data> {
    active_bounds: &'data [(f64, f64)],
    flank_coeffs: Option<Vec<f64>>,
    flank_poly_cov: Option<DMatrix<f64>>,
    peak_arity: usize,
    poly_order: usize,
    region_bounds: (f64, f64),
    report: FitReport<f64>,
    req: &'data RoiFitRequest<'data>,
    use_joint_continuum: bool,
    weights: &'data Weights,
    wstat_bg: Option<&'data (&'data [f64], Vec<f64>, f64)>,
    x_mid: f64,
    x_region: &'data [f64],
    y_axis: &'data [f64],
    y_axis_uncert: &'data [f64],
    y_fit_target: &'data [f64],
}

struct ComposedRoiModel {
    continuum: ContinuumHandle,
    model: Model<f64>,
    peaks: Vec<PeakHandle>,
}

struct EvaluateFittedPeaksInput<'data> {
    active_bounds: &'data [(f64, f64)],
    base_quality: FitQuality,
    bkg_coeffs: Option<&'data [f64]>,
    bkg_cov: Option<&'data DMatrix<f64>>,
    bkg_est_channels: usize,
    cov_is_pivoted: bool,
    fit_type: FitType,
    param_cov: &'data DMatrix<f64>,
    peak_arity: usize,
    peak_flat: &'data [f64],
    per_peak_derived: &'data [PeakDerivedMetrics],
    poly_order: usize,
    region_bounds: (f64, f64),
    step_val: Option<f64>,
    x_axis: &'data [f64],
    x_mid: f64,
    x_region: &'data [f64],
    y_axis: &'data [f64],
    y_axis_uncert: &'data [f64],
}

struct FlankBackgroundInput<'data> {
    bkg_est_channels: usize,
    bkg_type: BkgType,
    region_max: f64,
    region_min: f64,
    uncert_floor: f64,
    x_axis: &'data [f64],
    x_region: &'data [f64],
    y_axis: &'data [f64],
    y_axis_uncert: &'data [f64],
}

struct MakeParamsInput<'data> {
    active_bounds: &'data [(f64, f64)],
    bounded_shared_sigma: bool,
    dx_reg: f64,
    guesses: &'data [(f64, f64, f64)],
    require_positive_continuum: bool,
    seed_pivoted: Option<&'data [f64]>,
    x_region: &'data [f64],
    y_gross_region: &'data [f64],
}

struct PeakParamCtx<'data> {
    amp0: f64,
    bounded_shared_sigma: bool,
    dx_reg: f64,
    first_sigma_name: &'data str,
    flank_step_est: f64,
    hi: f64,
    lo: f64,
    mu0: f64,
    n_peaks: usize,
    peak_idx: usize,
    shared_s0: f64,
    sigma0: f64,
    sigma_cap: f64,
    sigma_floor: f64,
    span: f64,
    x_region: &'data [f64],
    y_gross_region: &'data [f64],
}

struct RetrySolveInput<'data> {
    active_bounds: &'data [(f64, f64)],
    dx_reg: f64,
    guesses: &'data [(f64, f64, f64)],
    region_bounds: (f64, f64),
    require_positive_continuum: bool,
    seed_pivoted: Option<&'data [f64]>,
    y_gross_region: &'data [f64],
}

struct RoiRegions<'data> {
    uncert: &'data [f64],
    x_vals: Vec<f64>,
    y_gross: Vec<f64>,
    y_net: Vec<f64>,
}

struct SeedWindowCtx<'data> {
    dx_reg: f64,
    min_sigma: f64,
    windows: &'data [(f64, f64, usize, usize)],
    x_region: &'data [f64],
    y_gross_region: &'data [f64],
    y_net_region: &'data [f64],
}

struct SolveStageInput<'data> {
    active_bounds: &'data [(f64, f64)],
    cancel: Option<Arc<AtomicBool>>,
    dx_reg: f64,
    guesses: &'data [(f64, f64, f64)],
    options: PeakFitOptions,
    region_bounds: (f64, f64),
    regions: &'data RoiRegions<'data>,
    seed_pivoted: Option<&'data [f64]>,
    use_joint_continuum: bool,
    weights: &'data Weights,
    wstat_bg: Option<&'data (&'data [f64], Vec<f64>, f64)>,
    x_mid: f64,
    y_fit_target: &'data [f64],
}

struct SolverContext<'data> {
    cancel: Option<Arc<AtomicBool>>,
    fit_spec: &'data ComposedRoiModel,
    max_iter: usize,
    options: PeakFitOptions,
    tol: f64,
    use_cash: bool,
    weights: &'data Weights,
    wstat_bg: Option<&'data (&'data [f64], Vec<f64>, f64)>,
    x_region: &'data [f64],
    y_fit_target: &'data [f64],
}

impl ComposedRoiModel {
    fn build(
        fit_type: FitType,
        bkg_type: BkgType,
        n_peaks: usize,
        x_mid: f64,
        bin_width: Option<f64>,
    ) -> FitterResult<Self> {
        let mut peaks = Vec::with_capacity(n_peaks);
        let mut model: Option<Model<f64>> = None;

        for idx in 0..n_peaks {
            let prefix = format!("p{idx}_");
            let (handle, comp_model) = match fit_type {
                FitType::SkewedGaussian => {
                    let bortel = Bortel::new(prefix);
                    let comp = Model::from(bortel.clone());
                    (PeakHandle::Bortel(bortel), comp)
                }
                FitType::Voigt => {
                    let voigt = Voigt::new(prefix);
                    let comp = Model::from(voigt.clone());
                    (PeakHandle::Voigt(voigt), comp)
                }
                FitType::CrystalBall => {
                    let cb_model = CrystalBall::new(prefix);
                    let comp = Model::from(cb_model.clone());
                    (PeakHandle::CrystalBall(cb_model), comp)
                }
                FitType::Hypermet => {
                    let hm_model = Hypermet::new(prefix);
                    let comp = Model::from(hm_model.clone());
                    (PeakHandle::Hypermet(hm_model), comp)
                }
                FitType::Gaussian | FitType::None => {
                    let gauss = Gaussian::new(prefix);
                    let comp = Model::from(gauss.clone());
                    (PeakHandle::Gaussian(gauss), comp)
                }
            };
            peaks.push(handle);
            model = Some(match model {
                None => comp_model,
                Some(acc) => Add::add(acc, comp_model),
            });
        }

        let Some(mut model) = model else {
            return Err(FitError::EmptyBounds);
        };
        let continuum = match bkg_type {
            BkgType::None => ContinuumHandle::None,
            BkgType::Linear => {
                let lin = Polynomial::new("bkg_", 1).with_pivot(x_mid);
                AddAssign::add_assign(&mut model, lin.clone());
                ContinuumHandle::Linear(lin)
            }
            BkgType::Quadratic => {
                let quad = Quadratic::new("bkg_").with_pivot(x_mid);
                AddAssign::add_assign(&mut model, quad.clone());
                ContinuumHandle::Quadratic(quad)
            }
            BkgType::Stepped => {
                let lin = Polynomial::new("bkg_", 1).with_pivot(x_mid);
                let step = ErfcStep::new("step_");
                AddAssign::add_assign(&mut model, lin.clone());
                AddAssign::add_assign(&mut model, step.clone());
                ContinuumHandle::Stepped(lin, step)
            }
        };

        // Optional Baker & Cousins (1984) finite-bin-width Gauss-Legendre averaging:
        // (1 / dx) * int_{x_i - dx/2}^{x_i + dx/2} f(x) dx preserves counts-per-bin units while
        // eliminating Sheppard's dx^2 / 12 width inflation on narrow peaks.
        if let Some(dx) = bin_width
            && dx.is_finite()
            && dx > 0.0_f64
            && let Ok(integrated) = model.clone().integrate_bins(dx, GaussOrder::Five)
        {
            model = integrated;
        }

        Ok(Self {
            continuum,
            model,
            peaks,
        })
    }

    fn extract_continuum(&self, report: &FitReport<f64>, x_mid: f64) -> ExtractedContinuum {
        match &self.continuum {
            ContinuumHandle::None => (None, None, 0, None),
            ContinuumHandle::Linear(lin) => {
                let c0 = report.value(lin.coeff(0)).unwrap_or(0.0_f64);
                let c1 = report.value(lin.coeff(1)).unwrap_or(0.0_f64);
                let coeffs = pivoted_to_descending(&[c0, c1], x_mid);
                let cov = sub_covariance(report, &[lin.coeff(0).as_str(), lin.coeff(1).as_str()]);
                (Some(coeffs), cov, 1, None)
            }
            ContinuumHandle::Quadratic(quad) => {
                let c0 = report.value(quad.c0()).unwrap_or(0.0_f64);
                let c1 = report.value(quad.c1()).unwrap_or(0.0_f64);
                let c2 = report.value(quad.c2()).unwrap_or(0.0_f64);
                let coeffs = pivoted_to_descending(&[c0, c1, c2], x_mid);
                let cov = sub_covariance(
                    report,
                    &[quad.c0().as_str(), quad.c1().as_str(), quad.c2().as_str()],
                );
                (Some(coeffs), cov, 2, None)
            }
            ContinuumHandle::Stepped(lin, step) => {
                let c0 = report.value(lin.coeff(0)).unwrap_or(0.0_f64);
                let c1 = report.value(lin.coeff(1)).unwrap_or(0.0_f64);
                let step_val = report.value(step.step()).unwrap_or(0.0_f64);
                let coeffs = pivoted_to_descending(&[c0, c1], x_mid);
                let cov = sub_covariance(report, &[lin.coeff(0).as_str(), lin.coeff(1).as_str()]);
                (Some(coeffs), cov, 1, Some(step_val))
            }
        }
    }

    fn make_params(&self, input: &MakeParamsInput<'_>) -> FitterResult<Parameters> {
        let mut params = self
            .model
            .make_params()
            .map_err(|_err| FitError::InvalidInitialParams)?;

        let first_peak = self.peaks.first().ok_or(FitError::EmptyBounds)?;
        let first_sigma_name = first_peak.sigma_name();
        let is_hypermet = matches!(first_peak, PeakHandle::Hypermet(_));
        let (region_lo_all, region_hi_all) = bounds_extent(input.active_bounds);
        let full_span = (region_hi_all - region_lo_all).max(input.dx_reg);

        self.set_peak_params(&mut params, input, &first_sigma_name, full_span)?;
        self.set_continuum_params(&mut params, input, is_hypermet, full_span)?;

        Ok(params)
    }

    fn set_continuum_params(
        &self,
        params: &mut Parameters,
        input: &MakeParamsInput<'_>,
        is_hypermet: bool,
        full_span: f64,
    ) -> FitterResult<()> {
        match &self.continuum {
            ContinuumHandle::None => {}
            ContinuumHandle::Linear(lin) => {
                set_linear_continuum_params(params, lin, input, is_hypermet, full_span)?;
            }
            ContinuumHandle::Quadratic(quad) => {
                let c0 = input
                    .seed_pivoted
                    .and_then(|seed| seed.first().copied())
                    .unwrap_or(0.0_f64);
                let c1 = input
                    .seed_pivoted
                    .and_then(|seed| seed.get(1).copied())
                    .unwrap_or(0.0_f64);
                let c2 = input
                    .seed_pivoted
                    .and_then(|seed| seed.get(2).copied())
                    .unwrap_or(0.0_f64);
                params
                    .set(quad.c0(), c0)
                    .map_err(|_err| FitError::InvalidInitialParams)?;
                params
                    .set(quad.c1(), c1)
                    .map_err(|_err| FitError::InvalidInitialParams)?;
                params
                    .set(quad.c2(), c2)
                    .map_err(|_err| FitError::InvalidInitialParams)?;
            }
            ContinuumHandle::Stepped(lin, step) => {
                let first_peak = self.peaks.first().ok_or(FitError::EmptyBounds)?;
                let c0 = input
                    .seed_pivoted
                    .and_then(|seed| seed.first().copied())
                    .unwrap_or(0.0_f64);
                let c1 = input
                    .seed_pivoted
                    .and_then(|seed| seed.get(1).copied())
                    .unwrap_or(0.0_f64);
                params
                    .set(lin.coeff(0), c0)
                    .map_err(|_err| FitError::InvalidInitialParams)?;
                params
                    .set(lin.coeff(1), c1)
                    .map_err(|_err| FitError::InvalidInitialParams)?;
                params
                    .set(step.step(), 0.0_f64)
                    .map_err(|_err| FitError::InvalidInitialParams)?;
                params
                    .tie(step.center(), Tie::alias(first_peak.center_name().as_str()))
                    .map_err(|_err| FitError::InvalidInitialParams)?;
                params
                    .tie(step.sigma(), Tie::alias(first_peak.sigma_name().as_str()))
                    .map_err(|_err| FitError::InvalidInitialParams)?;
            }
        }
        Ok(())
    }

    fn set_peak_params(
        &self,
        params: &mut Parameters,
        input: &MakeParamsInput<'_>,
        first_sigma_name: &str,
        full_span: f64,
    ) -> FitterResult<()> {
        let sigma_floor = (0.65_f64 * input.dx_reg).max(1e-9_f64);
        let max_span = input
            .active_bounds
            .iter()
            .map(|(lo, hi)| (hi - lo).abs())
            .fold(input.dx_reg, f64::max);
        let sigma_cap = (0.65_f64 * max_span).max(sigma_floor * 4.0_f64);

        let shared_s0 = if input.bounded_shared_sigma {
            let n_guesses = usize_to_f64(input.guesses.len()).max(1.0_f64);
            let mean_s: f64 = input.guesses.iter().map(|(_, _, sig)| *sig).sum::<f64>() / n_guesses;
            mean_s.clamp(sigma_floor * 1.05_f64, sigma_cap * 0.95_f64)
        } else {
            0.0_f64
        };

        let flank_step_est = input
            .seed_pivoted
            .and_then(|seed| seed.get(1).copied())
            .map_or(0.0_f64, |c1| (-c1 * full_span).max(0.0_f64));

        for (peak_idx, ((handle, &(amp0, mu0, sigma0)), &(lo, hi))) in self
            .peaks
            .iter()
            .zip(input.guesses.iter())
            .zip(input.active_bounds.iter())
            .enumerate()
        {
            let ctx = PeakParamCtx {
                amp0,
                bounded_shared_sigma: input.bounded_shared_sigma,
                dx_reg: input.dx_reg,
                first_sigma_name,
                flank_step_est,
                hi,
                lo,
                mu0,
                n_peaks: self.peaks.len(),
                peak_idx,
                shared_s0,
                sigma0,
                sigma_cap,
                sigma_floor,
                span: (hi - lo).max(input.dx_reg),
                x_region: input.x_region,
                y_gross_region: input.y_gross_region,
            };
            match handle {
                PeakHandle::Gaussian(gauss) => set_gaussian_params(params, gauss, &ctx)?,
                PeakHandle::Bortel(bortel) => set_bortel_params(params, bortel, &ctx)?,
                PeakHandle::Voigt(voigt) => set_voigt_params(params, voigt, &ctx)?,
                PeakHandle::CrystalBall(cb_model) => {
                    set_crystal_ball_params(params, cb_model, &ctx)?;
                }
                PeakHandle::Hypermet(hm_model) => set_hypermet_params(params, hm_model, &ctx)?,
            }
        }
        Ok(())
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
            Self::Gaussian(gauss) => gauss.center().as_str().to_owned(),
            Self::Bortel(bortel) => bortel.center().as_str().to_owned(),
            Self::Voigt(voigt) => voigt.center().as_str().to_owned(),
            Self::CrystalBall(cb_model) => cb_model.center().as_str().to_owned(),
            Self::Hypermet(hm_model) => hm_model.center().as_str().to_owned(),
        }
    }

    fn param_names(&self) -> Vec<String> {
        match self {
            Self::Gaussian(gauss) => vec![
                gauss.amplitude().as_str().to_owned(),
                gauss.center().as_str().to_owned(),
                gauss.sigma().as_str().to_owned(),
            ],
            Self::Bortel(bortel) => vec![
                bortel.area().as_str().to_owned(),
                bortel.center().as_str().to_owned(),
                bortel.sigma().as_str().to_owned(),
                bortel.tau().as_str().to_owned(),
            ],
            Self::Voigt(voigt) => vec![
                voigt.area().as_str().to_owned(),
                voigt.center().as_str().to_owned(),
                voigt.sigma().as_str().to_owned(),
                voigt.gamma().as_str().to_owned(),
            ],
            Self::CrystalBall(cb_model) => vec![
                cb_model.amplitude().as_str().to_owned(),
                cb_model.center().as_str().to_owned(),
                cb_model.sigma().as_str().to_owned(),
                cb_model.alpha().as_str().to_owned(),
                cb_model.n().as_str().to_owned(),
            ],
            Self::Hypermet(hm_model) => vec![
                hm_model.area().as_str().to_owned(),
                hm_model.center().as_str().to_owned(),
                hm_model.sigma().as_str().to_owned(),
                hm_model.tail_fraction().as_str().to_owned(),
                hm_model.tau().as_str().to_owned(),
                hm_model.step_amplitude().as_str().to_owned(),
            ],
        }
    }

    fn sigma_name(&self) -> String {
        match self {
            Self::Gaussian(gauss) => gauss.sigma().as_str().to_owned(),
            Self::Bortel(bortel) => bortel.sigma().as_str().to_owned(),
            Self::Voigt(voigt) => voigt.sigma().as_str().to_owned(),
            Self::CrystalBall(cb_model) => cb_model.sigma().as_str().to_owned(),
            Self::Hypermet(hm_model) => hm_model.sigma().as_str().to_owned(),
        }
    }
}

impl SolverContext<'_> {
    fn attach_cancel_and_history<'builder>(
        mut builder: FitBuilder<'builder, f64>,
        cancel: Option<&Arc<AtomicBool>>,
    ) -> FitBuilder<'builder, f64> {
        builder = builder.record_history(true);
        if let Some(flag) = cancel {
            let flag_cb = Arc::clone(flag);
            builder = builder.callback(move |_| {
                if flag_cb.load(Ordering::Relaxed) {
                    CallbackAction::Stop
                } else {
                    CallbackAction::Continue
                }
            });
        }
        builder
    }

    fn make_priors(&self, shared_sigma: bool) -> Vec<Prior> {
        let Some((mean, std)) = self.options.sigma_prior else {
            return Vec::new();
        };
        if !mean.is_finite() || mean <= 0.0_f64 || !std.is_finite() || std <= 0.0_f64 {
            return Vec::new();
        }
        let limit = if shared_sigma {
            1
        } else {
            self.fit_spec.peaks.len()
        };
        self.fit_spec
            .peaks
            .iter()
            .take(limit)
            .map(|handle| Prior::gaussian(handle.sigma_name(), mean, std))
            .collect()
    }

    fn run_solver(&self, params: &Parameters, use_trf: bool) -> rslmfit::Result<FitReport<f64>> {
        let priors = self.make_priors(use_trf);
        if let Some((fg_reg, bg_counts, exposure_ratio)) = self.wstat_bg.as_ref() {
            let builder = Self::attach_cancel_and_history(
                self.fit_spec
                    .model
                    .fit(params, self.x_region, fg_reg)
                    .objective(Objective::PoissonWStat {
                        bg_counts: bg_counts.clone(),
                        exposure_ratio: *exposure_ratio,
                    })
                    .priors(priors.clone()),
                self.cancel.as_ref(),
            );
            let res = if use_trf {
                builder
                    .solver(
                        Trf::default()
                            .with_max_iter(self.max_iter)
                            .with_tolerances(self.tol, self.tol, self.tol),
                    )
                    .run()
            } else {
                builder
                    .solver(
                        PoissonFisher::default()
                            .with_max_iter(self.max_iter)
                            .with_tolerances(self.tol, self.tol, self.tol),
                    )
                    .run()
            };
            res.or_else(|_err| self.run_wls(params, use_trf, &priors))
        } else if self.use_cash {
            let builder = Self::attach_cancel_and_history(
                self.fit_spec
                    .model
                    .fit(params, self.x_region, self.y_fit_target)
                    .objective(Objective::PoissonCash)
                    .priors(priors.clone()),
                self.cancel.as_ref(),
            );
            builder
                .solver(
                    PoissonFisher::default()
                        .with_max_iter(self.max_iter)
                        .with_tolerances(self.tol, self.tol, self.tol),
                )
                .run()
                .or_else(|_err| {
                    // Fallback to PoissonSigma WLS if an extreme flank slope drives
                    // initial continuum bins <= 0 where Cash log-likelihood is undefined.
                    self.run_wls(params, use_trf, &priors)
                })
        } else {
            self.run_wls(params, use_trf, &priors)
        }
    }

    fn run_wls(
        &self,
        params: &Parameters,
        use_trf: bool,
        priors: &[Prior],
    ) -> rslmfit::Result<FitReport<f64>> {
        let builder = Self::attach_cancel_and_history(
            self.fit_spec
                .model
                .fit(params, self.x_region, self.y_fit_target)
                .weights(self.weights.clone())
                .priors(priors.to_vec())
                .scale_covar(self.options.scale_covar_chi2),
            self.cancel.as_ref(),
        );
        if use_trf || self.options.fit_type == FitType::Hypermet {
            builder
                .solver(
                    Trf::default()
                        .with_max_iter(self.max_iter)
                        .with_tolerances(self.tol, self.tol, self.tol),
                )
                .run()
        } else {
            builder
                .solver(
                    TrustRegionLm::default()
                        .with_max_iter(self.max_iter)
                        .with_tolerances(self.tol, self.tol, self.tol),
                )
                .run()
        }
    }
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
    if cancel
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::Relaxed))
    {
        return Err(FitError::Cancelled);
    }
    if req.bounds.is_empty() {
        return Err(FitError::EmptyBounds);
    }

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

const fn effective_tolerance(tol: f64) -> f64 {
    if tol.is_finite() && tol > 0.0_f64 {
        tol
    } else {
        DEFAULT_FIT_TOLERANCE
    }
}

fn assemble_roi_outcome(
    fit_spec: &ComposedRoiModel,
    input: AssembleOutcomeInput<'_>,
) -> FitterResult<RoiFitOutcome> {
    let opts = input.req.options;
    let (bkg_coeffs, bkg_cov_pivoted, bkg_poly_order, step_val) = if input.use_joint_continuum {
        fit_spec.extract_continuum(&input.report, input.x_mid)
    } else {
        (
            input.flank_coeffs,
            input.flank_poly_cov,
            input.poly_order,
            None,
        )
    };

    let (peak_flat, peak_cov) = extract_peaks_and_cov(
        fit_spec,
        &input.report,
        input.x_region,
        input.use_joint_continuum,
        bkg_coeffs.as_deref(),
        bkg_cov_pivoted.as_ref(),
        bkg_poly_order,
    )?;

    let diag_y: &[f64] = if matches!(input.report.objective(), Objective::PoissonWStat { .. }) {
        input
            .wstat_bg
            .map_or(input.y_fit_target, |(fg_reg, _, _)| *fg_reg)
    } else {
        input.y_fit_target
    };
    let quality = build_fit_quality(&input.report, input.x_region, diag_y, input.weights);
    let per_peak_derived = extract_per_peak_derived(fit_spec, &input.report);

    let eval_input = EvaluateFittedPeaksInput {
        active_bounds: input.active_bounds,
        base_quality: quality,
        bkg_coeffs: bkg_coeffs.as_deref(),
        bkg_cov: bkg_cov_pivoted.as_ref(),
        bkg_est_channels: opts.bkg_est_channels,
        cov_is_pivoted: input.use_joint_continuum,
        fit_type: opts.fit_type,
        param_cov: &peak_cov,
        peak_arity: input.peak_arity,
        peak_flat: &peak_flat,
        per_peak_derived: &per_peak_derived,
        poly_order: bkg_poly_order,
        region_bounds: input.region_bounds,
        step_val,
        x_axis: input.req.x_axis,
        x_mid: input.x_mid,
        x_region: input.x_region,
        y_axis: input.y_axis,
        y_axis_uncert: input.y_axis_uncert,
    };
    let results = evaluate_fitted_peaks(&eval_input);

    tracing::debug!(
        peaks = results.len(),
        fit_type = ?opts.fit_type,
        bkg_type = ?opts.bkg_type,
        weighting = ?opts.weighting,
        joint_continuum = input.use_joint_continuum,
        reduced_chisq = ?input.report.reduced_chisq,
        iterations = input.report.niter,
        "rslmfit ROI peak fit completed"
    );

    Ok(RoiFitOutcome {
        converged: true,
        cost_history: input.report.cost_history,
        fits: results,
    })
}

fn bounds_extent(bounds: &[(f64, f64)]) -> (f64, f64) {
    let min_val = bounds
        .iter()
        .fold(f64::INFINITY, |acc, &(lo, hi)| acc.min(lo).min(hi));
    let max_val = bounds
        .iter()
        .fold(f64::NEG_INFINITY, |acc, &(lo, hi)| acc.max(lo).max(hi));
    (min_val, max_val)
}

fn build_and_run_solver(
    input: SolveStageInput<'_>,
) -> FitterResult<(ComposedRoiModel, FitReport<f64>)> {
    let fit_spec = ComposedRoiModel::build(
        input.options.fit_type,
        if input.use_joint_continuum {
            input.options.bkg_type
        } else {
            BkgType::None
        },
        input.guesses.len(),
        input.x_mid,
        input.options.integrate_bins.then_some(input.dx_reg),
    )?;
    let use_cash = input.wstat_bg.is_none()
        && input.options.weighting == RoiWeighting::PoissonCash
        && (input.use_joint_continuum || input.options.bkg_type == BkgType::None)
        && input
            .y_fit_target
            .iter()
            .all(|&val| val.is_finite() && val >= 0.0_f64);

    let solver_ctx = SolverContext {
        cancel: input.cancel,
        fit_spec: &fit_spec,
        max_iter: input.options.max_iter.max(1),
        options: input.options,
        tol: effective_tolerance(input.options.tolerance),
        use_cash,
        weights: input.weights,
        wstat_bg: input.wstat_bg,
        x_region: &input.regions.x_vals,
        y_fit_target: input.y_fit_target,
    };

    let retry_input = RetrySolveInput {
        active_bounds: input.active_bounds,
        dx_reg: input.dx_reg,
        guesses: input.guesses,
        region_bounds: input.region_bounds,
        require_positive_continuum: use_cash || input.wstat_bg.is_some(),
        seed_pivoted: input.seed_pivoted,
        y_gross_region: &input.regions.y_gross,
    };
    let report = solve_with_retry(&solver_ctx, &retry_input)?;
    Ok((fit_spec, report))
}

fn build_continuum_shape(
    bkg_coeffs: Option<&[f64]>,
    step_val: Option<f64>,
    peak_flat: &[f64],
) -> ContinuumShape {
    match (bkg_coeffs, step_val) {
        (Some([slope, intercept, ..]), Some(step)) => ContinuumShape::Stepped {
            linear_coeffs: [*slope, *intercept],
            step,
            center: peak_flat.get(1).copied().unwrap_or(0.0_f64),
            sigma: peak_flat.get(2).copied().unwrap_or(1e-9_f64).max(1e-9_f64),
        },
        (Some(coeffs), _) if !coeffs.is_empty() => ContinuumShape::Polynomial {
            coeffs: coeffs.to_vec(),
        },
        _ => ContinuumShape::None,
    }
}

fn build_fit_quality(
    report: &FitReport<f64>,
    x_region: &[f64],
    diag_y: &[f64],
    weights: &Weights,
) -> FitQuality {
    let p_value = report
        .kaastra_gof(x_region)
        .ok()
        .map(|kaastra| kaastra.p_value)
        .filter(|val| val.is_finite())
        .or(report.p_value);
    let diag = report.diagnostics(x_region, diag_y, weights).ok();
    FitQuality {
        derived_fwhm: None,
        derived_fwhm_err: None,
        derived_mode: None,
        derived_mode_err: None,
        dof: report.dof,
        durbin_watson: diag
            .as_ref()
            .map(|item| item.durbin_watson)
            .filter(|val| val.is_finite()),
        iterations: Some(report.niter),
        p_value,
        reduced_chisq: report.reduced_chisq,
        runs_p_value: diag
            .as_ref()
            .map(|item| item.runs_p_value)
            .filter(|val| val.is_finite()),
    }
}

fn build_peak_shape(fit_type: FitType, peak_slice: &[f64], errs: &[f64]) -> PeakShape {
    let val = |idx: usize| peak_slice.get(idx).copied().unwrap_or(0.0_f64);
    let err = |idx: usize| errs.get(idx).copied().unwrap_or(0.0_f64);
    match fit_type {
        FitType::SkewedGaussian => PeakShape::SkewedGaussian {
            area: val(0),
            area_err: err(0),
            center: val(1),
            center_err: err(1),
            sigma: val(2),
            sigma_err: err(2),
            tau: val(3),
            tau_err: err(3),
        },
        FitType::Voigt => PeakShape::Voigt {
            amplitude: val(0),
            amplitude_err: err(0),
            center: val(1),
            center_err: err(1),
            sigma: val(2),
            sigma_err: err(2),
            gamma: val(3),
            gamma_err: err(3),
        },
        FitType::CrystalBall => PeakShape::CrystalBall {
            amplitude: val(0),
            amplitude_err: err(0),
            center: val(1),
            center_err: err(1),
            sigma: val(2),
            sigma_err: err(2),
            alpha: val(3),
            alpha_err: err(3),
            n: val(4),
            n_err: err(4),
        },
        FitType::Hypermet => PeakShape::Hypermet {
            area: val(0),
            area_err: err(0),
            center: val(1),
            center_err: err(1),
            sigma: val(2),
            sigma_err: err(2),
            tail_fraction: val(3),
            tail_fraction_err: err(3),
            tau: val(4),
            tau_err: err(4),
            step_amplitude: val(5),
            step_amplitude_err: err(5),
        },
        FitType::Gaussian | FitType::None => PeakShape::Gaussian {
            amplitude: val(0),
            amplitude_err: err(0),
            center: val(1),
            center_err: err(1),
            sigma: val(2),
            sigma_err: err(2),
        },
    }
}

fn build_weights(weighting: RoiWeighting, u_region: &[f64], uncert_floor: f64) -> Weights {
    match weighting {
        RoiWeighting::Unweighted => Weights::Unweighted,
        RoiWeighting::PoissonSigma | RoiWeighting::PoissonCash => {
            let sigma_vec: Vec<f64> = u_region
                .iter()
                .map(|&uncert| uncert.max(uncert_floor))
                .collect();
            Weights::Sigma(sigma_vec)
        }
    }
}

fn build_wstat_bg<'req>(
    req: &RoiFitRequest<'req>,
    region_range: (usize, usize),
    use_joint_continuum: bool,
) -> Option<(&'req [f64], Vec<f64>, f64)> {
    let (i_region_lo, i_region_hi) = region_range;
    if req.options.weighting != RoiWeighting::PoissonCash
        || (!use_joint_continuum && req.options.bkg_type != BkgType::None)
    {
        return None;
    }
    let (bg_full, bg_lt) = req.bg?;
    if req.fg_live_time <= 0.0_f64 || bg_lt <= 0.0_f64 {
        return None;
    }
    let fg_reg = req.fg_counts.get(i_region_lo..i_region_hi)?;
    let bg_reg = bg_full.get(i_region_lo..i_region_hi)?;
    (fg_reg.iter().all(|&val| val.is_finite() && val >= 0.0_f64)
        && bg_reg.iter().all(|&val| val.is_finite() && val >= 0.0_f64))
    .then(|| (fg_reg, bg_reg.to_vec(), req.fg_live_time / bg_lt))
}

fn compute_bkg_variance(
    bkg_coeffs: Option<&[f64]>,
    bkg_cov: Option<&DMatrix<f64>>,
    x_peak: &[f64],
    poly_order: usize,
    cov_is_pivoted: bool,
    x_mid: f64,
) -> f64 {
    let (Some(_), Some(poly_cov)) = (bkg_coeffs, bkg_cov) else {
        return 0.0_f64;
    };
    let n_pk = x_peak.len();
    let n_terms = poly_order.saturating_add(1);
    if cov_is_pivoted {
        let mut g_bkg = DVector::zeros(n_terms);
        for &xv in x_peak {
            let offset = xv - x_mid;
            let mut pow = 1.0_f64;
            for coeff_slot in g_bkg.iter_mut() {
                *coeff_slot += pow;
                pow *= offset;
            }
        }
        let mut cov_g = DVector::zeros(n_terms);
        poly_cov.mul_to(&g_bkg, &mut cov_g);
        g_bkg.dot(&cov_g)
    } else {
        let mut design = DMatrix::zeros(n_pk, n_terms);
        for (row, &xv) in x_peak.iter().enumerate() {
            for col in 0..n_terms {
                let exp = i32::try_from(poly_order.saturating_sub(col)).unwrap_or(i32::MAX);
                if let Some(cell) = design.get_mut((row, col)) {
                    *cell = xv.powi(exp);
                }
            }
        }
        let mut temp = DMatrix::zeros(n_pk, n_terms);
        design.mul_to(poly_cov, &mut temp);
        let mut bkg_peak_cov = DMatrix::zeros(n_pk, n_pk);
        temp.mul_to(&design.transpose(), &mut bkg_peak_cov);
        let ones = DVector::from_element(n_pk, 1.0_f64);
        let mut cov_ones = DVector::zeros(n_pk);
        bkg_peak_cov.mul_to(&ones, &mut cov_ones);
        ones.dot(&cov_ones)
    }
}

fn compute_peak_area_and_grad(
    fit_type: FitType,
    peak: &PeakShape,
    peak_slice: &[f64],
    x_region: &[f64],
) -> (f64, DVector<f64>) {
    let peak_arity = peak_slice.len();
    let n_pts = x_region.len();

    // For Hypermet, evaluate net photopeak sum excluding the non-integrable Compton step!
    let g_arr = if fit_type == FitType::Hypermet {
        let mut net_buf = vec![0.0_f64; n_pts];
        let net_params = [
            peak_slice.first().copied().unwrap_or(0.0_f64),
            peak_slice.get(1).copied().unwrap_or(0.0_f64),
            peak_slice.get(2).copied().unwrap_or(0.0_f64),
            peak_slice.get(3).copied().unwrap_or(0.0_f64),
            peak_slice.get(4).copied().unwrap_or(0.0_f64),
            0.0_f64,
        ];
        Hypermet::new("hm_").eval_into(x_region, &net_params, &mut net_buf);
        net_buf
    } else {
        peak.eval(x_region)
    };
    let peak_area: f64 = g_arr.iter().sum();

    let mut grad = DVector::zeros(peak_arity);
    match fit_type {
        FitType::Gaussian | FitType::None => {
            let amp = peak_slice.first().copied().unwrap_or(1.0_f64);
            let mu_val = peak_slice.get(1).copied().unwrap_or(0.0_f64);
            let sigma_val = peak_slice.get(2).copied().unwrap_or(1.0_f64);
            let inv_s = 1.0_f64 / sigma_val;
            for (&gi, &xi) in g_arr.iter().zip(x_region.iter()) {
                let z_score = (xi - mu_val) * inv_s;
                if let Some(slot) = grad.get_mut(0) {
                    *slot += gi / amp;
                }
                if let Some(slot) = grad.get_mut(1) {
                    *slot = (gi * z_score).mul_add(inv_s, *slot);
                }
                if let Some(slot) = grad.get_mut(2) {
                    *slot = (gi * z_score * z_score).mul_add(inv_s, *slot);
                }
            }
        }
        FitType::SkewedGaussian => {
            let mut vals_buf = vec![0.0_f64; n_pts];
            let mut jac_buf = vec![0.0_f64; n_pts.saturating_mul(4)];
            Bortel::new("b_").eval_and_jacobian_into(
                x_region,
                peak_slice,
                &mut vals_buf,
                &mut jac_buf,
            );
            sum_jacobian_columns(&jac_buf, n_pts, 4, &mut grad);
        }
        FitType::Voigt => {
            let mut vals_buf = vec![0.0_f64; n_pts];
            let mut jac_buf = vec![0.0_f64; n_pts.saturating_mul(4)];
            Voigt::new("v_").eval_and_jacobian_into(
                x_region,
                peak_slice,
                &mut vals_buf,
                &mut jac_buf,
            );
            sum_jacobian_columns(&jac_buf, n_pts, 4, &mut grad);
        }
        FitType::CrystalBall => {
            let mut vals_buf = vec![0.0_f64; n_pts];
            let mut jac_buf = vec![0.0_f64; n_pts.saturating_mul(5)];
            CrystalBall::new("cb_").eval_and_jacobian_into(
                x_region,
                peak_slice,
                &mut vals_buf,
                &mut jac_buf,
            );
            sum_jacobian_columns(&jac_buf, n_pts, 5, &mut grad);
        }
        FitType::Hypermet => {
            let mut vals_buf = vec![0.0_f64; n_pts];
            let mut jac_buf = vec![0.0_f64; n_pts.saturating_mul(6)];
            let net_params = [
                peak_slice.first().copied().unwrap_or(0.0_f64),
                peak_slice.get(1).copied().unwrap_or(0.0_f64),
                peak_slice.get(2).copied().unwrap_or(0.0_f64),
                peak_slice.get(3).copied().unwrap_or(0.0_f64),
                peak_slice.get(4).copied().unwrap_or(0.0_f64),
                0.0_f64,
            ];
            Hypermet::new("hm_").eval_and_jacobian_into(
                x_region,
                &net_params,
                &mut vals_buf,
                &mut jac_buf,
            );
            sum_jacobian_columns(&jac_buf, n_pts, 5, &mut grad);
        }
    }

    (peak_area, grad)
}

/// Converts descending polynomial coefficients `[c_n, …, c_0]` to pivoted
/// ascending coefficients `[p0, p1, …]` around `x0`.
fn descending_to_pivoted(desc: &[f64], x0: f64) -> Vec<f64> {
    match desc {
        [c1, c0] => vec![c1.mul_add(x0, *c0), *c1],
        [c2, c1, c0] => vec![
            c2.mul_add(x0, *c1).mul_add(x0, *c0),
            (2.0_f64 * c2).mul_add(x0, *c1),
            *c2,
        ],
        [c0] => vec![*c0],
        _ => vec![0.0_f64],
    }
}

fn evaluate_fitted_peaks(input: &EvaluateFittedPeaksInput<'_>) -> Vec<Fit> {
    let (region_min, region_max) = input.region_bounds;
    let n_peaks = input
        .peak_flat
        .len()
        .checked_div(input.peak_arity)
        .unwrap_or(0);
    let mut results = Vec::with_capacity(n_peaks);
    let continuum = build_continuum_shape(input.bkg_coeffs, input.step_val, input.peak_flat);

    for (peak_idx, &(bound_lo, bound_hi)) in input.active_bounds.iter().take(n_peaks).enumerate() {
        let lower = bound_lo.min(bound_hi);
        let upper = bound_lo.max(bound_hi);
        let idx_lo = searchsorted_left(input.x_axis, lower);
        let idx_hi = searchsorted_left(input.x_axis, upper);
        let x_peak = input.x_axis.get(idx_lo..idx_hi).unwrap_or(&[]);
        let y_peak = input.y_axis.get(idx_lo..idx_hi).unwrap_or(&[]);

        let base = peak_idx.saturating_mul(input.peak_arity);
        let end = base.saturating_add(input.peak_arity);
        let peak_slice = input.peak_flat.get(base..end).unwrap_or(&[]);
        let errs: Vec<f64> = (0..input.peak_arity)
            .map(|offset| {
                let diag_idx = base.saturating_add(offset);
                input
                    .param_cov
                    .get((diag_idx, diag_idx))
                    .copied()
                    .unwrap_or(0.0_f64)
                    .max(0.0_f64)
                    .sqrt()
            })
            .collect();

        let peak = build_peak_shape(input.fit_type, peak_slice, &errs);
        let (peak_area, grad) =
            compute_peak_area_and_grad(input.fit_type, &peak, peak_slice, input.x_region);

        let peak_cov: DMatrix<f64> = input
            .param_cov
            .view((base, base), (input.peak_arity, input.peak_arity))
            .into_owned();
        let mut cov_grad = DVector::zeros(input.peak_arity);
        peak_cov.mul_to(&grad, &mut cov_grad);
        let peak_var = grad.dot(&cov_grad);
        let peak_std = peak_var.max(0.0_f64).sqrt();

        // G, B, N — raw-data sums over the peak window.
        let g_total: f64 = y_peak.iter().sum();
        let b_total: f64 = continuum.eval(x_peak).iter().sum();
        let n_net = g_total - b_total;
        let n_var_stat: f64 = input
            .y_axis_uncert
            .get(idx_lo..idx_hi)
            .unwrap_or(&[])
            .iter()
            .map(|uncert| uncert * uncert)
            .sum();
        let b_var = compute_bkg_variance(
            input.bkg_coeffs,
            input.bkg_cov,
            x_peak,
            input.poly_order,
            input.cov_is_pivoted,
            input.x_mid,
        );

        let n_uncert = (n_var_stat + b_var).max(0.0_f64).sqrt();
        let g_err = n_var_stat.max(0.0_f64).sqrt();

        let (derived_fwhm, derived_fwhm_err, derived_mode, derived_mode_err) = input
            .per_peak_derived
            .get(peak_idx)
            .copied()
            .unwrap_or((None, None, None, None));
        let mut quality = input.base_quality;
        quality.derived_fwhm = derived_fwhm;
        quality.derived_fwhm_err = derived_fwhm_err;
        quality.derived_mode = derived_mode;
        quality.derived_mode_err = derived_mode_err;

        results.push(Fit {
            b_err: b_var.max(0.0_f64).sqrt(),
            bkg_counts: b_total,
            bkg_est_channels: i32::try_from(input.bkg_est_channels).unwrap_or(i32::MAX),
            continuum: continuum.clone(),
            g_err,
            gross_counts: g_total,
            lower,
            n: n_net,
            n_err: n_uncert,
            peak,
            peak_area,
            peak_area_err: peak_std,
            quality,
            region_lower: Some(region_min),
            region_upper: Some(region_max),
            upper,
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
                .map_err(|_err| FitError::NonPhysical("missing parameter"))?;
            flat.push(val);
            all_names.push(name);
        }
    }

    let name_refs: Vec<&str> = all_names.iter().map(String::as_str).collect();
    let mut cov = sub_covariance(report, &name_refs).unwrap_or_else(|| {
        let mut diag = DMatrix::zeros(flat.len(), flat.len());
        for (idx, name) in all_names.iter().enumerate() {
            let stderr = report.stderr(name.as_str()).unwrap_or(0.0_f64);
            if let Some(cell) = diag.get_mut((idx, idx)) {
                *cell = stderr * stderr;
            }
        }
        diag
    });

    // In FlankLocked mode, propagate the flank background covariance into the peak covariance
    // using the exact compiled rslmfit tape Jacobian (supports both Gaussian and SkewedGaussian).
    if !use_joint_continuum && let (Some(_), Some(poly_cov)) = (flank_bkg, flank_poly_cov) {
        cov = propagate_background_covariance(spec, report, x_region, &cov, poly_cov, poly_order)?;
    }

    Ok((flat, cov))
}

fn extract_per_peak_derived(
    fit_spec: &ComposedRoiModel,
    report: &FitReport<f64>,
) -> Vec<PeakDerivedMetrics> {
    fit_spec
        .peaks
        .iter()
        .map(|handle| match handle {
            PeakHandle::Bortel(bortel) => {
                let fwhm = report.derived(bortel.fwhm()).ok();
                let mode = report.derived(bortel.mode()).ok();
                (
                    fwhm.map(|res| res.value)
                        .filter(|val| val.is_finite() && *val > 0.0_f64),
                    fwhm.map(|res| res.stderr)
                        .filter(|val| val.is_finite() && *val >= 0.0_f64),
                    mode.map(|res| res.value).filter(|val| val.is_finite()),
                    mode.map(|res| res.stderr)
                        .filter(|val| val.is_finite() && *val >= 0.0_f64),
                )
            }
            PeakHandle::Voigt(voigt) => {
                let fwhm = report.derived(voigt.fwhm()).ok();
                (
                    fwhm.map(|res| res.value)
                        .filter(|val| val.is_finite() && *val > 0.0_f64),
                    fwhm.map(|res| res.stderr)
                        .filter(|val| val.is_finite() && *val >= 0.0_f64),
                    None,
                    None,
                )
            }
            PeakHandle::CrystalBall(cb_model) => {
                let fwhm = report.derived(cb_model.fwhm()).ok();
                (
                    fwhm.map(|res| res.value)
                        .filter(|val| val.is_finite() && *val > 0.0_f64),
                    fwhm.map(|res| res.stderr)
                        .filter(|val| val.is_finite() && *val >= 0.0_f64),
                    None,
                    None,
                )
            }
            PeakHandle::Hypermet(hm_model) => {
                let fwhm = report.derived(hm_model.fwhm()).ok();
                (
                    fwhm.map(|res| res.value)
                        .filter(|val| val.is_finite() && *val > 0.0_f64),
                    fwhm.map(|res| res.stderr)
                        .filter(|val| val.is_finite() && *val >= 0.0_f64),
                    None,
                    None,
                )
            }
            PeakHandle::Gaussian(_) => (None, None, None, None),
        })
        .collect()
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
    Ok(RoiRegions {
        uncert,
        x_vals,
        y_gross,
        y_net,
    })
}

fn fit_and_subtract_background(
    input: &FlankBackgroundInput<'_>,
    y_region: &mut [f64],
) -> FitterResult<BackgroundFitResult> {
    let order = match input.bkg_type {
        BkgType::None => return Ok((None, None, 0)),
        BkgType::Linear | BkgType::Stepped => 1,
        BkgType::Quadratic => 2,
    };

    let i_low = searchsorted_left(input.x_axis, input.region_min);
    let i_high = searchsorted_left(input.x_axis, input.region_max);

    let ext_low = i_low
        .saturating_add(input.bkg_est_channels)
        .min(input.x_axis.len());
    let ext_high = if i_high >= input.bkg_est_channels {
        i_high.saturating_sub(input.bkg_est_channels)
    } else {
        i_high
    }
    .min(input.x_axis.len().saturating_sub(1));

    let n_flank = ext_low
        .saturating_sub(i_low)
        .saturating_add(i_high.saturating_sub(ext_high));
    let mut xs = Vec::with_capacity(n_flank);
    let mut ys = Vec::with_capacity(n_flank);
    let mut ws = Vec::with_capacity(n_flank);

    for idx in (i_low..ext_low).chain(ext_high..i_high) {
        if let (Some(&x_val), Some(&y_val), Some(&u_val)) = (
            input.x_axis.get(idx),
            input.y_axis.get(idx),
            input.y_axis_uncert.get(idx),
        ) {
            xs.push(x_val);
            ys.push(y_val);
            ws.push(1.0_f64 / u_val.max(input.uncert_floor));
        }
    }

    let poly = polyfit_weighted(&xs, &ys, Some(&ws), order, false)?;
    for (yi, &xi) in y_region.iter_mut().zip(input.x_region.iter()) {
        *yi -= polyval(&poly.coefficients, xi);
    }

    Ok((Some(poly.coefficients), Some(poly.covariance), order))
}

const fn fit_type_arity(fit_type: FitType) -> usize {
    match fit_type {
        FitType::SkewedGaussian | FitType::Voigt => 4,
        FitType::CrystalBall => 5,
        FitType::Hypermet => 6,
        FitType::Gaussian | FitType::None => 3,
    }
}

fn initial_peak_guesses(
    x_region: &[f64],
    y_net_region: &[f64],
    y_gross_region: &[f64],
    bounds: &[(f64, f64)],
) -> FitterResult<InitialGuesses> {
    let mut windows: Vec<(f64, f64, usize, usize)> = Vec::with_capacity(bounds.len());
    for &(bound_lo, bound_hi) in bounds {
        let lower = bound_lo.min(bound_hi);
        let upper = bound_lo.max(bound_hi);
        let pk_lo = searchsorted_left(x_region, lower);
        let pk_hi = searchsorted_left(x_region, upper);
        if pk_lo < pk_hi {
            windows.push((lower, upper, pk_lo, pk_hi));
        }
    }
    if windows.is_empty() {
        return Err(FitError::InvalidInitialParams);
    }

    let dx_reg = region_dx(x_region);
    let min_sigma = (0.25_f64 * dx_reg).max(1e-9_f64);

    let mut guesses: Vec<(f64, f64, f64)> = Vec::with_capacity(windows.len());
    let mut active_bounds: Vec<(f64, f64)> = Vec::with_capacity(windows.len());

    let seed_ctx = SeedWindowCtx {
        dx_reg,
        min_sigma,
        windows: &windows,
        x_region,
        y_gross_region,
        y_net_region,
    };
    for (idx_w, &window) in windows.iter().enumerate() {
        let guess = seed_window_guess(&seed_ctx, idx_w, window)?;
        guesses.push(guess);
        active_bounds.push((window.0, window.1));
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
            (-2.0_f64 * p2).mul_add(x0, *p1),
            p2.mul_add(x0 * x0, (-p1).mul_add(x0, *p0)),
        ],
        [p0] => vec![*p0],
        _ => vec![0.0_f64],
    }
}

fn prepare_fit_data(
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

fn propagate_background_covariance(
    spec: &ComposedRoiModel,
    report: &FitReport<f64>,
    x_region: &[f64],
    cov: &DMatrix<f64>,
    poly_cov: &DMatrix<f64>,
    poly_order: usize,
) -> FitterResult<DMatrix<f64>> {
    // Compile an unconstrained copy of the peak-only model at the converged parameters
    // to obtain the exact physical-parameter Jacobian J = ∂f/∂θ.
    let mut phys_params = spec
        .model
        .make_params()
        .map_err(|_err| FitError::NonPhysical("failed to initialize peak model for propagation"))?;
    for handle in &spec.peaks {
        for name in handle.param_names() {
            let val = report.value(name.as_str()).map_err(|_err| {
                FitError::NonPhysical("missing parameter in background propagation")
            })?;
            let entry = phys_params
                .set(name.as_str(), val)
                .map_err(|_err| FitError::NonPhysical("failed to set parameter in propagation"))?;
            entry.min = f64::NEG_INFINITY;
            entry.max = f64::INFINITY;
            entry.vary = true;
        }
    }
    let compiled = spec.model.compile(&phys_params).map_err(|_err| {
        FitError::NonPhysical("failed to compile model for background propagation")
    })?;
    let n_rows = x_region.len();
    let n_params = compiled.n_free();
    if n_params != cov.nrows() {
        return Ok(cov.clone());
    }
    let mut scratch = EvalScratch::new(&compiled, n_rows);
    let (_, jac_flat) = compiled
        .eval_and_jacobian(&mut scratch, x_region, compiled.initial_phi())
        .map_err(|_err| FitError::NonPhysical("jacobian evaluation failed in propagation"))?;
    let jac = DMatrix::from_fn(n_rows, n_params, |row, col| {
        jac_flat
            .get(col.saturating_mul(n_rows).saturating_add(row))
            .copied()
            .unwrap_or(0.0_f64)
    });
    let jac_t = jac.transpose();
    let mut jtj = DMatrix::zeros(n_params, n_params);
    jac_t.mul_to(&jac, &mut jtj);
    let svd = jtj.svd(true, true);
    let (Some(u_mat), Some(vt_mat)) = (svd.u, svd.v_t) else {
        return Err(FitError::NonPhysical(
            "singular jacobian in background propagation",
        ));
    };
    let sing_vals = svd.singular_values;
    let tol = sing_vals.iter().copied().fold(0.0_f64, f64::max) * 1e-10_f64;
    let s_inv = DVector::from_iterator(
        sing_vals.len(),
        sing_vals
            .iter()
            .map(|&sv| if sv > tol { 1.0_f64 / sv } else { 0.0_f64 }),
    );
    let mut diag_ut = DMatrix::zeros(n_params, n_params);
    DMatrix::from_diagonal(&s_inv).mul_to(&u_mat.transpose(), &mut diag_ut);
    let mut jtj_inv = DMatrix::zeros(n_params, n_params);
    vt_mat.transpose().mul_to(&diag_ut, &mut jtj_inv);

    let n_terms = poly_order.saturating_add(1);
    let mut design = DMatrix::zeros(n_rows, n_terms);
    for (row, &x_val) in x_region.iter().enumerate() {
        for col in 0..n_terms {
            let exp = i32::try_from(poly_order.saturating_sub(col)).unwrap_or(i32::MAX);
            if let Some(cell) = design.get_mut((row, col)) {
                *cell = x_val.powi(exp);
            }
        }
    }

    let mut tmp_bkg = DMatrix::zeros(n_rows, n_terms);
    design.mul_to(poly_cov, &mut tmp_bkg);
    let mut bkg_cov = DMatrix::zeros(n_rows, n_rows);
    tmp_bkg.mul_to(&design.transpose(), &mut bkg_cov);

    let mut proj = DMatrix::zeros(n_params, n_rows);
    jtj_inv.mul_to(&jac_t, &mut proj);
    let mut proj_bkg = DMatrix::zeros(n_params, n_rows);
    proj.mul_to(&bkg_cov, &mut proj_bkg);
    let mut cov_background = DMatrix::zeros(n_params, n_params);
    proj_bkg.mul_to(&proj.transpose(), &mut cov_background);
    AddAssign::add_assign(&mut cov_background, cov);
    Ok(cov_background)
}

fn region_dx(x_region: &[f64]) -> f64 {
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

const fn region_midpoint(x_region: &[f64]) -> f64 {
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

fn seed_window_guess(
    ctx: &SeedWindowCtx<'_>,
    idx_w: usize,
    window: (f64, f64, usize, usize),
) -> FitterResult<(f64, f64, f64)> {
    let (lower, upper, pk_lo, pk_hi) = window;
    let span = upper - lower;
    if span <= 0.0_f64 || !span.is_finite() {
        return Err(FitError::InvalidInitialParams);
    }

    let x_peak = ctx
        .x_region
        .get(pk_lo..pk_hi)
        .ok_or(FitError::InvalidInitialParams)?;
    let y_peak = ctx
        .y_net_region
        .get(pk_lo..pk_hi)
        .ok_or(FitError::InvalidInitialParams)?;
    let y_gross = ctx
        .y_gross_region
        .get(pk_lo..pk_hi)
        .ok_or(FitError::InvalidInitialParams)?;
    let n_pk = x_peak.len();

    let this_mid = f64::midpoint(lower, upper);
    let shared_left = ctx
        .windows
        .iter()
        .enumerate()
        .any(|(other_idx, &(ol, ou, _, _))| {
            other_idx != idx_w
                && f64::midpoint(ol, ou) < this_mid
                && ou >= 1.5_f64.mul_add(-ctx.dx_reg, lower)
        });
    let shared_right = ctx
        .windows
        .iter()
        .enumerate()
        .any(|(other_idx, &(ol, ou, _, _))| {
            other_idx != idx_w
                && f64::midpoint(ol, ou) > this_mid
                && ol <= 1.5_f64.mul_add(ctx.dx_reg, upper)
        });

    let (amax_idx, &amax) = y_peak
        .iter()
        .enumerate()
        .max_by(|lhs, rhs| lhs.1.total_cmp(rhs.1))
        .ok_or(FitError::InvalidInitialParams)?;

    let boundary_trapped = n_pk >= 3
        && ((shared_left && amax_idx <= 1) || (shared_right && amax_idx.saturating_add(2) >= n_pk));

    let (amp0, mu0, raw_sigma0) = if boundary_trapped {
        seed_trapped_window(
            x_peak,
            y_peak,
            y_gross,
            (shared_left, shared_right),
            this_mid,
            (lower, upper, span),
            amax,
        )
    } else {
        seed_untrapped_window(
            x_peak,
            y_gross,
            amax_idx,
            amax,
            span,
            shared_left || shared_right,
        )?
    };

    let sigma0 = raw_sigma0.max(ctx.min_sigma);
    if !amp0.is_finite()
        || amp0 < 1e-8_f64
        || !mu0.is_finite()
        || !sigma0.is_finite()
        || sigma0 <= 0.0_f64
    {
        return Err(FitError::InvalidInitialParams);
    }

    Ok((amp0, mu0, sigma0))
}

fn seed_trapped_window(
    x_peak: &[f64],
    y_peak: &[f64],
    y_gross: &[f64],
    shared: (bool, bool),
    this_mid: f64,
    bounds_span: (f64, f64, f64),
    amax: f64,
) -> (f64, f64, f64) {
    let (shared_left, shared_right) = shared;
    let (lower, upper, span) = bounds_span;
    let n_pk = x_peak.len();
    let c_lo = usize::from(shared_left).min(n_pk.saturating_sub(1));
    let c_hi = n_pk
        .saturating_sub(usize::from(shared_right))
        .max(c_lo.saturating_add(1))
        .min(n_pk);
    let (mut wx_sum, mut w_sum) = (0.0_f64, 0.0_f64);
    if let (Some(xs), Some(ys)) = (x_peak.get(c_lo..c_hi), y_peak.get(c_lo..c_hi)) {
        for (&xi, &yi) in xs.iter().zip(ys.iter()) {
            let weight = yi.max(0.0_f64);
            wx_sum = weight.mul_add(xi, wx_sum);
            w_sum += weight;
        }
    }
    let raw_mu = if w_sum > 0.0_f64 {
        wx_sum / w_sum
    } else {
        this_mid
    };
    let mu_seeded = raw_mu.clamp(
        0.20_f64.mul_add(span, lower),
        (-0.20_f64).mul_add(span, upper),
    );
    let near_idx = searchsorted_left(x_peak, mu_seeded).min(n_pk.saturating_sub(1));
    let gross_prom = y_gross.iter().copied().fold(f64::NEG_INFINITY, f64::max)
        - y_gross.iter().copied().fold(f64::INFINITY, f64::min);
    let y_near = y_peak.get(near_idx).copied().unwrap_or(amax);
    let a_seeded = y_near.max(0.45_f64 * amax).max(0.25_f64 * gross_prom);
    (a_seeded, mu_seeded, span / 4.0_f64)
}

fn seed_untrapped_window(
    x_peak: &[f64],
    y_gross: &[f64],
    amax_idx: usize,
    amax: f64,
    span: f64,
    is_shared: bool,
) -> FitterResult<(f64, f64, f64)> {
    let max_gross = y_gross.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let min_gross = y_gross.iter().copied().fold(f64::INFINITY, f64::min);
    let a_net = if amax > 1e-8_f64 {
        amax
    } else if max_gross > 1e-8_f64 && (max_gross - min_gross) > 1e-8_f64 {
        0.5_f64 * (max_gross - min_gross)
    } else {
        amax
    };
    let sigma_guess = if is_shared {
        span / 4.5_f64
    } else {
        span / 6.0_f64
    };
    let x_at_max = x_peak
        .get(amax_idx)
        .copied()
        .ok_or(FitError::InvalidInitialParams)?;
    Ok((a_net, x_at_max, sigma_guess))
}

fn set_bortel_params(
    params: &mut Parameters,
    bortel: &Bortel,
    ctx: &PeakParamCtx<'_>,
) -> FitterResult<()> {
    let s_init = (0.5_f64 * ctx.sigma0).max(0.5_f64 * ctx.dx_reg);
    let area0 = (ctx.amp0 * s_init * SQRT_2PI).max(1e-8_f64);
    let tau0 = (0.25_f64 * s_init).max(0.1_f64 * ctx.dx_reg);
    if ctx.bounded_shared_sigma {
        let mu_lo = 0.08_f64.mul_add(ctx.span, ctx.lo);
        let mu_hi = (-0.08_f64).mul_add(ctx.span, ctx.hi);
        params
            .set(bortel.area(), area0)
            .and_then(|param| param.min(1e-12_f64))
            .map_err(|_err| FitError::InvalidInitialParams)?;
        params
            .set(bortel.center(), ctx.mu0.clamp(mu_lo, mu_hi))
            .and_then(|param| param.bounds(mu_lo, mu_hi))
            .map_err(|_err| FitError::InvalidInitialParams)?;
        if ctx.peak_idx == 0 {
            params
                .set(bortel.sigma(), ctx.shared_s0)
                .and_then(|param| param.bounds(ctx.sigma_floor, ctx.sigma_cap))
                .map_err(|_err| FitError::InvalidInitialParams)?;
        } else {
            params
                .tie(bortel.sigma(), Tie::alias(ctx.first_sigma_name))
                .map_err(|_err| FitError::InvalidInitialParams)?;
        }
        params
            .set(bortel.tau(), tau0)
            .and_then(|param| param.bounds(1e-5_f64 * ctx.dx_reg, 3.0_f64 * ctx.sigma_cap))
            .map_err(|_err| FitError::InvalidInitialParams)?;
    } else {
        params
            .set(bortel.area(), area0)
            .and_then(|param| param.min(1e-12_f64))
            .map_err(|_err| FitError::InvalidInitialParams)?;
        params
            .set(bortel.center(), ctx.mu0)
            .map_err(|_err| FitError::InvalidInitialParams)?;
        params
            .set(bortel.sigma(), s_init.max(0.25_f64 * ctx.dx_reg))
            .and_then(|param| param.min(0.25_f64 * ctx.dx_reg))
            .map_err(|_err| FitError::InvalidInitialParams)?;
        params
            .set(bortel.tau(), tau0)
            .and_then(|param| param.min(1e-5_f64 * ctx.dx_reg))
            .map_err(|_err| FitError::InvalidInitialParams)?;
    }
    Ok(())
}

fn set_crystal_ball_params(
    params: &mut Parameters,
    cb_model: &CrystalBall,
    ctx: &PeakParamCtx<'_>,
) -> FitterResult<()> {
    if ctx.bounded_shared_sigma {
        let a_lo = (0.05_f64 * ctx.amp0).max(1e-8_f64);
        let a_hi = (6.0_f64 * ctx.amp0).max(a_lo * 10.0_f64);
        let mu_lo = 0.08_f64.mul_add(ctx.span, ctx.lo);
        let mu_hi = (-0.08_f64).mul_add(ctx.span, ctx.hi);
        params
            .set(cb_model.amplitude(), ctx.amp0.clamp(a_lo, a_hi))
            .and_then(|param| param.bounds(a_lo, a_hi))
            .map_err(|_err| FitError::InvalidInitialParams)?;
        params
            .set(cb_model.center(), ctx.mu0.clamp(mu_lo, mu_hi))
            .and_then(|param| param.bounds(mu_lo, mu_hi))
            .map_err(|_err| FitError::InvalidInitialParams)?;
        if ctx.peak_idx == 0 {
            params
                .set(cb_model.sigma(), ctx.shared_s0)
                .and_then(|param| param.bounds(ctx.sigma_floor, ctx.sigma_cap))
                .map_err(|_err| FitError::InvalidInitialParams)?;
        } else {
            params
                .tie(cb_model.sigma(), Tie::alias(ctx.first_sigma_name))
                .map_err(|_err| FitError::InvalidInitialParams)?;
        }
    } else {
        params
            .set(cb_model.amplitude(), ctx.amp0)
            .and_then(|param| param.min(1e-12_f64))
            .map_err(|_err| FitError::InvalidInitialParams)?;
        params
            .set(cb_model.center(), ctx.mu0)
            .map_err(|_err| FitError::InvalidInitialParams)?;
        params
            .set(cb_model.sigma(), ctx.sigma0.max(0.25_f64 * ctx.dx_reg))
            .and_then(|param| param.min(0.25_f64 * ctx.dx_reg))
            .map_err(|_err| FitError::InvalidInitialParams)?;
    }
    params
        .set(cb_model.alpha(), 1.5_f64)
        .and_then(|param| param.bounds(0.1_f64, 10.0_f64))
        .map_err(|_err| FitError::InvalidInitialParams)?;
    params
        .set(cb_model.n(), 3.0_f64)
        .and_then(|param| param.bounds(1.05_f64, 50.0_f64))
        .map_err(|_err| FitError::InvalidInitialParams)?;
    Ok(())
}

fn set_gaussian_params(
    params: &mut Parameters,
    gauss: &Gaussian,
    ctx: &PeakParamCtx<'_>,
) -> FitterResult<()> {
    if ctx.bounded_shared_sigma {
        let a_lo = (0.05_f64 * ctx.amp0).max(1e-8_f64);
        let a_hi = (6.0_f64 * ctx.amp0).max(a_lo * 10.0_f64);
        let mu_lo = 0.08_f64.mul_add(ctx.span, ctx.lo);
        let mu_hi = (-0.08_f64).mul_add(ctx.span, ctx.hi);
        params
            .set(gauss.amplitude(), ctx.amp0.clamp(a_lo, a_hi))
            .and_then(|param| param.bounds(a_lo, a_hi))
            .map_err(|_err| FitError::InvalidInitialParams)?;
        params
            .set(gauss.center(), ctx.mu0.clamp(mu_lo, mu_hi))
            .and_then(|param| param.bounds(mu_lo, mu_hi))
            .map_err(|_err| FitError::InvalidInitialParams)?;
        if ctx.peak_idx == 0 {
            params
                .set(gauss.sigma(), ctx.shared_s0)
                .and_then(|param| param.bounds(ctx.sigma_floor, ctx.sigma_cap))
                .map_err(|_err| FitError::InvalidInitialParams)?;
        } else {
            params
                .tie(gauss.sigma(), Tie::alias(ctx.first_sigma_name))
                .map_err(|_err| FitError::InvalidInitialParams)?;
        }
    } else {
        params
            .set(gauss.amplitude(), ctx.amp0)
            .and_then(|param| param.min(1e-12_f64))
            .map_err(|_err| FitError::InvalidInitialParams)?;
        params
            .set(gauss.center(), ctx.mu0)
            .map_err(|_err| FitError::InvalidInitialParams)?;
        params
            .set(gauss.sigma(), ctx.sigma0.max(0.25_f64 * ctx.dx_reg))
            .and_then(|param| param.min(0.25_f64 * ctx.dx_reg))
            .map_err(|_err| FitError::InvalidInitialParams)?;
    }
    Ok(())
}

fn set_hypermet_params(
    params: &mut Parameters,
    hm_model: &Hypermet,
    ctx: &PeakParamCtx<'_>,
) -> FitterResult<()> {
    let pk_lo = searchsorted_left(ctx.x_region, ctx.lo);
    let pk_hi = searchsorted_left(ctx.x_region, ctx.hi);
    let tau_hi = (0.5_f64 * ctx.span).max(4.0_f64 * ctx.dx_reg);
    let n_peaks_f = usize_to_f64(ctx.n_peaks).max(1.0_f64);
    let (mut area0, mut s_init, mut tau0, mut step0) = (
        (ctx.amp0 * (0.35_f64 * ctx.sigma0).max(0.5_f64 * ctx.dx_reg) * SQRT_2PI).max(1e-8_f64),
        (0.35_f64 * ctx.sigma0).max(0.5_f64 * ctx.dx_reg),
        (0.25_f64 * ctx.sigma0).max(0.2_f64 * ctx.dx_reg),
        if ctx.peak_idx == 0 && ctx.flank_step_est > 0.0_f64 {
            ctx.flank_step_est / n_peaks_f
        } else {
            (0.02_f64 * ctx.amp0).max(0.0_f64)
        },
    );

    if pk_hi.saturating_sub(pk_lo) >= 5
        && let (Some(x_sub), Some(y_sub)) = (
            ctx.x_region.get(pk_lo..pk_hi),
            ctx.y_gross_region.get(pk_lo..pk_hi),
        )
    {
        hm_model.guess(x_sub, y_sub, params);
        if let Some(val) = params.get(hm_model.area()).map(|entry| entry.value)
            && val.is_finite()
            && val > 1e-8_f64
        {
            area0 = val;
        }
        if let Some(val) = params.get(hm_model.sigma()).map(|entry| entry.value)
            && val.is_finite()
            && val > 0.0_f64
        {
            s_init = val.clamp(0.25_f64 * ctx.dx_reg, ctx.sigma_cap);
        }
        if let Some(val) = params.get(hm_model.tau()).map(|entry| entry.value)
            && val.is_finite()
            && val > 0.0_f64
        {
            tau0 = val.clamp(0.05_f64 * ctx.dx_reg, 0.9_f64 * tau_hi);
        }
        if let Some(val) = params
            .get(hm_model.step_amplitude())
            .map(|entry| entry.value)
            && val.is_finite()
            && val >= 0.0_f64
        {
            step0 = val / n_peaks_f;
        }
    }

    params
        .set(hm_model.area(), area0)
        .and_then(|param| param.min(1e-12_f64))
        .map_err(|_err| FitError::InvalidInitialParams)?;
    if ctx.bounded_shared_sigma {
        let mu_lo = 0.08_f64.mul_add(ctx.span, ctx.lo);
        let mu_hi = (-0.08_f64).mul_add(ctx.span, ctx.hi);
        params
            .set(hm_model.center(), ctx.mu0.clamp(mu_lo, mu_hi))
            .and_then(|param| param.bounds(mu_lo, mu_hi))
            .map_err(|_err| FitError::InvalidInitialParams)?;
        if ctx.peak_idx == 0 {
            params
                .set(hm_model.sigma(), ctx.shared_s0)
                .and_then(|param| param.bounds(ctx.sigma_floor, ctx.sigma_cap))
                .map_err(|_err| FitError::InvalidInitialParams)?;
        } else {
            params
                .tie(hm_model.sigma(), Tie::alias(ctx.first_sigma_name))
                .map_err(|_err| FitError::InvalidInitialParams)?;
        }
        params
            .set(hm_model.step_amplitude(), step0)
            .and_then(|param| param.bounds(0.0_f64, 2.0_f64 * ctx.amp0.max(1.0_f64)))
            .map_err(|_err| FitError::InvalidInitialParams)?;
    } else {
        params
            .set(hm_model.center(), ctx.mu0)
            .map_err(|_err| FitError::InvalidInitialParams)?;
        params
            .set(hm_model.sigma(), s_init.max(0.25_f64 * ctx.dx_reg))
            .and_then(|param| param.min(0.25_f64 * ctx.dx_reg))
            .map_err(|_err| FitError::InvalidInitialParams)?;
        params
            .set(hm_model.step_amplitude(), step0)
            .and_then(|param| param.min(0.0_f64))
            .map_err(|_err| FitError::InvalidInitialParams)?;
    }
    params
        .set(hm_model.tail_fraction(), 0.15_f64)
        .and_then(|param| param.bounds(0.0_f64, 0.85_f64))
        .map_err(|_err| FitError::InvalidInitialParams)?;
    params
        .set(hm_model.tau(), tau0.min(0.9_f64 * tau_hi))
        .and_then(|param| param.bounds(0.05_f64 * ctx.dx_reg, tau_hi))
        .map_err(|_err| FitError::InvalidInitialParams)?;
    Ok(())
}

fn set_linear_continuum_params(
    params: &mut Parameters,
    lin: &Polynomial,
    input: &MakeParamsInput<'_>,
    is_hypermet: bool,
    full_span: f64,
) -> FitterResult<()> {
    let raw_c0 = input
        .seed_pivoted
        .and_then(|seed| seed.first().copied())
        .unwrap_or(0.0_f64);
    let raw_c1 = input
        .seed_pivoted
        .and_then(|seed| seed.get(1).copied())
        .unwrap_or(0.0_f64);
    // When Hypermet carries its own low-energy Compton step, anchor the initial
    // linear continuum at the high-energy (right) flank with zero initial slope
    // so the linear slope does not steal the Compton step height.
    let (c0, c1) = if is_hypermet && raw_c1 < 0.0_f64 {
        ((0.5_f64 * full_span).mul_add(raw_c1, raw_c0), 0.0_f64)
    } else {
        (raw_c0, raw_c1)
    };
    if input.require_positive_continuum {
        // INVARIANT: Poisson Cash / PG-stat log-likelihood requires strictly
        // positive model predictions at every ROI bin; clamping `|c1| <= 0.95 * c0 / half_span`
        // guarantees `c0 + c1 * (x - x_mid) > 0` across the entire fit span.
        let (region_lo, region_hi) = bounds_extent(input.active_bounds);
        let half_span = (0.5_f64 * (region_hi - region_lo)).max(input.dx_reg);
        let c0_pos = c0.max(1e-3_f64);
        let max_slope = 0.95_f64 * c0_pos / half_span;
        params
            .set(lin.coeff(0), c0_pos)
            .and_then(|param| param.min(1e-6_f64))
            .map_err(|_err| FitError::InvalidInitialParams)?;
        params
            .set(lin.coeff(1), c1.clamp(-max_slope, max_slope))
            .and_then(|param| param.bounds(-max_slope, max_slope))
            .map_err(|_err| FitError::InvalidInitialParams)?;
    } else {
        params
            .set(lin.coeff(0), c0)
            .map_err(|_err| FitError::InvalidInitialParams)?;
        params
            .set(lin.coeff(1), c1)
            .map_err(|_err| FitError::InvalidInitialParams)?;
    }
    Ok(())
}

fn set_voigt_params(
    params: &mut Parameters,
    voigt: &Voigt,
    ctx: &PeakParamCtx<'_>,
) -> FitterResult<()> {
    let s_init = (0.8_f64 * ctx.sigma0).max(0.5_f64 * ctx.dx_reg);
    let gamma0 = (0.25_f64 * s_init).max(0.1_f64 * ctx.dx_reg);
    let amp0 = (ctx.amp0 * s_init * SQRT_2PI).max(1e-8_f64);
    if ctx.bounded_shared_sigma {
        let mu_lo = 0.08_f64.mul_add(ctx.span, ctx.lo);
        let mu_hi = (-0.08_f64).mul_add(ctx.span, ctx.hi);
        params
            .set(voigt.area(), amp0)
            .and_then(|param| param.min(1e-12_f64))
            .map_err(|_err| FitError::InvalidInitialParams)?;
        params
            .set(voigt.center(), ctx.mu0.clamp(mu_lo, mu_hi))
            .and_then(|param| param.bounds(mu_lo, mu_hi))
            .map_err(|_err| FitError::InvalidInitialParams)?;
        if ctx.peak_idx == 0 {
            params
                .set(voigt.sigma(), ctx.shared_s0)
                .and_then(|param| param.bounds(ctx.sigma_floor, ctx.sigma_cap))
                .map_err(|_err| FitError::InvalidInitialParams)?;
        } else {
            params
                .tie(voigt.sigma(), Tie::alias(ctx.first_sigma_name))
                .map_err(|_err| FitError::InvalidInitialParams)?;
        }
        params
            .set(voigt.gamma(), gamma0)
            .and_then(|param| param.bounds(1e-5_f64 * ctx.dx_reg, 3.0_f64 * ctx.sigma_cap))
            .map_err(|_err| FitError::InvalidInitialParams)?;
    } else {
        params
            .set(voigt.area(), amp0)
            .and_then(|param| param.min(1e-12_f64))
            .map_err(|_err| FitError::InvalidInitialParams)?;
        params
            .set(voigt.center(), ctx.mu0)
            .map_err(|_err| FitError::InvalidInitialParams)?;
        params
            .set(voigt.sigma(), s_init.max(0.25_f64 * ctx.dx_reg))
            .and_then(|param| param.min(0.25_f64 * ctx.dx_reg))
            .map_err(|_err| FitError::InvalidInitialParams)?;
        params
            .set(voigt.gamma(), gamma0)
            .and_then(|param| param.min(1e-5_f64 * ctx.dx_reg))
            .map_err(|_err| FitError::InvalidInitialParams)?;
    }
    Ok(())
}

const fn should_use_joint_continuum(
    opts: PeakFitOptions,
    n_peaks: usize,
    peak_arity: usize,
    n_bins: usize,
) -> bool {
    let continuum_dof = match opts.bkg_type {
        BkgType::None => 0,
        BkgType::Linear => 2,
        BkgType::Quadratic | BkgType::Stepped => 3,
    };
    let mode_wants_joint = matches!(opts.continuum_mode, ContinuumMode::Joint)
        || matches!(opts.bkg_type, BkgType::Stepped)
        || matches!(opts.fit_type, FitType::Hypermet)
        || matches!(opts.weighting, RoiWeighting::PoissonCash);
    let min_bins = n_peaks
        .saturating_mul(peak_arity)
        .saturating_add(continuum_dof)
        .saturating_add(1);
    mode_wants_joint && !matches!(opts.bkg_type, BkgType::None) && n_bins > min_bins
}

fn solve_with_retry(
    solver_ctx: &SolverContext<'_>,
    input: &RetrySolveInput<'_>,
) -> FitterResult<FitReport<f64>> {
    let primary_input = MakeParamsInput {
        active_bounds: input.active_bounds,
        bounded_shared_sigma: false,
        dx_reg: input.dx_reg,
        guesses: input.guesses,
        require_positive_continuum: input.require_positive_continuum,
        seed_pivoted: input.seed_pivoted,
        x_region: solver_ctx.x_region,
        y_gross_region: input.y_gross_region,
    };
    let primary_params = solver_ctx.fit_spec.make_params(&primary_input)?;
    let primary_res = solver_ctx.run_solver(&primary_params, false);
    if primary_res
        .as_ref()
        .is_ok_and(|rep| rep.termination == TerminationReason::UserStopped)
    {
        return Err(FitError::Cancelled);
    }
    if solver_ctx
        .cancel
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::Relaxed))
    {
        return Err(FitError::Cancelled);
    }
    if let Some(rep) = primary_res.ok().filter(|rep| {
        validate_report(
            solver_ctx.fit_spec,
            rep,
            solver_ctx.x_region,
            input.region_bounds,
            input.active_bounds,
        )
        .is_ok()
    }) {
        return Ok(rep);
    }

    // NOTE: Retry with Coleman–Li reflective box bounds (`Trf`) and a shared
    // sigma across multiplet peaks to prevent width collapse or centroid drift.
    let retry_input = MakeParamsInput {
        active_bounds: input.active_bounds,
        bounded_shared_sigma: true,
        dx_reg: input.dx_reg,
        guesses: input.guesses,
        require_positive_continuum: input.require_positive_continuum,
        seed_pivoted: input.seed_pivoted,
        x_region: solver_ctx.x_region,
        y_gross_region: input.y_gross_region,
    };
    let retry_params = solver_ctx.fit_spec.make_params(&retry_input)?;
    let rep = solver_ctx
        .run_solver(&retry_params, true)
        .map_err(|_err| FitError::NonPhysical("rslmfit solver failed"))?;
    if rep.termination == TerminationReason::UserStopped {
        return Err(FitError::Cancelled);
    }
    validate_report(
        solver_ctx.fit_spec,
        &rep,
        solver_ctx.x_region,
        input.region_bounds,
        input.active_bounds,
    )?;
    Ok(rep)
}

fn sub_covariance(report: &FitReport<f64>, names: &[&str]) -> Option<DMatrix<f64>> {
    let cov = &report.covariance;
    if cov.nrows() == 0 || cov.ncols() == 0 {
        return None;
    }
    let n_names = names.len();
    let mut sub = DMatrix::zeros(n_names, n_names);
    let mut indices = Vec::with_capacity(n_names);
    for &name in names {
        let idx = report.param_names.iter().position(|param| param == name)?;
        indices.push(idx);
    }
    for (row, &src_row) in indices.iter().enumerate() {
        for (col, &src_col) in indices.iter().enumerate() {
            if let (Some(dst), Some(&val)) = (sub.get_mut((row, col)), cov.get((src_row, src_col)))
            {
                *dst = val;
            }
        }
    }
    Some(sub)
}

fn sum_jacobian_columns(jac_buf: &[f64], n_rows: usize, n_cols: usize, grad: &mut DVector<f64>) {
    if n_rows == 0 {
        return;
    }
    for (col_idx, chunk) in jac_buf.chunks_exact(n_rows).take(n_cols).enumerate() {
        if let Some(slot) = grad.get_mut(col_idx) {
            *slot = chunk.iter().sum();
        }
    }
}

fn usize_to_f64(val: usize) -> f64 {
    f64::from(u32::try_from(val).unwrap_or(u32::MAX))
}

fn validate_report(
    spec: &ComposedRoiModel,
    report: &FitReport<f64>,
    x_region: &[f64],
    region_bounds: (f64, f64),
    active_bounds: &[(f64, f64)],
) -> FitterResult<()> {
    let (region_min, region_max) = region_bounds;
    let dx_reg = region_dx(x_region);
    let min_sigma = 0.6_f64 * dx_reg;
    let max_sigma = 1.5_f64 * (region_max - region_min).max(dx_reg);

    let mut mus = Vec::with_capacity(spec.peaks.len());
    for (handle, &(lo, hi)) in spec.peaks.iter().zip(active_bounds.iter()) {
        let names = handle.param_names();
        let amp_name = names
            .first()
            .ok_or(FitError::NonPhysical("missing amplitude"))?;
        let mu_name = names
            .get(1)
            .ok_or(FitError::NonPhysical("missing center"))?;
        let sigma_name = names.get(2).ok_or(FitError::NonPhysical("missing sigma"))?;

        let amp = report
            .value(amp_name.as_str())
            .map_err(|_err| FitError::NonPhysical("missing amplitude"))?;
        let mu_val = report
            .value(mu_name.as_str())
            .map_err(|_err| FitError::NonPhysical("missing center"))?;
        let sigma = report
            .value(sigma_name.as_str())
            .map_err(|_err| FitError::NonPhysical("missing sigma"))?;

        if !amp.is_finite() || amp <= 0.0_f64 {
            return Err(FitError::NonPhysical("non-positive amplitude"));
        }
        if !mu_val.is_finite() || mu_val < region_min || mu_val > region_max {
            return Err(FitError::NonPhysical("centroid outside fit region"));
        }
        if !sigma.is_finite() || sigma < min_sigma || sigma > max_sigma {
            return Err(FitError::NonPhysical("non-physical width"));
        }
        let margin = 0.25_f64 * (hi - lo).max(dx_reg);
        if active_bounds.len() > 1 && (mu_val < lo - margin || mu_val > hi + margin) {
            return Err(FitError::NonPhysical("multiplet centroid escaped sub-ROI"));
        }
        mus.push(mu_val);
    }

    // Reject collapsed multiplet centroids (two peaks merged onto one line)
    for (idx_a, &mu_a) in mus.iter().enumerate() {
        for &mu_b in mus.iter().skip(idx_a.saturating_add(1)) {
            if (mu_a - mu_b).abs() < 0.25_f64 * dx_reg {
                return Err(FitError::NonPhysical("collapsed multiplet centroids"));
            }
        }
    }

    // Verify finite positive diagonal variances for peak parameters
    for handle in &spec.peaks {
        for name in handle.param_names() {
            let stderr = report
                .stderr(name.as_str())
                .map_err(|_err| FitError::NonPhysical("missing covariance"))?;
            if !stderr.is_finite() {
                return Err(FitError::NonPhysical("non-finite parameter stderr"));
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
                let x_vals: Vec<f64> = (0_i32..100_i32).map(f64::from).collect();
                let y_vals: Vec<f64> = x_vals
                    .iter()
                    .map(|&xi| {
                        let bkg = bkg_slope.mul_add(xi - 50.0_f64, bkg_c0).max(1.0_f64);
                        let gauss = amp * (-0.5_f64 * ((xi - mu) / sigma).powi(2)).exp();
                        bkg + gauss
                    })
                    .collect();

                let out = fit_roi_peaks(&req(
                    &x_vals,
                    &y_vals,
                    1.0_f64,
                    None,
                    &[(20.0_f64, 80.0_f64)],
                    PeakFitOptions {
                        fit_type: FitType::Gaussian,
                        weighting: RoiWeighting::Unweighted,
                        bkg_type: BkgType::Linear,
                        bkg_est_channels: 3,
                        continuum_mode: ContinuumMode::FlankLocked,
                        tolerance: 1e-6_f64,
                        ..PeakFitOptions::default()
                    },
                ))
                .unwrap();
                let fit = out.fits.first().unwrap();
                prop_assert!(
                    fit.mu().is_finite() && fit.sigma().is_finite() && fit.amplitude().is_finite()
                );
                prop_assert!((fit.mu() - mu).abs() < 0.25_f64, "mu={}, got {}", mu, fit.mu());
                prop_assert!(
                    (fit.sigma() - sigma).abs() < 0.25_f64,
                    "sigma={}, got {}",
                    sigma,
                    fit.sigma()
                );
            }
        }
    }

    fn hpge_k40_roi_fixture() -> ([f64; 72], Vec<f64>, Vec<f64>, usize) {
        let roi_y: [f64; 72] = [
            26.0_f64, 20.0_f64, 22.0_f64, 24.0_f64, 18.0_f64, 20.0_f64, 11.0_f64, 25.0_f64,
            22.0_f64, 24.0_f64, 24.0_f64, 30.0_f64, 28.0_f64, 27.0_f64, 29.0_f64, 32.0_f64,
            46.0_f64, 48.0_f64, 57.0_f64, 63.0_f64, 71.0_f64, 92.0_f64, 100.0_f64, 114.0_f64,
            150.0_f64, 181.0_f64, 221.0_f64, 256.0_f64, 309.0_f64, 364.0_f64, 431.0_f64, 530.0_f64,
            535.0_f64, 556.0_f64, 623.0_f64, 629.0_f64, 615.0_f64, 525.0_f64, 517.0_f64, 445.0_f64,
            355.0_f64, 308.0_f64, 246.0_f64, 187.0_f64, 125.0_f64, 87.0_f64, 70.0_f64, 51.0_f64,
            28.0_f64, 23.0_f64, 14.0_f64, 14.0_f64, 15.0_f64, 16.0_f64, 14.0_f64, 15.0_f64,
            10.0_f64, 19.0_f64, 18.0_f64, 14.0_f64, 12.0_f64, 12.0_f64, 15.0_f64, 13.0_f64,
            16.0_f64, 20.0_f64, 14.0_f64, 20.0_f64, 19.0_f64, 20.0_f64, 10.0_f64, 22.0_f64,
        ];
        let x0 = 1_454.642_480_963_514_8_f64;
        let dx = 0.183_126_874_284_602_f64;
        let pad = 4_usize;
        let total_len = roi_y.len().saturating_add(2_usize.saturating_mul(pad));
        let x_vals: Vec<f64> = (0..total_len)
            .map(|idx| (usize_to_f64(idx) - usize_to_f64(pad)).mul_add(dx, x0))
            .collect();
        let fg: Vec<f64> = (0..total_len)
            .map(|idx| {
                let roi_idx = idx.saturating_sub(pad).min(roi_y.len().saturating_sub(1));
                roi_y.get(roi_idx).copied().unwrap_or(0.0_f64)
            })
            .collect();
        (roi_y, x_vals, fg, pad)
    }

    fn req<'req>(
        x_axis: &'req [f64],
        fg_counts: &'req [f64],
        fg_live_time: f64,
        bg: Option<(&'req [f64], f64)>,
        bounds: &'req [(f64, f64)],
        options: PeakFitOptions,
    ) -> RoiFitRequest<'req> {
        RoiFitRequest {
            bg,
            bounds,
            fg_counts,
            fg_live_time,
            options,
            x_axis,
        }
    }

    #[test]
    fn bortel_exact_fwhm_and_shifted_mode() {
        let x_vals: Vec<f64> = (0_i32..120_i32)
            .map(|idx| 600.0_f64 + f64::from(idx))
            .collect();
        let mut y_vals = vec![0.0_f64; x_vals.len()];
        Bortel::new("b_").eval_into(
            &x_vals,
            &[8_000.0_f64, 662.0_f64, 2.5_f64, 4.0_f64],
            &mut y_vals,
        );
        for yi in &mut y_vals {
            *yi += 15.0_f64;
        }
        let out = fit_roi_peaks(&req(
            &x_vals,
            &y_vals,
            1.0_f64,
            None,
            &[(625.0_f64, 685.0_f64)],
            PeakFitOptions {
                fit_type: FitType::SkewedGaussian,
                bkg_type: BkgType::Linear,
                ..PeakFitOptions::default()
            },
        ))
        .unwrap();
        let fit = out.fits.first().unwrap();
        assert!(fit.quality.iterations.unwrap_or(0) > 0);
        assert_ne!(out.cost_history.len(), 0);
        assert!(fit.quality.derived_fwhm.is_some());
        assert!(fit.quality.derived_mode.is_some());
        let gauss_core_fwhm = 2.354_820_045_030_949_3_f64 * fit.sigma();
        assert!(
            fit.fwhm() > gauss_core_fwhm * 1.15_f64,
            "Bortel FWHM {} should exceed Gaussian core {}",
            fit.fwhm(),
            gauss_core_fwhm
        );
        assert!(fit.mode() < fit.mu());
    }

    #[test]
    fn cancellable_fit_returns_cancelled() {
        let x_vals: Vec<f64> = (0_i32..120_i32)
            .map(|idx| 600.0_f64 + f64::from(idx))
            .collect();
        let y_vals: Vec<f64> = x_vals
            .iter()
            .map(|&xi| {
                500.0_f64.mul_add(
                    (-0.5_f64 * ((xi - 661.7_f64) / 2.2_f64).powi(2)).exp(),
                    10.0_f64,
                )
            })
            .collect();
        let flag = Arc::new(AtomicBool::new(true));
        let err = fit_roi_peaks_cancellable(
            &req(
                &x_vals,
                &y_vals,
                1.0_f64,
                None,
                &[(640.0_f64, 680.0_f64)],
                PeakFitOptions::default(),
            ),
            Some(flag),
        )
        .unwrap_err();
        assert!(matches!(err, FitError::Cancelled));
    }

    #[test]
    fn finite_bin_integration_eliminates_sheppard_inflation() {
        // Coarse 1.0 keV bins with narrow true sigma = 0.85 keV
        let x_coarse: Vec<f64> = (640_i32..=684_i32).map(f64::from).collect();
        let true_sig = 0.85_f64;
        let true_amp = 1_000.0_f64;
        let y_binned: Vec<f64> = x_coarse
            .iter()
            .map(|&xc| {
                let z_hi = (xc + 0.5_f64 - 661.7_f64) / (std::f64::consts::SQRT_2 * true_sig);
                let z_lo = (xc - 0.5_f64 - 661.7_f64) / (std::f64::consts::SQRT_2 * true_sig);
                let bin_avg = true_amp
                    * 0.5_f64
                    * std::f64::consts::TAU.sqrt()
                    * true_sig
                    * (rslmfit::special::erf(z_hi) - rslmfit::special::erf(z_lo));
                bin_avg + 15.0_f64
            })
            .collect();

        let point_fit = fit_roi_peaks(&req(
            &x_coarse,
            &y_binned,
            1.0_f64,
            None,
            &[(645.0_f64, 678.0_f64)],
            PeakFitOptions {
                integrate_bins: false,
                ..PeakFitOptions::default()
            },
        ))
        .unwrap();
        let int_fit = fit_roi_peaks(&req(
            &x_coarse,
            &y_binned,
            1.0_f64,
            None,
            &[(645.0_f64, 678.0_f64)],
            PeakFitOptions {
                integrate_bins: true,
                ..PeakFitOptions::default()
            },
        ))
        .unwrap();

        let err_point = (point_fit.fits.first().unwrap().sigma() - true_sig).abs();
        let err_int = (int_fit.fits.first().unwrap().sigma() - true_sig).abs();
        assert!(
            err_int < 1e-4_f64 && err_int < 0.02_f64 * err_point,
            "integrate_bins should eliminate Sheppard width inflation: int_err={err_int}, point_err={err_point}"
        );
    }

    #[test]
    fn high_continuum_peak_with_poisson_weights_and_negative_net_wings() {
        let x_vals: Vec<f64> = (0_i32..60_i32).map(f64::from).collect();
        let offsets = [
            -55.0_f64, 48.0_f64, -62.0_f64, 58.0_f64, -45.0_f64, 51.0_f64,
        ];
        let fg: Vec<f64> = x_vals
            .iter()
            .enumerate()
            .map(|(idx, &xi)| {
                let bkg = (-2.5_f64).mul_add(xi, 5_000.0_f64);
                let z_score = (xi - 30.0_f64) / 3.0_f64;
                let sig = 300.0_f64 * (-0.5_f64 * z_score * z_score).exp();
                let jitter = if (15..=45).contains(&idx) {
                    offsets.get(idx % offsets.len()).copied().unwrap_or(0.0_f64)
                } else {
                    0.0_f64
                };
                (bkg + sig + jitter).max(1.0_f64)
            })
            .collect();

        let out = fit_roi_peaks(&req(
            &x_vals,
            &fg,
            60.0_f64,
            None,
            &[(12.0_f64, 48.0_f64)],
            PeakFitOptions {
                weighting: RoiWeighting::PoissonSigma,
                scale_covar_chi2: false,
                bkg_type: BkgType::Linear,
                bkg_est_channels: 4,
                ..PeakFitOptions::default()
            },
        ))
        .expect("Poisson-weighted fit with negative y_net wing bins should succeed");

        let fit = out.fits.first().unwrap();
        assert!((fit.mu() - 30.0_f64).abs() < 0.6_f64, "mu={}", fit.mu());
        assert!(
            (fit.amplitude() - 300.0_f64).abs() < 45.0_f64,
            "a={}",
            fit.amplitude()
        );
        assert!(
            (fit.sigma() - 3.0_f64).abs() < 0.6_f64,
            "sigma={}",
            fit.sigma()
        );
        assert!(
            fit.a_err() > 5.0_f64 && fit.a_err() < 100.0_f64,
            "a_err={}",
            fit.a_err()
        );
    }

    #[test]
    fn hpge_k40_flank_locked_linear_continuum_anchors_edges() {
        let (roi_y, x_vals, fg, pad) = hpge_k40_roi_fixture();
        let x_roi = x_vals
            .get(pad..pad.saturating_add(roi_y.len()))
            .unwrap_or(&[]);

        let out_flank = fit_roi_peaks(&req(
            &x_vals,
            &fg,
            100.0_f64,
            None,
            &[(1_454.53_f64, 1_467.76_f64)],
            PeakFitOptions {
                fit_type: FitType::Gaussian,
                weighting: RoiWeighting::Unweighted,
                bkg_type: BkgType::Linear,
                bkg_est_channels: 1,
                continuum_mode: ContinuumMode::FlankLocked,
                tolerance: 1e-6_f64,
                ..PeakFitOptions::default()
            },
        ))
        .expect("flank-locked linear fit should succeed");
        let cont_flank = out_flank.fits.first().unwrap().eval_continuum(x_roi);
        let cont_first = cont_flank.first().copied().unwrap();
        let cont_last = cont_flank.last().copied().unwrap();
        let roi_first = roi_y.first().copied().unwrap();
        let roi_last = roi_y.last().copied().unwrap();
        assert!(
            (cont_first - roi_first).abs() < 1e-6_f64 && (cont_last - roi_last).abs() < 1e-6_f64,
            "flank-locked continuum should anchor to ROI edge channels: got ({cont_first:.2}, {cont_last:.2}), expected ({roi_first:.2}, {roi_last:.2})"
        );
    }

    #[test]
    fn hpge_k40_joint_linear_continuum_not_trapped_above_right_flank() {
        // Real HPGe K-40 ROI (DetX_Th_Cyklotron, 1454.53..1467.76 keV):
        // left baseline ~22 counts, right baseline ~15 counts, peak ~629 counts with low-energy tail.
        let (roi_y, x_vals, fg, pad) = hpge_k40_roi_fixture();
        let out_joint = fit_roi_peaks(&req(
            &x_vals,
            &fg,
            100.0_f64,
            None,
            &[(1_454.53_f64, 1_467.76_f64)],
            PeakFitOptions {
                fit_type: FitType::Gaussian,
                weighting: RoiWeighting::Unweighted,
                bkg_type: BkgType::Linear,
                bkg_est_channels: 1,
                continuum_mode: ContinuumMode::Joint,
                tolerance: 1e-6_f64,
                ..PeakFitOptions::default()
            },
        ))
        .expect("joint linear fit should succeed");
        let fit_joint = out_joint.fits.first().unwrap();
        let x_roi = x_vals
            .get(pad..pad.saturating_add(roi_y.len()))
            .unwrap_or(&[]);
        let cont_joint = fit_joint.eval_continuum(x_roi);
        let peak_joint = fit_joint.eval_peak(x_roi);
        let x_mid = region_midpoint(x_roi);
        let res_sum: f64 = roi_y
            .iter()
            .zip(peak_joint.iter().zip(cont_joint.iter()))
            .map(|(&y_val, (&pk_val, &cnt_val))| y_val - (pk_val + cnt_val))
            .sum();
        let moment_sum: f64 = x_roi
            .iter()
            .zip(roi_y.iter())
            .zip(peak_joint.iter().zip(cont_joint.iter()))
            .map(|((&xi, &y_val), (&pk_val, &cnt_val))| (xi - x_mid) * (y_val - (pk_val + cnt_val)))
            .sum();
        let cont_first = cont_joint.first().copied().unwrap();
        let cont_last = cont_joint.last().copied().unwrap();
        assert!(
            res_sum.abs() < 1e-1_f64,
            "joint unweighted fit violated sum(r)=0: res_sum={res_sum:.3}, cont_lo={cont_first:.2}, cont_hi={cont_last:.2}"
        );
        assert!(
            moment_sum.abs() < 1.0_f64,
            "joint unweighted fit violated sum((x-x_mid)*r)=0: moment_sum={moment_sum:.3}, cont_lo={cont_first:.2}, cont_hi={cont_last:.2}"
        );
        assert!(
            cont_last < cont_first,
            "expected downward-sloping continuum on Compton-stepped peak, got lo={cont_first:.2}, hi={cont_last:.2}"
        );
    }

    #[test]
    fn hypermet_photopeak_fit_excludes_compton_step() {
        let x_vals: Vec<f64> = (0_i32..180_i32)
            .map(|idx| f64::from(idx).mul_add(0.6_f64, 610.0_f64))
            .collect();
        let mut y_vals = vec![0.0_f64; x_vals.len()];
        let true_area = 2_400.0_f64;
        Hypermet::new("hm_").eval_into(
            &x_vals,
            &[true_area, 661.7_f64, 1.8_f64, 0.18_f64, 2.6_f64, 14.0_f64],
            &mut y_vals,
        );
        for yi in &mut y_vals {
            *yi += 25.0_f64;
        }
        let out = fit_roi_peaks(&req(
            &x_vals,
            &y_vals,
            1.0_f64,
            None,
            &[(630.0_f64, 695.0_f64)],
            PeakFitOptions {
                fit_type: FitType::Hypermet,
                bkg_type: BkgType::Linear,
                ..PeakFitOptions::default()
            },
        ))
        .unwrap();
        let fit = out.fits.first().unwrap();
        assert!((fit.mu() - 661.7_f64).abs() < 0.05_f64);
        assert!((fit.sigma() - 1.8_f64).abs() < 0.05_f64);
        assert!(
            (fit.amplitude() - true_area).abs() < 0.03_f64 * true_area,
            "got peak={:?}, continuum={:?}",
            fit.peak,
            fit.continuum
        );
        assert!(fit.quality.derived_fwhm.is_some());
        assert_ne!(out.cost_history.len(), 0);
    }

    #[test]
    fn narrow_hpge_peak_and_mev_axis_sigma_guess() {
        let x_ch: Vec<f64> = (0_i32..40_i32).map(f64::from).collect();
        let sigma_ch = 0.9_f64;
        let fg_ch: Vec<f64> = x_ch
            .iter()
            .map(|&xi| {
                let z_score = (xi - 20.0_f64) / sigma_ch;
                800.0_f64.mul_add((-0.5_f64 * z_score * z_score).exp(), 15.0_f64)
            })
            .collect();
        let opts = PeakFitOptions {
            weighting: RoiWeighting::PoissonSigma,
            scale_covar_chi2: false,
            bkg_type: BkgType::Linear,
            bkg_est_channels: 3,
            ..PeakFitOptions::default()
        };
        let out_ch = fit_roi_peaks(&req(
            &x_ch,
            &fg_ch,
            100.0_f64,
            None,
            &[(15.0_f64, 25.0_f64)],
            opts,
        ))
        .expect("narrow HPGe peak should converge");
        let fit_ch = out_ch.fits.first().unwrap();
        assert!((fit_ch.mu() - 20.0_f64).abs() < 0.05_f64);
        assert!((fit_ch.sigma() - sigma_ch).abs() < 0.05_f64);

        let dx_mev = 1.8e-4_f64;
        let x_mev: Vec<f64> = (0_i32..40_i32)
            .map(|idx| f64::from(idx).mul_add(dx_mev, 0.5_f64))
            .collect();
        let mu_mev = x_mev.get(20).copied().unwrap();
        let x_lo = x_mev.get(15).copied().unwrap();
        let x_hi = x_mev.get(25).copied().unwrap();
        let sigma_mev = sigma_ch * dx_mev;
        let out_mev = fit_roi_peaks(&req(&x_mev, &fg_ch, 100.0_f64, None, &[(x_lo, x_hi)], opts))
            .expect("MeV-calibrated narrow HPGe peak should converge");
        let fit_mev = out_mev.fits.first().unwrap();
        assert!((fit_mev.mu() - mu_mev).abs() < 0.05_f64 * dx_mev);
        assert!((fit_mev.sigma() - sigma_mev).abs() < 0.05_f64 * sigma_mev);
    }

    #[test]
    fn poisson_cash_with_background_uses_pg_stat() {
        let x_vals: Vec<f64> = (620_i32..=700_i32).map(f64::from).collect();
        // Background measured for 2x live time (scale = 0.5), with some flank bins
        // slightly exceeding foreground so naive subtraction produces negative bins.
        let bg: Vec<f64> = x_vals
            .iter()
            .enumerate()
            .map(|(idx, _)| if idx % 5 == 0 { 16.0_f64 } else { 10.0_f64 })
            .collect();
        let fg: Vec<f64> = x_vals
            .iter()
            .map(|&xi| {
                let z_score = (xi - 661.7_f64) / 2.1_f64;
                let source = 80.0_f64.mul_add((-0.5_f64 * z_score * z_score).exp(), 2.0_f64);
                source + 5.0_f64
            })
            .collect();

        let out = fit_roi_peaks(&req(
            &x_vals,
            &fg,
            100.0_f64,
            Some((&bg, 200.0_f64)),
            &[(648.0_f64, 676.0_f64)],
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
        let fit = out.fits.first().unwrap();
        assert!((fit.mu() - 661.7_f64).abs() < 0.15_f64, "mu={}", fit.mu());
        assert!(
            (fit.sigma() - 2.1_f64).abs() < 0.15_f64,
            "sigma={}",
            fit.sigma()
        );
        assert!(fit.mu_err().is_finite() && fit.mu_err() > 0.0_f64);
        assert!(fit.quality.reduced_chisq.is_some());
        assert!(fit.quality.durbin_watson.is_some());
        assert!(fit.quality.runs_p_value.is_some());
    }

    #[test]
    fn prepare_fit_data_and_cps_mode_poisson_weights() {
        let fg = [120.0_f64, 250.0_f64, 100.0_f64];
        let bg = [40.0_f64, 60.0_f64, 40.0_f64];
        let (y_cnt, u_cnt) = prepare_fit_data(&fg, 10.0_f64, Some(&bg), Some(20.0_f64));
        assert!((y_cnt.first().copied().unwrap() - 100.0_f64).abs() < 1e-12_f64);
        assert!((y_cnt.get(1).copied().unwrap() - 220.0_f64).abs() < 1e-12_f64);
        assert!((u_cnt.first().copied().unwrap() - 130.0_f64.sqrt()).abs() < 1e-12_f64);

        let x_vals: Vec<f64> = (0_i32..50_i32).map(f64::from).collect();
        let fg_cps: Vec<f64> = x_vals
            .iter()
            .map(|&xi| {
                let z_score = (xi - 25.0_f64) / 2.5_f64;
                0.50_f64.mul_add((-0.5_f64 * z_score * z_score).exp(), 0.02_f64)
            })
            .collect();
        let out_cps = fit_roi_peaks(&req(
            &x_vals,
            &fg_cps,
            1.0_f64,
            None,
            &[(15.0_f64, 35.0_f64)],
            PeakFitOptions {
                weighting: RoiWeighting::PoissonSigma,
                scale_covar_chi2: true,
                bkg_type: BkgType::Linear,
                bkg_est_channels: 3,
                ..PeakFitOptions::default()
            },
        ))
        .expect("CPS-scaled Poisson-weighted fit should succeed");
        let fit_cps = out_cps.fits.first().unwrap();
        assert!((fit_cps.mu() - 25.0_f64).abs() < 0.1_f64);
        assert!((fit_cps.amplitude() - 0.50_f64).abs() < 0.02_f64);
        assert!((fit_cps.sigma() - 2.5_f64).abs() < 0.1_f64);
    }

    #[test]
    fn rejects_empty_bounds_and_zero_spectrum() {
        let x_vals: Vec<f64> = (0_i32..100_i32).map(f64::from).collect();
        let fg: Vec<f64> = x_vals
            .iter()
            .map(|&xi| {
                let delta = xi - 50.0_f64;
                200.0_f64.mul_add(
                    (-0.5_f64 * delta * delta / 9.0_f64).exp(),
                    0.1_f64.mul_add(xi, 10.0_f64),
                )
            })
            .collect();

        assert!(matches!(
            fit_roi_peaks(&req(
                &x_vals,
                &fg,
                10.0_f64,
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

        let zeros = vec![0.0_f64; 100];
        assert!(matches!(
            fit_roi_peaks(&req(
                &x_vals,
                &zeros,
                10.0_f64,
                None,
                &[(40.0_f64, 60.0_f64), (200.0_f64, 210.0_f64)],
                PeakFitOptions {
                    bkg_type: BkgType::None,
                    bkg_est_channels: 0,
                    ..PeakFitOptions::default()
                },
            )),
            Err(FitError::InvalidInitialParams)
        ));

        let tiny_res = fit_roi_peaks(&req(
            &x_vals,
            &fg,
            10.0_f64,
            None,
            &[(0.0_f64, 3.0_f64)],
            PeakFitOptions {
                bkg_est_channels: 10,
                ..PeakFitOptions::default()
            },
        ));
        drop(tiny_res);
    }

    #[test]
    fn sigma_map_prior_regularizes_peak_width() {
        let x_vals: Vec<f64> = (630_i32..=690_i32).map(f64::from).collect();
        let fg: Vec<f64> = x_vals
            .iter()
            .map(|&xi| {
                let z_score = (xi - 661.7_f64) / 2.6_f64;
                60.0_f64.mul_add((-0.5_f64 * z_score * z_score).exp(), 5.0_f64)
            })
            .collect();

        let out_unregularized = fit_roi_peaks(&req(
            &x_vals,
            &fg,
            10.0_f64,
            None,
            &[(650.0_f64, 674.0_f64)],
            PeakFitOptions {
                weighting: RoiWeighting::PoissonSigma,
                ..PeakFitOptions::default()
            },
        ))
        .unwrap();

        let out_prior = fit_roi_peaks(&req(
            &x_vals,
            &fg,
            10.0_f64,
            None,
            &[(650.0_f64, 674.0_f64)],
            PeakFitOptions {
                weighting: RoiWeighting::PoissonSigma,
                sigma_prior: Some((2.0_f64, 0.15_f64)),
                ..PeakFitOptions::default()
            },
        ))
        .unwrap();

        // Tight Gaussian MAP prior centered at 2.0 pulls fitted sigma toward 2.0.
        let fit_prior = out_prior.fits.first().unwrap();
        let fit_unreg = out_unregularized.fits.first().unwrap();
        assert!(fit_prior.sigma() < fit_unreg.sigma() - 0.1_f64);
        assert!(fit_prior.quality.durbin_watson.is_some());
    }

    #[test]
    fn single_bin_spike_never_yields_sub_bin_width() {
        let dx = 0.182_981_f64;
        let roi_y = [
            1_311.0_f64,
            1_289.0_f64,
            1_341.0_f64,
            1_413.0_f64,
            1_393.0_f64,
            1_498.0_f64,
            1_661.0_f64,
            1_782.0_f64,
            1_979.0_f64,
            2_005.0_f64,
            2_301.0_f64,
            2_356.0_f64,
            2_518.0_f64,
        ];
        let pad = 8_usize;
        let total_len = roi_y.len().saturating_add(2_usize.saturating_mul(pad));
        let x_vals: Vec<f64> = (0..total_len)
            .map(|idx| (usize_to_f64(idx) - usize_to_f64(pad)).mul_add(dx, 103.157_664_f64))
            .collect();
        let fg: Vec<f64> = (0..total_len)
            .map(|idx| {
                let roi_idx = idx.saturating_sub(pad).min(roi_y.len().saturating_sub(1));
                roi_y.get(roi_idx).copied().unwrap_or(0.0_f64)
            })
            .collect();
        for weighting in [RoiWeighting::Unweighted, RoiWeighting::PoissonSigma] {
            let res = fit_roi_peaks(&req(
                &x_vals,
                &fg,
                2_638.8_f64,
                None,
                &[(103.0_f64, 105.5_f64)],
                PeakFitOptions {
                    weighting,
                    scale_covar_chi2: true,
                    bkg_type: BkgType::Linear,
                    bkg_est_channels: 3,
                    ..PeakFitOptions::default()
                },
            ));
            if let Ok(out) = res {
                for fit in &out.fits {
                    assert!(
                        fit.sigma() >= 0.6_f64 * dx,
                        "weighting={weighting:?}: accepted sub-bin width collapse: sigma = {:.4} ({:.2} ch)",
                        fit.sigma(),
                        fit.sigma() / dx
                    );
                }
            }
        }
    }

    #[test]
    fn poisson_cash_low_count_recovers_peak_and_kaastra_p() {
        let x_vals: Vec<f64> = (0_i32..80_i32)
            .map(|idx| f64::from(idx).mul_add(0.8_f64, 630.0_f64))
            .collect();
        let fg_low: Vec<f64> = x_vals
            .iter()
            .map(|&xi| {
                let z_score = (xi - 661.7_f64) / 1.8_f64;
                12.0_f64.mul_add((-0.5_f64 * z_score * z_score).exp(), 1.5_f64)
            })
            .collect();
        let out_cash = fit_roi_peaks(&req(
            &x_vals,
            &fg_low,
            10.0_f64,
            None,
            &[(650.0_f64, 674.0_f64)],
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
        let fit_cash = out_cash.fits.first().unwrap();
        assert!((fit_cash.mu() - 661.7_f64).abs() < 0.05_f64);
        let kaastra_p = fit_cash.quality.p_value.expect("Kaastra GoF p_value");
        assert!(
            kaastra_p.is_finite() && (0.0_f64..=1.0_f64).contains(&kaastra_p),
            "expected finite Kaastra p_value in [0, 1], got {kaastra_p}"
        );
    }

    #[test]
    fn skewed_gaussian_stepped_continuum_and_flank_locked() {
        let x_vals: Vec<f64> = (0_i32..80_i32)
            .map(|idx| f64::from(idx).mul_add(0.8_f64, 630.0_f64))
            .collect();
        let mut bortel_y = vec![0.0_f64; x_vals.len()];
        let mut step_y = vec![0.0_f64; x_vals.len()];
        Bortel::new("b_").eval_into(
            &x_vals,
            &[4_000.0_f64, 661.7_f64, 1.5_f64, 1.0_f64],
            &mut bortel_y,
        );
        ErfcStep::new("s_").eval_into(&x_vals, &[30.0_f64, 661.7_f64, 1.5_f64], &mut step_y);
        let fg: Vec<f64> = x_vals
            .iter()
            .zip(bortel_y.iter().zip(step_y.iter()))
            .map(|(&xi, (&b_val, &s_val))| b_val + s_val + (-0.03_f64).mul_add(xi, 40.0_f64))
            .collect();

        let out = fit_roi_peaks(&req(
            &x_vals,
            &fg,
            100.0_f64,
            None,
            &[(642.0_f64, 680.0_f64)],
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
        let fit = out.fits.first().unwrap();
        assert!((fit.mu() - 661.7_f64).abs() < 0.05_f64, "mu={}", fit.mu());
        assert!(
            (fit.sigma() - 1.5_f64).abs() < 0.05_f64,
            "sigma={}",
            fit.sigma()
        );
        assert!(
            (fit.tau().unwrap() - 1.0_f64).abs() < 0.05_f64,
            "tau={:?}",
            fit.tau()
        );
        assert!(
            matches!(fit.continuum, ContinuumShape::Stepped { step, .. } if (step - 30.0_f64).abs() < 1.0_f64),
            "expected Stepped continuum with step ~ 30, got {:?}",
            fit.continuum
        );

        // FlankLocked mode works for both Gaussian and SkewedGaussian
        for fit_type in [FitType::Gaussian, FitType::SkewedGaussian] {
            let out_flank = fit_roi_peaks(&req(
                &x_vals,
                &fg,
                100.0_f64,
                None,
                &[(642.0_f64, 680.0_f64)],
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
    }

    #[test]
    fn synthetic_linear_bkg_peak_fit() {
        let x_vals: Vec<f64> = (0_i32..100_i32).map(f64::from).collect();
        let fg: Vec<f64> = x_vals
            .iter()
            .map(|&xi| {
                let delta = xi - 50.0_f64;
                200.0_f64.mul_add(
                    (-0.5_f64 * delta * delta / 9.0_f64).exp(),
                    0.1_f64.mul_add(xi, 10.0_f64),
                )
            })
            .collect();

        let out = fit_roi_peaks(&req(
            &x_vals,
            &fg,
            10.0_f64,
            None,
            &[(40.0_f64, 60.0_f64)],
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
        let fit = out.fits.first().unwrap();
        assert!((fit.mu() - 50.0_f64).abs() < 0.05_f64);
        assert!((fit.sigma() - 3.0_f64).abs() < 0.05_f64);
        assert!(fit.quality.dof > 0);
    }

    #[test]
    fn synthetic_zero_bg_and_quadratic_bkg_fits() {
        let x_vals: Vec<f64> = (0_i32..100_i32).map(f64::from).collect();
        let fg: Vec<f64> = x_vals
            .iter()
            .map(|&xi| {
                let delta = xi - 50.0_f64;
                200.0_f64.mul_add(
                    (-0.5_f64 * delta * delta / 9.0_f64).exp(),
                    0.1_f64.mul_add(xi, 10.0_f64),
                )
            })
            .collect();
        let bg: Vec<f64> = x_vals
            .iter()
            .map(|&xi| 0.05_f64.mul_add(xi, 5.0_f64))
            .collect();
        let pure_fg: Vec<f64> = x_vals
            .iter()
            .map(|&xi| {
                let delta = xi - 50.0_f64;
                200.0_f64 * (-0.5_f64 * delta * delta / 9.0_f64).exp()
            })
            .collect();
        let zero_bg = vec![0.0_f64; 100];

        let out_bg = fit_roi_peaks(&req(
            &x_vals,
            &pure_fg,
            10.0_f64,
            Some((&zero_bg, 10.0_f64)),
            &[(40.0_f64, 60.0_f64)],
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
        assert!((out_bg.fits.first().unwrap().mu() - 50.0_f64).abs() < 0.05_f64);

        let out_none = fit_roi_peaks(&req(
            &x_vals,
            &pure_fg,
            10.0_f64,
            None,
            &[(40.0_f64, 60.0_f64)],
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
            &x_vals,
            &fg,
            10.0_f64,
            Some((&bg, 10.0_f64)),
            &[(40.0_f64, 60.0_f64)],
            PeakFitOptions {
                weighting: RoiWeighting::Unweighted,
                scale_covar_chi2: false,
                bkg_type: BkgType::Quadratic,
                bkg_est_channels: 4,
                ..PeakFitOptions::default()
            },
        ));
        drop(out_quad.unwrap());
    }

    fn add_poisson_jitter(fg: &[f64]) -> Vec<f64> {
        let mut seed: u64 = 0xDEAD_BEEF_CAFE_1234;
        fg.iter()
            .map(|&lam| {
                let mut sum = 0.0_f64;
                for _ in 0_u32..6_u32 {
                    seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                    let upper31 = u32::try_from(seed >> 33_u32).unwrap_or(u32::MAX);
                    sum += f64::from(upper31) / f64::from(1_u32 << 31_u32);
                }
                let z_score = (sum - 3.0_f64) * std::f64::consts::SQRT_2;
                z_score.mul_add(lam.sqrt(), lam).max(1.0_f64)
            })
            .collect()
    }

    #[test]
    fn unimodal_sub_sparrow_doublet_seeding_and_stability() {
        let x_vals: Vec<f64> = (0_i32..160_i32)
            .map(|idx| f64::from(idx).mul_add(2.5_f64, 900.0_f64))
            .collect();
        let sigma = 27.0_f64;
        let mu1 = 1_085.8_f64;
        let mu2 = 1_112.1_f64;
        let fg: Vec<f64> = x_vals
            .iter()
            .map(|&energy| {
                let bkg = (-0.08_f64).mul_add(energy - 900.0_f64, 65.0_f64);
                let g1 = 95.0_f64 * (-0.5_f64 * ((energy - mu1) / sigma).powi(2)).exp();
                let g2 = 85.0_f64 * (-0.5_f64 * ((energy - mu2) / sigma).powi(2)).exp();
                bkg + g1 + g2
            })
            .collect();

        let mid_idx = searchsorted_left(&x_vals, f64::midpoint(mu1, mu2));
        let lo_idx = searchsorted_left(&x_vals, (-2.5_f64).mul_add(sigma, mu1)).saturating_sub(3);
        let hi_idx = searchsorted_left(&x_vals, 2.5_f64.mul_add(sigma, mu2))
            .saturating_add(3)
            .min(x_vals.len().saturating_sub(1));
        let bounds = [
            (
                x_vals.get(lo_idx).copied().unwrap(),
                x_vals.get(mid_idx.saturating_add(1)).copied().unwrap(),
            ),
            (
                x_vals.get(mid_idx).copied().unwrap(),
                x_vals.get(hi_idx).copied().unwrap(),
            ),
        ];

        let out = fit_roi_peaks(&req(
            &x_vals,
            &fg,
            300.0_f64,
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
        let mut mus: Vec<f64> = out.fits.iter().map(Fit::mu).collect();
        mus.sort_by(f64::total_cmp);
        let mu0_fit = mus.first().copied().unwrap();
        let mu1_fit = mus.get(1).copied().unwrap();
        assert!((mu0_fit - mu1).abs() < 6.0_f64, "mu0={mu0_fit}");
        assert!((mu1_fit - mu2).abs() < 6.0_f64, "mu1={mu1_fit}");
        for fit in &out.fits {
            assert!(fit.amplitude() > 20.0_f64 && fit.amplitude().is_finite());
            assert!(
                (fit.sigma() - sigma).abs() < 8.0_f64,
                "sigma={}",
                fit.sigma()
            );
            assert!(fit.peak_area_err.is_finite() && fit.peak_area_err > 0.0_f64);
        }

        let fg_noisy = add_poisson_jitter(&fg);
        let out_noisy = fit_roi_peaks(&req(
            &x_vals,
            &fg_noisy,
            300.0_f64,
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
        let x_lo_bound = x_vals.get(lo_idx).copied().unwrap();
        let x_hi_bound = x_vals.get(hi_idx).copied().unwrap();
        for fit in &out_noisy.fits {
            assert!(fit.amplitude() > 10.0_f64 && fit.amplitude().is_finite());
            assert!(fit.mu() >= x_lo_bound && fit.mu() <= x_hi_bound);
            assert!(fit.sigma() > 12.0_f64 && fit.sigma() < 45.0_f64);
            assert!(fit.peak_area_err.is_finite() && fit.peak_area_err > 0.0_f64);
        }
    }

    #[test]
    fn voigt_and_crystal_ball_fits() {
        let x_vals: Vec<f64> = (0_i32..120_i32)
            .map(|idx| 600.0_f64 + f64::from(idx))
            .collect();

        let mut voigt_y = vec![0.0_f64; x_vals.len()];
        Voigt::new("v_").eval_into(
            &x_vals,
            &[4_000.0_f64, 661.7_f64, 2.0_f64, 1.5_f64],
            &mut voigt_y,
        );
        for yi in &mut voigt_y {
            *yi += 20.0_f64;
        }
        let out_voigt = fit_roi_peaks(&req(
            &x_vals,
            &voigt_y,
            1.0_f64,
            None,
            &[(625.0_f64, 695.0_f64)],
            PeakFitOptions {
                fit_type: FitType::Voigt,
                bkg_type: BkgType::Linear,
                ..PeakFitOptions::default()
            },
        ))
        .unwrap();
        let fit_voigt = out_voigt.fits.first().unwrap();
        assert!((fit_voigt.mu() - 661.7_f64).abs() < 0.05_f64);
        assert!((fit_voigt.gamma().unwrap() - 1.5_f64).abs() < 0.05_f64);
        assert!(fit_voigt.quality.derived_fwhm.is_some());

        let mut cb_y = vec![0.0_f64; x_vals.len()];
        CrystalBall::new("cb_").eval_into(
            &x_vals,
            &[500.0_f64, 662.0_f64, 2.5_f64, 1.2_f64, 3.0_f64],
            &mut cb_y,
        );
        for yi in &mut cb_y {
            *yi += 10.0_f64;
        }
        let out_cb = fit_roi_peaks(&req(
            &x_vals,
            &cb_y,
            1.0_f64,
            None,
            &[(620.0_f64, 690.0_f64)],
            PeakFitOptions {
                fit_type: FitType::CrystalBall,
                bkg_type: BkgType::Linear,
                ..PeakFitOptions::default()
            },
        ))
        .unwrap();
        let fit_cb = out_cb.fits.first().unwrap();
        assert!((fit_cb.mu() - 662.0_f64).abs() < 0.05_f64);
        assert!((fit_cb.sigma() - 2.5_f64).abs() < 0.05_f64);
        assert!(fit_cb.quality.derived_fwhm.is_some());
    }

    #[test]
    fn wstat_on_off_background_profiled_fit() {
        let x_vals: Vec<f64> = (0_i32..180_i32)
            .map(|idx| f64::from(idx).mul_add(0.6_f64, 610.0_f64))
            .collect();
        // Foreground exposure 100 s, background exposure 500 s (exposure_ratio = 0.2).
        // True background rate creates 10 counts per bin in 500 s (2 counts in 100 s, with 0-count bins).
        let bg_counts: Vec<f64> = (0..x_vals.len())
            .map(|idx| if idx % 7 == 0 { 0.0_f64 } else { 10.0_f64 })
            .collect();
        let fg_counts: Vec<f64> = x_vals
            .iter()
            .zip(bg_counts.iter())
            .map(|(&xi, &bi)| {
                let sig = 35.0_f64 * (-0.5_f64 * ((xi - 661.7_f64) / 2.1_f64).powi(2)).exp();
                0.2_f64.mul_add(bi, sig + 1.5_f64).round()
            })
            .collect();
        let out = fit_roi_peaks(&req(
            &x_vals,
            &fg_counts,
            100.0_f64,
            Some((&bg_counts, 500.0_f64)),
            &[(635.0_f64, 690.0_f64)],
            PeakFitOptions {
                fit_type: FitType::Gaussian,
                weighting: RoiWeighting::PoissonCash,
                bkg_type: BkgType::Linear,
                ..PeakFitOptions::default()
            },
        ))
        .unwrap();
        assert!((out.fits.first().unwrap().mu() - 661.7_f64).abs() < 0.15_f64);
        assert_ne!(out.cost_history.len(), 0);
    }
}
