use std::ops::AddAssign;

use nalgebra::{DMatrix, DVector};
use rslmfit::models::{Bortel, CrystalBall, Hypermet, Voigt};
use rslmfit::{Component as _, EvalScratch, FitReport, Objective, ParamId, Weights};

use super::continuum::build_continuum_shape;
use super::model::{ComposedRoiModel, PeakHandle};
use super::{FitError, FitterResult, RoiFitOutcome, RoiFitRequest};
use crate::fitting::fit_result::{Fit, FitQuality, FitType, PeakShape};
use crate::helpers::searchsorted_left;

/// Delta-method derived `(fwhm, fwhm_err, mode, mode_err)` values for a single fitted peak.
type PeakDerivedMetrics = (Option<f64>, Option<f64>, Option<f64>, Option<f64>);

pub(super) struct AssembleOutcomeInput<'data> {
    pub(super) active_bounds: &'data [(f64, f64)],
    pub(super) flank_coeffs: Option<Vec<f64>>,
    pub(super) flank_poly_cov: Option<DMatrix<f64>>,
    pub(super) peak_arity: usize,
    pub(super) poly_order: usize,
    pub(super) region_bounds: (f64, f64),
    pub(super) report: FitReport<f64>,
    pub(super) req: &'data RoiFitRequest<'data>,
    pub(super) use_joint_continuum: bool,
    pub(super) weights: &'data Weights,
    pub(super) wstat_bg: Option<&'data (&'data [f64], Vec<f64>, f64)>,
    pub(super) x_mid: f64,
    pub(super) x_region: &'data [f64],
    pub(super) y_axis: &'data [f64],
    pub(super) y_axis_uncert: &'data [f64],
    pub(super) y_fit_target: &'data [f64],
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

pub(super) fn assemble_roi_outcome(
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

fn build_fit_quality(
    report: &FitReport<f64>,
    x_region: &[f64],
    diag_y: &[f64],
    weights: &Weights,
) -> FitQuality {
    let p_value = if matches!(
        report.objective(),
        Objective::PoissonCash | Objective::PoissonWStat { .. }
    ) {
        report
            .kaastra_gof(x_region)
            .ok()
            .map(|kaastra| kaastra.p_value)
            .filter(|val| val.is_finite())
            .or(report.p_value)
    } else {
        report.p_value
    };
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
    let n_terms = poly_order.saturating_add(1);
    let mut g_bkg = DVector::zeros(n_terms);
    if cov_is_pivoted {
        for &xv in x_peak {
            let offset = xv - x_mid;
            let mut pow = 1.0_f64;
            for coeff_slot in g_bkg.iter_mut() {
                *coeff_slot += pow;
                pow *= offset;
            }
        }
    } else {
        // NOTE: `1^T (D * C * D^T) 1 == (D^T 1)^T * C * (D^T 1)`, avoiding an O(n_pk^2)
        // dense intermediate matrix when peak spans cover hundreds or thousands of channels.
        for &xv in x_peak {
            for (col, coeff_slot) in g_bkg.iter_mut().enumerate() {
                let exp = i32::try_from(poly_order.saturating_sub(col)).unwrap_or(i32::MAX);
                *coeff_slot += xv.powi(exp);
            }
        }
    }
    let mut cov_g = DVector::zeros(n_terms);
    poly_cov.mul_to(&g_bkg, &mut cov_g);
    g_bkg.dot(&cov_g)
}

fn compute_peak_area_and_grad(
    fit_type: FitType,
    peak: &PeakShape,
    peak_slice: &[f64],
    x_region: &[f64],
) -> (f64, DVector<f64>) {
    let peak_arity = peak_slice.len();
    let n_pts = x_region.len();
    let mut grad = DVector::zeros(peak_arity);

    let peak_area = match fit_type {
        FitType::Gaussian | FitType::None => {
            let g_arr = peak.eval(x_region);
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
            g_arr.iter().sum()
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
            vals_buf.iter().sum()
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
            vals_buf.iter().sum()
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
            vals_buf.iter().sum()
        }
        FitType::Hypermet => {
            // Evaluate net photopeak sum and Jacobian in one pass, excluding the Compton step.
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
            vals_buf.iter().sum()
        }
    };

    (peak_area, grad)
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
    let mut all_names: Vec<ParamId> = Vec::new();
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

    let name_refs: Vec<&str> = all_names.iter().map(ParamId::as_str).collect();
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
    // using the exact physical-parameter Jacobian (supports all peak shapes).
    if !use_joint_continuum && let (Some(_), Some(poly_cov)) = (flank_bkg, flank_poly_cov) {
        cov = propagate_background_covariance(
            spec,
            report,
            x_region,
            &flat,
            &cov,
            poly_cov,
            poly_order,
        )?;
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

/// Computes `J^+ * design` directly via column-equilibrated thin SVD of `J` without
/// materializing the full `n_params x n_rows` pseudoinverse matrix `J^+`.
fn equilibrated_pinv_mul_design(
    mut jac_scaled: DMatrix<f64>,
    design: &DMatrix<f64>,
) -> Option<DMatrix<f64>> {
    let n_params = jac_scaled.ncols();
    if !jac_scaled.iter().all(|val| val.is_finite()) {
        return None;
    }

    let mut d_inv = vec![0.0_f64; n_params];
    for (col_idx, inv_slot) in d_inv.iter_mut().enumerate() {
        let mut col = jac_scaled.column_mut(col_idx);
        let col_max = col.iter().fold(0.0_f64, |acc, &val| acc.max(val.abs()));
        if col_max > 1e-30_f64 {
            let sum_sq = col.iter().fold(0.0_f64, |acc, &val| {
                let scaled = val / col_max;
                scaled.mul_add(scaled, acc)
            });
            let col_norm = col_max * sum_sq.sqrt();
            if col_norm.is_finite() && col_norm > 1e-30_f64 {
                let inv = 1.0_f64 / col_norm;
                *inv_slot = inv;
                col.scale_mut(inv);
                continue;
            }
        }
        col.fill(0.0_f64);
    }

    let svd = jac_scaled.try_svd(true, true, f64::EPSILON * 5.0_f64, 256)?;
    let (Some(u_mat), Some(vt_mat)) = (svd.u, svd.v_t) else {
        return None;
    };
    let sing_vals = svd.singular_values;
    if !sing_vals.iter().all(|val| val.is_finite()) {
        return None;
    }
    let tol = sing_vals.iter().copied().fold(0.0_f64, f64::max) * 1e-10_f64;
    let n_terms = design.ncols();
    let mut ut_design = DMatrix::zeros(sing_vals.len(), n_terms);
    u_mat.tr_mul_to(design, &mut ut_design);
    for (row_idx, &sv) in sing_vals.iter().enumerate() {
        let scale = if sv > tol { 1.0_f64 / sv } else { 0.0_f64 };
        ut_design.row_mut(row_idx).scale_mut(scale);
    }
    let mut proj_design = DMatrix::zeros(n_params, n_terms);
    vt_mat.tr_mul_to(&ut_design, &mut proj_design);
    for (row_idx, &scale) in d_inv.iter().enumerate() {
        proj_design.row_mut(row_idx).scale_mut(scale);
    }
    Some(proj_design)
}

fn fill_additive_peak_jacobian(
    peaks: &[PeakHandle],
    x_region: &[f64],
    peak_flat: &[f64],
    n_params: usize,
) -> Option<DMatrix<f64>> {
    let n_rows = x_region.len();
    let mut jac_mat = DMatrix::zeros(n_rows, n_params);
    let mut vals_buf = vec![0.0_f64; n_rows];
    let mut col_offset = 0_usize;

    for handle in peaks {
        let arity = match handle {
            PeakHandle::Gaussian(_) => 3,
            PeakHandle::Bortel(_) | PeakHandle::Voigt(_) => 4,
            PeakHandle::CrystalBall(_) => 5,
            PeakHandle::Hypermet(_) => 6,
        };
        let end = col_offset.saturating_add(arity);
        let p_slice = peak_flat.get(col_offset..end)?;
        let out_slice = jac_mat
            .as_mut_slice()
            .get_mut(col_offset.saturating_mul(n_rows)..end.saturating_mul(n_rows))?;
        let ok = match handle {
            PeakHandle::Gaussian(gauss) => {
                gauss.eval_and_jacobian_into(x_region, p_slice, &mut vals_buf, out_slice)
            }
            PeakHandle::Bortel(bortel) => {
                bortel.eval_and_jacobian_into(x_region, p_slice, &mut vals_buf, out_slice)
            }
            PeakHandle::Voigt(voigt) => {
                voigt.eval_and_jacobian_into(x_region, p_slice, &mut vals_buf, out_slice)
            }
            PeakHandle::CrystalBall(cb_model) => {
                cb_model.eval_and_jacobian_into(x_region, p_slice, &mut vals_buf, out_slice)
            }
            PeakHandle::Hypermet(hm_model) => {
                hm_model.eval_and_jacobian_into(x_region, p_slice, &mut vals_buf, out_slice)
            }
        };
        if !ok {
            return None;
        }
        col_offset = end;
    }
    (col_offset == n_params).then_some(jac_mat)
}

fn propagate_background_covariance(
    spec: &ComposedRoiModel,
    report: &FitReport<f64>,
    x_region: &[f64],
    peak_flat: &[f64],
    cov: &DMatrix<f64>,
    poly_cov: &DMatrix<f64>,
    poly_order: usize,
) -> FitterResult<DMatrix<f64>> {
    let n_rows = x_region.len();
    let n_params = cov.nrows();

    // Fast path for non-bin-integrated additive peaks: evaluate each peak component's
    // analytical Jacobian directly into the column-major DMatrix without recompiling the DAG.
    let jac_mat = if !spec.integrated_bins
        && let Some(direct) = fill_additive_peak_jacobian(&spec.peaks, x_region, peak_flat, n_params)
    {
        direct
    } else {
        let mut phys_params = spec
            .model
            .make_params()
            .map_err(|_err| FitError::NonPhysical("failed to initialize peak model for propagation"))?;
        for handle in &spec.peaks {
            for name in handle.param_names() {
                let val = report.value(name.as_str()).map_err(|_err| {
                    FitError::NonPhysical("missing parameter in background propagation")
                })?;
                let entry = phys_params.set(name.as_str(), val).map_err(|_err| {
                    FitError::NonPhysical("failed to set parameter in propagation")
                })?;
                entry.min = f64::NEG_INFINITY;
                entry.max = f64::INFINITY;
                entry.vary = true;
            }
        }
        let compiled = spec.model.compile(&phys_params).map_err(|_err| {
            FitError::NonPhysical("failed to compile model for background propagation")
        })?;
        if compiled.n_free() != n_params {
            return Ok(cov.clone());
        }
        let mut scratch = EvalScratch::new(&compiled, n_rows);
        let (_, jac_flat) = compiled
            .eval_and_jacobian(&mut scratch, x_region, compiled.initial_phi())
            .map_err(|_err| FitError::NonPhysical("jacobian evaluation failed in propagation"))?;
        DMatrix::from_column_slice(n_rows, n_params, jac_flat)
    };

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

    let Some(proj_design) = equilibrated_pinv_mul_design(jac_mat, &design) else {
        return Ok(cov.clone());
    };

    let mut cov_background = propagate_poly_cov_from_proj_design(&proj_design, poly_cov);
    AddAssign::add_assign(&mut cov_background, cov);
    if !cov_background.iter().all(|val| val.is_finite()) {
        return Ok(cov.clone());
    }
    Ok(cov_background)
}

fn propagate_poly_cov_from_proj_design(
    proj_design: &DMatrix<f64>,
    poly_cov: &DMatrix<f64>,
) -> DMatrix<f64> {
    let n_params = proj_design.nrows();
    let n_terms = proj_design.ncols();
    let mut tmp = DMatrix::zeros(n_params, n_terms);
    proj_design.mul_to(poly_cov, &mut tmp);
    let mut cov_background = DMatrix::zeros(n_params, n_params);
    tmp.mul_to(&proj_design.transpose(), &mut cov_background);
    cov_background
}

pub(super) fn sub_covariance(report: &FitReport<f64>, names: &[&str]) -> Option<DMatrix<f64>> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn associative_poly_cov_projection_matches_dense_formula() {
        let n_rows = 24_usize;
        let n_params = 6_usize;
        let n_terms = 3_usize;

        let proj = DMatrix::from_fn(n_params, n_rows, |row, col| {
            let rf = f64::from(u32::try_from(row).unwrap_or(0_u32));
            let cf = f64::from(u32::try_from(col).unwrap_or(0_u32));
            (rf + 1.0_f64)
                .mul_add(0.13_f64, (cf + 1.0_f64) * 0.07_f64)
                .sin()
        });
        let design = DMatrix::from_fn(n_rows, n_terms, |row, col| {
            let xv = f64::from(u32::try_from(row).unwrap_or(0_u32)).mul_add(2.5_f64, 100.0_f64);
            let exp =
                i32::try_from(n_terms.saturating_sub(1).saturating_sub(col)).unwrap_or(0_i32);
            xv.powi(exp)
        });
        let poly_cov = DMatrix::from_row_slice(
            n_terms,
            n_terms,
            &[
                1.0e-6_f64, -2.0e-5_f64, 3.0e-4_f64, -2.0e-5_f64, 5.0e-4_f64, -1.0e-3_f64,
                3.0e-4_f64, -1.0e-3_f64, 4.0e-2_f64,
            ],
        );

        let naive = &proj * (&design * &poly_cov * design.transpose()) * proj.transpose();
        let proj_design = &proj * &design;
        let fast = propagate_poly_cov_from_proj_design(&proj_design, &poly_cov);

        assert_eq!(fast.shape(), naive.shape());
        for (idx, (&fast_val, &naive_val)) in fast.iter().zip(naive.iter()).enumerate() {
            let diff = (fast_val - naive_val).abs();
            let tol = 1.0e-9_f64 * naive_val.abs().max(1.0_f64);
            assert!(
                diff <= tol,
                "mismatch at flat index {idx}: fast={fast_val}, naive={naive_val}, diff={diff}"
            );
        }
    }

    #[test]
    fn unpivoted_bkg_variance_matches_dense_formula() {
        let x_peak: Vec<f64> = (0_u32..32_u32)
            .map(|idx| f64::from(idx).mul_add(1.5_f64, 500.0_f64))
            .collect();
        let poly_order = 2_usize;
        let n_terms = poly_order + 1;
        let poly_cov = DMatrix::from_row_slice(
            n_terms,
            n_terms,
            &[
                2.0e-7_f64, -4.0e-6_f64, 5.0e-5_f64, -4.0e-6_f64, 9.0e-5_f64, -2.0e-4_f64,
                5.0e-5_f64, -2.0e-4_f64, 1.2e-2_f64,
            ],
        );
        let coeffs = [1.0e-4_f64, -0.05_f64, 20.0_f64];

        let design = DMatrix::from_fn(x_peak.len(), n_terms, |row, col| {
            let exp = i32::try_from(poly_order.saturating_sub(col)).unwrap_or(0_i32);
            x_peak.get(row).copied().unwrap_or(0.0_f64).powi(exp)
        });
        let ones = DVector::from_element(x_peak.len(), 1.0_f64);
        let naive_mat = &ones.transpose() * (&design * &poly_cov * design.transpose()) * &ones;
        let naive = naive_mat.iter().next().copied().unwrap_or(0.0_f64);
        let fast = compute_bkg_variance(
            Some(&coeffs),
            Some(&poly_cov),
            &x_peak,
            poly_order,
            false,
            0.0_f64,
        );

        let diff = (fast - naive).abs();
        let tol = 1.0e-9_f64 * naive.abs().max(1.0_f64);
        assert!(diff <= tol, "fast={fast}, naive={naive}, diff={diff}");
    }
}
