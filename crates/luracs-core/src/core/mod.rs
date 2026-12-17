#![allow(dead_code, reason = "core manager API used by tests and staged UI")]

//! Headless application core, event/command dispatcher, and domain managers.
//!
//! Coordinates [`AppCore`], [`EventDispatcher`], [`RunManager`], [`SpectrumManager`],
//! [`RoiManager`], [`SpectrogramManager`], [`IoManager`], [`InstrumentLibrary`], and
//! [`NuclideLibrary`].

mod app_core;
mod connections;
mod dispatcher;
mod events;
mod instrument_library;
mod io_manager;
mod nuclide_library;
mod roi_manager;
mod run_manager;
mod spectrogram_manager;
mod spectrum_manager;

pub use app_core::*;
pub use connections::*;
pub use dispatcher::*;
pub use events::*;
pub use instrument_library::*;
pub use io_manager::*;
pub use nuclide_library::*;
pub use roi_manager::RoiSettingsPatch;
pub use roi_manager::*;
pub use run_manager::*;
pub use spectrogram_manager::*;
pub use spectrum_manager::*;

use crate::settings::{SharedSettings, SharedSettingsExt};

/// Persists settings, closes every loaded spectrogram, and stops the run manager.
pub fn shutdown_all(
    run_manager: &mut RunManager,
    spectrogram_manager: &mut SpectrogramManager,
    shared_settings: &SharedSettings,
) {
    let value = shared_settings.read_settings().save();
    if let Err(e) = value {
        tracing::error!("Save settings failed: {e}");
    }

    // INVARIANT: Close all spectrograms before `run_manager.shutdown()` so SQLite handles
    // are flushed and dropped before device polling tasks terminate.
    let names: Vec<String> = spectrogram_manager
        .spectrogram_registry
        .iter()
        .cloned()
        .collect();
    for name in names {
        spectrogram_manager.close_spectrogram(&name);
    }

    run_manager.shutdown();
    tracing::info!("Shutdown complete");
}
