use std::time::Duration;

use luracs_core::AppCommand;
use tauri::{AppHandle, State};
use tauri_plugin_luracs_android::{AndroidGpsFix, LuracsAndroidExt};

use crate::state::MobileState;

/// Starts the Android `ForegroundService` (with `PARTIAL_WAKE_LOCK`) so acquisition
/// continues when the screen is locked or the app is backgrounded.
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
#[tauri::command]
pub fn stop_foreground_service(app: AppHandle) -> Result<bool, String> {
    app.luracs_android()
        .stop_foreground_service()
        .map_err(|e| e.to_string())
}

/// Starts Android `LocationManager` GPS updates and feeds fixes into
/// `AppCore::run_manager.push_external_gps_data(...)` at 1 Hz.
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

    if !active {
        return Ok(false);
    }

    let core = state.core_handle();
    let poll_app = app.clone();
    let handle = tauri::async_runtime::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        let mut last_timestamp_ms: Option<u64> = None;

        loop {
            interval.tick().await;
            let app_clone = poll_app.clone();
            let fix = tauri::async_runtime::spawn_blocking(move || {
                app_clone.luracs_android().get_latest_gps_fix()
            })
            .await;

            if let Ok(Ok(Some(fix))) = fix {
                if last_timestamp_ms == Some(fix.timestamp_ms) {
                    continue;
                }
                last_timestamp_ms = Some(fix.timestamp_ms);

                let gps_data = luracs_clients::GpsData {
                    latitude: Some(fix.latitude),
                    longitude: Some(fix.longitude),
                    altitude: fix.altitude,
                    speed: fix.speed_mps,
                    course: fix.bearing,
                    fix_type: 3,
                    valid: true,
                    update_rate: 1.0,
                    source: format!("Android ({})", fix.provider),
                    timestamp: fix.timestamp_ms / 1000,
                    ..Default::default()
                };

                if let Ok(mut core_guard) = core.lock() {
                    core_guard.send_command(AppCommand::PushExternalGpsData(gps_data));
                } else {
                    break;
                }
            }
        }
    });

    state.replace_gps_task(handle)?;
    tracing::info!("Started Android GPS polling task");
    Ok(true)
}

/// Stops Android `LocationManager` GPS updates and notifies `RunManager`.
#[tauri::command]
pub fn stop_gps(app: AppHandle, state: State<'_, MobileState>) -> Result<bool, String> {
    state.abort_gps_task()?;
    state.with_core(|core| {
        let _ = core.step_with_commands([AppCommand::DisconnectGps]);
    })?;
    tracing::info!("Stopped Android GPS polling task");
    app.luracs_android().stop_gps().map_err(|e| e.to_string())
}

/// Returns the most recent Android `LocationManager` fix for UI inspection.
#[tauri::command]
pub fn get_latest_gps_fix(app: AppHandle) -> Result<Option<AndroidGpsFix>, String> {
    app.luracs_android()
        .get_latest_gps_fix()
        .map_err(|e| e.to_string())
}
