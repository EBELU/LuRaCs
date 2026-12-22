//! Coordinated spectrogram startup, row summation, and spectrum export handlers.

use std::path::PathBuf;

use crate::core::events::IoManagerEvent;
use crate::core::io_manager::{IoManager, SaveInput};
use crate::core::spectrogram_manager::energy_axis_for;
use crate::core::spectrum_manager::{ForegroundInput, SpectrumManager};
use crate::settings::{SharedSettings, SharedSettingsExt as _};
use crate::spectrogram::{Spectrogram, SpectrogramConfig, SpectrogramMode};

use super::{DispatchContext, f64_to_u64_saturating};

struct SummedRows {
    end_date: Option<jiff::ZonedDateTime>,
    start_date: Option<jiff::ZonedDateTime>,
    total_dt: f64,
    y_axis: ndarray::Array1<f64>,
}

fn apply_exported_spectrum_data(
    ctx: &mut DispatchContext<'_>,
    spectrum_name: &str,
    remark: &str,
    device_id: String,
    x_axis: ndarray::Array1<f64>,
    effective_coeffs: Vec<f64>,
    fg_data: luracs_domain::SpectrumData,
) -> bool {
    if let Err(err) = ctx
        .spectrum_mgr
        .set_foreground_spectrum(spectrum_name, ForegroundInput::Raw(fg_data))
    {
        tracing::error!(
            spectrum = %spectrum_name,
            error = %err,
            "Failed to set foreground on exported spectrum"
        );
        ctx.io_mgr.emit(IoManagerEvent::Error {
            title: "Export Spectrogram Error".into(),
            message: format!("Failed to set foreground on {spectrum_name}: {err}"),
        });
        return false;
    }

    if !effective_coeffs.is_empty()
        && let Err(err) = ctx
            .spectrum_mgr
            .calibrate_spectrum(spectrum_name, effective_coeffs)
    {
        tracing::warn!(
            spectrum = %spectrum_name,
            error = %err,
            "Failed to calibrate exported spectrum"
        );
    }

    if let Some(spec) = ctx.spectrum_mgr.spectrum_registry.get_mut(spectrum_name) {
        spec.x_axis = x_axis;
        remark.clone_into(&mut spec.remark);
        if spec.instrument_id.is_none() && !device_id.is_empty() {
            spec.instrument_id = Some(device_id);
        }
    }
    true
}

fn effective_calibration_coeffs(sp: &Spectrogram) -> Vec<f64> {
    let raw_coeffs = sp.calibration_coeff();
    let concat = sp.concat_factor().max(1);
    let step = f64::from(u32::try_from(concat).unwrap_or(u32::MAX));
    if !raw_coeffs.is_empty() {
        let deg_max = raw_coeffs.len().saturating_sub(1);
        raw_coeffs
            .iter()
            .enumerate()
            .map(|(idx, &coeff)| {
                let exp = i32::try_from(deg_max.saturating_sub(idx)).unwrap_or(0_i32);
                coeff * step.powi(exp)
            })
            .collect()
    } else if concat > 1 {
        vec![step, 0.0_f64]
    } else {
        Vec::new()
    }
}

fn ensure_export_target_spectrum(
    spectrum_mgr: &mut SpectrumManager,
    io_mgr: &mut IoManager,
    spectrum_name: &str,
    channels: usize,
) -> bool {
    if spectrum_mgr.get_spectrum(spectrum_name).is_none() {
        if let Err(err) = spectrum_mgr.create_spectrum(spectrum_name, channels, None, false) {
            tracing::error!(
                spectrum = %spectrum_name,
                error = %err,
                "Failed to create exported spectrum"
            );
            io_mgr.emit(IoManagerEvent::Error {
                title: "Export Spectrogram Error".into(),
                message: format!("Failed to create spectrum {spectrum_name}: {err}"),
            });
            return false;
        }
    } else if spectrum_mgr
        .get_spectrum(spectrum_name)
        .is_some_and(|spec| spec.channels != channels)
        && let Err(err) = spectrum_mgr.set_spectrum(
            spectrum_name,
            luracs_domain::Spectrum::new(channels, spectrum_name),
        )
    {
        tracing::error!(
            spectrum = %spectrum_name,
            error = %err,
            "Failed to resize existing spectrum during export"
        );
        io_mgr.emit(IoManagerEvent::Error {
            title: "Export Spectrogram Error".into(),
            message: format!("Failed to update spectrum {spectrum_name}: {err}"),
        });
        return false;
    }
    true
}

/// Unix epoch seconds as a time-zone aware instant in the system time zone.
fn epoch_secs_to_zoned(secs: f64) -> Option<jiff::ZonedDateTime> {
    if !secs.is_finite() || secs < 0.0_f64 {
        return None;
    }
    luracs_domain::datetime::from_unix_secs_f64(secs)
}

pub(super) fn export_spectrogram_to_spectrum(
    ctx: &mut DispatchContext<'_>,
    db_name: &str,
    spectrum_name: &str,
    remark: &str,
    row_range: Option<(usize, usize)>,
) {
    if spectrum_name.trim().is_empty() {
        tracing::warn!(db = %db_name, "Export spectrogram failed: empty spectrum name");
        ctx.io_mgr.emit(IoManagerEvent::Error {
            title: "Export Spectrogram Error".into(),
            message: "Target spectrum name cannot be empty".into(),
        });
        return;
    }

    let Some(sp) = ctx.spectrogram_mgr.get_spectrogram(db_name) else {
        tracing::warn!(db = %db_name, "Export spectrogram failed: spectrogram not found");
        ctx.io_mgr.emit(IoManagerEvent::Error {
            title: "Export Spectrogram Error".into(),
            message: format!("Spectrogram {db_name:?} is not open"),
        });
        return;
    };

    let channels = sp.spect_channels();
    let Some(summed) = sum_spectrogram_rows(sp, row_range) else {
        tracing::warn!(
            db = %db_name,
            "Export spectrogram failed: no recorded rows available"
        );
        ctx.io_mgr.emit(IoManagerEvent::Error {
            title: "Export Spectrogram Error".into(),
            message: format!("Spectrogram {db_name:?} has no recorded rows to export"),
        });
        return;
    };

    let effective_coeffs = effective_calibration_coeffs(sp);
    let x_axis = ctx
        .spectrogram_mgr
        .energy_axes_buffer
        .get(db_name)
        .filter(|ax| ax.len() == channels)
        .cloned()
        .unwrap_or_else(|| energy_axis_for(sp));
    let device_id = sp.device_id().to_owned();

    let total: f64 = summed.y_axis.iter().sum();
    let avg_cps = (summed.total_dt > 0.0_f64).then(|| total / summed.total_dt);
    let fg_data = luracs_domain::SpectrumData {
        y_axis: summed.y_axis,
        channels,
        total_counts: f64_to_u64_saturating(total.max(0.0_f64).round()),
        live_time: summed.total_dt,
        real_time: Some(summed.total_dt),
        avg_dose_rate: None,
        avg_cps,
        start_date: summed.start_date,
        end_date: summed.end_date,
        spectrum_name: Some(spectrum_name.to_owned()),
        instrument: None,
    };

    if !ensure_export_target_spectrum(ctx.spectrum_mgr, ctx.io_mgr, spectrum_name, channels) {
        return;
    }

    if !apply_exported_spectrum_data(
        ctx,
        spectrum_name,
        remark,
        device_id,
        x_axis,
        effective_coeffs,
        fg_data,
    ) {
        return;
    }

    ctx.roi_mgr.refit_roi(
        &mut ctx.spectrum_mgr.spectrum_registry,
        Some(spectrum_name),
        None,
        ctx.use_chi2,
    );

    persist_exported_spectrum(ctx.spectrum_mgr, ctx.io_mgr, db_name, spectrum_name);
}

fn find_device_calibration_and_id(
    spectrum_mgr: &SpectrumManager,
    device: &str,
) -> (Vec<f64>, String) {
    let spectra = spectrum_mgr.get_spectra_dict();
    let mut keys: Vec<&String> = spectra.keys().collect();
    keys.sort_unstable();
    for key in keys {
        if let Some(spectrum) = spectra.get(key)
            && spectrum.connection.as_deref() == Some(device)
        {
            let calibration = spectrum
                .calibration_coefficients
                .clone()
                .unwrap_or_default();
            let device_id = spectrum
                .instrument
                .as_ref()
                .map_or_else(|| device.to_owned(), |instr| instr.name.clone());
            return (calibration, device_id);
        }
    }
    (Vec::new(), device.to_owned())
}

pub(super) fn handle_start_spectrogram(
    ctx: &mut DispatchContext<'_>,
    db_name: &str,
    device: String,
    interval: f64,
    channel_truncation: usize,
) {
    let Some(device_obj) = ctx.run_mgr.get_device(&device) else {
        tracing::warn!(device = %device, "spectrogram start: device not connected");
        return;
    };
    let channels = device_obj.channels;
    let (calibration, device_id) = find_device_calibration_and_id(ctx.spectrum_mgr, &device);

    let (library_dir, config) = spectrogram_config_and_dir(ctx.settings);
    let mode = SpectrogramMode::New {
        save_interval: interval,
        spect_channels: channels,
        device_id,
        calibration_coeff: calibration,
        concat_factor: channel_truncation,
        header_meta: serde_json::json!({"version": 1_i32, "gps_version": 1_i32}),
    };

    match Spectrogram::open(db_name, &library_dir, config, mode) {
        Ok(mut sp) => {
            sp.set_connection_key(device);
            ctx.spectrogram_mgr.add_spectrogram(db_name.to_owned(), sp);
            tracing::info!(name = %db_name, "spectrogram started");
        }
        Err(err) => {
            tracing::error!(name = %db_name, "spectrogram open failed: {err}");
        }
    }
}

fn persist_exported_spectrum(
    spectrum_mgr: &SpectrumManager,
    io_mgr: &mut IoManager,
    db_name: &str,
    spectrum_name: &str,
) {
    let Some(spec) = spectrum_mgr.get_spectrum(spectrum_name) else {
        return;
    };
    match io_mgr
        .file_index
        .spectrum
        .save_file(SaveInput::Spectrum(spec))
    {
        Ok(path) => {
            tracing::info!(
                db = %db_name,
                spectrum = %spectrum_name,
                path = %path.display(),
                "Exported spectrogram to spectrum and saved to library"
            );
            io_mgr.emit(IoManagerEvent::StatusMessage(format!(
                "Exported spectrogram {db_name} to spectrum {spectrum_name}"
            )));
        }
        Err(err) => {
            tracing::warn!(
                spectrum = %spectrum_name,
                error = %err,
                "Exported spectrum created in memory, but library save failed"
            );
            io_mgr.emit(IoManagerEvent::Error {
                title: "Export Spectrogram Error".into(),
                message: format!("Failed to save {spectrum_name} to library: {err}"),
            });
        }
    }
}

pub(super) fn spectrogram_config_and_dir(settings: &SharedSettings) -> (PathBuf, SpectrogramConfig) {
    let cfg = settings.read_settings();
    (
        cfg.paths.spectrogram_library.clone(),
        SpectrogramConfig {
            deque_length: cfg.spectrogram.history_length,
            map_save_extra_gps_data: cfg.gps.save_extra_gps_data,
            map_save_extra_measurement_time_data: cfg.gps.save_extra_measurement_time_data,
        },
    )
}

fn sum_spectrogram_rows(sp: &Spectrogram, row_range: Option<(usize, usize)>) -> Option<SummedRows> {
    let channels = sp.spect_channels();
    let rows: Vec<&ndarray::Array1<f64>> = sp.buffers.spectrum_view_queue.iter().collect();

    if !rows.is_empty() {
        let last_idx = rows.len().saturating_sub(1);
        let (start, end) = match row_range {
            Some((from, to)) => {
                let clamped_from = from.min(last_idx);
                let clamped_to = to.min(last_idx);
                (clamped_from.min(clamped_to), clamped_from.max(clamped_to))
            }
            None => (0, last_idx),
        };

        let slice = rows.get(start..=end)?;
        let mut acc = ndarray::Array1::<f64>::zeros(channels);
        let timedeltas = sp.buffers.timedelta_queue.to_vec();
        let timestamps = sp.buffers.timestamp_queue.to_vec();
        let fallback_dt = sp.save_interval().max(0.0_f64);
        let mut total_dt = 0.0_f64;

        for (offset, row) in slice.iter().enumerate() {
            let idx = start.saturating_add(offset);
            if row.len() == channels {
                acc.zip_mut_with(row, |dst, &src| *dst += src);
            } else {
                for (dst, &src) in acc.iter_mut().zip(row.iter()) {
                    *dst += src;
                }
            }
            let dt = timedeltas
                .get(idx)
                .copied()
                .filter(|&val| val.is_finite() && val > 0.0_f64)
                .unwrap_or(fallback_dt);
            total_dt += dt;
        }

        let first_dt = timedeltas
            .get(start)
            .copied()
            .filter(|&val| val.is_finite() && val > 0.0_f64)
            .unwrap_or(fallback_dt);
        let start_date = timestamps
            .get(start)
            .and_then(|&ts| epoch_secs_to_zoned(ts - first_dt));
        let end_date = timestamps.get(end).and_then(|&ts| epoch_secs_to_zoned(ts));

        Some(SummedRows {
            end_date,
            start_date,
            total_dt,
            y_axis: acc,
        })
    } else if row_range.is_none()
        && let Some(acc) = &sp.buffers.accumulated_spectrum
    {
        Some(SummedRows {
            end_date: None,
            start_date: None,
            total_dt: sp.buffers.duration.max(0.0_f64),
            y_axis: acc.clone(),
        })
    } else {
        None
    }
}
