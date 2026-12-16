//! Tauri IPC command modules and shared SAF/Share export staging helpers.

pub mod devices;
pub mod service;
pub mod spectra;
pub mod spectrogram;
pub mod storage;
pub mod stream;
pub mod system;

use std::path::{Path, PathBuf};

use tauri::AppHandle;
use tauri_plugin_luracs_android::LuracsAndroidExt;

use crate::dto::{ExportModeDto, ExportResultDto};

/// Creates and returns the staging directory `<app_data_dir>/cache/exports` for SAF/Share exports.
///
/// # Errors
///
/// Returns an error message if the directory cannot be created.
pub fn staging_export_dir(app_data_dir: &Path) -> Result<PathBuf, String> {
    // INVARIANT: Stage under `<app_data_dir>/cache/exports` so paths reside inside Android's
    // `Context.cacheDir` (`<cache-path>` in `luracs_file_paths.xml`) for `FileProvider`.
    let dir = app_data_dir.join("cache").join("exports");
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("failed to create staging export dir {}: {e}", dir.display()))?;
    Ok(dir)
}

/// Returns `true` if `err` indicates the user cancelled an Android SAF picker dialog.
pub fn is_saf_cancelled_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("cancel")
}

/// Sanitizes `raw` to ASCII `[A-Za-z0-9._-]`, ensures it ends with `.{ext}`, and falls back to `fallback_stem`.
pub fn sanitize_export_filename(raw: &str, fallback_stem: &str, ext: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.').trim_matches('_');
    let base = if trimmed.is_empty() {
        fallback_stem
    } else {
        trimmed
    };
    let lower_ext = format!(".{}", ext.to_ascii_lowercase());
    if base.to_ascii_lowercase().ends_with(&lower_ext) {
        base.to_string()
    } else {
        format!("{base}.{ext}")
    }
}

/// Delivers staged files via Android SAF (`export_file_to_saf`) or the Android Share Sheet (`share_files`).
///
/// Runs blocking JNI calls inside `spawn_blocking` and falls back to `share_files`
/// when more than one file is staged in [`ExportModeDto::Saf`] mode.
///
/// # Errors
///
/// Returns an error message if `staged_paths` is empty, the blocking task panics,
/// or the Android SAF/share call fails.
pub async fn deliver_staged_files(
    app: AppHandle,
    staged_paths: Vec<PathBuf>,
    mime_type: String,
    share_title: String,
    mode: ExportModeDto,
) -> Result<ExportResultDto, String> {
    if staged_paths.is_empty() {
        return Err("no files were produced for export".to_string());
    }

    let file_names: Vec<String> = staged_paths
        .iter()
        .map(|p| {
            p.file_name().map_or_else(
                || "export.dat".to_string(),
                |s| s.to_string_lossy().into_owned(),
            )
        })
        .collect();

    match mode {
        ExportModeDto::Saf if staged_paths.len() == 1 => {
            let src = staged_paths[0].to_string_lossy().into_owned();
            let suggested = file_names[0].clone();
            let saved = tauri::async_runtime::spawn_blocking(move || {
                app.luracs_android()
                    .export_file_to_saf(src, suggested, mime_type)
                    .map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| format!("SAF export task failed: {e}"))??;

            Ok(ExportResultDto {
                mode: ExportModeDto::Saf,
                file_names,
                saved: Some(saved),
                shared: false,
            })
        }
        ExportModeDto::Saf | ExportModeDto::Share => {
            let path_strings: Vec<String> = staged_paths
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            let shared = tauri::async_runtime::spawn_blocking(move || {
                app.luracs_android()
                    .share_files(path_strings, mime_type, share_title)
                    .map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| format!("Share sheet task failed: {e}"))??;

            Ok(ExportResultDto {
                mode: ExportModeDto::Share,
                file_names,
                saved: None,
                shared,
            })
        }
    }
}
