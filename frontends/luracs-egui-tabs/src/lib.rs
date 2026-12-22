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

/// Converts an `f32` pixel spacing to a clamped `i8` (`-128..=127`) for [`eframe::egui::Margin`].
pub(crate) fn f32_to_i8_clamped(val: f32) -> i8 {
    if val.is_nan() {
        return 0_i8;
    }
    let clamped = val.round().clamp(-128.0_f32, 127.0_f32);
    if clamped <= -128.0_f32 {
        return i8::MIN;
    }
    let negative = clamped < 0.0_f32;
    let mag = clamped.abs();
    let mut out = 0_i8;
    for bit in (0_u8..7_u8).rev() {
        let candidate = out | (1_i8 << bit);
        if f32::from(candidate) <= mag {
            out = candidate;
        }
    }
    if negative { out.saturating_neg() } else { out }
}

/// Converts a non-negative `f32` radius to a clamped `u8` for [`eframe::egui::CornerRadius`].
pub(crate) fn f32_to_u8_clamped(val: f32) -> u8 {
    let clamped = val.round().clamp(0.0_f32, 255.0_f32);
    let mut out = 0_u8;
    for bit in (0_u8..8_u8).rev() {
        let candidate = out | (1_u8 << bit);
        if f32::from(candidate) <= clamped {
            out = candidate;
        }
    }
    out
}

/// Renders a centered muted empty-state message in place of an empty table (hiding column headers).
pub(crate) fn render_empty_table(ui: &mut eframe::egui::Ui, message: &str) {
    let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
    ui.centered_and_justified(|ui| {
        ui.label(eframe::egui::RichText::new(message).color(tokens.colors.text.muted));
    });
}
