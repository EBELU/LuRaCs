//! Composable ROI peak fitting powered by `luracs-fit`.
//!
//! Supports:
//! - `FitType::Gaussian` (`[amplitude, mu, sigma]` — native $\sigma$, not $\sigma^2$)
//! - `FitType::SkewedGaussian` (`[area, mu, sigma, tau]` — Bortel low-energy tail)
//! - `BkgType::None`, `BkgType::Linear`, `BkgType::Quadratic`, `BkgType::Stepped`
//!   (linear continuum + `ErfcStep` tied to the primary peak)
//! - `ContinuumMode::Joint` (default: seed from `bkg_est_channels` flanks and
//!   optimize `Peaks + Continuum` jointly for exact peak–background covariance)
//!   and `ContinuumMode::FlankLocked` (opt-in flank-locked continuum).

use luracs_fit::models::{Bortel, ErfcStep, Gaussian, Polynomial, Quadratic};
use luracs_fit::{Component, FitReport, Model, Parameters, Tie, TrustRegionLm, Weights};
use nalgebra::{DMatrix, DVector};
use ndarray::{Array1, ArrayView1};
use thiserror::Error;

use super::fit_result::{BkgType, ContinuumMode, Fit, FitType};
use super::gaussian::{eval_peak_curve, multi_gaussian_jacobian};
use super::optimizer::pseudo_inverse;
use super::polyfit::{PolyfitError, polyfit_weighted};
use crate::helpers::{polyval, searchsorted_left};

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug, Error)]
pub enum FitError {
    /// Initial parameter guess contains a degenerate value (< 1e-8 or non-finite).
    #[error("invalid initial parameters (some value below 1e-8)")]
    InvalidInitialParams,

    /// Fit produced non-physical parameters, sub-bin collapse, or invalid covariance.
    #[error("fit produced non-physical result ({0})")]
    NonPhysical(&'static str),

    /// Propagated from flank continuum seeding (`polyfit_weighted`).
    #[error("background fit failed: {0}")]
    Background(#[from] PolyfitError),

    #[error("empty bounds")]
    EmptyBounds,
}

pub type FitterResult<T> = std::result::Result<T, FitError>;

// ---------------------------------------------------------------------------
// Options & Outcome
// ---------------------------------------------------------------------------

pub struct GaussianFitOutcome {
    pub fits: Vec<Fit>,
    pub converged: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct PeakFitOptions {
    pub fit_type: FitType,
    pub use_poisson_weights: bool,
    pub weigh_cov_chi2: bool,
    pub bkg_type: BkgType,
    pub bkg_est_channels: usize,
    pub continuum_mode: ContinuumMode,
}

// ---------------------------------------------------------------------------
// Entry points
// ---------------------------------------------------------------------------

const FIT_MAX_ITERATIONS: usize = 200;
const SQRT_2PI: f64 = 2.506_628_274_631_000_7;

#[allow(clippy::too_many_arguments)]
pub fn fit_gaussians(
    x_axis: &[f64],
    fg_y_axis: &[f64],
    fg_live_time: f64,
    bg_y_axis: Option<&[f64]>,
    bg_live_time: Option<f64>,
    bounds: &[(f64, f64)],
    fit_type: FitType,
    use_poisson_weights: bool,
    weigh_cov_chi2: bool,
    bkg_type: BkgType,
    bkg_est_channels: usize,
) -> FitterResult<GaussianFitOutcome> {
    fit_peaks_with_options(
        x_axis,
        fg_y_axis,
        fg_live_time,
        bg_y_axis,
        bg_live_time,
        bounds,
        PeakFitOptions {
            fit_type,
            use_poisson_weights,
            weigh_cov_chi2,
            bkg_type,
            bkg_est_channels,
            continuum_mode: ContinuumMode::Joint,
        },
    )
}

pub fn fit_peaks_with_options(
    x_axis: &[f64],
    fg_y_axis: &[f64],
    fg_live_time: f64,
    bg_y_axis: Option<&[f64]>,
    bg_live_time: Option<f64>,
    bounds: &[(f64, f64)],
    opts: PeakFitOptions,
) -> FitterResult<GaussianFitOutcome> {
    if bounds.is_empty() {
        return Err(FitError::EmptyBounds);
    }

    // ---- 1. Data preparation --------------------------------------------
    let (y_axis, y_axis_uncert) =
        prepare_fit_data(fg_y_axis, fg_live_time, bg_y_axis, bg_live_time);

    // ---- 2. Region ------------------------------------------------------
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

    // ---- 3. Flank continuum seed ----------------------------------------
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

    // ---- 4. Initial peak guesses on net `y_net_region` ------------------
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
        FitType::SkewedGaussian => 4,
        FitType::Gaussian | FitType::None => 3,
    };
    let continuum_dof = match opts.bkg_type {
        BkgType::None => 0,
        BkgType::Linear => 2,
        BkgType::Quadratic | BkgType::Stepped => 3,
    };
    let use_joint_continuum = opts.continuum_mode == ContinuumMode::Joint
        && opts.bkg_type != BkgType::None
        && x_region.len() > n_peaks * peak_arity + continuum_dof + 1;

    let weights = if opts.use_poisson_weights {
        let sigma_vec: Vec<f64> = u_region.iter().map(|&u| u.max(uncert_floor)).collect();
        Weights::Sigma(sigma_vec)
    } else {
        Weights::Unweighted
    };

    let y_fit_target: &[f64] = if use_joint_continuum {
        &y_gross_region
    } else {
        &y_net_region
    };

    // ---- 5. Build composable luracs-fit model & run primary + fallback ---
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
    );

    let seed_pivoted = flank_coeffs
        .as_deref()
        .map(|c| descending_to_pivoted(c, x_mid));

    let primary_params = fit_spec.make_params(
        &guesses,
        &active_bounds,
        seed_pivoted.as_deref(),
        dx_reg,
        false,
    )?;

    let solver = TrustRegionLm::default().with_max_iter(FIT_MAX_ITERATIONS);
    let primary_report = fit_spec
        .model
        .fit(&primary_params, &x_region, y_fit_target)
        .weights(weights.clone())
        .scale_covar(opts.weigh_cov_chi2)
        .solver(solver.clone())
        .run()
        .ok()
        .filter(|rep| {
            validate_report(&fit_spec, rep, &x_region, region_bounds, &active_bounds).is_ok()
        });

    let report = match primary_report {
        Some(rep) => rep,
        None => {
            // Retry with box-bounded amplitudes/centroids and shared sigma across peaks.
            let retry_params = fit_spec.make_params(
                &guesses,
                &active_bounds,
                seed_pivoted.as_deref(),
                dx_reg,
                true,
            )?;
            let rep = fit_spec
                .model
                .fit(&retry_params, &x_region, y_fit_target)
                .weights(weights)
                .scale_covar(opts.weigh_cov_chi2)
                .solver(solver)
                .run()
                .map_err(|_| FitError::NonPhysical("luracs-fit solver failed"))?;
            validate_report(&fit_spec, &rep, &x_region, region_bounds, &active_bounds)?;
            rep
        }
    };

    // ---- 6. Extract parameters, covariance, and per-peak accounting -----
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
    );

    tracing::debug!(
        peaks = results.len(),
        fit_type = ?opts.fit_type,
        bkg_type = ?opts.bkg_type,
        joint_continuum = use_joint_continuum,
        reduced_chisq = ?report.reduced_chisq,
        iterations = report.niter,
        "luracs-fit ROI peak fit completed"
    );

    Ok(GaussianFitOutcome {
        fits: results,
        converged: true,
    })
}

// ---------------------------------------------------------------------------
// Composable model builder
// ---------------------------------------------------------------------------

enum PeakHandle {
    Gaussian(Gaussian),
    Bortel(Bortel),
}

impl PeakHandle {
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
        }
    }

    fn center_name(&self) -> String {
        match self {
            Self::Gaussian(g) => g.center().as_str().to_owned(),
            Self::Bortel(b) => b.center().as_str().to_owned(),
        }
    }

    fn sigma_name(&self) -> String {
        match self {
            Self::Gaussian(g) => g.sigma().as_str().to_owned(),
            Self::Bortel(b) => b.sigma().as_str().to_owned(),
        }
    }
}

enum ContinuumHandle {
    None,
    Linear(Polynomial),
    Quadratic(Quadratic),
    Stepped(Polynomial, ErfcStep),
}

type ExtractedContinuum = (Option<Vec<f64>>, Option<DMatrix<f64>>, usize, Option<f64>);

struct ComposedRoiModel {
    model: Model<f64>,
    peaks: Vec<PeakHandle>,
    continuum: ContinuumHandle,
}

impl ComposedRoiModel {
    fn build(fit_type: FitType, bkg_type: BkgType, n_peaks: usize, x_mid: f64) -> Self {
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

        Self {
            model,
            peaks,
            continuum,
        }
    }

    fn make_params(
        &self,
        guesses: &[(f64, f64, f64)],
        active_bounds: &[(f64, f64)],
        seed_pivoted: Option<&[f64]>,
        dx_reg: f64,
        bounded_shared_sigma: bool,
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
            }
        }

        let region_lo = active_bounds
            .iter()
            .fold(f64::INFINITY, |acc, &(l, _)| acc.min(l));
        let region_hi = active_bounds
            .iter()
            .fold(f64::NEG_INFINITY, |acc, &(_, u)| acc.max(u));
        let half_span = (0.5 * (region_hi - region_lo)).max(dx_reg);

        match &self.continuum {
            ContinuumHandle::None => {}
            ContinuumHandle::Linear(lin) => {
                let c0 = seed_pivoted
                    .and_then(|s| s.first().copied())
                    .unwrap_or(0.0)
                    .max(0.0);
                let c1 = seed_pivoted.and_then(|s| s.get(1).copied()).unwrap_or(0.0);
                if c0 > 0.0 {
                    let max_slope = c0 / half_span;
                    params
                        .set(lin.coeff(0), c0)
                        .and_then(|p| p.bounds(0.65 * c0, 1.35 * c0))
                        .map_err(|_| FitError::InvalidInitialParams)?;
                    let c1_clamped = c1.clamp(-max_slope, max_slope);
                    let slope_slack = (0.35 * c0 / half_span).max(0.35 * c1.abs());
                    let s_lo = (c1_clamped - slope_slack).max(-max_slope);
                    let s_hi = (c1_clamped + slope_slack).min(max_slope);
                    params
                        .set(lin.coeff(1), c1_clamped)
                        .and_then(|p| p.bounds(s_lo, s_hi))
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
                    .tie(step.center(), Tie::alias(self.peaks[0].center_name().as_str()))
                    .map_err(|_| FitError::InvalidInitialParams)?;
                params
                    .tie(step.sigma(), Tie::alias(self.peaks[0].sigma_name().as_str()))
                    .map_err(|_| FitError::InvalidInitialParams)?;
            }
        }

        Ok(params)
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
}

// ---------------------------------------------------------------------------
// Validation & covariance extraction
// ---------------------------------------------------------------------------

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

    // In FlankLocked mode, propagate the flank background covariance into the peak covariance.
    if !use_joint_continuum
        && let (Some(_), Some(pc)) = (flank_bkg, flank_poly_cov)
        && spec.peaks.iter().all(|p| matches!(p, PeakHandle::Gaussian(_)))
    {
        cov = propagate_background_covariance(x_region, &flat, &cov, pc, poly_order)?;
    }

    Ok((flat, cov))
}

fn propagate_background_covariance(
    x_region: &[f64],
    fits: &[f64],
    cov: &DMatrix<f64>,
    pc: &DMatrix<f64>,
    poly_order: usize,
) -> FitterResult<DMatrix<f64>> {
    let j_nd = multi_gaussian_jacobian(ArrayView1::from(x_region), fits);
    let (m, n_p) = j_nd.dim();
    let j = DMatrix::from_fn(m, n_p, |r, c| j_nd[(r, c)]);
    let jtj = j.transpose() * &j;
    let jtj_inv = pseudo_inverse(&jtj)
        .ok_or(FitError::NonPhysical("singular jacobian in background propagation"))?;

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

// ---------------------------------------------------------------------------
// Data prep, flank seeding, initial guesses
// ---------------------------------------------------------------------------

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

type InitialGuesses = (Vec<(f64, f64, f64)>, Vec<(f64, f64)>);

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

type BackgroundFitResult = (Option<Vec<f64>>, Option<DMatrix<f64>>, usize);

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

/// Convert descending polynomial coefficients `[c_n, ..., c_0]` to pivoted
/// ascending coefficients `[p0, p1, ...]` around `x0`.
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

// ---------------------------------------------------------------------------
// Per-peak accounting & uncertainty propagation
// ---------------------------------------------------------------------------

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
) -> Vec<Fit> {
    let (region_min, region_max) = region_bounds;
    let x_region_view = ArrayView1::from(x_region);
    let n_peaks = peak_flat.len() / peak_arity;
    let mut results = Vec::with_capacity(n_peaks);

    for (i, &(bl, bu)) in bounds.iter().take(n_peaks).enumerate() {
        let lower = bl.min(bu);
        let upper = bl.max(bu);

        let i0 = searchsorted_left(x_axis, lower);
        let i1 = searchsorted_left(x_axis, upper);
        let x_peak = &x_axis[i0..i1];
        let y_peak = &y_axis[i0..i1];

        let base = i * peak_arity;
        let peak_slice = &peak_flat[base..base + peak_arity];

        let g_arr = eval_peak_curve(x_region_view, fit_type, peak_slice);
        let peak_area: f64 = g_arr.sum();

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
        }

        let peak_cov: DMatrix<f64> = param_cov
            .view((base, base), (peak_arity, peak_arity))
            .into_owned();
        let peak_var = (grad.transpose() * &peak_cov * &grad)[(0, 0)];
        let peak_std = peak_var.max(0.0).sqrt();

        // G, B, N — raw-data sums over the peak window.
        let g_total: f64 = y_peak.iter().sum();
        let mut b_total: f64 =
            bkg_coeffs.map_or(0.0, |bc| x_peak.iter().map(|&xv| polyval(bc, xv)).sum());
        if let Some(s_step) = step_val {
            let mu0 = peak_flat[1];
            let sig0 = peak_flat[2];
            let mut st_buf = vec![0.0; x_peak.len()];
            ErfcStep::new("st_").eval_into(x_peak, &[s_step, mu0, sig0], &mut st_buf);
            b_total += st_buf.iter().sum::<f64>();
        }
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

        let param_errs = Array1::from_vec(
            (0..peak_arity)
                .map(|k| param_cov[(base + k, base + k)].max(0.0).sqrt())
                .collect(),
        );

        results.push(Fit {
            region_lower: Some(region_min),
            region_upper: Some(region_max),
            lower,
            upper,
            params: Array1::from_vec(peak_slice.to_vec()),
            param_errs,
            bkg_params: bkg_coeffs.map(|c| Array1::from_vec(c.to_vec())),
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

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fit_gaussians_synthetic_peaks_and_errors() {
        let x: Vec<f64> = (0..100).map(|i| i as f64).collect();
        let fg: Vec<f64> = x
            .iter()
            .map(|&xi| {
                let d = xi - 50.0;
                200.0f64.mul_add((-0.5 * d * d / 9.0).exp(), 0.1f64.mul_add(xi, 10.0))
            })
            .collect();
        let bg: Vec<f64> = x.iter().map(|&xi| 0.05f64.mul_add(xi, 5.0)).collect();

        let out = fit_gaussians(
            &x,
            &fg,
            10.0,
            None,
            None,
            &[(40.0, 60.0)],
            FitType::Gaussian,
            false,
            true,
            BkgType::Linear,
            3,
        )
        .unwrap();
        assert_eq!(out.fits.len(), 1);
        assert!((out.fits[0].mu() - 50.0).abs() < 0.05);
        assert!((out.fits[0].sigma() - 3.0).abs() < 0.05);

        let pure_fg: Vec<f64> = x
            .iter()
            .map(|&xi| {
                let d = xi - 50.0;
                200.0 * (-0.5 * d * d / 9.0).exp()
            })
            .collect();
        let zero_bg = vec![0.0; 100];
        let out_bg = fit_gaussians(
            &x,
            &pure_fg,
            10.0,
            Some(&zero_bg),
            Some(10.0),
            &[(40.0, 60.0)],
            FitType::Gaussian,
            true,
            false,
            BkgType::None,
            0,
        )
        .unwrap();
        assert_eq!(out_bg.fits.len(), 1);
        assert!((out_bg.fits[0].mu() - 50.0).abs() < 0.05);

        let out_none = fit_gaussians(
            &x,
            &pure_fg,
            10.0,
            None,
            None,
            &[(40.0, 60.0)],
            FitType::Gaussian,
            false,
            false,
            BkgType::None,
            0,
        )
        .unwrap();
        assert_eq!(out_none.fits.len(), 1);

        let out_quad = fit_gaussians(
            &x,
            &fg,
            10.0,
            Some(&bg),
            Some(10.0),
            &[(40.0, 60.0)],
            FitType::Gaussian,
            false,
            false,
            BkgType::Quadratic,
            4,
        );
        assert!(out_quad.is_ok());

        assert!(matches!(
            fit_gaussians(
                &x,
                &fg,
                10.0,
                None,
                None,
                &[],
                FitType::Gaussian,
                false,
                false,
                BkgType::None,
                0,
            ),
            Err(FitError::EmptyBounds)
        ));

        let zeros = vec![0.0; 100];
        assert!(matches!(
            fit_gaussians(
                &x,
                &zeros,
                10.0,
                None,
                None,
                &[(40.0, 60.0), (200.0, 210.0)],
                FitType::Gaussian,
                false,
                false,
                BkgType::None,
                0,
            ),
            Err(FitError::InvalidInitialParams)
        ));

        let tiny_res = fit_gaussians(
            &x,
            &fg,
            10.0,
            None,
            None,
            &[(0.0, 3.0)],
            FitType::Gaussian,
            false,
            false,
            BkgType::Linear,
            10,
        );
        drop(tiny_res);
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
        let out_ch = fit_gaussians(
            &x_ch,
            &fg_ch,
            100.0,
            None,
            None,
            &[(15.0, 25.0)],
            FitType::Gaussian,
            true,
            false,
            BkgType::Linear,
            3,
        )
        .expect("narrow HPGe peak should converge");
        assert!((out_ch.fits[0].mu() - 20.0).abs() < 0.05);
        assert!((out_ch.fits[0].sigma() - sigma_ch).abs() < 0.05);

        let dx_mev = 1.8e-4_f64;
        let x_mev: Vec<f64> = (0..40).map(|i| f64::from(i).mul_add(dx_mev, 0.5)).collect();
        let mu_mev = x_mev[20];
        let sigma_mev = sigma_ch * dx_mev;
        let out_mev = fit_gaussians(
            &x_mev,
            &fg_ch,
            100.0,
            None,
            None,
            &[(x_mev[15], x_mev[25])],
            FitType::Gaussian,
            true,
            false,
            BkgType::Linear,
            3,
        )
        .expect("MeV-calibrated narrow HPGe peak should converge");
        assert!((out_mev.fits[0].mu() - mu_mev).abs() < 0.05 * dx_mev);
        assert!((out_mev.fits[0].sigma() - sigma_mev).abs() < 0.05 * sigma_mev);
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

        let out = fit_gaussians(
            &x,
            &fg,
            60.0,
            None,
            None,
            &[(12.0, 48.0)],
            FitType::Gaussian,
            true,
            false,
            BkgType::Linear,
            4,
        )
        .expect("Poisson-weighted fit with negative y_net wing bins should succeed");

        assert!((out.fits[0].mu() - 30.0).abs() < 0.6, "mu={}", out.fits[0].mu());
        assert!((out.fits[0].a() - 300.0).abs() < 45.0, "a={}", out.fits[0].a());
        assert!((out.fits[0].sigma() - 3.0).abs() < 0.6, "sigma={}", out.fits[0].sigma());
        assert!(
            out.fits[0].a_err() > 5.0 && out.fits[0].a_err() < 100.0,
            "a_err={}",
            out.fits[0].a_err()
        );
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
        let out_cps = fit_gaussians(
            &x,
            &fg_cps,
            1.0,
            None,
            None,
            &[(15.0, 35.0)],
            FitType::Gaussian,
            true,
            true,
            BkgType::Linear,
            3,
        )
        .expect("CPS-scaled Poisson-weighted fit should succeed");
        assert!((out_cps.fits[0].mu() - 25.0).abs() < 0.1);
        assert!((out_cps.fits[0].a() - 0.50).abs() < 0.02);
        assert!((out_cps.fits[0].sigma() - 2.5).abs() < 0.1);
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
        for pw in [false, true] {
            let res = fit_gaussians(
                &x,
                &fg,
                2638.8,
                None,
                None,
                &[(103.0, 105.5)],
                FitType::Gaussian,
                pw,
                true,
                BkgType::Linear,
                3,
            );
            if let Ok(out) = res {
                for f in &out.fits {
                    assert!(
                        f.sigma() >= 0.6 * dx,
                        "pw={pw}: accepted sub-bin width collapse: sigma = {:.4} ({:.2} ch)",
                        f.sigma(),
                        f.sigma() / dx
                    );
                }
            }
        }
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

        let out = fit_gaussians(
            &x,
            &fg,
            300.0,
            None,
            None,
            &bounds,
            FitType::Gaussian,
            true,
            false,
            BkgType::Linear,
            3,
        )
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

        let out_noisy = fit_gaussians(
            &x,
            &fg_noisy,
            300.0,
            None,
            None,
            &bounds,
            FitType::Gaussian,
            true,
            true,
            BkgType::Linear,
            3,
        )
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
    fn test_skewed_gaussian_with_stepped_continuum_and_flank_locked_mode() {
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

        let out = fit_gaussians(
            &x,
            &fg,
            100.0,
            None,
            None,
            &[(642.0, 680.0)],
            FitType::SkewedGaussian,
            false,
            false,
            BkgType::Stepped,
            4,
        )
        .expect("SkewedGaussian + Stepped continuum should converge");
        assert_eq!(out.fits.len(), 1);
        let f = &out.fits[0];
        assert!((f.mu() - 661.7).abs() < 0.05, "mu={}", f.mu());
        assert!((f.sigma() - 1.5).abs() < 0.05, "sigma={}", f.sigma());
        assert!((f.tau().unwrap() - 1.0).abs() < 0.05, "tau={:?}", f.tau());

        // Also test FlankLocked continuum mode
        let out_flank = fit_peaks_with_options(
            &x,
            &fg,
            100.0,
            None,
            None,
            &[(642.0, 680.0)],
            PeakFitOptions {
                fit_type: FitType::Gaussian,
                use_poisson_weights: false,
                weigh_cov_chi2: false,
                bkg_type: BkgType::Linear,
                bkg_est_channels: 4,
                continuum_mode: ContinuumMode::FlankLocked,
            },
        )
        .expect("FlankLocked mode should succeed");
        assert_eq!(out_flank.fits.len(), 1);
    }
}
