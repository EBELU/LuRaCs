//! Dockable bottom-panel tabs (console, detectors, isotopics, real-time values,
//! ROIs, spectrum metadata, and system log).

mod console;
mod detectors;
mod isotopics;
mod real_time_values;
mod spectrogram_rois;
mod spectrum_info;
mod spectrum_rois;
mod system_log;

pub use console::ConsoleTab;
pub use detectors::DetectorsTab;
pub use isotopics::*;
pub use real_time_values::*;
pub use spectrogram_rois::SpectrogramRoisTab;
pub use spectrum_info::SpectrumInfoTab;
pub use spectrum_rois::SpectrumRoisTab;
pub use system_log::SystemLogTab;
