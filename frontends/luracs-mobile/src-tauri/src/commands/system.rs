use serde::Serialize;
use tauri::AppHandle;
use tauri_plugin_luracs_android::LuracsAndroidExt;

#[derive(Debug, Clone, Serialize)]
pub struct AppInfo {
    pub version: String,
    pub platform: String,
    pub plugin_loaded: bool,
}

#[tauri::command]
pub fn get_app_info() -> AppInfo {
    AppInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        platform: std::env::consts::OS.to_string(),
        plugin_loaded: true,
    }
}

#[tauri::command]
pub fn ping_kotlin_bridge(app: AppHandle, value: String) -> Result<String, String> {
    app.luracs_android()
        .ping(value)
        .map_err(|e| e.to_string())
}
