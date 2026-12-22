//! Tauri commands for the local data library, Android SAF import/export, offline `PMTiles` archives,
//! and radiation survey track import/export (`.geojson`, `.rctrk`, `.csv`, `.tsv`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use luracs_core::settings::SharedSettingsExt;
use luracs_core::spectrogram::SpectrogramConfig;
use luracs_core::{
    AppCommand, ImportOptions, ImportSource, IndexKind, Instrument, SpectrumImportBundle,
    SpectrumViewMode,
};
use luracs_domain::{GenericInstrument, UniqueInstrument};
use luracs_io::{DbParser, DbWriter, XmlParser, csv_export, write_n42_file, xlsx_export};
use serde::Serialize;
use serde_json::{Value, json};
use tauri::{AppHandle, State};
use tauri_plugin_luracs_android::{ImportedSafFile, LuracsAndroidExt, SavedFileResult};

use crate::commands::{deliver_staged_files, sanitize_export_filename, staging_export_dir};
use crate::dto::{
    DeleteLibraryItemRequestDto, ExportLibraryItemsRequestDto, ExportModeDto, ExportResultDto,
    LibraryInventoryDto, LibraryItemDto, MapTrackDto, PmtilesHeaderInfoDto,
    SaveLibraryInstrumentRequestDto, TrackPointDto, UpdateLibraryRoisRequestDto,
    UpdateLibrarySpectrumRequestDto, finite_opt, finite_or,
};
use crate::pmtiles::{probe_pmtiles_file, resolve_safe_filename, sanitize_archive_filename};
use crate::state::MobileState;

/// Summary of a local `PMTiles` archive stored in `<app_data_dir>/pmtiles/`.
#[derive(Debug, Clone, Serialize)]
pub struct LocalPmtilesFile {
    /// Archive filename relative to the `pmtiles/` directory.
    pub name: String,
    /// File size on disk in bytes.
    pub size_bytes: u64,
}

/// Lists local `.pmtiles` archives stored in the app-private `pmtiles/` directory.
///
/// # Errors
///
/// Returns an error message if the `pmtiles/` directory cannot be read.
#[tauri::command]
pub fn list_local_pmtiles(state: State<'_, MobileState>) -> Result<Vec<LocalPmtilesFile>, String> {
    let entries = std::fs::read_dir(state.pmtiles_dir())
        .map_err(|e| format!("failed to read pmtiles dir: {e}"))?;
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        if let Some(name) = entry.file_name().to_str() {
            files.push(LocalPmtilesFile {
                name: name.to_string(),
                size_bytes: meta.len(),
            });
        }
    }
    files.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(files)
}

/// Opens the Android SAF picker and copies a chosen `PMTiles` archive into `<app_data_dir>/pmtiles/`.
///
/// # Errors
///
/// Returns an error message if SAF picking, content-URI copying, or the blocking task fails.
#[tauri::command]
pub async fn import_pmtiles_via_saf(
    app: AppHandle,
    state: State<'_, MobileState>,
) -> Result<LocalPmtilesFile, String> {
    let picked = tauri::async_runtime::spawn_blocking({
        let app = app.clone();
        move || {
            app.luracs_android()
                .pick_file("*/*".to_string())
                .map_err(|e| e.to_string())
        }
    })
    .await
    .map_err(|e| format!("SAF pick task failed: {e}"))??;

    let safe_name = sanitize_archive_filename(&picked.display_name);
    let dest_path = state.pmtiles_dir().join(&safe_name);
    let dest_str = dest_path.to_string_lossy().into_owned();

    let copied = tauri::async_runtime::spawn_blocking({
        let app = app.clone();
        let uri = picked.uri;
        move || {
            app.luracs_android()
                .copy_content_uri_to_path(uri, dest_str)
                .map_err(|e| e.to_string())
        }
    })
    .await
    .map_err(|e| format!("SAF copy task failed: {e}"))??;

    tracing::info!(
        name = %safe_name,
        bytes = copied.bytes_copied,
        "Imported PMTiles archive via SAF"
    );

    Ok(LocalPmtilesFile {
        name: safe_name,
        size_bytes: copied.bytes_copied,
    })
}

/// Exports a diagnostic JSON snapshot of `AppCore` state via Android SAF (`ACTION_CREATE_DOCUMENT`).
///
/// # Errors
///
/// Returns an error message if state cannot be locked or SAF saving fails.
#[tauri::command]
pub async fn export_sample_spectrum_via_saf(
    app: AppHandle,
    state: State<'_, MobileState>,
) -> Result<SavedFileResult, String> {
    let snapshot_json = state.with_core(|core| {
        let devices: Vec<String> = core
            .run_manager()
            .list_devices()
            .into_iter()
            .map(|d| format!("{d:?}"))
            .collect();
        let epoch_s = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        serde_json::json!({
            "app": "LuRaCs Mobile",
            "version": env!("CARGO_PKG_VERSION"),
            "timestamp_unix_s": epoch_s,
            "attached_devices": devices,
            "note": "Exported via Android Storage Access Framework (SAF)",
        })
        .to_string()
    })?;

    tauri::async_runtime::spawn_blocking(move || {
        app.luracs_android()
            .save_file_with_saf(
                "luracs-snapshot.json".to_string(),
                "application/json".to_string(),
                snapshot_json,
            )
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("SAF export task failed: {e}"))?
}

fn parse_index_kind(raw: &str) -> Result<IndexKind, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "spectrum" | "spectra" => Ok(IndexKind::Spectrum),
        "spectrogram" | "spectrograms" => Ok(IndexKind::Spectrogram),
        "roi" | "rois" => Ok(IndexKind::Roi),
        "uniqueinstrument" | "unique_instrument" | "unique" => Ok(IndexKind::UniqueInstrument),
        "genericinstrument" | "generic_instrument" | "generic" => Ok(IndexKind::GenericInstrument),
        other => Err(format!("unknown library item kind: {other}")),
    }
}

fn collect_indexer_items(indexer: &luracs_core::Indexer, kind_label: &str) -> Vec<LibraryItemDto> {
    let mut paths: Vec<PathBuf> = indexer.paths().cloned().collect();
    paths.sort();

    paths
        .into_iter()
        .map(|path| {
            let file_name = path
                .file_name()
                .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
            let stem = path
                .file_stem()
                .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
            let (size_bytes, modified_unix_s) = std::fs::metadata(&path).map_or((0, None), |m| {
                let mtime = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs());
                (m.len(), mtime)
            });

            let item = indexer.get(&path);
            if let Some(xml) = item.and_then(luracs_core::IndexedFile::as_xml) {
                let hdr = xml.get_header();
                let name = if hdr.name.is_empty() {
                    stem
                } else {
                    hdr.name.clone()
                };
                LibraryItemDto {
                    kind: kind_label.to_string(),
                    path: path.to_string_lossy().into_owned(),
                    file_name,
                    name,
                    remark: hdr.remark.clone(),
                    instrument_model: hdr.instrument_model.clone(),
                    instrument_id: hdr.instrument_id.clone(),
                    size_bytes,
                    modified_unix_s,
                    manufacturer: None,
                    detector_type: None,
                    detector_material: None,
                    detector_shape: None,
                    calibration_coefficients: None,
                    resolution_curve: None,
                    efficiency_curve: None,
                }
            } else if let Some(db) = item.and_then(luracs_core::IndexedFile::as_db) {
                let hdr = db.get_header().ok();
                LibraryItemDto {
                    kind: kind_label.to_string(),
                    path: path.to_string_lossy().into_owned(),
                    file_name,
                    name: stem,
                    remark: None,
                    instrument_model: hdr.map(|h| h.device_id),
                    instrument_id: None,
                    size_bytes,
                    modified_unix_s,
                    manufacturer: None,
                    detector_type: None,
                    detector_material: None,
                    detector_shape: None,
                    calibration_coefficients: None,
                    resolution_curve: None,
                    efficiency_curve: None,
                }
            } else {
                LibraryItemDto {
                    kind: kind_label.to_string(),
                    path: path.to_string_lossy().into_owned(),
                    file_name,
                    name: stem,
                    remark: None,
                    instrument_model: None,
                    instrument_id: None,
                    size_bytes,
                    modified_unix_s,
                    manufacturer: None,
                    detector_type: None,
                    detector_material: None,
                    detector_shape: None,
                    calibration_coefficients: None,
                    resolution_curve: None,
                    efficiency_curve: None,
                }
            }
        })
        .collect()
}

fn enrich_instrument_items(items: &mut [LibraryItemDto], lib: &luracs_core::InstrumentLibrary) {
    for item in items.iter_mut() {
        let instr = lib
            .get(&item.path)
            .or_else(|| lib.get_instrument_by_name(&item.name));
        let Some(instr) = instr else { continue };
        match instr {
            Instrument::Unique(u) => {
                item.name = u.name.clone();
                item.instrument_model = Some(u.model.clone());
                item.instrument_id = Some(u.name.clone());
                item.manufacturer = Some(u.manufacturer.clone());
                item.detector_type = Some(u.detector_type.clone());
                item.detector_material = u.detector_material.clone();
                item.detector_shape = u.detector_shape.clone();
                item.remark = Some(u.remark.clone());
                item.calibration_coefficients = u
                    .calibration_coefficients
                    .as_ref()
                    .map(|c| crate::dto::sanitize_f64_vec(c));
                item.resolution_curve = build_resolution_curve(&u.generic);
                item.efficiency_curve = build_efficiency_curve(&u.generic);
            }
            Instrument::Generic(g) => {
                item.name = g.model.clone();
                item.instrument_model = Some(g.model.clone());
                item.manufacturer = Some(g.manufacturer.clone());
                item.detector_type = Some(g.detector_type.clone());
                item.detector_material = g.detector_material.clone();
                item.detector_shape = g.detector_shape.clone();
                item.remark = Some(g.remark.clone());
                item.resolution_curve = build_resolution_curve(g);
                item.efficiency_curve = build_efficiency_curve(g);
            }
        }
    }
}

fn build_resolution_curve(
    g: &luracs_domain::GenericInstrument,
) -> Option<crate::dto::InstrumentCurveDto> {
    let sig = g.resolution_fn?;
    let params = g.resolution_params.as_deref()?;
    let eval_fn = luracs_numerics::calibration::physics_models::resolution::lookup(sig);

    let mut point_x = Vec::new();
    let mut point_y = Vec::new();
    if let (Some(es), Some(fwhms)) = (
        g.resolution_e_points.as_deref(),
        g.resolution_fwhm_points.as_deref(),
    ) {
        for (&e, q) in es.iter().zip(fwhms.iter()) {
            let y = q.value.mean();
            if e.is_finite() && e > 0.0 && y.is_finite() && y >= 0.0 {
                point_x.push(e);
                point_y.push(y);
            }
        }
    }
    let max_e = point_x
        .iter()
        .copied()
        .fold(1500.0_f64, f64::max)
        .max(100.0);
    let min_e = point_x
        .iter()
        .copied()
        .fold(f64::INFINITY, f64::min)
        .clamp(5.0, 20.0);
    let n = 80usize;
    let mut x_kev = Vec::with_capacity(n);
    let mut y = Vec::with_capacity(n);
    for i in 0..n {
        let t = i as f64 / (n - 1) as f64;
        let e = min_e + t * (max_e - min_e);
        if let Ok(v) = eval_fn(e, params)
            && v.is_finite()
            && v >= 0.0
        {
            x_kev.push(e);
            y.push(v);
        }
    }
    if x_kev.len() < 2 && point_x.is_empty() {
        return None;
    }
    Some(crate::dto::InstrumentCurveDto {
        label: format!("{sig:?}"),
        x_kev,
        y,
        point_x_kev: point_x,
        point_y,
    })
}

fn build_efficiency_curve(
    g: &luracs_domain::GenericInstrument,
) -> Option<crate::dto::InstrumentCurveDto> {
    let sig = g.int_efficiency_fn?;
    let param_means: Vec<f64> = g
        .int_efficiency_params
        .as_deref()?
        .iter()
        .map(|q| q.value.mean())
        .collect();
    let eval_fn = luracs_numerics::calibration::physics_models::efficiency::lookup(sig);

    let mut point_x = Vec::new();
    let mut point_y = Vec::new();
    if let (Some(es), Some(effs)) = (
        g.int_efficiency_e_points.as_deref(),
        g.int_efficiency_eff_points.as_deref(),
    ) {
        for (&e, q) in es.iter().zip(effs.iter()) {
            let y = q.value.mean();
            if e.is_finite() && e > 0.0 && y.is_finite() && y >= 0.0 {
                point_x.push(e);
                point_y.push(y);
            }
        }
    }
    let max_e = point_x
        .iter()
        .copied()
        .fold(1500.0_f64, f64::max)
        .max(100.0);
    let min_e = point_x
        .iter()
        .copied()
        .fold(f64::INFINITY, f64::min)
        .clamp(10.0, 30.0);
    let n = 80usize;
    let mut x_kev = Vec::with_capacity(n);
    let mut y = Vec::with_capacity(n);
    for i in 0..n {
        let t = i as f64 / (n - 1) as f64;
        let e = min_e + t * (max_e - min_e);
        if let Ok(v) = eval_fn(e, &param_means)
            && v.is_finite()
            && v >= 0.0
        {
            x_kev.push(e);
            y.push(v);
        }
    }
    if x_kev.len() < 2 && point_x.is_empty() {
        return None;
    }
    Some(crate::dto::InstrumentCurveDto {
        label: format!("{sig:?}"),
        x_kev,
        y,
        point_x_kev: point_x,
        point_y,
    })
}

/// Re-indexes the local data library and returns the full [`LibraryInventoryDto`].
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn list_library_items(state: State<'_, MobileState>) -> Result<LibraryInventoryDto, String> {
    state.execute_commands_now([AppCommand::RunFileIndex])?;
    state.with_core(|core| {
        let io = core.io_manager();
        let fi = &io.file_index;
        let mut unique_instruments =
            collect_indexer_items(&fi.unique_instrument, "uniqueInstrument");
        enrich_instrument_items(&mut unique_instruments, &io.unique_instrument_library);
        let mut generic_instruments =
            collect_indexer_items(&fi.generic_instrument, "genericInstrument");
        enrich_instrument_items(&mut generic_instruments, &io.generic_instrument_library);
        LibraryInventoryDto {
            spectra: collect_indexer_items(&fi.spectrum, "spectrum"),
            spectrograms: collect_indexer_items(&fi.spectrogram, "spectrogram"),
            rois: collect_indexer_items(&fi.roi, "roi"),
            unique_instruments,
            generic_instruments,
        }
    })
}

/// Loads a library spectrum, spectrogram, or ROI set into the active workspace.
///
/// # Errors
///
/// Returns an error message if `kind` is unsupported, reading the file fails, or command execution fails.
#[tauri::command]
pub async fn load_library_item(
    state: State<'_, MobileState>,
    kind: String,
    path: String,
    target: Option<String>,
) -> Result<(), String> {
    let file_path = PathBuf::from(&path);
    let normalized_kind = kind.trim().to_ascii_lowercase();

    match normalized_kind.as_str() {
        "spectrum" => {
            let bundle = tauri::async_runtime::spawn_blocking(move || -> Result<_, String> {
                let parser = XmlParser::open(&file_path, false).map_err(|e| {
                    format!(
                        "failed to read library spectrum {}: {e}",
                        file_path.display()
                    )
                })?;
                Ok(SpectrumImportBundle::from(parser.into_data()))
            })
            .await
            .map_err(|e| format!("library spectrum load task failed: {e}"))??;

            let options = state.with_core(|core| {
                let s = core.settings.read_settings();
                ImportOptions {
                    load_calibration_from_instrument: s.importing.load_calibration,
                    load_instrument_on_import: s.importing.load_instrument,
                    load_rois_on_import: s.importing.load_rois,
                    source: ImportSource::Library,
                    view_mode: if s.plotting.tabbed_spectrum_view {
                        SpectrumViewMode::Tabbed
                    } else {
                        SpectrumViewMode::Combined
                    },
                }
            })?;

            state.execute_commands_now([AppCommand::LoadLibrarySpectrum {
                bundle: Box::new(bundle),
                options,
            }])
        }
        "spectrogram" => {
            let name = file_path
                .file_stem()
                .and_then(|s| s.to_str())
                .ok_or_else(|| format!("invalid spectrogram DB path: {path}"))?
                .to_string();
            let library_dir = file_path
                .parent()
                .ok_or_else(|| format!("invalid spectrogram parent dir: {path}"))?
                .to_path_buf();
            let config = state.with_core(|core| {
                let s = core.settings.read_settings();
                SpectrogramConfig {
                    deque_length: s.spectrogram.history_length,
                    map_save_extra_gps_data: s.gps.save_extra_gps_data,
                    map_save_extra_measurement_time_data: s.gps.save_extra_measurement_time_data,
                }
            })?;

            state.execute_commands_now([AppCommand::LoadLibrarySpectrogram {
                name,
                library_dir,
                config,
            }])
        }
        "roi" | "rois" => {
            let mut rois = tauri::async_runtime::spawn_blocking(move || -> Result<_, String> {
                let parser = XmlParser::open(&file_path, false).map_err(|e| {
                    format!(
                        "failed to read ROI library file {}: {e}",
                        file_path.display()
                    )
                })?;
                Ok(parser.get_rois().to_vec())
            })
            .await
            .map_err(|e| format!("ROI load task failed: {e}"))??;

            if target
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case("spectrogram"))
            {
                state.execute_commands_now([AppCommand::LoadRoisToSpectrogram(rois)])
            } else {
                if let Some(owner) =
                    target.filter(|t| !t.is_empty() && !t.eq_ignore_ascii_case("spectrum"))
                {
                    for r in &mut rois {
                        r.owner_spectrum = Some(owner.clone());
                    }
                }
                state.execute_commands_now([AppCommand::LoadRoisToSpectrum(rois)])
            }
        }
        other => Err(format!("unsupported loadLibraryItem kind: {other}")),
    }
}

/// Updates metadata (name, remark, calibration) on a saved library spectrum XML file.
///
/// # Errors
///
/// Returns an error message if the XML file cannot be parsed or lacks foreground data,
/// or command execution fails.
#[tauri::command]
pub async fn update_library_spectrum(
    state: State<'_, MobileState>,
    request: UpdateLibrarySpectrumRequestDto,
) -> Result<(), String> {
    let old_path = PathBuf::from(&request.path);
    let old_clone = old_path.clone();
    let updated_spec = tauri::async_runtime::spawn_blocking(move || -> Result<_, String> {
        let parser = XmlParser::open(&old_clone, false)
            .map_err(|e| format!("failed to open {}: {e}", old_clone.display()))?;
        let mut spec = parser
            .get_spectrum()
            .ok_or_else(|| "library spectrum XML contains no foreground data".to_string())?;
        if let Some(name) = request.name.filter(|s| !s.trim().is_empty()) {
            spec.name = name.trim().to_string();
        }
        if let Some(remark) = request.remark {
            spec.remark = remark;
        }
        if let Some(coeffs) = request.calibration_coefficients {
            spec.apply_calibration(coeffs);
        }
        Ok(spec)
    })
    .await
    .map_err(|e| format!("update library spectrum task failed: {e}"))??;

    state.execute_commands_now([AppCommand::UpdateLibrarySpectrum {
        old_path,
        spectrum: Box::new(updated_spec),
    }])
}

/// Renames a saved library spectrogram SQLite `.db` file.
///
/// # Errors
///
/// Returns an error message if `old_path` has no parent directory or command execution fails.
#[tauri::command]
pub fn rename_library_spectrogram(
    state: State<'_, MobileState>,
    old_path: String,
    new_name: String,
) -> Result<(), String> {
    let old = PathBuf::from(&old_path);
    let parent = old
        .parent()
        .ok_or_else(|| format!("invalid spectrogram path: {old_path}"))?;
    let safe_file = sanitize_export_filename(new_name.trim(), "spectrogram", "db");
    let new_path = parent.join(safe_file);

    state.execute_commands_now([AppCommand::RenameLibrarySpectrogram {
        old_path: old,
        new_path,
    }])
}

/// Updates the name and/or ROI contents of a saved library ROI XML file.
///
/// # Errors
///
/// Returns an error message if `name` is empty, the source spectrum or file cannot be read,
/// or command execution fails.
#[tauri::command]
pub async fn update_library_rois(
    state: State<'_, MobileState>,
    request: UpdateLibraryRoisRequestDto,
) -> Result<(), String> {
    if request.name.trim().is_empty() {
        return Err("ROI set name must not be empty".to_string());
    }
    let old_path = PathBuf::from(&request.path);

    let rois = if let Some(spec_name) = request.source_spectrum.as_deref().filter(|s| !s.is_empty())
    {
        state.with_core(|core| {
            core.spectrum_manager()
                .get_spectrum(spec_name)
                .map(|s| s.rois.values().cloned().collect::<Vec<_>>())
                .ok_or_else(|| format!("spectrum '{spec_name}' not found"))
        })??
    } else {
        let p = old_path.clone();
        tauri::async_runtime::spawn_blocking(move || -> Result<_, String> {
            let parser = XmlParser::open(&p, false)
                .map_err(|e| format!("failed to read {}: {e}", p.display()))?;
            Ok(parser.get_rois().to_vec())
        })
        .await
        .map_err(|e| format!("read ROI library task failed: {e}"))??
    };

    state.execute_commands_now([AppCommand::UpdateLibraryRois {
        old_path,
        name: request.name.trim().to_string(),
        rois,
    }])
}

/// Creates or updates a unique or generic instrument definition in the local library.
///
/// # Errors
///
/// Returns an error message if `model` (or `name` for unique instruments) is empty
/// or command execution fails.
#[tauri::command]
pub fn save_library_instrument(
    state: State<'_, MobileState>,
    request: SaveLibraryInstrumentRequestDto,
) -> Result<(), String> {
    if request.model.trim().is_empty() {
        return Err("instrument model must not be empty".to_string());
    }
    let generic = GenericInstrument {
        model: request.model.trim().to_string(),
        manufacturer: request.manufacturer,
        detector_type: request.detector_type,
        detector_material: request.detector_material,
        detector_shape: request.detector_shape,
        remark: request.remark,
        ..Default::default()
    };

    let instrument = if request.is_unique {
        let name = request
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "unique instrument name must not be empty".to_string())?
            .to_string();
        let mut unique = UniqueInstrument::from_template(name, &generic);
        if let Some(coeffs) = request.calibration_coefficients {
            unique.calibration_poly_order = Some(coeffs.len().saturating_sub(1) as u32);
            unique.calibration_coefficients = Some(coeffs);
        }
        Instrument::Unique(unique)
    } else {
        Instrument::Generic(generic)
    };

    let resolved_old_key = match request.old_key {
        Some(ref raw_key) if !raw_key.trim().is_empty() => {
            let trimmed = raw_key.trim().to_string();
            state.with_core(|core| {
                let lib = if request.is_unique {
                    &core.io_manager().unique_instrument_library
                } else {
                    &core.io_manager().generic_instrument_library
                };
                if lib.contains(&trimmed) {
                    Some(trimmed)
                } else {
                    lib.get_key_by_name(&trimmed).cloned().or(Some(trimmed))
                }
            })?
        }
        _ => None,
    };

    state.execute_commands_now([AppCommand::SaveLibraryInstrument {
        old_key: resolved_old_key,
        instrument: Box::new(instrument),
    }])
}

/// Deletes one or more items from the local data library.
///
/// # Errors
///
/// Returns an error message if any item `kind` is unknown or command execution fails.
#[tauri::command]
pub fn delete_library_items(
    state: State<'_, MobileState>,
    items: Vec<DeleteLibraryItemRequestDto>,
) -> Result<(), String> {
    let mut cmds = Vec::with_capacity(items.len());
    for item in items {
        let kind = parse_index_kind(&item.kind)?;
        let resolved_instrument_key = match kind {
            IndexKind::UniqueInstrument | IndexKind::GenericInstrument => {
                let candidate = item.instrument_key.as_deref().unwrap_or(&item.path);
                state.with_core(|core| {
                    let lib = if kind == IndexKind::UniqueInstrument {
                        &core.io_manager().unique_instrument_library
                    } else {
                        &core.io_manager().generic_instrument_library
                    };
                    if lib.contains(&item.path) {
                        Some(item.path.clone())
                    } else if lib.contains(candidate) {
                        Some(candidate.to_string())
                    } else {
                        lib.get_key_by_name(candidate)
                            .cloned()
                            .or_else(|| Some(item.path.clone()))
                    }
                })?
            }
            _ => item.instrument_key,
        };
        cmds.push(AppCommand::DeleteLibraryFile {
            kind,
            path: PathBuf::from(item.path),
            instrument_key: resolved_instrument_key,
        });
    }
    if !cmds.is_empty() {
        state.execute_commands_now(cmds)?;
    }
    Ok(())
}

/// Opens the Android SAF multi-file picker and imports selected spectrum/library files into `AppCore`.
///
/// Returns an empty vector if the user cancels the picker.
///
/// # Errors
///
/// Returns an error message if SAF picking or `AppCore` import fails.
#[tauri::command]
pub async fn import_files_via_saf(
    app: AppHandle,
    state: State<'_, MobileState>,
    mime_types: Option<Vec<String>>,
) -> Result<Vec<ImportedSafFile>, String> {
    let mimes = mime_types.unwrap_or_else(|| vec!["*/*".to_string()]);
    let picked = tauri::async_runtime::spawn_blocking(move || {
        app.luracs_android()
            .pick_multiple_files(mimes)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("SAF file picker task failed: {e}"))?;

    let files = match picked {
        Ok(f) => f,
        Err(e) if crate::commands::is_saf_cancelled_error(&e) => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };

    if !files.is_empty() {
        let paths: Vec<PathBuf> = files.iter().map(|f| PathBuf::from(&f.local_path)).collect();
        state.execute_commands_now([AppCommand::ImportPaths { paths }])?;
    }
    Ok(files)
}

/// Opens the Android SAF picker for a library `.zip` archive and imports it into `AppCore`.
///
/// Returns `Ok(None)` if the user cancels the picker.
///
/// # Errors
///
/// Returns an error message if SAF picking or library import fails.
#[tauri::command]
pub async fn import_library_zip_via_saf(
    app: AppHandle,
    state: State<'_, MobileState>,
) -> Result<Option<ImportedSafFile>, String> {
    let picked = tauri::async_runtime::spawn_blocking(move || {
        app.luracs_android()
            .pick_multiple_files(vec![
                "application/zip".to_string(),
                "application/octet-stream".to_string(),
                "*/*".to_string(),
            ])
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("SAF library zip picker failed: {e}"))?;

    let files = match picked {
        Ok(f) => f,
        Err(e) if crate::commands::is_saf_cancelled_error(&e) => return Ok(None),
        Err(e) => return Err(e),
    };

    let Some(first) = files.into_iter().next() else {
        return Ok(None);
    };
    let zip_path = PathBuf::from(&first.local_path);
    state.execute_commands_now([
        AppCommand::ImportDataLibrary { zip_path },
        AppCommand::RunFileIndex,
    ])?;
    Ok(Some(first))
}

/// Exports selected library items in the requested format (`xml`, `n42`, `db`, `csv`, `xlsx`) via SAF or Share Sheet.
///
/// # Errors
///
/// Returns an error message if `paths` is empty, `kind`/`format` is unsupported,
/// conversion fails, or delivery fails.
#[tauri::command]
pub async fn export_library_items(
    app: AppHandle,
    state: State<'_, MobileState>,
    request: ExportLibraryItemsRequestDto,
) -> Result<ExportResultDto, String> {
    if request.paths.is_empty() {
        return Err("no library items selected for export".to_string());
    }
    let kind = parse_index_kind(&request.kind)?;
    let fmt = request
        .format
        .as_deref()
        .unwrap_or(match kind {
            IndexKind::Spectrogram => "db",
            _ => "xml",
        })
        .trim()
        .to_ascii_lowercase();

    let export_dir = staging_export_dir(state.app_data_dir())?;
    let src_paths: Vec<PathBuf> = request.paths.into_iter().map(PathBuf::from).collect();
    let export_spec_data = request.export_spectrum_data;
    let fmt_clone = fmt.clone();

    let staged = tauri::async_runtime::spawn_blocking(move || -> Result<Vec<PathBuf>, String> {
        let mut out_files = Vec::with_capacity(src_paths.len());
        for src in &src_paths {
            let stem = src
                .file_stem()
                .map_or_else(|| "item".to_string(), |s| s.to_string_lossy().into_owned());
            match (kind, fmt_clone.as_str()) {
                (_, "xml") | (IndexKind::Spectrogram, "db") => {
                    let ext = if kind == IndexKind::Spectrogram {
                        "db"
                    } else {
                        "xml"
                    };
                    let dst = export_dir.join(sanitize_export_filename(&stem, "item", ext));
                    std::fs::copy(src, &dst).map_err(|e| {
                        format!("failed to copy {} to export staging: {e}", src.display())
                    })?;
                    out_files.push(dst);
                }
                (IndexKind::Spectrum, "csv") => {
                    let parser = XmlParser::open(src, false)
                        .map_err(|e| format!("failed to parse {}: {e}", src.display()))?;
                    let spec = parser.get_spectrum().ok_or_else(|| {
                        format!("spectrum {} has no foreground data", src.display())
                    })?;
                    let dst = export_dir.join(sanitize_export_filename(&stem, "spectrum", "csv"));
                    csv_export::spectrum(&spec, &dst)
                        .map_err(|e| format!("CSV export failed: {e}"))?;
                    out_files.push(dst);
                }
                (IndexKind::Spectrum, "xlsx") => {
                    let parser = XmlParser::open(src, false)
                        .map_err(|e| format!("failed to parse {}: {e}", src.display()))?;
                    let spec = parser.get_spectrum().ok_or_else(|| {
                        format!("spectrum {} has no foreground data", src.display())
                    })?;
                    let dst = export_dir.join(sanitize_export_filename(&stem, "spectrum", "xlsx"));
                    xlsx_export::spectrum(&spec, &dst)
                        .map_err(|e| format!("XLSX export failed: {e}"))?;
                    out_files.push(dst);
                }
                (IndexKind::Roi, "xlsx") => {
                    let parser = XmlParser::open(src, false)
                        .map_err(|e| format!("failed to parse {}: {e}", src.display()))?;
                    let rois = parser.get_rois();
                    let dst = export_dir.join(sanitize_export_filename(&stem, "rois", "xlsx"));
                    xlsx_export::rois(rois, &dst)
                        .map_err(|e| format!("ROI XLSX export failed: {e}"))?;
                    out_files.push(dst);
                }
                (IndexKind::Spectrogram, "xlsx") => {
                    let parser = DbParser::open(src)
                        .map_err(|e| format!("failed to open {}: {e}", src.display()))?;
                    let dst =
                        export_dir.join(sanitize_export_filename(&stem, "spectrogram", "xlsx"));
                    DbWriter::export_full_xlsx(&parser, &dst, export_spec_data)
                        .map_err(|e| format!("spectrogram XLSX export failed: {e}"))?;
                    out_files.push(dst);
                }
                (IndexKind::Spectrum, "n42") => {
                    let parser = XmlParser::open(src, false)
                        .map_err(|e| format!("failed to parse {}: {e}", src.display()))?;
                    let spec = parser.get_spectrum().ok_or_else(|| {
                        format!("spectrum {} has no foreground data", src.display())
                    })?;
                    let dst = export_dir.join(sanitize_export_filename(&stem, "spectrum", "n42"));
                    write_n42_file(&spec, &dst).map_err(|e| format!("N42 export failed: {e}"))?;
                    out_files.push(dst);
                }
                _ => {
                    return Err(format!(
                        "unsupported export format '{fmt_clone}' for {kind:?}"
                    ));
                }
            }
        }
        Ok(out_files)
    })
    .await
    .map_err(|e| format!("library export task failed: {e}"))??;

    let mime = match fmt.as_str() {
        "csv" => "text/csv",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "xml" | "n42" => "application/xml",
        _ => "*/*",
    };
    deliver_staged_files(
        app,
        staged,
        mime.to_string(),
        "Share LuRaCs Library Items".to_string(),
        request.mode.unwrap_or(ExportModeDto::Saf),
    )
    .await
}

/// Compresses the entire local data library into a `.zip` archive and delivers it via SAF or Share Sheet.
///
/// # Errors
///
/// Returns an error message if zipping the library or SAF/share delivery fails.
#[tauri::command]
pub async fn export_full_library_zip(
    app: AppHandle,
    state: State<'_, MobileState>,
    mode: Option<ExportModeDto>,
) -> Result<ExportResultDto, String> {
    let appdata = state.with_core(|core| core.settings.read_settings().paths.appdata.clone())?;
    let export_dir = staging_export_dir(state.app_data_dir())?;
    let ts = luracs_domain::datetime::now().strftime("%Y-%m-%d_%H-%M-%S");
    let zip_path = export_dir.join(format!("luracs-library-{ts}.zip"));

    let zip_clone = zip_path.clone();
    tauri::async_runtime::spawn_blocking(move || {
        luracs_io::zip_library(&appdata, &zip_clone)
            .map_err(|e| format!("failed to zip data library: {e}"))
    })
    .await
    .map_err(|e| format!("library zip task failed: {e}"))??;

    deliver_staged_files(
        app,
        vec![zip_path],
        "application/zip".to_string(),
        "Share LuRaCs Data Library".to_string(),
        mode.unwrap_or(ExportModeDto::Saf),
    )
    .await
}

/// Deletes a local `PMTiles` archive by filename, returning `true` if it existed.
///
/// # Errors
///
/// Returns an error message if `name` fails safe-filename validation or file deletion fails.
#[tauri::command]
pub fn delete_local_pmtiles(state: State<'_, MobileState>, name: String) -> Result<bool, String> {
    let path = resolve_safe_filename(state.pmtiles_dir(), &name)?;
    if !path.exists() {
        return Ok(false);
    }
    std::fs::remove_file(&path)
        .map_err(|e| format!("failed to delete PMTiles archive '{name}': {e}"))?;
    Ok(true)
}

/// Probes the `PMTiles` v3 header of a local archive in `<app_data_dir>/pmtiles/`.
///
/// # Errors
///
/// Returns an error message if `name` fails validation or header probing fails.
#[tauri::command]
pub fn probe_pmtiles_header(
    state: State<'_, MobileState>,
    name: String,
) -> Result<PmtilesHeaderInfoDto, String> {
    let path = resolve_safe_filename(state.pmtiles_dir(), &name)?;
    probe_pmtiles_file(&path, &name)
}

/// Builds a `GeoJSON` `FeatureCollection` of `Point` features from radiation survey `points`.
pub fn build_geojson_from_points(points: &[TrackPointDto]) -> Value {
    let mut features = Vec::with_capacity(points.len());
    for pt in points {
        if !pt.longitude.is_finite() || !pt.latitude.is_finite() {
            continue;
        }
        let mut props = serde_json::Map::new();
        props.insert("timestamp".into(), json!(finite_or(pt.timestamp, 0.0)));
        if let Some(cps) = pt.count_rate.and_then(finite_opt) {
            props.insert("count_rate".into(), json!(cps));
        }
        if let Some(dr) = pt.dose_rate.and_then(finite_opt) {
            props.insert("dose_rate".into(), json!(dr));
        }
        for (tag, val) in &pt.roi_counts {
            if let Some(v) = (*val).and_then(finite_opt) {
                props.insert(tag.clone(), json!(v));
            }
        }
        features.push(json!({
            "type": "Feature",
            "geometry": {
                "type": "Point",
                "coordinates": [pt.longitude, pt.latitude],
            },
            "properties": props,
        }));
    }
    json!({
        "type": "FeatureCollection",
        "features": features,
    })
}

/// Parses a `.geojson`, `.rctrk`, `.csv`, `.tsv`, or `.json` radiation survey track file into a [`MapTrackDto`].
///
/// # Errors
///
/// Returns an error message if the file cannot be read, has an unsupported extension,
/// or contains no valid track points.
pub fn parse_track_file(path: &Path) -> Result<MapTrackDto, String> {
    let content = std::fs::read_to_string(path)
        .map_err(|e| format!("failed to read track file {}: {e}", path.display()))?;
    let name = path
        .file_stem()
        .map_or_else(|| "Track".to_string(), |s| s.to_string_lossy().into_owned());
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let points = if ext == "geojson" || (ext == "json" && content.contains("\"FeatureCollection\""))
    {
        parse_geojson_points(&content)?
    } else if matches!(ext.as_str(), "rctrk" | "csv" | "tsv" | "json") {
        parse_rctrk_points(&content)?
    } else {
        return Err(format!("unsupported track file extension: .{ext}"));
    };

    let geojson = build_geojson_from_points(&points);
    Ok(MapTrackDto {
        name,
        points,
        geojson,
    })
}

fn parse_geojson_points(content: &str) -> Result<Vec<TrackPointDto>, String> {
    let root: Value = serde_json::from_str(content).map_err(|e| format!("invalid GeoJSON: {e}"))?;
    let features = root
        .get("features")
        .and_then(Value::as_array)
        .ok_or_else(|| "GeoJSON missing 'features' array".to_string())?;

    let mut points = Vec::with_capacity(features.len());
    for feat in features {
        let coords = feat
            .get("geometry")
            .and_then(|g| g.get("coordinates"))
            .and_then(Value::as_array);
        let (Some(lon), Some(lat)) = (
            coords
                .and_then(|c| c.first())
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite()),
            coords
                .and_then(|c| c.get(1))
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite()),
        ) else {
            continue;
        };

        let props = feat.get("properties").and_then(Value::as_object);
        let timestamp = props
            .and_then(|p| p.get("timestamp"))
            .and_then(Value::as_f64)
            .map_or(0.0, |v| finite_or(v, 0.0));
        let count_rate = props
            .and_then(|p| p.get("count_rate").or_else(|| p.get("cps")))
            .and_then(Value::as_f64)
            .and_then(finite_opt);
        let dose_rate = props
            .and_then(|p| p.get("dose_rate").or_else(|| p.get("dr")))
            .and_then(Value::as_f64)
            .and_then(finite_opt);

        let mut roi_counts = HashMap::new();
        if let Some(p) = props {
            for (k, v) in p {
                if !matches!(
                    k.as_str(),
                    "timestamp" | "count_rate" | "cps" | "dose_rate" | "dr"
                ) && let Some(num) = v.as_f64().and_then(finite_opt)
                {
                    roi_counts.insert(k.clone(), Some(num));
                }
            }
        }

        points.push(TrackPointDto {
            timestamp,
            longitude: lon,
            latitude: lat,
            count_rate,
            dose_rate,
            roi_counts,
        });
    }
    Ok(points)
}

fn parse_rctrk_points(content: &str) -> Result<Vec<TrackPointDto>, String> {
    if content.trim_start().starts_with('{') {
        let root: Value =
            serde_json::from_str(content).map_err(|e| format!("invalid .rctrk JSON: {e}"))?;
        let markers = root
            .get("markers")
            .and_then(Value::as_array)
            .ok_or_else(|| "no valid track points found in .rctrk file".to_string())?;

        let mut pts = Vec::with_capacity(markers.len());
        for m in markers {
            let (Some(lat), Some(lon)) = (
                m.get("lat").and_then(Value::as_f64),
                m.get("lon").and_then(Value::as_f64),
            ) else {
                continue;
            };
            if !lat.is_finite() || !lon.is_finite() || (lat == 0.0 && lon == 0.0) {
                continue;
            }
            let dr = m.get("doseRate").and_then(Value::as_f64);
            let cps = m.get("countRate").and_then(Value::as_f64);
            if dr.is_some_and(|v| v < 0.0) || cps.is_some_and(|v| v < 0.0) {
                continue;
            }
            let ts = m
                .get("date")
                .and_then(Value::as_f64)
                .map_or(0.0, |v| finite_or(v, 0.0));
            pts.push(TrackPointDto {
                timestamp: ts,
                longitude: lon,
                latitude: lat,
                count_rate: cps.and_then(finite_opt),
                dose_rate: dr.and_then(finite_opt),
                roi_counts: HashMap::new(),
            });
        }
        if pts.is_empty() {
            return Err("no valid track points found in .rctrk file".to_string());
        }
        pts.sort_by(|a, b| a.timestamp.total_cmp(&b.timestamp));
        return Ok(pts);
    }

    #[derive(Clone, Copy)]
    struct RctrkLayout {
        ts: usize,
        time: Option<usize>,
        lat: usize,
        lon: usize,
        dr: usize,
        cps: Option<usize>,
        min_cols: usize,
    }

    fn layout_from_header(cols: &[&str]) -> Option<RctrkLayout> {
        let mut ts = None;
        let mut time = None;
        let mut lat = None;
        let mut lon = None;
        let mut dr = None;
        let mut cps = None;
        for (idx, col) in cols.iter().enumerate() {
            match col.to_ascii_lowercase().as_str() {
                "timestamp" => ts = Some(idx),
                "time" => time = Some(idx),
                "latitude" | "lat" => lat = Some(idx),
                "longitude" | "lon" => lon = Some(idx),
                "doserate" | "dose_rate" => dr = Some(idx),
                "countrate" | "count_rate" | "cps" => cps = Some(idx),
                _ => {}
            }
        }
        let (lat, lon) = (lat?, lon?);
        let min_cols = [Some(lat), Some(lon), dr, cps]
            .into_iter()
            .flatten()
            .max()
            .map_or(0, |m| m + 1);
        Some(RctrkLayout {
            ts: ts.unwrap_or(0),
            time,
            lat,
            lon,
            dr: dr.unwrap_or(lat + 2),
            cps,
            min_cols,
        })
    }

    fn parse_rctrk_timestamp(ts_col: Option<&str>, time_col: Option<&str>) -> f64 {
        // NOTE: RadiaCode `.rctrk` exports timestamps as Windows FILETIME (100-ns ticks
        // since 1601-01-01, > 1e16); smaller values are already Unix seconds.
        const FILETIME_UNIX_DIFF_SECS: f64 = 11_644_473_600.0;
        if let Some(ts) = ts_col
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|v| v.is_finite())
        {
            return if ts > 1e16 {
                (ts / 10_000_000.0) - FILETIME_UNIX_DIFF_SECS
            } else {
                ts
            };
        }
        // NOTE: Interpret the zone-less `Time` column as UTC.
        if let Some(dt) = time_col.and_then(luracs_domain::datetime::parse_lenient) {
            return dt.timestamp().as_second() as f64;
        }
        0.0
    }

    let mut pts = Vec::new();
    let mut header_layout: Option<RctrkLayout> = None;

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("Track:") {
            continue;
        }
        let sep = if trimmed.contains('\t') { '\t' } else { ',' };
        let cols: Vec<&str> = trimmed.split(sep).map(str::trim).collect();

        if header_layout.is_none()
            && let Some(layout) = layout_from_header(&cols)
        {
            header_layout = Some(layout);
            continue;
        }
        if trimmed.starts_with("Timestamp") {
            continue;
        }

        let layout = header_layout.unwrap_or_else(|| {
            if cols.len() >= 7
                && cols[1].parse::<f64>().is_err()
                && cols[2].parse::<f64>().is_ok()
                && cols[3].parse::<f64>().is_ok()
            {
                RctrkLayout {
                    ts: 0,
                    time: Some(1),
                    lat: 2,
                    lon: 3,
                    dr: 5,
                    cps: Some(6),
                    min_cols: 7,
                }
            } else {
                RctrkLayout {
                    ts: 0,
                    time: None,
                    lat: 1,
                    lon: 2,
                    dr: 3,
                    cps: Some(4),
                    min_cols: 4,
                }
            }
        });

        if cols.len() < layout.min_cols {
            continue;
        }
        let Ok(lat) = cols[layout.lat].parse::<f64>() else {
            continue;
        };
        let Ok(lon) = cols[layout.lon].parse::<f64>() else {
            continue;
        };
        if !lat.is_finite() || !lon.is_finite() || (lat == 0.0 && lon == 0.0) {
            continue;
        }
        let dr = cols.get(layout.dr).and_then(|s| s.parse::<f64>().ok());
        let cps = layout
            .cps
            .and_then(|i| cols.get(i))
            .and_then(|s| s.parse::<f64>().ok());
        if dr.is_some_and(|v| v < 0.0) || cps.is_some_and(|v| v < 0.0) {
            continue;
        }
        let ts = parse_rctrk_timestamp(
            cols.get(layout.ts).copied(),
            layout.time.and_then(|i| cols.get(i)).copied(),
        );

        pts.push(TrackPointDto {
            timestamp: ts,
            longitude: lon,
            latitude: lat,
            count_rate: cps.and_then(finite_opt),
            dose_rate: dr.and_then(finite_opt),
            roi_counts: HashMap::new(),
        });
    }

    if pts.is_empty() {
        return Err("no valid track points found in track file".to_string());
    }
    Ok(pts)
}

/// Opens the Android SAF picker and parses a radiation survey track file into a [`MapTrackDto`].
///
/// Returns `Ok(None)` if the user cancels the picker.
///
/// # Errors
///
/// Returns an error message if SAF picking or track parsing fails.
#[tauri::command]
pub async fn import_track_via_saf(app: AppHandle) -> Result<Option<MapTrackDto>, String> {
    let picked = tauri::async_runtime::spawn_blocking(move || {
        app.luracs_android()
            .pick_multiple_files(vec!["*/*".to_string()])
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("SAF track pick task failed: {e}"))?;

    let files = match picked {
        Ok(f) => f,
        Err(e) if crate::commands::is_saf_cancelled_error(&e) => return Ok(None),
        Err(e) => return Err(e),
    };

    let Some(first) = files.into_iter().next() else {
        return Ok(None);
    };
    let path = PathBuf::from(&first.local_path);
    let track = tauri::async_runtime::spawn_blocking(move || parse_track_file(&path))
        .await
        .map_err(|e| format!("track parse task failed: {e}"))??;
    Ok(Some(track))
}

/// Exports survey track points (or an active spectrogram's GPS buffer) as `GeoJSON` via SAF or Share Sheet.
///
/// # Errors
///
/// Returns an error message if neither `points` nor a valid `db_name` is provided,
/// serialization/staging fails, or SAF/share delivery fails.
#[tauri::command]
pub async fn export_track_geojson(
    app: AppHandle,
    state: State<'_, MobileState>,
    db_name: Option<String>,
    points: Option<Vec<TrackPointDto>>,
    file_name: Option<String>,
    mode: Option<ExportModeDto>,
) -> Result<ExportResultDto, String> {
    let resolved_points = if let Some(pts) = points {
        pts
    } else if let Some(name) = db_name.as_deref()
        && let Some(snap) = state.cached_spectrogram_snapshot(name)
    {
        let mut pts = Vec::new();
        for i in 0..snap.timestamp_deque.len() {
            if let Some(Some(gps)) = snap.gps_queue.get(i)
                && gps.valid
                && let (Some(lon), Some(lat)) = (
                    gps.longitude.and_then(finite_opt),
                    gps.latitude.and_then(finite_opt),
                )
            {
                pts.push(TrackPointDto {
                    timestamp: finite_or(snap.timestamp_deque[i], 0.0),
                    longitude: lon,
                    latitude: lat,
                    count_rate: snap.count_rate_queue.get(i).copied().and_then(finite_opt),
                    dose_rate: snap.dose_rate_queue.get(i).copied().and_then(finite_opt),
                    roi_counts: HashMap::new(),
                });
            }
        }
        pts
    } else {
        return Err("either points or an active spectrogram dbName must be provided".to_string());
    };

    let geojson = build_geojson_from_points(&resolved_points);
    let serialized = serde_json::to_string_pretty(&geojson)
        .map_err(|e| format!("failed to serialize GeoJSON: {e}"))?;

    let export_dir = staging_export_dir(state.app_data_dir())?;
    let default_stem = db_name.as_deref().unwrap_or("radiation-track");
    let raw_name = file_name.as_deref().unwrap_or(default_stem);
    let safe_name = sanitize_export_filename(raw_name, "radiation-track", "geojson");
    let staged_path = export_dir.join(&safe_name);

    let staged_clone = staged_path.clone();
    tauri::async_runtime::spawn_blocking(move || {
        std::fs::write(&staged_clone, serialized)
            .map_err(|e| format!("failed to write {}: {e}", staged_clone.display()))
    })
    .await
    .map_err(|e| format!("GeoJSON write task failed: {e}"))??;

    deliver_staged_files(
        app,
        vec![staged_path],
        "application/geo+json".to_string(),
        format!("Share {safe_name}"),
        mode.unwrap_or(ExportModeDto::Saf),
    )
    .await
}

fn compute_kriging_sync(
    points: &[TrackPointDto],
    use_cps: bool,
    rows: usize,
    cols: usize,
) -> Result<Option<crate::dto::SpatialKrigingGridDto>, String> {
    let samples: Vec<luracs_core::SpatialSample> = points
        .iter()
        .filter_map(|pt| {
            let val = if use_cps {
                pt.count_rate.or(pt.dose_rate)
            } else {
                pt.dose_rate.or(pt.count_rate)
            }?;
            (pt.latitude.is_finite() && pt.longitude.is_finite() && val.is_finite()).then_some(
                luracs_core::SpatialSample {
                    lat: pt.latitude,
                    lon: pt.longitude,
                    value: val,
                },
            )
        })
        .collect();
    if samples.len() < 3 {
        return Ok(None);
    }
    let cfg = luracs_core::SpatialKrigingConfig {
        grid_rows: rows.clamp(6, 96),
        grid_cols: cols.clamp(6, 96),
        ..Default::default()
    };
    match luracs_core::fit_spatial_kriging(&samples, &cfg) {
        Ok(grid) => Ok(Some(grid.into())),
        Err(luracs_core::SpatialKrigingError::NotEnoughPoints(_)) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// Fits a 2D Universal Kriging (`rslmfit::gp`) surface and $1\sigma$ uncertainty grid to `points`.
///
/// Returns `Ok(None)` when fewer than 3 distinct georeferenced observations exist.
///
/// # Errors
///
/// Returns an error message if background task execution or GP factorization fails.
#[tauri::command]
pub async fn compute_track_kriging(
    points: Vec<TrackPointDto>,
    metric: Option<String>,
    rows: Option<usize>,
    cols: Option<usize>,
) -> Result<Option<crate::dto::SpatialKrigingGridDto>, String> {
    let use_cps = metric
        .as_deref()
        .is_some_and(|m| m.eq_ignore_ascii_case("cps") || m.eq_ignore_ascii_case("count_rate"));
    let r = rows.unwrap_or(28);
    let c = cols.unwrap_or(28);
    tauri::async_runtime::spawn_blocking(move || compute_kriging_sync(&points, use_cps, r, c))
        .await
        .map_err(|e| format!("Kriging task failed: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_track_file_supports_geojson_rctrk_json_and_csv_round_trip() {
        let dir =
            std::env::temp_dir().join(format!("luracs_mobile_track_test_{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();

        let csv_path = dir.join("survey.csv");
        std::fs::write(
            &csv_path,
            "Timestamp,Latitude,Longitude,DoseRate,CountRate\n\
             1700000001,55.6761,12.5683,0.092,28.5\n\
             1700000002,55.6762,12.5685,0.115,34.0\n",
        )
        .unwrap();

        let csv_track = parse_track_file(&csv_path).unwrap();
        assert_eq!(csv_track.points.len(), 2);
        assert!((csv_track.points[0].latitude - 55.6761).abs() < 1e-6);
        assert_eq!(csv_track.points[1].count_rate, Some(34.0));

        let geo_path = dir.join("roundtrip.geojson");
        std::fs::write(
            &geo_path,
            serde_json::to_string_pretty(&csv_track.geojson).unwrap(),
        )
        .unwrap();
        let geo_track = parse_track_file(&geo_path).unwrap();
        assert_eq!(geo_track.points.len(), 2);
        assert!((geo_track.points[1].dose_rate.unwrap() - 0.115).abs() < 1e-9);

        let rctrk_path = dir.join("radiacode.rctrk");
        std::fs::write(
            &rctrk_path,
            r#"{"markers":[{"date":1700000010.0,"lat":55.68,"lon":12.57,"doseRate":0.08,"countRate":22.0}]}"#,
        )
        .unwrap();
        let rc_track = parse_track_file(&rctrk_path).unwrap();
        assert_eq!(rc_track.points.len(), 1);
        assert!((rc_track.points[0].longitude - 12.57).abs() < 1e-6);

        let krig_pts: Vec<TrackPointDto> = (0..16)
            .map(|i| TrackPointDto {
                timestamp: 1_700_000_000.0 + f64::from(i),
                latitude: (f64::from(i / 4)).mul_add(0.0003, 55.6761),
                longitude: (f64::from(i % 4)).mul_add(0.0004, 12.5683),
                count_rate: Some(25.0 + f64::from(i) * 3.0),
                dose_rate: Some(0.08 + f64::from(i) * 0.015),
                roi_counts: HashMap::new(),
            })
            .collect();
        let grid = compute_kriging_sync(&krig_pts, false, 16, 16)
            .unwrap()
            .expect("Kriging grid");
        assert_eq!(grid.mean.len(), 16 * 16);
        assert_eq!(grid.stderr.len(), 16 * 16);

        drop(std::fs::remove_dir_all(&dir));
    }
}
