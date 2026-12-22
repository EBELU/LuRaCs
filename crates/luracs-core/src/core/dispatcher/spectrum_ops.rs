//! Coordinated spectrum, ROI, instrument, continuum, and library save handlers.

use std::path::PathBuf;

use crate::core::events::IoManagerEvent;
use crate::core::io_manager::{IoManager, RoisSaveInput, SaveInput};
use crate::core::roi_manager::RoiManager;

use super::{DispatchContext, f64_to_u64_saturating};

fn assign_spectrum_instrument(ctx: &mut DispatchContext<'_>, spectrum_name: &str, key: &str) {
    let Some(unique) = ctx
        .io_mgr
        .unique_instrument_library
        .get_instrument_by_name(key)
        .and_then(|inst| inst.as_unique())
        .cloned()
    else {
        tracing::warn!(instrument = %key, "Library instrument not found");
        return;
    };
    let model = unique.model.clone();
    if let Err(err) = ctx
        .spectrum_mgr
        .set_spectrum_instrument(spectrum_name, unique)
    {
        tracing::warn!(spectrum = %spectrum_name, error = %err, "set_spectrum_instrument failed");
    } else if let Some(spec) = ctx.spectrum_mgr.spectrum_registry.get_mut(spectrum_name) {
        spec.instrument_model = Some(model);
    }
}

pub(super) fn attach_library_instrument_to_created_spectrum(
    ctx: &mut DispatchContext<'_>,
    name: &str,
    load_calibration: bool,
) {
    let Some(dev) = ctx
        .spectrum_mgr
        .get_spectrum(name)
        .filter(|spec| spec.instrument.is_none())
        .and_then(|spec| spec.connection.clone())
    else {
        return;
    };
    let Some(unique) = ctx
        .io_mgr
        .unique_instrument_library
        .get_instrument_by_name(&dev)
        .and_then(|inst| inst.as_unique())
        .cloned()
    else {
        return;
    };
    let coeffs = if load_calibration {
        unique.calibration_coefficients.clone()
    } else {
        None
    };
    if let Err(err) = ctx.spectrum_mgr.set_spectrum_instrument(name, unique) {
        tracing::warn!(
            spectrum = %name,
            error = %err,
            "Failed to attach library instrument to spectrum"
        );
    }
    if let Some(cal_coeffs) = coeffs
        && let Err(err) = ctx.spectrum_mgr.calibrate_spectrum(name, cal_coeffs)
    {
        tracing::warn!(
            spectrum = %name,
            error = %err,
            "Failed to apply instrument calibration to spectrum"
        );
    }
}

fn clear_spectrum_instrument(ctx: &mut DispatchContext<'_>, spectrum_name: &str) {
    if let Err(err) = ctx.spectrum_mgr.clear_spectrum_instrument(spectrum_name) {
        tracing::warn!(spectrum = %spectrum_name, error = %err, "clear_spectrum_instrument failed");
    } else if let Some(spec) = ctx.spectrum_mgr.spectrum_registry.get_mut(spectrum_name) {
        spec.instrument_model = None;
    }
}

fn collect_reference_rois(
    roi_mgr: &RoiManager,
    owner_spectrum: Option<&str>,
) -> Vec<luracs_domain::Roi> {
    let mut rois: Vec<luracs_domain::Roi> = roi_mgr
        .registry()
        .values()
        .filter(|roi| {
            owner_spectrum.is_none_or(|owner| roi.owner_spectrum.as_deref() == Some(owner))
        })
        .cloned()
        .map(|mut roi| {
            // Reference ROIs store bounds, fit/background config, and nuclide
            // assignment without per-spectrum evaluation results, fits, or counts.
            roi.fit = None;
            roi.roi_counts = 0.0_f64;
            roi.live_time = 0.0_f64;
            roi.spectrum.clear();
            roi.owner_spectrum = None;
            roi
        })
        .collect();
    rois.sort_by(|left, right| {
        left.roi_bound
            .0
            .total_cmp(&right.roi_bound.0)
            .then_with(|| left.tag.cmp(&right.tag))
    });
    rois
}

/// Estimates a continuum baseline for `spectrum`.
///
/// Uses `estimate_adaptive_snip_with_fwhm` when `method == ContinuumMethod::AdaptiveSnip`
/// and the spectrum's instrument has a resolution curve, falling back to
/// `estimate_continuum_baseline` otherwise.
///
/// # Errors
///
/// Returns a [`luracs_numerics::ContinuumError`] if the spectrum has no foreground data
/// or the underlying baseline estimator rejects the inputs/parameters.
pub fn estimate_spectrum_continuum(
    spectrum: &luracs_domain::Spectrum,
    method: luracs_numerics::ContinuumMethod,
    config: &luracs_numerics::ContinuumBaselineConfig,
) -> Result<Vec<f64>, luracs_numerics::ContinuumError> {
    let fg = spectrum
        .foreground
        .as_ref()
        .and_then(|data| data.y_axis.as_slice())
        .unwrap_or(&[]);
    if method == luracs_numerics::ContinuumMethod::AdaptiveSnip
        && let Some(fwhm_ch) = spectrum_fwhm_channels(spectrum)
    {
        return luracs_numerics::estimate_adaptive_snip_with_fwhm(fg, &fwhm_ch, config);
    }
    luracs_numerics::estimate_continuum_baseline(fg, method, config)
}

pub(super) fn handle_estimate_continuum(
    ctx: &mut DispatchContext<'_>,
    target_spectrum: &str,
    method: luracs_numerics::ContinuumMethod,
    config: &luracs_numerics::ContinuumBaselineConfig,
) {
    let Some(spec) = ctx.spectrum_mgr.get_spectrum(target_spectrum) else {
        ctx.io_mgr.emit(IoManagerEvent::Error {
            title: "Continuum Baseline Error".into(),
            message: format!("Spectrum {target_spectrum:?} not found"),
        });
        return;
    };
    let Some(fg) = spec.foreground.clone() else {
        ctx.io_mgr.emit(IoManagerEvent::Error {
            title: "Continuum Baseline Error".into(),
            message: format!("Spectrum {target_spectrum:?} has no foreground data"),
        });
        return;
    };
    match estimate_spectrum_continuum(spec, method, config) {
        Ok(baseline) => {
            let total: f64 = baseline.iter().sum();
            let avg_cps = (fg.live_time > 0.0_f64).then(|| total / fg.live_time);
            let bg_data = luracs_domain::SpectrumData {
                y_axis: ndarray::Array1::from_vec(baseline),
                channels: fg.channels,
                total_counts: f64_to_u64_saturating(total.max(0.0_f64).round()),
                live_time: fg.live_time,
                real_time: fg.real_time,
                avg_dose_rate: None,
                avg_cps,
                start_date: fg.start_date,
                end_date: fg.end_date,
                spectrum_name: Some(format!("{target_spectrum} ({method} continuum)")),
                instrument: fg.instrument,
            };
            match ctx
                .spectrum_mgr
                .set_background_spectrum(target_spectrum, bg_data)
            {
                Ok(()) => {
                    if ctx.roi_mgr.spectrum_is_bkg_sub() {
                        ctx.roi_mgr.update_roi(
                            &mut ctx.spectrum_mgr.spectrum_registry,
                            Some(target_spectrum),
                            None,
                            ctx.use_chi2,
                        );
                    }
                    ctx.io_mgr.emit(IoManagerEvent::StatusMessage(format!(
                        "Estimated {method} continuum background for {target_spectrum}"
                    )));
                }
                Err(err) => {
                    ctx.io_mgr.emit(IoManagerEvent::Error {
                        title: "Continuum Baseline Error".into(),
                        message: format!(
                            "Failed to attach {method} continuum to {target_spectrum}: {err}"
                        ),
                    });
                }
            }
        }
        Err(err) => {
            ctx.io_mgr.emit(IoManagerEvent::Error {
                title: "Continuum Baseline Error".into(),
                message: format!(
                    "Failed to estimate {method} continuum for {target_spectrum}: {err}"
                ),
            });
        }
    }
}

pub(super) fn handle_save_rois_to_library(
    ctx: &mut DispatchContext<'_>,
    name: &str,
    owner_spectrum: Option<&str>,
) {
    if name.trim().is_empty() {
        tracing::warn!("Save ROIs to library failed: empty name");
        ctx.io_mgr.emit(IoManagerEvent::Error {
            title: "Save ROIs Error".into(),
            message: "ROI library file name cannot be empty".into(),
        });
        return;
    }
    let rois = collect_reference_rois(ctx.roi_mgr, owner_spectrum);
    let result = ctx
        .io_mgr
        .file_index
        .roi
        .save_file(SaveInput::Rois(Box::new(RoisSaveInput {
            name,
            rois: &rois,
        })));
    report_save_rois_result(ctx.io_mgr, name, rois.len(), result);
}

pub(super) fn handle_save_spectrum_to_library(ctx: &mut DispatchContext<'_>, name: &str) {
    let Some(mut spec) = ctx.spectrum_mgr.get_spectrum(name).cloned() else {
        tracing::warn!(
            spectrum = %name,
            "Save spectrum to library failed: spectrum not found"
        );
        ctx.io_mgr.emit(IoManagerEvent::Error {
            title: "Save Spectrum Error".into(),
            message: format!("Spectrum {name:?} not found"),
        });
        return;
    };
    name.clone_into(&mut spec.name);
    match ctx
        .io_mgr
        .file_index
        .spectrum
        .save_file(SaveInput::Spectrum(&spec))
    {
        Ok(path) => {
            tracing::info!(
                spectrum = %name,
                path = %path.display(),
                "Saved spectrum to library"
            );
            ctx.io_mgr.emit(IoManagerEvent::StatusMessage(format!(
                "Saved spectrum {name} to library"
            )));
        }
        Err(err) => {
            tracing::warn!(
                spectrum = %name,
                error = %err,
                "Save spectrum to library failed"
            );
            ctx.io_mgr.emit(IoManagerEvent::Error {
                title: "Save Spectrum Error".into(),
                message: format!("Failed to save spectrum {name}: {err}"),
            });
        }
    }
}

pub(super) fn handle_set_spectrum_background(
    ctx: &mut DispatchContext<'_>,
    target_spectrum: &str,
    background: luracs_domain::SpectrumData,
) {
    match ctx
        .spectrum_mgr
        .set_background_spectrum(target_spectrum, background)
    {
        Ok(()) => {
            if ctx.roi_mgr.spectrum_is_bkg_sub() {
                ctx.roi_mgr.update_roi(
                    &mut ctx.spectrum_mgr.spectrum_registry,
                    Some(target_spectrum),
                    None,
                    ctx.use_chi2,
                );
            }
        }
        Err(err) => {
            tracing::warn!(
                spectrum = %target_spectrum,
                error = %err,
                "set_background_spectrum failed"
            );
            ctx.io_mgr.emit(IoManagerEvent::Error {
                title: "Set Background Error".into(),
                message: format!("Failed to set background for {target_spectrum}: {err}"),
            });
        }
    }
}

pub(super) fn handle_set_spectrum_instrument(
    ctx: &mut DispatchContext<'_>,
    spectrum_name: &str,
    instrument_key: Option<&str>,
) {
    match instrument_key {
        Some(key) => assign_spectrum_instrument(ctx, spectrum_name, key),
        None => clear_spectrum_instrument(ctx, spectrum_name),
    }
}

/// Remap ROI energy bounds (`old_keV -> channel -> new_keV`) when `spec_name`
/// is recalibrated so existing peaks stay centered inside their ROIs.
///
/// Remaps ROIs explicitly owned by `spec_name` as well as unowned ROIs, while
/// leaving ROIs owned by other spectra untouched.
pub(super) fn remap_rois_after_calibration(
    roi_mgr: &mut RoiManager,
    spec_name: &str,
    old_x: &[f64],
    new_x: &[f64],
) {
    if old_x.len() != new_x.len() || old_x.len() < 2 {
        return;
    }
    let updates: Vec<(String, (f64, f64))> = roi_mgr
        .registry()
        .iter()
        .filter(|(_, roi)| {
            roi.owner_spectrum.is_none() || roi.owner_spectrum.as_deref() == Some(spec_name)
        })
        .filter_map(|(tag, roi)| {
            let (lo, hi) = roi.roi_bound;
            let new_lo = luracs_numerics::interp(lo, old_x, new_x);
            let new_hi = luracs_numerics::interp(hi, old_x, new_x);
            (new_lo.is_finite() && new_hi.is_finite() && new_lo < new_hi)
                .then(|| (tag.clone(), (new_lo, new_hi)))
        })
        .collect();

    for (tag, bounds) in updates {
        roi_mgr.set_roi_bound_raw(&tag, bounds);
    }
}

fn report_save_rois_result(
    io_mgr: &mut IoManager,
    name: &str,
    count: usize,
    result: crate::core::IoManagerResult<PathBuf>,
) {
    match result {
        Ok(path) => {
            tracing::info!(
                name = %name,
                count,
                path = %path.display(),
                "Saved ROIs to library"
            );
            io_mgr.emit(IoManagerEvent::StatusMessage(format!(
                "Saved {count} ROI(s) to library as {name}"
            )));
        }
        Err(err) => {
            tracing::warn!(name = %name, error = %err, "Save ROIs to library failed");
            io_mgr.emit(IoManagerEvent::Error {
                title: "Save ROIs Error".into(),
                message: format!("Failed to save ROIs {name}: {err}"),
            });
        }
    }
}

/// Computes per-channel FWHM in channels from `spectrum`'s instrument resolution curve
/// (`resolution_fn` + `resolution_params`) and calibrated energy axis, if available.
pub(super) fn spectrum_fwhm_channels(spectrum: &luracs_domain::Spectrum) -> Option<Vec<f64>> {
    let inst = spectrum.instrument.as_ref()?;
    let sig = inst.generic.resolution_fn?;
    let params = inst.generic.resolution_params.as_deref()?;
    let x_axis = spectrum.x_axis.as_slice()?;
    if x_axis.len() < 2 || !spectrum.calibrated {
        return None;
    }
    let eval_res = luracs_numerics::calibration::physics_models::resolution::lookup(sig);
    let mut fwhm_ch = Vec::with_capacity(x_axis.len());
    for (idx, &x_val) in x_axis.iter().enumerate() {
        let energy = x_val.max(1.0_f64);
        let neighbor = if let Some(&next_x) = x_axis.get(idx.saturating_add(1)) {
            next_x
        } else {
            *x_axis.get(idx.saturating_sub(1))?
        };
        let delta_e = (neighbor - x_val).abs();
        if !delta_e.is_finite() || delta_e <= 1e-9_f64 {
            return None;
        }
        let rel = eval_res(energy, params).ok()?;
        let fwhm_kev = rel * energy;
        if !fwhm_kev.is_finite() || fwhm_kev <= 0.0_f64 {
            return None;
        }
        fwhm_ch.push((fwhm_kev / delta_e).max(0.5_f64));
    }
    Some(fwhm_ch)
}
