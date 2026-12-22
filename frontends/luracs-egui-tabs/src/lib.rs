//! Dockable bottom-panel tabs (console, detectors, isotopics, real-time values,
//! ROIs, spectrum metadata, and system log).

extern crate craft_ui_contract as craft_ui;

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

/// Renders a centered muted empty-state message in place of an empty table (hiding column headers).
pub(crate) fn render_empty_table(ui: &mut eframe::egui::Ui, message: &str) {
    let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
    ui.centered_and_justified(|ui| {
        ui.label(eframe::egui::RichText::new(message).color(tokens.colors.text.muted));
    });
}
