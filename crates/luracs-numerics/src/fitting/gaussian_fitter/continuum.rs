use nalgebra::DMatrix;

use super::{FitterResult, PeakFitOptions};
use crate::fitting::fit_result::{BkgType, ContinuumMode, ContinuumShape, FitType, RoiWeighting};
use crate::fitting::polyfit::polyfit_weighted;
use crate::helpers::{polyval, searchsorted_left};

pub(super) type BackgroundFitResult = (Option<Vec<f64>>, Option<DMatrix<f64>>, usize);

pub(super) struct FlankBackgroundInput<'data> {
    pub(super) bkg_est_channels: usize,
    pub(super) bkg_type: BkgType,
    pub(super) region_max: f64,
    pub(super) region_min: f64,
    pub(super) uncert_floor: f64,
    pub(super) x_axis: &'data [f64],
    pub(super) x_region: &'data [f64],
    pub(super) y_axis: &'data [f64],
    pub(super) y_axis_uncert: &'data [f64],
}

pub(super) fn build_continuum_shape(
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

/// Converts descending polynomial coefficients `[c_n, …, c_0]` to pivoted
/// ascending coefficients `[p0, p1, …]` around `x0`.
pub(super) fn descending_to_pivoted(desc: &[f64], x0: f64) -> Vec<f64> {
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

pub(super) fn fit_and_subtract_background(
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

/// Convert pivoted ascending coefficients `[p0, p1, ...]` around `x0` back to
/// descending polynomial coefficients `[c_n, ..., c_0]` for `polyval`.
pub(super) fn pivoted_to_descending(piv: &[f64], x0: f64) -> Vec<f64> {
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

pub(super) const fn should_use_joint_continuum(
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
