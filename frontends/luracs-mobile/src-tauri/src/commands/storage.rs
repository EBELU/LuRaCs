use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::{AppHandle, State};
use tauri_plugin_luracs_android::{LuracsAndroidExt, SavedFileResult};

use crate::pmtiles::sanitize_archive_filename;
use crate::state::MobileState;

#[derive(Debug, Clone, Serialize)]
pub struct LocalPmtilesFile {
    pub name: String,
    pub size_bytes: u64,
}

/// Lists `.pmtiles` (and imported) files stored in app-private `pmtiles/` directory.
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

/// Opens Android SAF file picker (`ACTION_OPEN_DOCUMENT`) and streams the chosen file
/// into app-private `pmtiles/` storage so `pmtiles-local://` can serve byte ranges.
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

/// Exports a JSON snapshot of the current `AppCore` state via Android SAF
/// (`ACTION_CREATE_DOCUMENT`) so the user can save directly to Downloads or Drive.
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
