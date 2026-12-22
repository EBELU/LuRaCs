//! Top-level main workspace screens (spectrum plot, timed measurement, map, and spectrogram).

extern crate craft_ui_contract as craft_ui;

mod map;
mod measure;
pub mod plot;
mod spectrogram;

pub use map::{MapFieldLayer, MapScreen};
pub use measure::MeasureScreen;
pub use plot::*;
pub use spectrogram::*;

/// Registers the `walkers` wgpu map tile renderer with `eframe`.
pub fn install_map_renderer(wgpu_render_state: Option<&eframe::egui_wgpu::RenderState>) {
    walkers::install_renderer(wgpu_render_state);
}
