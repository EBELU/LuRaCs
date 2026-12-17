//! Tauri commands for app diagnostics, polynomial energy calibration, settings, themes,
//! system logs, and bundled Markdown documentation.

use std::str::FromStr;

use luracs_core::AppCommand;
use luracs_core::settings::{Category, SharedSettingsExt};
use luracs_core::theme::craft_theme::Mode;
use luracs_core::theme::default_mode_for;
use luracs_numerics::calibration::calibrate_x_axis_with_uncertainties;
use luracs_numerics::polyval;
use serde::Serialize;
use tauri::{AppHandle, State};
use tauri_plugin_luracs_android::LuracsAndroidExt;

use crate::commands::{deliver_staged_files, staging_export_dir};
use crate::dto::{
    ApplyEnergyCalibrationRequestDto, CalcEnergyCalibrationRequestDto, CalibrationPointInputDto,
    CalibrationResidualDto, ConfidenceBandDto, DocTopicDto, EnergyCalibrationResultDto,
    ExportModeDto, ExportResultDto, SettingsDto, SettingsPatchEntryDto, ThemeSummaryDto,
    ThemeTokensDto, finite_or, sanitize_f64_vec,
};
use crate::resources::{
    list_doc_topics_from_dir, read_bibliography_file, read_doc_markdown_from_dir,
};
use crate::state::{MobileState, build_settings_dto, build_theme_tokens_dto};

/// Basic build and platform metadata returned by [`get_app_info`].
#[derive(Debug, Clone, Serialize)]
pub struct AppInfo {
    /// Crate semantic version (`CARGO_PKG_VERSION`).
    pub version: String,
    /// Host/target operating system identifier (`std::env::consts::OS`).
    pub platform: String,
    /// Whether the `tauri-plugin-luracs-android` plugin is registered.
    pub plugin_loaded: bool,
}

/// Returns basic build version, target platform, and plugin-load status.
#[tauri::command]
pub fn get_app_info() -> AppInfo {
    AppInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        platform: std::env::consts::OS.to_string(),
        plugin_loaded: true,
    }
}

/// Sends a diagnostic ping string through `tauri-plugin-luracs-android` and returns the echoed response.
///
/// # Errors
///
/// Returns an error message if the Kotlin plugin invocation fails.
#[tauri::command]
pub fn ping_kotlin_bridge(app: AppHandle, value: String) -> Result<String, String> {
    app.luracs_android().ping(value).map_err(|e| e.to_string())
}

/// Fits a degree 1–3 polynomial energy calibration (OLS or ODR when uncertainties are supplied).
///
/// Returns coefficients in both descending (`[a_n, ..., a_0]`) and ascending order, per-point
/// residuals in keV, an optional ODR confidence band, and a preview calibrated energy axis.
///
/// # Errors
///
/// Returns an error message if `points` is empty, `degree` is outside `1..=3`, `channels == 0`,
/// any point has non-finite values, or the numerical solver fails.
pub fn compute_energy_calibration(
    points: &[CalibrationPointInputDto],
    degree: usize,
    channels: usize,
    current_x_axis: Option<&[f64]>,
) -> Result<EnergyCalibrationResultDto, String> {
    if points.is_empty() {
        return Err("select at least one calibration point".to_string());
    }
    if !(1..=3).contains(&degree) {
        return Err(format!(
            "polynomial degree must be 1, 2, or 3 (got {degree})"
        ));
    }
    if channels == 0 {
        return Err("channels must be > 0".to_string());
    }

    let mut measured = Vec::with_capacity(points.len());
    let mut refs = Vec::with_capacity(points.len());
    let mut sigmas = Vec::with_capacity(points.len());
    for pt in points {
        if !pt.measured.is_finite() || !pt.reference_kev.is_finite() {
            return Err(
                "calibration points must have finite measured and referenceKev values".to_string(),
            );
        }
        measured.push(pt.measured);
        refs.push(pt.reference_kev);
        sigmas.push(pt.measured_err.unwrap_or(0.0));
    }

    let use_odr = !sigmas.is_empty() && sigmas.iter().all(|&s| s.is_finite() && s > 0.0);
    let res = calibrate_x_axis_with_uncertainties(
        &measured,
        &refs,
        use_odr.then_some(sigmas.as_slice()),
        degree,
        channels,
        current_x_axis,
    )
    .map_err(|e| format!("energy calibration failed: {e}"))?;

    let coeffs_desc = sanitize_f64_vec(&res.coefficients);
    let mut coeffs_asc = coeffs_desc.clone();
    coeffs_asc.reverse();

    let mut residuals = Vec::with_capacity(res.reference_channels.len());
    let mut max_abs = 0.0_f64;
    for (&ch, &ref_e) in res
        .reference_channels
        .iter()
        .zip(res.reference_energies.iter())
    {
        let fitted = finite_or(polyval(&coeffs_desc, ch), 0.0);
        let resid = fitted - ref_e;
        let abs_r = resid.abs();
        if abs_r > max_abs {
            max_abs = abs_r;
        }
        residuals.push(CalibrationResidualDto {
            channel: finite_or(ch, 0.0),
            reference_kev: finite_or(ref_e, 0.0),
            fitted_kev: fitted,
            residual_kev: finite_or(resid, 0.0),
        });
    }

    let confidence_band = res.confidence_band.map(|band| {
        let mut bx = Vec::with_capacity(band.x.len());
        let mut bl = Vec::with_capacity(band.lower.len());
        let mut bu = Vec::with_capacity(band.upper.len());
        for ((&ch, &lo), &hi) in band
            .x
            .iter()
            .zip(band.lower.iter())
            .zip(band.upper.iter())
        {
            let fitted = polyval(&coeffs_desc, ch);
            if fitted.is_finite() && lo.is_finite() && hi.is_finite() {
                bx.push(fitted);
                bl.push(lo - fitted);
                bu.push(hi - fitted);
            }
        }
        ConfidenceBandDto {
            x: bx,
            lower: bl,
            upper: bu,
        }
    });

    let preview_x_kev = res.x_axis.as_slice().map_or_else(
        || res.x_axis.iter().map(|&v| finite_or(v, 0.0)).collect(),
        sanitize_f64_vec,
    );

    Ok(EnergyCalibrationResultDto {
        degree,
        coefficients: coeffs_desc,
        coefficients_ascending: coeffs_asc,
        reference_channels: sanitize_f64_vec(&res.reference_channels),
        reference_energies: sanitize_f64_vec(&res.reference_energies),
        residuals,
        max_abs_residual_kev: max_abs,
        preview_x_kev,
        used_odr: use_odr,
        confidence_band,
    })
}

/// Computes a polynomial energy calibration preview for a loaded spectrum or channel count.
///
/// # Errors
///
/// Returns an error message if the requested spectrum does not exist or calibration fitting fails.
#[tauri::command]
pub fn calc_energy_calibration(
    state: State<'_, MobileState>,
    request: CalcEnergyCalibrationRequestDto,
) -> Result<EnergyCalibrationResultDto, String> {
    let (channels, current_x) =
        state.with_core(|core| -> Result<(usize, Option<Vec<f64>>), String> {
            if let Some(name) = request.spectrum_name.as_deref().filter(|s| !s.is_empty()) {
                let spec = core
                    .spectrum_manager()
                    .get_spectrum(name)
                    .ok_or_else(|| format!("spectrum '{name}' not found"))?;
                let x_opt = spec.calibrated.then(|| spec.x_axis.to_vec());
                return Ok((spec.channels, x_opt));
            }
            Ok((request.channels.unwrap_or(1024), None))
        })??;

    compute_energy_calibration(
        &request.points,
        request.degree,
        channels,
        current_x.as_deref(),
    )
}

/// Applies polynomial energy calibration coefficients to a spectrum, unique instrument, or both.
///
/// # Errors
///
/// Returns an error message if `coefficients` are empty or all zero/non-finite, `target` is invalid,
/// the target unique instrument cannot be found, or command execution fails.
#[tauri::command]
pub fn apply_energy_calibration(
    state: State<'_, MobileState>,
    request: ApplyEnergyCalibrationRequestDto,
) -> Result<(), String> {
    if request.coefficients.is_empty()
        || !request
            .coefficients
            .iter()
            .any(|&c| c.is_finite() && c != 0.0)
    {
        return Err("non-zero finite calibration coefficients are required".to_string());
    }
    let coeffs = sanitize_f64_vec(&request.coefficients);
    let degree = request
        .degree
        .unwrap_or_else(|| coeffs.len().saturating_sub(1) as u32);
    let target = request.target.trim().to_ascii_lowercase();

    let mut cmds = Vec::new();
    if matches!(target.as_str(), "spectrum" | "both") {
        cmds.push(AppCommand::CalibrateSpectrum {
            name: request.spectrum_name.clone(),
            coefficients: coeffs.clone(),
        });
    }
    if matches!(target.as_str(), "instrument" | "both") {
        let requested_name = match request.instrument_name.filter(|s| !s.trim().is_empty()) {
            Some(n) => n.trim().to_string(),
            None => state.with_core(|core| {
                core.spectrum_manager()
                    .get_spectrum(&request.spectrum_name)
                    .and_then(|s| s.instrument.as_ref().map(|i| i.name.clone()))
                    .ok_or_else(|| {
                        format!(
                            "no instrument attached to spectrum '{}'",
                            request.spectrum_name
                        )
                    })
            })??,
        };
        let (resolved_key, updated_unique) = state.with_core(|core| {
            let lib = &core.io_manager().unique_instrument_library;
            let key = if lib.contains(&requested_name) {
                requested_name.clone()
            } else {
                lib.get_key_by_name(&requested_name)
                    .cloned()
                    .ok_or_else(|| {
                        format!("unique instrument '{requested_name}' not found in library")
                    })?
            };
            let existing = lib.get(&key).ok_or_else(|| {
                format!("unique instrument '{requested_name}' not found in library")
            })?;
            let luracs_core::Instrument::Unique(mut u) = existing.clone() else {
                return Err(format!(
                    "instrument '{requested_name}' is generic and cannot store energy calibration"
                ));
            };
            u.calibration_poly_order = Some(degree);
            u.calibration_coefficients = Some(coeffs.clone());
            u.calibration_channel_points = Some(sanitize_f64_vec(&request.reference_channels));
            u.calibration_energy_points = Some(sanitize_f64_vec(&request.reference_energies));
            Ok::<_, String>((key, u))
        })??;
        cmds.push(AppCommand::SetInstrumentCalibration {
            instrument_name: resolved_key.clone(),
            degree,
            coefficients: coeffs,
            ref_channels: sanitize_f64_vec(&request.reference_channels),
            ref_energies: sanitize_f64_vec(&request.reference_energies),
        });
        cmds.push(AppCommand::SaveLibraryInstrument {
            old_key: Some(resolved_key),
            instrument: Box::new(luracs_core::Instrument::Unique(updated_unique)),
        });
    }
    if cmds.is_empty() {
        return Err(format!(
            "invalid calibration target '{}' (expected 'spectrum', 'instrument', or 'both')",
            request.target
        ));
    }

    state.execute_commands_now(cmds)
}

/// Returns all serialized application settings categories.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn get_settings(state: State<'_, MobileState>) -> Result<SettingsDto, String> {
    state.with_core(|core| {
        let s = core.settings.read_settings();
        build_settings_dto(&s)
    })
}

/// Applies a batch of settings patches, persists `config.toml`, and returns the updated [`SettingsDto`].
///
/// # Errors
///
/// Returns an error message if any category or field is unknown, a value has the wrong type,
/// or command execution fails.
#[tauri::command]
pub fn update_settings(
    state: State<'_, MobileState>,
    patches: Vec<SettingsPatchEntryDto>,
) -> Result<SettingsDto, String> {
    let mut theme_cmd: Option<AppCommand> = None;

    state.with_core(|core| -> Result<(), String> {
        let mut s = core.settings.write_settings();
        for p in patches {
            let cat = Category::from_str(p.category.trim())
                .or_else(|_| {
                    Category::of_field(p.field.trim())
                        .ok_or_else(|| format!("unknown settings category '{}'", p.category))
                })
                .map_err(|e| e.to_string())?;

            if cat == Category::Theme
                && p.field == "name"
                && let Some(name) = p.value.as_str()
            {
                theme_cmd = Some(AppCommand::SetTheme {
                    name: name.to_string(),
                });
            }

            s.update(cat, p.field.trim(), p.value)
                .map_err(|e| e.to_string())?;
        }
        if let Err(e) = s.save() {
            tracing::warn!(error = %e, "Failed to persist mobile config.toml");
        }
        Ok(())
    })??;

    if let Some(cmd) = theme_cmd {
        state.execute_commands_now([cmd])?;
    } else {
        state.execute_commands_now(std::iter::empty())?;
    }

    get_settings(state)
}

/// Lists all available built-in and extracted UI themes sorted by display name.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn list_themes(state: State<'_, MobileState>) -> Result<Vec<ThemeSummaryDto>, String> {
    state.with_core(|core| {
        let Some(tm) = core.theme_manager() else {
            return Vec::new();
        };
        let active = tm.current_name();
        let mut out: Vec<ThemeSummaryDto> = tm
            .registry()
            .iter()
            .map(|def| ThemeSummaryDto {
                name: def.id.as_str().to_string(),
                display_name: def.name.clone(),
                variant: match default_mode_for(def) {
                    Mode::Light => "light".to_string(),
                    Mode::Dark => "dark".to_string(),
                },
                active: def.id.as_str() == active,
            })
            .collect();
        out.sort_by(|a, b| a.display_name.cmp(&b.display_name));
        out
    })
}

/// Switches the active UI theme to `name` and returns its resolved [`ThemeTokensDto`].
///
/// # Errors
///
/// Returns an error message if `name` does not match a registered theme or command execution fails.
#[tauri::command]
pub fn set_theme(state: State<'_, MobileState>, name: String) -> Result<ThemeTokensDto, String> {
    let exists = state.with_core(|core| {
        core.theme_manager()
            .is_some_and(|tm| tm.registry().get(name.trim()).is_some())
    })?;
    if !exists {
        return Err(format!("unknown theme: {name}"));
    }

    state.execute_commands_now([AppCommand::SetTheme {
        name: name.trim().to_string(),
    }])?;

    state.with_core(|core| {
        let s = core.settings.read_settings();
        build_theme_tokens_dto(core.theme_manager(), &s)
    })
}

/// Returns buffered system log lines, optionally truncated to the newest `limit` entries.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn get_system_logs(
    state: State<'_, MobileState>,
    limit: Option<usize>,
) -> Result<Vec<String>, String> {
    state.with_core(|core| {
        let mut lines = core.log_buffer.snapshot();
        if let Some(max_lines) = limit
            && lines.len() > max_lines
        {
            let drop_n = lines.len() - max_lines;
            lines.drain(..drop_n);
        }
        lines
    })
}

/// Clears the in-memory ring buffer of system log entries.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn clear_system_logs(state: State<'_, MobileState>) -> Result<(), String> {
    state.with_core(|core| {
        core.log_buffer.clear();
    })
}

/// Writes the buffered system logs to a text file and delivers it via Android Share Sheet or SAF.
///
/// # Errors
///
/// Returns an error message if staging the log file or SAF/share delivery fails.
#[tauri::command]
pub async fn share_system_logs(
    app: AppHandle,
    state: State<'_, MobileState>,
    mode: Option<ExportModeDto>,
) -> Result<ExportResultDto, String> {
    let lines = state.with_core(|core| core.log_buffer.snapshot())?;
    let content = if lines.is_empty() {
        "(No log entries buffered)\n".to_string()
    } else {
        let mut s = lines.join("\n");
        s.push('\n');
        s
    };

    let export_dir = staging_export_dir(state.app_data_dir())?;
    let ts = luracs_domain::datetime::now().strftime("%Y-%m-%d_%H-%M-%S");
    let log_path = export_dir.join(format!("luracs-mobile-logs-{ts}.txt"));
    let log_clone = log_path.clone();

    tauri::async_runtime::spawn_blocking(move || {
        std::fs::write(&log_clone, content)
            .map_err(|e| format!("failed to write system logs file: {e}"))
    })
    .await
    .map_err(|e| format!("system logs write task failed: {e}"))??;

    deliver_staged_files(
        app,
        vec![log_path],
        "text/plain".to_string(),
        "Share LuRaCs System Logs".to_string(),
        mode.unwrap_or(ExportModeDto::Share),
    )
    .await
}

/// Lists all bundled Markdown documentation topics.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn list_doc_topics(state: State<'_, MobileState>) -> Result<Vec<DocTopicDto>, String> {
    let doc_dir = state.with_core(|core| {
        core.settings
            .read_settings()
            .paths
            .documentation_dir
            .clone()
    })?;
    Ok(list_doc_topics_from_dir(&doc_dir))
}

/// Reads the Markdown content for documentation `topic`.
///
/// # Errors
///
/// Returns an error message if `topic` is invalid or cannot be read.
#[tauri::command]
pub fn get_doc_markdown(state: State<'_, MobileState>, topic: String) -> Result<String, String> {
    let doc_dir = state.with_core(|core| {
        core.settings
            .read_settings()
            .paths
            .documentation_dir
            .clone()
    })?;
    read_doc_markdown_from_dir(&doc_dir, &topic)
}

/// Reads the bundled Markdown bibliography document.
///
/// # Errors
///
/// Returns an error message if the bibliography file cannot be read.
#[tauri::command]
pub fn get_bibliography_markdown(state: State<'_, MobileState>) -> Result<String, String> {
    let bib_path =
        state.with_core(|core| core.settings.read_settings().paths.bibliography.clone())?;
    read_bibliography_file(&bib_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_energy_calibration_fits_polynomial_and_computes_zero_residuals_on_exact_line() {
        let pts = vec![
            CalibrationPointInputDto {
                measured: 100.0,
                reference_kev: 305.0,
                measured_err: None,
            },
            CalibrationPointInputDto {
                measured: 220.0,
                reference_kev: 665.0,
                measured_err: None,
            },
            CalibrationPointInputDto {
                measured: 485.0,
                reference_kev: 1460.0,
                measured_err: None,
            },
        ];

        // Exact line E = 3.0 * ch + 5.0
        let res = compute_energy_calibration(&pts, 1, 512, None).expect("linear calibration");
        assert!(!res.used_odr);
        assert_eq!(res.degree, 1);
        assert_eq!(res.coefficients.len(), 2);
        assert!((res.coefficients[0] - 3.0).abs() < 1e-9);
        assert!((res.coefficients[1] - 5.0).abs() < 1e-9);
        assert!((res.coefficients_ascending[0] - 5.0).abs() < 1e-9);
        assert!((res.coefficients_ascending[1] - 3.0).abs() < 1e-9);
        assert!(res.max_abs_residual_kev < 1e-9);
        assert_eq!(res.preview_x_kev.len(), 512);
        assert!((res.preview_x_kev[0] - 5.0).abs() < 1e-9);
        assert!((res.preview_x_kev[100] - 305.0).abs() < 1e-9);

        // ODR path with centroid uncertainties produces confidence band
        let odr_pts: Vec<CalibrationPointInputDto> = pts
            .iter()
            .map(|p| CalibrationPointInputDto {
                measured: p.measured,
                reference_kev: p.reference_kev,
                measured_err: Some(0.25),
            })
            .collect();
        let odr = compute_energy_calibration(&odr_pts, 1, 512, None).expect("ODR calibration");
        assert!(odr.used_odr);
        assert!(odr.max_abs_residual_kev < 1e-6);
        assert!(odr.confidence_band.is_some());

        // Degree-2 quadratic fit
        let quad = compute_energy_calibration(&pts, 2, 512, None).expect("quadratic calibration");
        assert_eq!(quad.degree, 2);
        assert_eq!(quad.coefficients.len(), 3);
        assert!(quad.max_abs_residual_kev < 1e-8);
    }
}
