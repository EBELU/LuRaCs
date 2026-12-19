//! Top-level main workspace screens (spectrum plot, timed measurement, map, and spectrogram).

#![allow(ambiguous_glob_reexports)]
#![allow(clippy::cargo_common_metadata)]
#![allow(clippy::len_without_is_empty)]
#![allow(clippy::multiple_crate_versions)]
#![allow(clippy::struct_excessive_bools)]
#![allow(clippy::too_long_first_doc_paragraph)]
#![allow(clippy::too_many_lines)]
#![allow(dead_code, reason = "egui screen API used by workbench and tests")]
#![allow(missing_debug_implementations)]
#![expect(clippy::mod_module_files, reason = "self-imposed: allow mod files")]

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
