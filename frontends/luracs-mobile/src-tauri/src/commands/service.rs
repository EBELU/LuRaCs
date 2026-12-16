//! Tauri commands for Android foreground service and native `LocationManager` GPS lifecycle.

use luracs_core::AppCommand;
use tauri::{AppHandle, State};
use tauri_plugin_luracs_android::{AndroidGpsFix, LuracsAndroidExt};

use crate::state::MobileState;

/// Starts the Android `ForegroundService` with `PARTIAL_WAKE_LOCK` for background acquisition.
///
/// # Errors
///
/// Returns an error message if the blocking JNI task fails or Android rejects the service start.
#[tauri::command]
pub async fn start_foreground_service(
    app: AppHandle,
    title: Option<String>,
    text: Option<String>,
) -> Result<bool, String> {
    let title = title.unwrap_or_else(|| "LuRaCs Acquisition".to_string());
    let text = text.unwrap_or_else(|| "Background spectrum acquisition active".to_string());
    tauri::async_runtime::spawn_blocking(move || {
        app.luracs_android()
            .start_foreground_service(title, text)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("ForegroundService start task failed: {e}"))?
}

/// Stops the Android `ForegroundService` and releases its wake lock.
///
/// # Errors
///
/// Returns an error message if the Android plugin call fails.
#[tauri::command]
pub fn stop_foreground_service(app: AppHandle) -> Result<bool, String> {
    app.luracs_android()
        .stop_foreground_service()
        .map_err(|e| e.to_string())
}

/// Starts Android `LocationManager` GPS updates and enables 20 Hz ticker polling.
///
/// # Errors
///
/// Returns an error message if the Android plugin call fails or internal state cannot be locked.
#[tauri::command]
pub async fn start_gps(app: AppHandle, state: State<'_, MobileState>) -> Result<bool, String> {
    let active = tauri::async_runtime::spawn_blocking({
        let app = app.clone();
        move || {
            app.luracs_android()
                .start_gps(1000, 0.0)
                .map_err(|e| e.to_string())
        }
    })
    .await
    .map_err(|e| format!("GPS start task failed: {e}"))??;

    state.set_android_gps_active(active)?;
    if active {
        tracing::info!("Enabled Android GPS polling on 20 Hz runtime ticker");
    }
    Ok(active)
}

/// Stops Android `LocationManager` GPS updates and notifies `RunManager`.
///
/// # Errors
///
/// Returns an error message if internal state cannot be locked or the Android plugin call fails.
#[tauri::command]
pub fn stop_gps(app: AppHandle, state: State<'_, MobileState>) -> Result<bool, String> {
    state.set_android_gps_active(false)?;
    state.execute_commands_now([AppCommand::DisconnectGps])?;
    tracing::info!("Stopped Android GPS polling");
    app.luracs_android().stop_gps().map_err(|e| e.to_string())
}

/// Returns the most recent Android `LocationManager` fix for UI inspection.
///
/// # Errors
///
/// Returns an error message if the Android plugin call fails.
#[tauri::command]
pub fn get_latest_gps_fix(app: AppHandle) -> Result<Option<AndroidGpsFix>, String> {
    app.luracs_android()
        .get_latest_gps_fix()
        .map_err(|e| e.to_string())
}
