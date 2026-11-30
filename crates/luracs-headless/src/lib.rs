#![allow(clippy::cargo_common_metadata)]
#![allow(clippy::multiple_crate_versions)]
#![allow(missing_debug_implementations)]

use std::time::Duration;

use luracs_core::settings::SharedSettings;
use luracs_core::{
    EventDispatcher, IoManager, RunManager, SpectrogramManager, SpectrumManager, shutdown_all,
};

/// Installs a process-wide Ctrl+C handler and runs the headless event loop until it fires.
#[cfg_attr(coverage_nightly, coverage(off))]
pub fn run_headless(
    mut run_manager: RunManager,
    mut spectrum_manager: SpectrumManager,
    mut spectrogram_manager: SpectrogramManager,
    mut io_manager: IoManager,
    shared_settings: SharedSettings,
) -> Result<(), Box<dyn std::error::Error>> {
    tracing::info!("Headless mode active — Ctrl+C to exit");

    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
    run_manager.runtime_handle().spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            let _ = stop_tx.send(());
        }
    });

    let mut dispatcher = EventDispatcher::new();

    loop {
        dispatcher.dispatch(
            &mut spectrum_manager,
            &mut spectrogram_manager,
            &mut run_manager,
            &mut io_manager,
            None,
            &shared_settings,
        );

        if stop_rx.recv_timeout(Duration::from_millis(50)).is_ok() {
            break;
        }
    }

    tracing::info!("Headless mode stopping");
    shutdown_all(&mut run_manager, &mut spectrogram_manager, &shared_settings);
    Ok(())
}
