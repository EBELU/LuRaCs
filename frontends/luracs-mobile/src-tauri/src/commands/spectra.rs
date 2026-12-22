//! Tauri commands for 1D spectra, background subtraction, 1D ROIs, nuclide library lookup,
//! peak feature calculations, and automatic peak search.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use luracs_core::settings::SharedSettingsExt;
use luracs_core::{AppCommand, MatchOptions, NewRoi, RoiSettingsPatch};
use iridium::kinetics::format_half_life;
use iridium::{EmissionKind, Lang, NuclideId};
use luracs_domain::{NuclideView, Spectrum, SpectrumData};
use luracs_io::{
    SpeParser, SpectrumParser, TkaParser, XmlParser, csv_export, write_n42_file, xlsx_export,
};
use luracs_numerics::{
    BkgType, FitType, PeakFinderConfig, find_peaks_with_config, searchsorted_left_arr,
};
use tauri::{AppHandle, State};
use tauri_plugin_luracs_android::LuracsAndroidExt;

use crate::commands::{deliver_staged_files, sanitize_export_filename, staging_export_dir};
use crate::dto::{
    AddRoiRequestDto, AutoMatchRoisRequestDto, DaughterProductDto, DecayChainDto, DetectedPeakDto,
    ExportModeDto, ExportResultDto, NuclideDetailDto, NuclideSummaryDto, NuclidesAndChainsDto,
    PeakFeatureLineDto, PeakFeaturesDto, PeakSearchDiagnosticsDto, PeakSearchRequestDto,
    RoiMatchResultDto, RoiSettingsPatchDto, SpectraSnapshotDto, SpectrumExportFormatDto,
    finite_opt, finite_or, parse_hex_color, sanitize_f64_vec,
};
use crate::state::{MobileState, map_emission_dto};

const PAIR_PRODUCTION_THRESHOLD_KEV: f64 = 1022.0;
const ELECTRON_REST_MASS_KEV: f64 = 511.0;

/// Returns a [`SpectraSnapshotDto`] of all loaded spectra, ROIs, fit curves, and tracked nuclides.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn get_spectra_snapshot(state: State<'_, MobileState>) -> Result<SpectraSnapshotDto, String> {
    state.build_spectra_snapshot()
}

/// Toggles plot visibility for the spectrum identified by `name`.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn set_spectrum_visibility(
    state: State<'_, MobileState>,
    name: String,
    visible: bool,
) -> Result<(), String> {
    state.execute_commands_now([AppCommand::SetSpectrumVisibility { name, visible }])
}

/// Updates the foreground or background hex plot color of spectrum `name`.
///
/// # Errors
///
/// Returns an error message if `color` is not a valid `#RRGGBB` or `#RRGGBBAA` hex string,
/// or command execution fails.
#[tauri::command]
pub fn set_spectrum_color(
    state: State<'_, MobileState>,
    name: String,
    role: Option<String>,
    color: String,
) -> Result<(), String> {
    let parsed = parse_hex_color(&color)?;
    let normalized_role = match role.as_deref().map(str::to_ascii_lowercase).as_deref() {
        Some("background") | Some("bkg") | Some("bg") => "background".to_string(),
        _ => "foreground".to_string(),
    };
    state.execute_commands_now([AppCommand::SetSpectrumColor {
        name,
        role: normalized_role,
        color: parsed,
    }])
}

/// Loads a [`SpectrumData`] foreground (or background fallback) from an `.spe`, `.tka`, or `.n42`/`.xml` file.
///
/// # Errors
///
/// Returns an error message if the file cannot be parsed or contains no channel data.
pub fn load_spectrum_data_from_path(path: &Path) -> Result<SpectrumData, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    match ext.as_str() {
        "spe" => {
            let spec = SpeParser::open(path)
                .map_err(|e| format!("failed to parse SPE file {}: {e}", path.display()))?
                .get_spectrum()
                .map_err(|e| format!("failed to build SPE spectrum: {e}"))?;
            spec.foreground
                .ok_or_else(|| "SPE file contains no foreground data".to_string())
        }
        "tka" => {
            let spec = TkaParser::open(path)
                .map_err(|e| format!("failed to parse TKA file {}: {e}", path.display()))?
                .get_spectrum()
                .map_err(|e| format!("failed to build TKA spectrum: {e}"))?;
            spec.foreground
                .ok_or_else(|| "TKA file contains no foreground data".to_string())
        }
        _ => {
            let parser = XmlParser::open(path, false)
                .map_err(|e| format!("failed to parse N42/XML file {}: {e}", path.display()))?;
            parser
                .get_foreground_spectrum()
                .or_else(|| parser.get_background_spectrum())
                .ok_or_else(|| "N42/XML file contains no spectrum channel data".to_string())
        }
    }
}

/// Loads a library spectrum file and assigns it as the background of `target_spectrum`.
///
/// # Errors
///
/// Returns an error message if parsing `library_path` fails or command execution fails.
#[tauri::command]
pub async fn set_spectrum_background_from_library(
    state: State<'_, MobileState>,
    target_spectrum: String,
    library_path: String,
) -> Result<(), String> {
    let path = PathBuf::from(&library_path);
    let bg_data = tauri::async_runtime::spawn_blocking(move || load_spectrum_data_from_path(&path))
        .await
        .map_err(|e| format!("background load task failed: {e}"))??;

    state.execute_commands_now([AppCommand::SetSpectrumBackground {
        target_spectrum,
        background: bg_data,
    }])
}

/// Opens the Android SAF picker to select a spectrum file as the background of `target_spectrum`.
///
/// Returns `Ok(())` without modifying state if the user cancels the picker.
///
/// # Errors
///
/// Returns an error message if SAF picking, file parsing, or command execution fails.
#[tauri::command]
pub async fn set_spectrum_background_via_saf(
    app: AppHandle,
    state: State<'_, MobileState>,
    target_spectrum: String,
) -> Result<(), String> {
    let picked = tauri::async_runtime::spawn_blocking(move || {
        app.luracs_android()
            .pick_multiple_files(vec!["*/*".to_string()])
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("SAF background pick task failed: {e}"))?;

    let files = match picked {
        Ok(f) => f,
        Err(e) if crate::commands::is_saf_cancelled_error(&e) => return Ok(()),
        Err(e) => return Err(e),
    };

    let Some(first) = files.into_iter().next() else {
        return Ok(());
    };
    let local_path = PathBuf::from(&first.local_path);
    let bg_data =
        tauri::async_runtime::spawn_blocking(move || load_spectrum_data_from_path(&local_path))
            .await
            .map_err(|e| format!("background parse task failed: {e}"))??;

    state.execute_commands_now([AppCommand::SetSpectrumBackground {
        target_spectrum,
        background: bg_data,
    }])
}

/// Estimates a non-parametric `SNIP` or `arPLS` continuum from `target_spectrum`'s foreground
/// and attaches it as the spectrum's background.
///
/// # Errors
///
/// Returns an error message if `method` is invalid or command execution fails.
#[tauri::command]
pub async fn set_spectrum_continuum_background(
    state: State<'_, MobileState>,
    target_spectrum: String,
    method: String,
    max_half_window: Option<usize>,
) -> Result<(), String> {
    let parsed = method
        .parse::<luracs_core::ContinuumMethod>()
        .map_err(|e| e.to_string())?;
    state.execute_commands_now([AppCommand::EstimateContinuumBackground {
        target_spectrum,
        method: parsed,
        config: luracs_core::ContinuumBaselineConfig {
            max_half_window,
            ..Default::default()
        },
    }])
}

/// Removes the attached background spectrum from `name`.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn clear_spectrum_background(
    state: State<'_, MobileState>,
    name: String,
) -> Result<(), String> {
    state.execute_commands_now([AppCommand::ClearSpectrumBackground { name }])
}

/// Removes spectrum `name` from `SpectrumManager`.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn remove_spectrum(state: State<'_, MobileState>, name: String) -> Result<(), String> {
    state.execute_commands_now([AppCommand::RemoveSpectrum { name }])
}

/// Saves spectrum `name` to the local XML spectrum library.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn save_spectrum_to_library(state: State<'_, MobileState>, name: String) -> Result<(), String> {
    state.execute_commands_now([AppCommand::SaveSpectrumToLibrary { name }])
}

/// Writes an Ortec ASCII `.Spe` file compatible with [`luracs_io::SpeParser`].
///
/// Emits `$SPEC_ID:`, `$DATE_MEA:`, `$MEAS_TIM:`, `$DATA:`, `$ENER_FIT:` in ascending
/// `[a0, a1, ...]` order, and `$ROI:` channel bounds.
///
/// # Errors
///
/// Returns an error message if `spectrum` has no foreground data or zero channels,
/// or if writing `dest` fails.
pub fn write_spe_file(spectrum: &Spectrum, dest: &Path) -> Result<(), String> {
    let fg = spectrum
        .foreground
        .as_ref()
        .ok_or_else(|| format!("spectrum '{}' has no foreground data", spectrum.name))?;
    if spectrum.channels == 0 {
        return Err(format!("spectrum '{}' has 0 channels", spectrum.name));
    }

    let mut out = String::with_capacity(spectrum.channels * 10 + 512);
    let _ = writeln!(out, "$SPEC_ID:\n{}", spectrum.name);

    let meas_dt = fg.start_date.as_ref().map_or_else(
        luracs_domain::datetime::now,
        luracs_domain::datetime::to_system_tz,
    );
    let _ = writeln!(out, "$DATE_MEA:\n{}", meas_dt.strftime("%m/%d/%Y %H:%M:%S"));

    let lt = finite_or(fg.live_time, 0.0).max(0.0);
    let rt = finite_or(fg.real_time.unwrap_or(lt), lt).max(lt);
    let _ = writeln!(
        out,
        "$MEAS_TIM:\n{} {}",
        lt.round() as u64,
        rt.round() as u64
    );

    let _ = writeln!(out, "$DATA:\n0 {}", spectrum.channels - 1);
    for ch in 0..spectrum.channels {
        let count = fg
            .y_axis
            .get(ch)
            .copied()
            .filter(|v| v.is_finite() && *v > 0.0)
            .map_or(0u64, |v| v.round() as u64);
        let _ = writeln!(out, "{count:8}");
    }

    if let Some(coeffs) = &spectrum.calibration_coefficients
        && !coeffs.is_empty()
    {
        out.push_str("$ENER_FIT:\n");
        for (idx, &c) in coeffs.iter().rev().enumerate() {
            if idx > 0 {
                out.push(' ');
            }
            let _ = write!(out, "{}", finite_or(c, 0.0));
        }
        out.push('\n');
    }

    if !spectrum.rois.is_empty() {
        let mut sorted_rois: Vec<_> = spectrum.rois.values().collect();
        sorted_rois.sort_by(|a, b| a.roi_bound.0.total_cmp(&b.roi_bound.0));
        let _ = writeln!(out, "$ROI:\n{}", sorted_rois.len());
        let max_idx = spectrum.channels.saturating_sub(1);
        for roi in sorted_rois {
            let lo_ch = searchsorted_left_arr(&spectrum.x_axis, roi.roi_bound.0).min(max_idx);
            let hi_ch = searchsorted_left_arr(&spectrum.x_axis, roi.roi_bound.1).min(max_idx);
            let _ = writeln!(out, "{lo_ch} {hi_ch}");
        }
    }

    std::fs::write(dest, out)
        .map_err(|e| format!("failed to write SPE file {}: {e}", dest.display()))
}

/// Exports the target (or active) spectrum as N42, SPE, CSV, or XLSX via Android SAF or Share Sheet.
///
/// # Errors
///
/// Returns an error message if no matching spectrum exists, export serialization fails,
/// or SAF/share delivery fails.
#[tauri::command]
pub async fn export_active_spectrum(
    app: AppHandle,
    state: State<'_, MobileState>,
    spectrum_name: Option<String>,
    format: SpectrumExportFormatDto,
    mode: Option<ExportModeDto>,
    file_name: Option<String>,
) -> Result<ExportResultDto, String> {
    let spectrum =
        state.with_core(|core| resolve_target_spectrum(core, spectrum_name.as_deref()))??;

    let (ext, mime) = match format {
        SpectrumExportFormatDto::N42 => ("n42", "application/xml"),
        SpectrumExportFormatDto::Spe => ("spe", "text/plain"),
        SpectrumExportFormatDto::Csv => ("csv", "text/csv"),
        SpectrumExportFormatDto::Xlsx => (
            "xlsx",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        ),
    };

    let export_dir = staging_export_dir(state.app_data_dir())?;
    let raw_name = file_name.as_deref().unwrap_or(&spectrum.name);
    let safe_name = sanitize_export_filename(raw_name, "spectrum", ext);
    let staged_path = export_dir.join(&safe_name);

    let staged_clone = staged_path.clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        match format {
            SpectrumExportFormatDto::N42 => {
                write_n42_file(&spectrum, &staged_clone)
                    .map_err(|e| format!("N42 export failed: {e}"))?;
            }
            SpectrumExportFormatDto::Spe => {
                write_spe_file(&spectrum, &staged_clone)?;
            }
            SpectrumExportFormatDto::Csv => {
                csv_export::spectrum(&spectrum, &staged_clone)
                    .map_err(|e| format!("CSV export failed: {e}"))?;
            }
            SpectrumExportFormatDto::Xlsx => {
                xlsx_export::spectrum(&spectrum, &staged_clone)
                    .map_err(|e| format!("XLSX export failed: {e}"))?;
            }
        }
        Ok(())
    })
    .await
    .map_err(|e| format!("spectrum export task failed: {e}"))??;

    deliver_staged_files(
        app,
        vec![staged_path],
        mime.to_string(),
        format!("Share {}", safe_name),
        mode.unwrap_or(ExportModeDto::Saf),
    )
    .await
}

/// Enables or disables tabbed single-spectrum view and records the active tab selection.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn set_tabbed_spectrum_view(
    state: State<'_, MobileState>,
    enabled: bool,
    active_spectrum: Option<String>,
) -> Result<(), String> {
    state.set_tabbed_selected_spectrum(active_spectrum);
    state.execute_commands_now([AppCommand::SetTabbedSpectrumView(enabled)])
}

/// Computes backscatter, Compton edge, photopeak, and single/double escape energies in keV.
///
/// Matches the desktop calculator in `frontends/luracs-egui/src/gui/windows/peak_features.rs`.
/// Escape peak energies are `None` when `energy_kev <= 1022.0` keV.
///
/// # Examples
///
/// ```
/// use luracs_mobile_lib::commands::spectra::calculate_peak_features;
///
/// let cs = calculate_peak_features(661.66);
/// assert_eq!(cs.features.len(), 5);
/// assert!(cs.features[3].energy_kev.is_none()); // below 1022 keV pair-production threshold
/// ```
pub fn calculate_peak_features(energy_kev: f64) -> PeakFeaturesDto {
    let photopeak = finite_or(energy_kev, 0.0).clamp(0.0, 10_000.0);
    let backscatter = photopeak / (1.0 + 2.0 * photopeak / ELECTRON_REST_MASS_KEV);
    let compton_edge = photopeak - backscatter;
    let (first_escape, second_escape) = if photopeak > PAIR_PRODUCTION_THRESHOLD_KEV {
        (
            Some(photopeak - ELECTRON_REST_MASS_KEV),
            Some(ELECTRON_REST_MASS_KEV.mul_add(-2.0, photopeak)),
        )
    } else {
        (None, None)
    };

    PeakFeaturesDto {
        input_energy_kev: photopeak,
        features: vec![
            PeakFeatureLineDto {
                label: "Backscatter".to_string(),
                energy_kev: Some(backscatter),
                default_color: "#50c8ff".to_string(),
            },
            PeakFeatureLineDto {
                label: "Compton Edge".to_string(),
                energy_kev: Some(compton_edge),
                default_color: "#ffbe3c".to_string(),
            },
            PeakFeatureLineDto {
                label: "Photopeak".to_string(),
                energy_kev: Some(photopeak),
                default_color: "#5ae678".to_string(),
            },
            PeakFeatureLineDto {
                label: "1st Escape Peak".to_string(),
                energy_kev: first_escape,
                default_color: "#ff78b4".to_string(),
            },
            PeakFeatureLineDto {
                label: "2nd Escape Peak".to_string(),
                energy_kev: second_escape,
                default_color: "#c882ff".to_string(),
            },
        ],
    }
}

/// Computes gamma-ray interaction feature energies in keV for `energy_kev`.
///
/// # Errors
///
/// Returns an error message if `energy_kev` is non-finite.
#[tauri::command]
pub fn compute_peak_features(energy_kev: f64) -> Result<PeakFeaturesDto, String> {
    if !energy_kev.is_finite() {
        return Err("energyKev must be finite".to_string());
    }
    Ok(calculate_peak_features(energy_kev))
}

fn parse_fit_type(raw: Option<&str>) -> Result<Option<FitType>, String> {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        None | Some("") => Ok(None),
        Some("gaussian") | Some("gauss") => Ok(Some(FitType::Gaussian)),
        Some("skewedgaussian") | Some("skewed") | Some("bortel") => {
            Ok(Some(FitType::SkewedGaussian))
        }
        Some("voigt") => Ok(Some(FitType::Voigt)),
        Some("crystalball") | Some("crystal_ball") | Some("cb") => Ok(Some(FitType::CrystalBall)),
        Some("hypermet") | Some("hpge") => Ok(Some(FitType::Hypermet)),
        Some("none") => Ok(Some(FitType::None)),
        Some(other) => Err(format!("unknown ROI fitType: {other}")),
    }
}

fn parse_bkg_type(raw: Option<&str>) -> Result<Option<BkgType>, String> {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        None | Some("") => Ok(None),
        Some("linear") => Ok(Some(BkgType::Linear)),
        Some("quadratic") | Some("quad") => Ok(Some(BkgType::Quadratic)),
        Some("stepped") | Some("erfcstep") => Ok(Some(BkgType::Stepped)),
        Some("none") => Ok(Some(BkgType::None)),
        Some(other) => Err(format!("unknown ROI bkgType: {other}")),
    }
}

fn parse_weighting(raw: Option<&str>) -> Result<Option<luracs_core::RoiWeighting>, String> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(s) => s
            .parse::<luracs_core::RoiWeighting>()
            .map(Some)
            .map_err(|_| format!("unknown ROI weighting: {s}")),
    }
}

/// Adds a 1D spectrum ROI with optional fit, background, and weighting configuration.
///
/// # Errors
///
/// Returns an error message if bounds are non-finite or inverted, any enum string is unknown,
/// or command execution fails.
#[tauri::command]
pub fn add_roi(state: State<'_, MobileState>, request: AddRoiRequestDto) -> Result<(), String> {
    if !request.x_low.is_finite() || !request.x_high.is_finite() || request.x_high <= request.x_low
    {
        return Err("ROI bounds must be finite with xHigh > xLow".to_string());
    }

    let mut nr = NewRoi::new(request.x_low, request.x_high);
    nr.alias = request.alias;
    nr.owner_spectrum = request.owner_spectrum;
    if let Some(ft) = parse_fit_type(request.fit_type.as_deref())? {
        nr.fit_type = ft;
    }
    if let Some(bt) = parse_bkg_type(request.bkg_type.as_deref())? {
        nr.bkg_type = bt;
    }
    if let Some(ch) = request.bkg_est_channels {
        nr.bkg_est_channels = ch.max(1);
    }
    if let Some(m) = request.merge {
        nr.merge = m;
    }
    if let Some(mv) = request.movable {
        nr.movable = mv;
    }
    if let Some(wt) = parse_weighting(request.weighting.as_deref())? {
        nr.weighting = wt;
    }

    let cmd = if request.select {
        AppCommand::AddAndSelectRoi(Box::new(nr))
    } else if request.fit {
        AppCommand::AddAndFitRoi(Box::new(nr))
    } else {
        AppCommand::AddRoi(Box::new(nr))
    };

    state.execute_commands_now([cmd])
}

/// Finds the local peak near `click_x` within ±15 channels and returns `(lo, hi)` bounds (`±1.5 * FWHM`).
///
/// Matches `frontends/luracs-egui/src/gui/widgets/spectrum_plot.rs`. Returns `None` if
/// `click_x` is non-finite or `spectrum` lacks a valid foreground axis.
pub fn snap_peak_bounds(spectrum: &Spectrum, click_x: f64) -> Option<(f64, f64)> {
    if !click_x.is_finite() {
        return None;
    }
    let fg = spectrum.foreground.as_ref()?;
    let x = spectrum.x_axis.as_slice()?;
    let y = fg.y_axis.as_slice()?;
    if x.len() < 3 || x.len() != y.len() {
        return None;
    }

    let mut center_idx = 0usize;
    let mut best_dist = f64::INFINITY;
    for (i, &xi) in x.iter().enumerate() {
        let d = (xi - click_x).abs();
        if d < best_dist {
            best_dist = d;
            center_idx = i;
        }
    }

    let search_lo = center_idx.saturating_sub(15);
    let search_hi = (center_idx + 15).min(y.len() - 1);
    let mut peak_idx = center_idx;
    for (i, &yi) in y.iter().enumerate().take(search_hi + 1).skip(search_lo) {
        if yi > y[peak_idx] {
            peak_idx = i;
        }
    }

    let peak_y = y[peak_idx];
    let half_max = peak_y * 0.5;
    let mut left_idx = peak_idx;
    while left_idx > 0 && y[left_idx] > half_max && y[left_idx - 1] <= y[left_idx] {
        left_idx -= 1;
    }
    let mut right_idx = peak_idx;
    while right_idx + 1 < y.len() && y[right_idx] > half_max && y[right_idx + 1] <= y[right_idx] {
        right_idx += 1;
    }

    let fwhm = (x[right_idx] - x[left_idx]).max((x[x.len() - 1] - x[0]) * 0.01);
    let lo = 1.5f64.mul_add(-fwhm, x[peak_idx]).max(x[0]);
    let hi = 1.5f64.mul_add(fwhm, x[peak_idx]).min(x[x.len() - 1]);
    (hi > lo).then_some((lo, hi))
}

/// Snaps a new ROI around the nearest local peak to `click_x` and returns the computed `(lo, hi)` bounds.
///
/// # Errors
///
/// Returns an error message if `click_x` is non-finite or command execution fails.
#[tauri::command]
pub fn snap_peak_roi(
    state: State<'_, MobileState>,
    click_x: f64,
    spectrum_name: Option<String>,
    owner_spectrum: Option<String>,
) -> Result<Option<(f64, f64)>, String> {
    if !click_x.is_finite() {
        return Err("clickX must be finite".to_string());
    }
    let bounds = state.with_core(|core| {
        let spec = resolve_target_spectrum(core, spectrum_name.as_deref()).ok()?;
        snap_peak_bounds(&spec, click_x)
    })?;

    if let Some((lo, hi)) = bounds {
        let mut nr = NewRoi::new(lo, hi);
        nr.owner_spectrum = owner_spectrum;
        state.execute_commands_now([AppCommand::AddAndSelectRoi(Box::new(nr))])?;
    }
    Ok(bounds)
}

/// Pastes a new ROI centered at `center_x` using `width` (or the currently selected ROI's width).
///
/// # Errors
///
/// Returns an error message if `center_x` is non-finite, no valid width is available,
/// or command execution fails.
#[tauri::command]
pub fn paste_roi_at(
    state: State<'_, MobileState>,
    center_x: f64,
    width: Option<f64>,
    owner_spectrum: Option<String>,
) -> Result<(), String> {
    if !center_x.is_finite() {
        return Err("centerX must be finite".to_string());
    }
    let resolved_width = match width {
        Some(w) if w.is_finite() && w > 0.0 => w,
        _ => state
            .with_core(|core| core.roi_manager().selected_roi_width())?
            .ok_or_else(|| "no selected ROI width available to paste".to_string())?,
    };

    state.execute_commands_now([AppCommand::PasteRoiAt {
        center_x,
        owner_spectrum,
        width: resolved_width,
    }])
}

/// Updates the `(x_low, x_high)` bounds of ROI `tag` and optionally refits it.
///
/// # Errors
///
/// Returns an error message if bounds are non-finite or inverted, or command execution fails.
#[tauri::command]
pub fn update_roi_bounds(
    state: State<'_, MobileState>,
    tag: String,
    x_low: f64,
    x_high: f64,
    refit: Option<bool>,
) -> Result<(), String> {
    if !x_low.is_finite() || !x_high.is_finite() || x_high <= x_low {
        return Err("ROI bounds must be finite with xHigh > xLow".to_string());
    }
    state.execute_commands_now([AppCommand::SetRoiBoundRaw {
        tag,
        bounds: (x_low, x_high),
        refit: refit.unwrap_or(true),
    }])
}

/// Applies a partial settings/emission patch to ROI `tag`.
///
/// # Errors
///
/// Returns an error message if any enum string or nuclide name is unknown, or command execution fails.
#[tauri::command]
pub fn update_roi_settings(
    state: State<'_, MobileState>,
    tag: String,
    patch: RoiSettingsPatchDto,
) -> Result<(), String> {
    let fit_type = parse_fit_type(patch.fit_type.as_deref())?;
    let bkg_type = parse_bkg_type(patch.bkg_type.as_deref())?;
    let weighting = parse_weighting(patch.weighting.as_deref())?;

    let mut cmds = vec![AppCommand::UpdateRoiSettings {
        tag: tag.clone(),
        patch: RoiSettingsPatch {
            alias: patch.alias,
            fit_type,
            bkg_type,
            bkg_est_channels: patch.bkg_est_channels,
            merge: patch.merge,
            movable: patch.movable,
            weighting,
        },
    }];

    if patch.clear_emission {
        cmds.push(AppCommand::SetRoiEmission {
            tag,
            emission: None,
        });
    } else if let Some(nuc_name) = patch.emission_nuclide.as_deref().filter(|s| !s.is_empty()) {
        let matched = state.with_core(|core| {
            let lib = &core.spectrum_manager().nuclide_library;
            let nuc = lib
                .get_nuclide_by_name(nuc_name)
                .ok_or_else(|| format!("unknown nuclide: {nuc_name}"))?;
            let id = nuc.id();
            let emissions = nuc.emissions();
            if let Some(target_e) = patch.emission_energy_kev.filter(|v| v.is_finite()) {
                Ok::<_, String>(
                    emissions
                        .into_iter()
                        .filter(|e| e.energy_kev.value.is_finite())
                        .min_by(|a, b| {
                            (a.energy_kev.value - target_e)
                                .abs()
                                .total_cmp(&(b.energy_kev.value - target_e).abs())
                        })
                        .map(|e| e.to_emission(id)),
                )
            } else {
                Ok(emissions.first().map(|e| e.to_emission(id)))
            }
        })??;
        cmds.push(AppCommand::SetRoiEmission {
            tag,
            emission: matched,
        });
    }

    state.execute_commands_now(cmds)
}

/// Selects the ROI with `tag`, or clears the selection when `None`.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn select_roi(state: State<'_, MobileState>, tag: Option<String>) -> Result<(), String> {
    state.execute_commands_now([AppCommand::SelectRoi(tag)])
}

/// Removes the ROI with `tag`.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn remove_roi(state: State<'_, MobileState>, tag: String) -> Result<(), String> {
    state.execute_commands_now([AppCommand::RemoveRoi { tag }])
}

/// Removes all 1D spectrum ROIs.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn clear_all_rois(state: State<'_, MobileState>) -> Result<(), String> {
    state.execute_commands_now([AppCommand::ClearAllRois])
}

/// Toggles counts-per-second (CPS) normalization for ROI fitting and display.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn set_roi_cps(state: State<'_, MobileState>, enabled: bool) -> Result<(), String> {
    state.execute_commands_now([AppCommand::SetRoiCps(enabled)])
}

/// Toggles background subtraction for ROI fitting and display.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn set_roi_bkg_sub(state: State<'_, MobileState>, enabled: bool) -> Result<(), String> {
    state.execute_commands_now([AppCommand::SetRoiBkgSub(enabled)])
}

/// Saves the current 1D ROIs (optionally filtered by `owner_spectrum`) to the XML ROI library.
///
/// # Errors
///
/// Returns an error message if `name` is empty or command execution fails.
#[tauri::command]
pub fn save_rois_to_library(
    state: State<'_, MobileState>,
    name: String,
    owner_spectrum: Option<String>,
) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("ROI library name must not be empty".to_string());
    }
    state.execute_commands_now([AppCommand::SaveRoisToLibrary {
        name: name.trim().to_string(),
        owner_spectrum,
    }])
}

/// Exports fitted ROI summaries as CSV and delivers the file via Android SAF or Share Sheet.
///
/// # Errors
///
/// Returns an error message if no ROIs exist, writing the staged CSV fails, or delivery fails.
#[tauri::command]
pub async fn export_rois_csv(
    app: AppHandle,
    state: State<'_, MobileState>,
    spectrum_name: Option<String>,
    mode: Option<ExportModeDto>,
) -> Result<ExportResultDto, String> {
    let (file_stem, csv_body) = state.with_core(|core| -> Result<(String, String), String> {
        let sm = core.spectrum_manager();
        let target_names: Vec<String> = match spectrum_name.as_deref().filter(|s| !s.is_empty()) {
            Some(n) => vec![n.to_string()],
            None => {
                let mut keys: Vec<String> = sm.spectrum_registry.keys().cloned().collect();
                keys.sort();
                keys
            }
        };
        let mut out = String::from(
            "ROI,Spectrum,Lower,Upper,Peak Center,Peak Center Err,FWHM,FWHM Err,Peak Area,Peak Area Err,ROI Counts,Net Counts,Net Counts Err,Bkg Counts,Bkg Counts Err,Nuclide,Photo Peak,Peak Difference\n",
        );
        let mut count = 0usize;
        for s_name in &target_names {
            let Some(spec) = sm.get_spectrum(s_name) else {
                continue;
            };
            let mut rois: Vec<_> = spec.rois.values().collect();
            rois.sort_by(|a, b| a.roi_bound.0.total_cmp(&b.roi_bound.0));
            for roi in rois {
                let fit = roi.fit.as_ref();
                let mu = fit.map(|f| f.mu());
                let mu_err = fit.map(|f| f.mu_err());
                let fwhm = fit.map(|f| f.fwhm());
                let fwhm_err = fit.map(|f| f.fwhm_err());
                let area = fit.map(|f| f.peak_area);
                let area_err = fit.map(|f| f.peak_area_err);
                let net = fit.map(|f| f.n);
                let net_err = fit.map(|f| f.n_err);
                let bkg = fit.map(|f| f.bkg_counts);
                let bkg_err = fit.map(|f| f.b_err);
                let nuclide = roi
                    .emission
                    .as_ref()
                    .and_then(|e| e.parent_nuclide)
                    .map(|id| id.to_name())
                    .unwrap_or_default();
                let photo_peak = roi
                    .emission
                    .as_ref()
                    .and_then(|e| e.energy_kev.as_ref().map(|q| q.value.mean()));
                let diff = mu.zip(photo_peak).map(|(m, e)| m - e);
                let fmt_opt = |v: Option<f64>| {
                    v.filter(|x| x.is_finite())
                        .map_or_else(String::new, |x| format!("{x:.4}"))
                };
                let _ = writeln!(
                    out,
                    "\"{}\",\"{}\",{:.4},{:.4},{},{},{},{},{},{},{:.4},{},{},{},{},\"{}\",{},{}",
                    roi.alias.replace('"', "\"\""),
                    s_name.replace('"', "\"\""),
                    roi.roi_bound.0,
                    roi.roi_bound.1,
                    fmt_opt(mu),
                    fmt_opt(mu_err),
                    fmt_opt(fwhm),
                    fmt_opt(fwhm_err),
                    fmt_opt(area),
                    fmt_opt(area_err),
                    roi.roi_counts,
                    fmt_opt(net),
                    fmt_opt(net_err),
                    fmt_opt(bkg),
                    fmt_opt(bkg_err),
                    nuclide.replace('"', "\"\""),
                    fmt_opt(photo_peak),
                    fmt_opt(diff),
                );
                count += 1;
            }
        }
        if count == 0 {
            return Err("no ROIs available to export".to_string());
        }
        let stem = spectrum_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .map_or_else(|| "luracs_rois".to_string(), |s| format!("{s}_rois"));
        Ok((stem, out))
    })??;

    let export_dir = staging_export_dir(state.app_data_dir())?;
    let file_name = sanitize_export_filename(&file_stem, "luracs_rois", "csv");
    let staged_path = export_dir.join(&file_name);
    std::fs::write(&staged_path, csv_body)
        .map_err(|e| format!("failed to write ROI CSV: {e}"))?;

    deliver_staged_files(
        app,
        vec![staged_path],
        "text/csv".to_string(),
        "Export ROIs CSV".to_string(),
        mode.unwrap_or(ExportModeDto::Share),
    )
    .await
}

fn format_nuclide_summary(n: NuclideView<'_>) -> String {
    let mut out = String::new();
    let title = format!(
        "| {} | {} ({}) |",
        n.element().symbol(),
        n.id().to_name(),
        n.id().element_name(Lang::En)
    );
    let sep = "=".repeat(title.chars().count());
    let _ = writeln!(out, "{sep}\n{title}\n{sep}");
    let _ = writeln!(
        out,
        "Half-Life = {}",
        format_half_life(n.half_life_s().value)
    );
    let _ = writeln!(
        out,
        "Z = {}, A = {}, Source = {:?}",
        n.element().atomic_number(),
        n.id().a(),
        n.source()
    );
    let daughters = n.daughters();
    if !daughters.is_empty() {
        let modes: Vec<String> = daughters
            .iter()
            .map(|(d, mode, br)| format!("{mode} -> {} ({br:.1}%)", d.to_name()))
            .collect();
        let _ = writeln!(out, "Decay: {}", modes.join(", "));
    }
    let _ = writeln!(out, "Citation: {}", n.citation());
    out
}

/// Lists all nuclides (optionally filtered to photon emitters) and built-in decay chains.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn list_nuclides_and_chains(
    state: State<'_, MobileState>,
    require_photon_emissions: Option<bool>,
) -> Result<NuclidesAndChainsDto, String> {
    let req_photons = require_photon_emissions.unwrap_or(false);
    state.with_core(|core| {
        let lib = &core.spectrum_manager().nuclide_library;
        let ids = lib.sorted_nuclide_ids(req_photons);
        let selected = lib.selected();

        let nuclides: Vec<NuclideSummaryDto> = ids
            .into_iter()
            .filter_map(|id| {
                let n = lib.get_nuclide(id)?;
                let hl = n.half_life_s().value;
                let tracked = selected.contains(&id);
                let mut top_photons: Vec<(f64, f64)> = n
                    .emissions()
                    .into_iter()
                    .filter(|e| {
                        matches!(
                            e.kind,
                            Some(
                                EmissionKind::Gamma
                                    | EmissionKind::XRay
                                    | EmissionKind::Annihilation
                            )
                        ) && e.energy_kev.value.is_finite()
                            && e.energy_kev.value > 0.0
                            && e.intensity_pct.value >= 0.5
                    })
                    .map(|e| (e.intensity_pct.value, e.energy_kev.value))
                    .collect();
                top_photons.sort_by(|a, b| b.0.total_cmp(&a.0));
                top_photons.truncate(6);
                Some(NuclideSummaryDto {
                    id: id.to_name(),
                    display_name: id.to_name(),
                    symbol: n.element().symbol().to_string(),
                    atomic_number: n.element().atomic_number(),
                    mass_number: u32::from(id.a()),
                    half_life_s: finite_opt(hl),
                    half_life_display: format_half_life(hl),
                    emission_count: n.emission_count(),
                    tracked,
                    color: tracked.then(|| state.tracked_nuclide_color(id)).flatten(),
                    element_name: id.element_name(Lang::En).to_string(),
                    source: format!("{:?}", n.source()),
                    has_gamma: n.has_emission_kind(EmissionKind::Gamma),
                    has_xray: n.has_emission_kind(EmissionKind::XRay),
                    has_alpha: n.has_emission_kind(EmissionKind::Alpha),
                    has_beta: n.has_emission_kind(EmissionKind::BetaMinus)
                        || n.has_emission_kind(EmissionKind::BetaPlus),
                    has_photons: n.has_photons(),
                    top_photon_energies_kev: top_photons.into_iter().map(|(_, e)| e).collect(),
                })
            })
            .collect();

        let chains: Vec<DecayChainDto> = lib
            .decay_chains()
            .iter()
            .map(|(name, _root)| DecayChainDto {
                name: (*name).to_string(),
                members: lib
                    .decay_chain_ids(name)
                    .unwrap_or_default()
                    .iter()
                    .map(|id| id.to_name())
                    .collect(),
            })
            .collect();

        NuclidesAndChainsDto { nuclides, chains }
    })
}

/// Returns full decay metadata, emissions, and daughters for nuclide `name`.
///
/// # Errors
///
/// Returns an error message if `name` is not found in the nuclide library or state cannot be locked.
#[tauri::command]
pub fn get_nuclide_detail(
    state: State<'_, MobileState>,
    name: String,
) -> Result<NuclideDetailDto, String> {
    state.with_core(|core| {
        let lib = &core.spectrum_manager().nuclide_library;
        let n = lib
            .get_nuclide_by_name(name.trim())
            .ok_or_else(|| format!("unknown nuclide: {name}"))?;
        let id = n.id();
        let hl = n.half_life_s().value;
        let tracked = lib.selected().contains(&id);

        Ok(NuclideDetailDto {
            id: id.to_name(),
            display_name: id.to_name(),
            symbol: n.element().symbol().to_string(),
            atomic_number: n.element().atomic_number(),
            mass_number: u32::from(id.a()),
            half_life_s: finite_opt(hl),
            half_life_display: format_half_life(hl),
            citation_ref: n.citation().to_string(),
            formatted_summary: format_nuclide_summary(n),
            emissions: n
                .emissions()
                .into_iter()
                .map(|em| map_emission_dto(&em.to_emission(id)))
                .collect(),
            daughters: n
                .daughters()
                .into_iter()
                .map(|(d_id, mode, br)| DaughterProductDto {
                    nuclide: d_id.to_name(),
                    decay_mode: mode.to_string(),
                    branching_percent: finite_opt(br),
                })
                .collect(),
            tracked,
            color: tracked.then(|| state.tracked_nuclide_color(id)).flatten(),
        })
    })?
}

/// Toggles emission-line overlay tracking for a single nuclide or an entire decay chain.
///
/// # Errors
///
/// Returns an error message if `color` is an invalid hex string, `name` is unknown,
/// or command execution fails.
#[tauri::command]
pub fn track_nuclide(
    state: State<'_, MobileState>,
    name: String,
    show: bool,
    color: Option<String>,
) -> Result<(), String> {
    let parsed_color = match color {
        Some(hex) => parse_hex_color(&hex)?,
        None => luracs_domain::Color::from_rgb(120, 180, 255),
    };

    // Support both single nuclides ("Cs-137") and decay chain names ("Th-232 -- Chain").
    let ids = state.with_core(|core| {
        let lib = &core.spectrum_manager().nuclide_library;
        if let Some(chain_ids) = lib.decay_chain_ids(name.trim()) {
            return Ok(chain_ids);
        }
        let id = NuclideId::from_name(name.trim())
            .map_err(|_| format!("invalid nuclide name: {name}"))?;
        Ok::<_, String>(vec![id])
    })??;

    let cmds: Vec<AppCommand> = ids
        .into_iter()
        .map(|id| AppCommand::TrackSelectedNuclide {
            id,
            show,
            color: parsed_color,
        })
        .collect();

    state.execute_commands_now(cmds)
}

/// Matches each ROI centroid on the target spectrum to its best candidate photon emission.
///
/// # Errors
///
/// Returns an error message if no active spectrum is found or command execution fails.
#[tauri::command]
pub fn auto_match_rois(
    state: State<'_, MobileState>,
    request: AutoMatchRoisRequestDto,
) -> Result<Vec<RoiMatchResultDto>, String> {
    let opts = MatchOptions {
        match_only_shown: request.match_only_shown.unwrap_or(true),
        window: request
            .window_kev
            .map_or(50.0, |v| finite_or(v, 50.0))
            .max(0.1),
        weight_by_intensity: request.weight_by_intensity.unwrap_or(true),
        filter_by_intensity_percent: request
            .min_intensity_percent
            .map_or(f64::NEG_INFINITY, |v| finite_or(v, f64::NEG_INFINITY)),
        photons_only: true,
    };

    let (cmds, results) = state.with_core(|core| -> Result<_, String> {
        let spec = resolve_target_spectrum(core, request.spectrum_name.as_deref())?;
        let lib = &core.spectrum_manager().nuclide_library;

        let mut tags: Vec<&String> = spec.rois.keys().collect();
        tags.sort();

        let mut cmds = Vec::new();
        let mut results = Vec::new();
        for tag in tags {
            let Some(roi) = spec.rois.get(tag) else {
                continue;
            };
            let energy = roi
                .fit
                .as_ref()
                .map(|f| f.mu())
                .filter(|v| v.is_finite())
                .unwrap_or(0.5 * (roi.roi_bound.0 + roi.roi_bound.1));
            if let Some(em) = lib.match_energy_with(energy, opts) {
                results.push(RoiMatchResultDto {
                    tag: tag.clone(),
                    emission: map_emission_dto(&em),
                });
                cmds.push(AppCommand::SetRoiEmission {
                    tag: tag.clone(),
                    emission: Some(em),
                });
            }
        }
        Ok((cmds, results))
    })??;

    if !cmds.is_empty() {
        state.execute_commands_now(cmds)?;
    }
    Ok(results)
}

/// Runs automatic peak search on `spectrum` and returns diagnostic traces alongside candidate [`NewRoi`]s.
///
/// # Errors
///
/// Returns an error message if `spectrum` lacks contiguous foreground data or peak finding fails.
pub fn execute_peak_search_on_spectrum(
    spectrum: &Spectrum,
    sensitivity_sigma: f64,
    manual_window_length: Option<usize>,
    split_blends: bool,
) -> Result<(PeakSearchDiagnosticsDto, Vec<NewRoi>), String> {
    let fg = spectrum
        .foreground
        .as_ref()
        .ok_or_else(|| format!("spectrum '{}' has no foreground data", spectrum.name))?;
    let x_slice = spectrum
        .x_axis
        .as_slice()
        .ok_or_else(|| "spectrum x_axis is not contiguous".to_string())?;
    let y_slice = fg
        .y_axis
        .as_slice()
        .ok_or_else(|| "spectrum y_axis is not contiguous".to_string())?;

    let cfg = PeakFinderConfig {
        sensitivity_sigma: finite_or(sensitivity_sigma, 4.0).clamp(0.5, 50.0),
        manual_window_length,
        variance: None,
        split_blends,
    };

    let result = find_peaks_with_config(y_slice, x_slice, &cfg)
        .map_err(|e| format!("peak search failed: {e}"))?;

    let is_multiscale = result.diagnostics.is_multiscale();
    let (primary_label, secondary_label) = if is_multiscale {
        ("Adaptive Continuum", "Multi-Scale Peak SNR")
    } else {
        ("First Derivative", "Second Derivative")
    };
    let (primary_raw, secondary_raw) = result.diagnostics.into_traces();

    let mut peaks_dto = Vec::with_capacity(result.peaks.len());
    let mut new_rois = Vec::with_capacity(result.peaks.len());
    let max_idx = x_slice.len().saturating_sub(1);

    for (left_ch, center_ch, right_ch) in result.peaks {
        let l = left_ch.min(max_idx);
        let c = center_ch.min(max_idx);
        let r = right_ch.min(max_idx);
        let x_low = finite_or(x_slice[l], l as f64);
        let x_center = finite_or(x_slice[c], c as f64);
        let x_high = finite_or(x_slice[r], r as f64);
        peaks_dto.push(DetectedPeakDto {
            left_channel: l,
            center_channel: c,
            right_channel: r,
            x_low,
            x_center,
            x_high,
        });
        if x_high > x_low {
            new_rois.push(NewRoi::new(x_low, x_high));
        }
    }

    let dto = PeakSearchDiagnosticsDto {
        spectrum_name: spectrum.name.clone(),
        is_multiscale,
        primary_label: primary_label.to_string(),
        secondary_label: secondary_label.to_string(),
        x_axis: sanitize_f64_vec(x_slice),
        spectrum_y: sanitize_f64_vec(y_slice),
        primary_trace: sanitize_f64_vec(&primary_raw),
        secondary_trace: sanitize_f64_vec(&secondary_raw),
        peaks: peaks_dto,
        log_info: result.log_info,
    };

    Ok((dto, new_rois))
}

/// Runs automatic peak search on the target spectrum and optionally adds/fits the detected ROIs.
///
/// # Errors
///
/// Returns an error message if no active spectrum is found, peak search fails,
/// or ROI creation fails.
#[tauri::command]
pub fn run_peak_search(
    state: State<'_, MobileState>,
    request: PeakSearchRequestDto,
) -> Result<PeakSearchDiagnosticsDto, String> {
    let (spectrum, tabbed_owner) = state.with_core(|core| -> Result<_, String> {
        let spec = resolve_target_spectrum(core, request.spectrum_name.as_deref())?;
        let tabbed = core.settings.read_settings().plotting.tabbed_spectrum_view;
        let owner = tabbed.then(|| spec.name.clone());
        Ok((spec, owner))
    })??;

    let (diag_dto, mut new_rois) = execute_peak_search_on_spectrum(
        &spectrum,
        request.sensitivity_sigma.unwrap_or(4.0),
        request.manual_window_length,
        request.split_blends.unwrap_or(true),
    )?;

    if request.add_rois {
        for nr in &mut new_rois {
            nr.owner_spectrum.clone_from(&tabbed_owner);
        }
        let mut cmds = Vec::new();
        if request.clear_existing_rois {
            cmds.push(AppCommand::ClearAllRois);
        }
        if !new_rois.is_empty() {
            cmds.push(AppCommand::AddAndFitRois(new_rois));
        }
        if !cmds.is_empty() {
            state.execute_commands_now(cmds)?;
        }
    }

    Ok(diag_dto)
}

fn resolve_target_spectrum(
    core: &luracs_core::AppCore,
    requested_name: Option<&str>,
) -> Result<Spectrum, String> {
    if let Some(name) = requested_name.filter(|s| !s.trim().is_empty()) {
        return core
            .spectrum_manager()
            .get_spectrum(name)
            .cloned()
            .ok_or_else(|| format!("spectrum '{name}' not found"));
    }
    let mut candidates: Vec<&Spectrum> = core
        .spectrum_manager()
        .spectrum_registry
        .values()
        .filter(|s| s.show_in_plot && s.foreground.is_some())
        .collect();
    if candidates.is_empty() {
        candidates = core
            .spectrum_manager()
            .spectrum_registry
            .values()
            .filter(|s| s.foreground.is_some())
            .collect();
    }
    candidates.sort_by(|a, b| a.name.cmp(&b.name));
    candidates
        .first()
        .copied()
        .cloned()
        .ok_or_else(|| "no active foreground spectrum loaded".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndarray::Array1;

    #[test]
    fn compute_peak_features_matches_desktop_physics_for_cs137_and_k40() {
        let cs = calculate_peak_features(661.66);
        assert_eq!(cs.features.len(), 5);
        let bs = cs.features[0].energy_kev.unwrap();
        let ce = cs.features[1].energy_kev.unwrap();
        let pp = cs.features[2].energy_kev.unwrap();
        assert!((pp - 661.66).abs() < 1e-6);
        assert!((bs - 184.33).abs() < 0.05);
        assert!((ce - 477.33).abs() < 0.05);
        assert!(cs.features[3].energy_kev.is_none());
        assert!(cs.features[4].energy_kev.is_none());

        let k40 = calculate_peak_features(1460.8);
        assert!((k40.features[3].energy_kev.unwrap() - 949.8).abs() < 1e-6);
        assert!((k40.features[4].energy_kev.unwrap() - 438.8).abs() < 1e-6);

        assert_eq!(parse_bkg_type(None).unwrap(), None);
        assert_eq!(parse_bkg_type(Some("none")).unwrap(), Some(BkgType::None));
        assert_eq!(
            parse_bkg_type(Some("Linear")).unwrap(),
            Some(BkgType::Linear)
        );
        assert_eq!(
            parse_bkg_type(Some("Quadratic")).unwrap(),
            Some(BkgType::Quadratic)
        );
        assert_eq!(
            parse_bkg_type(Some("quad")).unwrap(),
            Some(BkgType::Quadratic)
        );
    }

    #[test]
    fn execute_peak_search_and_snap_peak_bounds_detect_synthetic_photopeaks() {
        let mut spec = Spectrum::new(256, "SynthCo60");
        spec.apply_calibration(vec![6.0, 0.0]); // 0..1530 keV
        let y: Vec<f64> = (0..256)
            .map(|i| {
                let p1 = 1500.0 * (-0.5 * ((i as f64 - 110.0) / 2.5).powi(2)).exp();
                let p2 = 1200.0 * (-0.5 * ((i as f64 - 195.0) / 3.0).powi(2)).exp();
                (25.0 + p1 + p2).round()
            })
            .collect();
        spec.set_foreground(
            SpectrumData {
                y_axis: Array1::from_vec(y),
                channels: 256,
                total_counts: 20_000,
                live_time: 30.0,
                real_time: Some(30.0),
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
            None,
        );

        let (diag, new_rois) =
            execute_peak_search_on_spectrum(&spec, 4.0, None, true).expect("peak search");
        assert!(diag.is_multiscale);
        assert!(
            diag.peaks.len() >= 2,
            "expected >=2 peaks, got {}",
            diag.peaks.len()
        );
        assert_eq!(diag.peaks.len(), new_rois.len());

        let (lo, hi) = snap_peak_bounds(&spec, 665.0).expect("snap near 660 keV peak");
        assert!(lo < 660.0 && hi > 660.0);
        assert_eq!(parse_fit_type(Some("hypermet")).unwrap(), Some(FitType::Hypermet));
        assert_eq!(parse_fit_type(Some("hpge")).unwrap(), Some(FitType::Hypermet));
    }

    #[test]
    fn write_spe_file_round_trips_through_spe_parser() {
        let dir = std::env::temp_dir().join(format!(
            "luracs_mobile_spe_roundtrip_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();

        let mut spec = Spectrum::new(8, "OrtecSample");
        spec.apply_calibration(vec![2.0, 5.0]); // E = 2*ch + 5
        spec.set_foreground(
            SpectrumData {
                y_axis: Array1::from_vec(vec![0.0, 5.0, 12.0, 40.0, 18.0, 4.0, 1.0, 0.0]),
                channels: 8,
                total_counts: 80,
                live_time: 60.0,
                real_time: Some(62.0),
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
            None,
        );

        let spe_path = dir.join("sample.spe");
        write_spe_file(&spec, &spe_path).unwrap();

        let parsed = SpeParser::open(&spe_path).unwrap();
        let round_spec = parsed.get_spectrum().unwrap();
        assert_eq!(round_spec.channels, 8);
        assert!(round_spec.calibrated);
        assert_eq!(round_spec.calibration_coefficients, Some(vec![2.0, 5.0]));
        let fg = round_spec.foreground.unwrap();
        assert!((fg.live_time - 60.0).abs() < 1e-9);
        assert_eq!(fg.total_counts, 80);

        drop(std::fs::remove_dir_all(&dir));
    }
}
