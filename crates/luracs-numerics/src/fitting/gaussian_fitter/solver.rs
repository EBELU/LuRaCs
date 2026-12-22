use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rslmfit::{
    CallbackAction, FitBuilder, FitReport, Objective, Parameters, PoissonFisher, Prior,
    TerminationReason, Trf, TrustRegionLm, Weights,
};

use super::model::{ComposedRoiModel, PeakHandle};
use super::params::MakeParamsInput;
use super::{
    DEFAULT_FIT_TOLERANCE, FitError, FitterResult, PeakFitOptions, RoiFitRequest, RoiRegions,
    region_dx,
};
use crate::fitting::fit_result::{BkgType, FitType, RoiWeighting};

struct RetrySolveInput<'data> {
    active_bounds: &'data [(f64, f64)],
    dx_reg: f64,
    guesses: &'data [(f64, f64, f64)],
    region_bounds: (f64, f64),
    require_positive_continuum: bool,
    seed_pivoted: Option<&'data [f64]>,
    y_gross_region: &'data [f64],
}

pub(super) struct SolveStageInput<'data> {
    pub(super) active_bounds: &'data [(f64, f64)],
    pub(super) cancel: Option<Arc<AtomicBool>>,
    pub(super) dx_reg: f64,
    pub(super) guesses: &'data [(f64, f64, f64)],
    pub(super) options: PeakFitOptions,
    pub(super) region_bounds: (f64, f64),
    pub(super) regions: &'data RoiRegions<'data>,
    pub(super) seed_pivoted: Option<&'data [f64]>,
    pub(super) use_joint_continuum: bool,
    pub(super) weights: &'data Weights,
    pub(super) wstat_bg: Option<&'data (&'data [f64], Vec<f64>, f64)>,
    pub(super) x_mid: f64,
    pub(super) y_fit_target: &'data [f64],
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

struct PeakValidationLimits {
    dx_reg: f64,
    is_multiplet: bool,
    max_sigma: f64,
    min_sigma: f64,
    region_max: f64,
    region_min: f64,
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

pub(super) fn build_and_run_solver(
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

pub(super) fn build_weights(
    weighting: RoiWeighting,
    u_region: &[f64],
    uncert_floor: f64,
) -> Weights {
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

pub(super) fn build_wstat_bg<'req>(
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

const fn effective_tolerance(tol: f64) -> f64 {
    if tol.is_finite() && tol > 0.0_f64 {
        tol
    } else {
        DEFAULT_FIT_TOLERANCE
    }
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

fn validate_peak_params(
    handle: &PeakHandle,
    bounds: (f64, f64),
    report: &FitReport<f64>,
    limits: &PeakValidationLimits,
) -> FitterResult<f64> {
    let (lo, hi) = bounds;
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
    if !mu_val.is_finite() || mu_val < limits.region_min || mu_val > limits.region_max {
        return Err(FitError::NonPhysical("centroid outside fit region"));
    }
    if !sigma.is_finite() || sigma < limits.min_sigma || sigma > limits.max_sigma {
        return Err(FitError::NonPhysical("non-physical width"));
    }
    let margin = 0.25_f64 * (hi - lo).max(limits.dx_reg);
    if limits.is_multiplet && (mu_val < lo - margin || mu_val > hi + margin) {
        return Err(FitError::NonPhysical("multiplet centroid escaped sub-ROI"));
    }
    Ok(mu_val)
}

fn check_multiplet_separation(mus: &[f64], dx_reg: f64) -> FitterResult<()> {
    let min_sep = 0.25_f64 * dx_reg;
    for (idx_a, &mu_a) in mus.iter().enumerate() {
        for &mu_b in mus.iter().skip(idx_a.saturating_add(1)) {
            if (mu_a - mu_b).abs() < min_sep {
                return Err(FitError::NonPhysical("collapsed multiplet centroids"));
            }
        }
    }
    Ok(())
}

fn validate_peak_stderrs(peaks: &[PeakHandle], report: &FitReport<f64>) -> FitterResult<()> {
    for handle in peaks {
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

fn validate_report(
    spec: &ComposedRoiModel,
    report: &FitReport<f64>,
    x_region: &[f64],
    region_bounds: (f64, f64),
    active_bounds: &[(f64, f64)],
) -> FitterResult<()> {
    let (region_min, region_max) = region_bounds;
    let dx_reg = region_dx(x_region);
    let limits = PeakValidationLimits {
        dx_reg,
        is_multiplet: active_bounds.len() > 1,
        max_sigma: 1.5_f64 * (region_max - region_min).max(dx_reg),
        min_sigma: 0.6_f64 * dx_reg,
        region_max,
        region_min,
    };

    let mut mus = Vec::with_capacity(spec.peaks.len());
    for (handle, &bounds) in spec.peaks.iter().zip(active_bounds.iter()) {
        mus.push(validate_peak_params(handle, bounds, report, &limits)?);
    }

    // Reject collapsed multiplet centroids (two peaks merged onto one line)
    check_multiplet_separation(&mus, dx_reg)?;

    // Verify finite positive diagonal variances for peak parameters
    validate_peak_stderrs(&spec.peaks, report)
}
