#[cfg(target_os = "android")]
mod android;
mod commands;
mod pmtiles;
mod state;

use tauri::Manager;

pub use commands::storage::LocalPmtilesFile;
pub use commands::system::AppInfo;
pub use state::MobileState;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    drop(rustls::crypto::ring::default_provider().install_default());
    drop(luracs_core::logging::init_logging(cfg!(debug_assertions)));
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "LuRaCs mobile starting");

    tauri::Builder::default()
        .plugin(tauri_plugin_luracs_android::init())
        .setup(|app| {
            let pmtiles_dir = match app.path().app_data_dir() {
                Ok(app_data_dir) => {
                    tracing::info!(dir = %app_data_dir.display(), "Using mobile app data directory");
                    luracs_core::settings::set_app_data_root(app_data_dir.clone());
                    app_data_dir.join("pmtiles")
                }
                Err(e) => {
                    tracing::warn!(error = %e, "Failed to resolve app_data_dir, falling back to temp dir");
                    std::env::temp_dir().join("luracs-pmtiles")
                }
            };
            pmtiles::ensure_sample_pmtiles(&pmtiles_dir);

            #[cfg(target_os = "android")]
            android::register_bridges(app.handle());

            app.manage(MobileState::new(pmtiles_dir)?);
            Ok(())
        })
        .register_uri_scheme_protocol("pmtiles-local", |ctx, request| {
            let dir = ctx
                .app_handle()
                .state::<MobileState>()
                .pmtiles_dir()
                .to_path_buf();
            pmtiles::handle_request(&dir, request)
        })
        .invoke_handler(tauri::generate_handler![
            commands::system::get_app_info,
            commands::system::ping_kotlin_bridge,
            commands::devices::list_usb_devices,
            commands::devices::test_usb_fd_handoff,
            commands::devices::scan_ble_devices,
            commands::service::start_foreground_service,
            commands::service::stop_foreground_service,
            commands::service::start_gps,
            commands::service::stop_gps,
            commands::service::get_latest_gps_fix,
            commands::storage::list_local_pmtiles,
            commands::storage::import_pmtiles_via_saf,
            commands::storage::export_sample_spectrum_via_saf,
            commands::stream::start_spectrum_stream,
            commands::stream::stop_spectrum_stream,
        ])
        .run(tauri::generate_context!())
        .expect("error while running LuRaCs mobile application");
}
