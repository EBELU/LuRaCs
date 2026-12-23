//! Tauri v2 backend for the `LuRaCs` mobile radiation spectroscopy and mapping app.
//!
//! Wraps `luracs_core::AppCore` inside [`MobileState`] and exposes a three-tier
//! IPC architecture to the `WebView` frontend:
//! - **Tier 1 (20 Hz binary frames):** Little-endian 1D spectrum and 2D spectrogram
//!   waterfall frames streamed over Tauri channels ([`frames`], [`commands::stream`]).
//! - **Tier 2 (bootstrap & coalesced JSON events):** Initial [`dto::BootstrapSnapshotDto`]
//!   plus 20 Hz [`dto::CoreEventBatchDto`] updates.
//! - **Tier 3 (domain commands):** Request/response Tauri commands in [`commands`] for
//!   detectors, spectra/ROIs, spectrograms, data library, SAF import/export, energy
//!   calibration, settings, and offline `PMTiles` maps ([`pmtiles`]).
//!
//! On Android targets, startup also registers the Kotlin USB Host and BLE GATT bridges
//! provided by `tauri-plugin-luracs-android`. The primary entry point is [`run`].
//!
//! # Examples
//!
//! ```no_run
//! luracs_mobile_lib::run();
//! ```

#![cfg_attr(test, allow(dead_code_pub_in_binary))]

#[cfg(target_os = "android")]
mod android;
pub mod commands;
pub mod dto;
pub mod frames;
pub mod pmtiles;
pub mod resources;
pub mod state;

use std::sync::Arc;

use luracs_core::logging::LogBuffer;
use tauri::{Manager, RunEvent};

pub use commands::storage::LocalPmtilesFile;
pub use commands::system::AppInfo;
pub use state::MobileState;

/// Initializes logging, bundled resources, [`MobileState`], and the Tauri v2 event loop.
///
/// # Panics
///
/// Panics if Tauri fails to build the application from its compile-time context.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // INVARIANT: Install the process-wide rustls crypto provider before any TLS client initializes.
    drop(rustls::crypto::aws_lc_rs::default_provider().install_default());
    let log_buffer = luracs_core::logging::init_logging(cfg!(debug_assertions))
        .unwrap_or_else(|_| Arc::new(LogBuffer::new(4096)));
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        "LuRaCs mobile starting"
    );

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_luracs_android::init())
        .setup(move |app| {
            let app_data_dir = match app.path().app_data_dir() {
                Ok(dir) => {
                    tracing::info!(dir = %dir.display(), "Using mobile app data directory");
                    dir
                }
                Err(e) => {
                    let fallback = std::env::temp_dir().join("luracs-mobile-data");
                    tracing::warn!(
                        error = %e,
                        fallback = %fallback.display(),
                        "Failed to resolve app_data_dir, falling back to temp dir"
                    );
                    fallback
                }
            };
            std::fs::create_dir_all(&app_data_dir)?;
            luracs_core::settings::set_app_data_root(app_data_dir.clone());

            let pmtiles_dir = app_data_dir.join("pmtiles");
            std::fs::create_dir_all(&pmtiles_dir)?;
            pmtiles::remove_legacy_sample_pmtiles(&pmtiles_dir);

            #[cfg(target_os = "android")]
            android::register_bridges(app.handle());

            let mobile_state =
                MobileState::new(app_data_dir, pmtiles_dir, Arc::clone(&log_buffer))?;
            mobile_state.start_background_ticker(app.handle().clone())?;
            app.manage(mobile_state);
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
            // Legacy Phase-0 commands kept for backward compatibility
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
            // Tier 1: Framed Little-Endian Binary Channels
            commands::stream::subscribe_spectrum_frames,
            commands::stream::subscribe_spectrogram_frames,
            commands::stream::unsubscribe_channel,
            // Tier 2: Bootstrap & Coalesced JSON Events
            commands::stream::get_bootstrap_snapshot,
            commands::stream::subscribe_core_events,
            // Tier 3: Devices & GPS
            commands::devices::connect_ble_device,
            commands::devices::retry_bluetooth,
            commands::devices::connect_usb_device,
            commands::devices::connect_network_device,
            commands::devices::discover_digibase_e,
            commands::devices::connect_mock_device,
            commands::devices::disconnect_device,
            commands::devices::disconnect_all_devices,
            commands::devices::start_acquisition_all,
            commands::devices::stop_acquisition_all,
            commands::devices::reset_all_spectra,
            commands::devices::send_device_command,
            commands::devices::get_device_settings,
            commands::devices::set_device_setting,
            commands::devices::connect_mock_gps,
            commands::devices::connect_usb_serial_gps,
            // Tier 3: Spectra, 1D ROIs & Nuclides
            commands::spectra::get_spectra_snapshot,
            commands::spectra::set_spectrum_visibility,
            commands::spectra::set_spectrum_color,
            commands::spectra::set_spectrum_background_from_library,
            commands::spectra::set_spectrum_background_via_saf,
            commands::spectra::set_spectrum_continuum_background,
            commands::spectra::clear_spectrum_background,
            commands::spectra::remove_spectrum,
            commands::spectra::save_spectrum_to_library,
            commands::spectra::export_active_spectrum,
            commands::spectra::set_tabbed_spectrum_view,
            commands::spectra::compute_peak_features,
            commands::spectra::add_roi,
            commands::spectra::snap_peak_roi,
            commands::spectra::paste_roi_at,
            commands::spectra::update_roi_bounds,
            commands::spectra::update_roi_settings,
            commands::spectra::select_roi,
            commands::spectra::remove_roi,
            commands::spectra::clear_all_rois,
            commands::spectra::set_roi_cps,
            commands::spectra::set_roi_bkg_sub,
            commands::spectra::save_rois_to_library,
            commands::spectra::export_rois_csv,
            commands::spectra::list_nuclides_and_chains,
            commands::spectra::get_nuclide_detail,
            commands::spectra::track_nuclide,
            commands::spectra::auto_match_rois,
            commands::spectra::run_peak_search,
            // Tier 3: Spectrogram & Measure
            commands::spectrogram::start_spectrogram,
            commands::spectrogram::set_spectrogram_paused,
            commands::spectrogram::close_spectrogram,
            commands::spectrogram::resize_spectrogram_deque,
            commands::spectrogram::export_spectrogram_to_spectrum,
            commands::spectrogram::add_spectrogram_roi,
            commands::spectrogram::update_spectrogram_roi,
            commands::spectrogram::remove_spectrogram_roi,
            commands::spectrogram::clear_spectrogram_rois,
            commands::spectrogram::export_n42_report,
            // Tier 3: Data Library & Map
            commands::storage::list_library_items,
            commands::storage::load_library_item,
            commands::storage::update_library_spectrum,
            commands::storage::rename_library_spectrogram,
            commands::storage::update_library_rois,
            commands::storage::save_library_instrument,
            commands::storage::delete_library_items,
            commands::storage::import_files_via_saf,
            commands::storage::import_library_zip_via_saf,
            commands::storage::export_library_items,
            commands::storage::export_full_library_zip,
            commands::storage::delete_local_pmtiles,
            commands::storage::probe_pmtiles_header,
            commands::storage::import_track_via_saf,
            commands::storage::export_track_geojson,
            commands::storage::compute_track_kriging,
            // Tier 3: Energy Calibration, Settings, Logs & Docs
            commands::system::calc_energy_calibration,
            commands::system::apply_energy_calibration,
            commands::system::get_settings,
            commands::system::update_settings,
            commands::system::list_themes,
            commands::system::set_theme,
            commands::system::get_system_logs,
            commands::system::clear_system_logs,
            commands::system::share_system_logs,
            commands::system::list_doc_topics,
            commands::system::get_doc_markdown,
            commands::system::get_bibliography_markdown,
        ])
        .build(tauri::generate_context!())
        .expect("error while building LuRaCs mobile application");

    app.run(|app_handle, event| {
        if matches!(event, RunEvent::Exit)
            && let Some(state) = app_handle.try_state::<MobileState>()
        {
            tracing::info!("Shutting down LuRaCs mobile AppCore");
            state.shutdown();
        }
    });
}
