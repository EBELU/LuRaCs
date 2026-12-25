use rslmfit::models::{Bortel, CrystalBall, Gaussian, Hypermet, Polynomial, Voigt};
use rslmfit::{Component as _, Parameters, Tie};

use super::model::{ComposedRoiModel, ContinuumHandle, PeakHandle};
use super::{FitError, FitterResult, SQRT_2PI, bounds_extent, usize_to_f64};
use crate::helpers::searchsorted_left;

pub(super) struct MakeParamsInput<'data> {
    pub(super) active_bounds: &'data [(f64, f64)],
    pub(super) bounded_shared_sigma: bool,
    pub(super) dx_reg: f64,
    pub(super) guesses: &'data [(f64, f64, f64)],
    pub(super) require_positive_continuum: bool,
    pub(super) seed_pivoted: Option<&'data [f64]>,
    pub(super) x_region: &'data [f64],
    pub(super) y_gross_region: &'data [f64],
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

impl ComposedRoiModel {
    pub(super) fn make_params(&self, input: &MakeParamsInput<'_>) -> FitterResult<Parameters> {
        let mut params = self
            .model
            .make_params()
            .map_err(|_err| FitError::InvalidInitialParams)?;

        let first_peak = self.peaks.first().ok_or(FitError::EmptyBounds)?;
        let first_sigma_name = first_peak.sigma_name();
        let is_hypermet = matches!(first_peak, PeakHandle::Hypermet(_));
        let (region_lo_all, region_hi_all) = bounds_extent(input.active_bounds);
        let full_span = (region_hi_all - region_lo_all).max(input.dx_reg);

        self.set_peak_params(&mut params, input, first_sigma_name.as_str(), full_span)?;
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
