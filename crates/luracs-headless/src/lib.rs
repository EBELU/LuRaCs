#![allow(clippy::cargo_common_metadata)]
#![allow(clippy::multiple_crate_versions)]
#![allow(missing_debug_implementations)]

use std::sync::Arc;
use std::time::Duration;

use luracs_core::logging::LogBuffer;
use luracs_core::settings::SharedSettings;
use luracs_core::{
    AppCommand, AppCore, AppEvent, Frontend, IoManager, RunManager, SpectrogramManager,
    SpectrumManager,
};

struct HeadlessUi;

impl Frontend for HeadlessUi {
    fn handle_events(&mut self, _core: &AppCore, _events: &[AppEvent]) {}

    fn drain_commands(&mut self) -> Vec<AppCommand> {
        Vec::new()
    }
}

/// Installs a process-wide Ctrl+C handler and runs the headless event loop until it fires.
#[cfg_attr(coverage_nightly, coverage(off))]
pub fn run_headless(
    run_manager: RunManager,
    spectrum_manager: SpectrumManager,
    spectrogram_manager: SpectrogramManager,
    io_manager: IoManager,
    shared_settings: SharedSettings,
) -> Result<(), Box<dyn std::error::Error>> {
    tracing::info!("Headless mode active — Ctrl+C to exit");

    let mut core = AppCore::new(
        shared_settings,
        run_manager,
        spectrum_manager,
        spectrogram_manager,
        io_manager,
        None,
        Arc::new(LogBuffer::new(0)),
    );
    let mut frontend = HeadlessUi;

    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
    core.run_manager.runtime_handle().spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            let _ = stop_tx.send(());
        }
    });

    loop {
        core.tick(&mut frontend);

        if stop_rx.recv_timeout(Duration::from_millis(50)).is_ok() {
            break;
        }
    }

    tracing::info!("Headless mode stopping");
    frontend.on_shutdown();
    core.shutdown();
    Ok(())
}
