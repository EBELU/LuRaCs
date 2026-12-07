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

pub fn staging_export_dir(app_data_dir: &Path) -> Result<PathBuf, String> {
    // Stage under `<app_data_dir>/cache/exports` so paths reside inside Android's
    // `Context.cacheDir` (`<cache-path>` in `luracs_file_paths.xml`) for `FileProvider`.
    let dir = app_data_dir.join("cache").join("exports");
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("failed to create staging export dir {}: {e}", dir.display()))?;
    Ok(dir)
}

pub fn is_saf_cancelled_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("cancel")
}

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

/// Dispatches staged file(s) on disk through Android SAF (`export_file_to_saf`) or
/// Android Share Sheet (`share_files`) inside `spawn_blocking` so UI/JNI calls never
/// block the async runtime. When multiple files are exported in `Saf` mode, bundles
/// them or falls back to `share_files` if >1 file is staged.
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
