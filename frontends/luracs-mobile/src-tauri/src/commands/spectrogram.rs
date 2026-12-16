//! Tauri commands for 2D spectrogram logging, spectrogram ROIs, and N42 measurement reports.

use std::path::Path;

use luracs_core::AppCommand;
use luracs_domain::datetime;
use luracs_domain::{GroundMeasurement, MeasurementReport, Spectrum};
use luracs_io::N42ReportWriter;
use tauri::{AppHandle, State};

use crate::commands::{deliver_staged_files, sanitize_export_filename, staging_export_dir};
use crate::dto::{
    ExportModeDto, ExportN42ReportRequestDto, ExportResultDto, GroundMeasurementDto,
    StartSpectrogramRequestDto, UpdateSpectrogramRoiRequestDto, finite_or, sanitize_f64_vec,
};
use crate::state::MobileState;

/// Starts a new SQLite-backed spectrogram acquisition for the specified detector.
///
/// # Errors
///
/// Returns an error message if `db_name` or `device` is empty, `channel_truncation` is not
/// one of `{1, 2, 4, 8}`, or `AppCore` command execution fails.
#[tauri::command]
pub fn start_spectrogram(
    state: State<'_, MobileState>,
    request: StartSpectrogramRequestDto,
) -> Result<(), String> {
    let db_name = request.db_name.trim().to_string();
    let device = request.device.trim().to_string();
    if db_name.is_empty() {
        return Err("spectrogram database name must not be empty".to_string());
    }
    if device.is_empty() {
        return Err("spectrogram target device must not be empty".to_string());
    }
    let interval = request.interval.map_or(1.0, |v| finite_or(v, 1.0)).max(0.1);
    let channel_truncation = request.channel_truncation.unwrap_or(1).max(1);
    if !matches!(channel_truncation, 1 | 2 | 4 | 8) {
        return Err(format!(
            "channelTruncation must be 1, 2, 4, or 8 (got {channel_truncation})"
        ));
    }

    state.execute_commands_now([AppCommand::StartSpectrogram {
        db_name,
        device,
        interval,
        channel_truncation,
    }])
}

/// Pauses or resumes an active spectrogram by `name`.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn set_spectrogram_paused(
    state: State<'_, MobileState>,
    name: String,
    paused: bool,
) -> Result<(), String> {
    state.execute_commands_now([AppCommand::SetSpectrogramPaused { name, paused }])
}

/// Closes an active spectrogram by `name` and flushes its database.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn close_spectrogram(state: State<'_, MobileState>, name: String) -> Result<(), String> {
    state.execute_commands_now([AppCommand::CloseSpectrogram { name }])
}

/// Resizes the in-memory spectrogram history deque (clamped to `8..=16_384` rows).
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn resize_spectrogram_deque(
    state: State<'_, MobileState>,
    length: usize,
) -> Result<(), String> {
    let clamped = length.clamp(8, 16_384);
    state.execute_commands_now([AppCommand::ResizeSpectrogramDeque(clamped)])
}

/// Exports a spectrogram (or optional inclusive row range) into a 1D spectrum in `SpectrumManager`.
///
/// # Errors
///
/// Returns an error message if `db_name` or `spectrum_name` is empty, `row_end < row_start`,
/// or command execution fails.
#[tauri::command]
pub fn export_spectrogram_to_spectrum(
    state: State<'_, MobileState>,
    db_name: String,
    spectrum_name: String,
    remark: Option<String>,
    row_start: Option<usize>,
    row_end: Option<usize>,
) -> Result<(), String> {
    if db_name.trim().is_empty() || spectrum_name.trim().is_empty() {
        return Err("dbName and spectrumName must not be empty".to_string());
    }
    let row_range = match (row_start, row_end) {
        (Some(s), Some(e)) if e >= s => Some((s, e)),
        (Some(_), Some(_)) => return Err("rowEnd must be >= rowStart".to_string()),
        _ => None,
    };
    state.execute_commands_now([AppCommand::ExportSpectrogramToSpectrum {
        db_name,
        spectrum_name,
        remark: remark.unwrap_or_default(),
        row_range,
    }])
}

/// Adds a new spectrogram energy ROI spanning `(x_low, x_high)` in keV (or channels).
///
/// # Errors
///
/// Returns an error message if bounds are non-finite, `x_high <= x_low`, or command execution fails.
#[tauri::command]
pub fn add_spectrogram_roi(
    state: State<'_, MobileState>,
    x_low: f64,
    x_high: f64,
    alias: Option<String>,
) -> Result<(), String> {
    if !x_low.is_finite() || !x_high.is_finite() || x_high <= x_low {
        return Err("spectrogram ROI bounds must be finite with xHigh > xLow".to_string());
    }
    state.execute_commands_now([AppCommand::AddSpectrogramRoi {
        e_region: (x_low, x_high),
        alias,
        emission: None,
    }])
}

/// Updates bounds and/or alias on an existing spectrogram ROI.
///
/// # Errors
///
/// Returns an error message if provided bounds are non-finite or inverted, or command execution fails.
#[tauri::command]
pub fn update_spectrogram_roi(
    state: State<'_, MobileState>,
    request: UpdateSpectrogramRoiRequestDto,
) -> Result<(), String> {
    let mut cmds = Vec::new();
    if let (Some(lo), Some(hi)) = (request.x_low, request.x_high) {
        if !lo.is_finite() || !hi.is_finite() || hi <= lo {
            return Err("spectrogram ROI bounds must be finite with xHigh > xLow".to_string());
        }
        cmds.push(AppCommand::UpdateSpectrogramRoiBounds {
            tag: request.tag.clone(),
            e_region: (lo, hi),
            recompute: request.recompute,
        });
    }
    if let Some(alias) = request.alias {
        cmds.push(AppCommand::UpdateSpectrogramRoiAlias {
            tag: request.tag,
            alias,
        });
    }
    if cmds.is_empty() {
        return Ok(());
    }
    state.execute_commands_now(cmds)
}

/// Removes a spectrogram ROI by `tag`.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn remove_spectrogram_roi(state: State<'_, MobileState>, tag: String) -> Result<(), String> {
    state.execute_commands_now([AppCommand::RemoveSpectrogramRoi { tag }])
}

/// Removes all spectrogram ROIs.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn clear_spectrogram_rois(state: State<'_, MobileState>) -> Result<(), String> {
    state.execute_commands_now([AppCommand::ClearSpectrogramRois])
}

fn map_ground_measurement(dto: Option<GroundMeasurementDto>) -> GroundMeasurement {
    let Some(g) = dto else {
        return GroundMeasurement::default();
    };
    let start_time = g
        .start_timestamp_ms
        .and_then(|ms| datetime::from_unix_millis(ms));
    let stop_timestamps = g
        .stop_timestamps_ms
        .into_iter()
        .filter_map(|ms| datetime::from_unix_millis(ms))
        .collect();
    GroundMeasurement {
        detector_name: g.detector_name,
        start_time,
        measurement_time: finite_or(g.measurement_time, 0.0),
        accumulated_counts: finite_or(g.accumulated_counts, 0.0),
        accumulated_dose: finite_or(g.accumulated_dose, 0.0),
        mean_count_rate: finite_or(g.mean_count_rate, 0.0),
        mean_dose_rate: finite_or(g.mean_dose_rate, 0.0),
        stop_timestamps,
        count_rate_data: sanitize_f64_vec(&g.count_rate_data),
        dose_rate_data: sanitize_f64_vec(&g.dose_rate_data),
        rate_axis: sanitize_f64_vec(&g.rate_axis),
    }
}

/// Serializes `spectrum` and `report` into an ANSI N42.42 measurement report XML file at `dest_path`.
///
/// # Errors
///
/// Returns an error message if constructing or writing the N42 report fails.
pub fn write_n42_measurement_report_file(
    spectrum: &Spectrum,
    report: &MeasurementReport,
    dest_path: &Path,
) -> Result<(), String> {
    let writer = N42ReportWriter::new(spectrum, dest_path, report)
        .map_err(|e| format!("failed to construct N42 report writer: {e}"))?;
    writer
        .write_out()
        .map_err(|e| format!("failed to write N42 measurement report: {e}"))
}

/// Generates an ANSI N42.42 measurement report XML and delivers it via Android SAF or Share Sheet.
///
/// # Errors
///
/// Returns an error message if the requested spectrum is missing, XML writing fails,
/// or SAF/share delivery fails.
#[tauri::command]
pub async fn export_n42_report(
    app: AppHandle,
    state: State<'_, MobileState>,
    request: ExportN42ReportRequestDto,
) -> Result<ExportResultDto, String> {
    let spectrum = state.with_core(|core| {
        if let Some(name) = request.spectrum_name.as_deref().filter(|s| !s.is_empty()) {
            return core
                .spectrum_manager()
                .get_spectrum(name)
                .cloned()
                .ok_or_else(|| format!("spectrum '{name}' not found"));
        }
        core.spectrum_manager()
            .spectrum_registry
            .values()
            .find(|s| s.foreground.is_some())
            .cloned()
            .or_else(|| {
                // Allow generating a report even if Measure tab accumulated data independently.
                let mut fallback = Spectrum::new(1024, "MeasurementReport");
                fallback.set_foreground(
                    luracs_domain::SpectrumData {
                        y_axis: ndarray::Array1::zeros(1024),
                        channels: 1024,
                        total_counts: 0,
                        live_time: 1.0,
                        real_time: Some(1.0),
                        avg_dose_rate: None,
                        avg_cps: None,
                        start_date: Some(datetime::now()),
                        end_date: Some(datetime::now()),
                        spectrum_name: Some("MeasurementReport".to_string()),
                        instrument: None,
                    },
                    None,
                );
                Some(fallback)
            })
            .ok_or_else(|| "no spectrum available for N42 report".to_string())
    })??;

    let report = MeasurementReport {
        date: datetime::now(),
        author_name: request.author_name,
        location: request.location,
        longitude: finite_or(request.longitude, 0.0),
        latitude: finite_or(request.latitude, 0.0),
        weather: request.weather,
        wind_direction: request.wind_direction,
        wind_speed: finite_or(request.wind_speed, 0.0),
        air_temperature: finite_or(request.air_temperature, 0.0),
        remark: request.remark,
        fg_measurement: map_ground_measurement(request.fg_measurement),
        bg_measurement: map_ground_measurement(request.bg_measurement),
    };

    let export_dir = staging_export_dir(state.app_data_dir())?;
    let ts = datetime::now().strftime("%Y-%m-%d_%H-%M-%S");
    let default_stem = format!("MeasurementReport_{ts}");
    let raw_name = request.file_name.as_deref().unwrap_or(&default_stem);
    let file_name = sanitize_export_filename(raw_name, &default_stem, "xml");
    let staged_path = export_dir.join(&file_name);

    let staged_clone = staged_path.clone();
    tauri::async_runtime::spawn_blocking(move || {
        write_n42_measurement_report_file(&spectrum, &report, &staged_clone)
    })
    .await
    .map_err(|e| format!("N42 report writer task failed: {e}"))??;

    let mode = request.mode.unwrap_or(ExportModeDto::Saf);
    deliver_staged_files(
        app,
        vec![staged_path],
        "application/xml".to_string(),
        "Share LuRaCs N42 Measurement Report".to_string(),
        mode,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_n42_measurement_report_file_produces_valid_xml_with_report_extension() {
        let dir = std::env::temp_dir().join(format!(
            "luracs_mobile_n42_report_test_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();

        let mut spec = Spectrum::new(16, "ReportSpec");
        spec.set_foreground(
            luracs_domain::SpectrumData {
                y_axis: ndarray::Array1::from_elem(16, 5.0),
                channels: 16,
                total_counts: 80,
                live_time: 10.0,
                real_time: Some(10.0),
                avg_dose_rate: None,
                avg_cps: Some(8.0),
                start_date: Some(datetime::now()),
                end_date: Some(datetime::now()),
                spectrum_name: Some("ReportSpec".into()),
                instrument: None,
            },
            None,
        );

        let mut report = MeasurementReport {
            author_name: "Field Operator".into(),
            location: "Copenhagen".into(),
            longitude: 12.5683,
            latitude: 55.6761,
            weather: "Clear".into(),
            wind_direction: "NW".into(),
            wind_speed: 3.5,
            air_temperature: 16.0,
            remark: "Routine check".into(),
            ..Default::default()
        };
        report.fg_measurement.detector_name = "RadiaCode-103".into();
        report.fg_measurement.start_time = Some(datetime::now());
        report.fg_measurement.mean_count_rate = 14.2;
        report.fg_measurement.mean_dose_rate = 0.085;

        let out_path = dir.join("report.xml");
        write_n42_measurement_report_file(&spec, &report, &out_path).unwrap();

        let xml = std::fs::read_to_string(&out_path).unwrap();
        assert!(xml.contains("MeasurementReport"));
        assert!(xml.contains("Field Operator"));
        assert!(xml.contains("Copenhagen"));

        drop(std::fs::remove_dir_all(&dir));
    }
}
