//! Native desktop GUI frontend for `LuRaCs`, built on `eframe`/`egui` and `wgpu`.
//!
//! # Architecture
//!
//! - [`run_gui`] launches the native `eframe` window with the `wgpu` backend and
//!   installs the `walkers` map renderer.
//! - [`app`] defines [`EguiApp`] (the `eframe::App` implementation that owns the
//!   runtime, managers, and frame loop) and [`Gui`] (retained UI state).
//! - [`gui`] organizes chrome, event dispatch, layout, main screens (spectrum
//!   plot, measure, spectrogram, map), side/bottom tabs, reusable widgets, and
//!   secondary viewport windows.
//! - [`theme_egui`] adapts domain colors, strokes, and `luracs_core::theme`
//!   definitions into `egui::Visuals` and `rsplot::Plot1D` palettes.
//!
//! # Examples
//!
//! Converting domain colors and strokes into `egui` primitives via [`theme_egui`]:
//!
//! ```
//! use luracs_domain::{Color, Stroke};
//! use luracs_egui::theme_egui::{FromEguiColor, ToEguiColor, ToEguiStroke};
//!
//! let color = Color::from_rgb(30, 102, 245);
//! assert_eq!(color.to_egui().to_domain(), color);
//!
//! let stroke = Stroke::new(2.0, color).to_egui();
//! assert_eq!(stroke.width, 2.0);
//! ```

#![allow(ambiguous_glob_reexports)]
#![allow(clippy::cargo_common_metadata)]
#![allow(clippy::len_without_is_empty)]
#![allow(clippy::multiple_crate_versions)]
#![allow(clippy::struct_excessive_bools)]
#![allow(clippy::too_long_first_doc_paragraph)]
#![allow(clippy::too_many_lines)]
#![allow(dead_code, reason = "egui UI API used by tests and staged panels")]
#![allow(missing_debug_implementations)]
#![expect(clippy::mod_module_files, reason = "self-imposed: allow mod files")]

pub mod app;
pub mod gui;
pub mod theme_egui;

pub use app::{EguiApp, Gui};

use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui;
use luracs_core::logging::LogBuffer;
use luracs_core::settings::{SharedSettings, SharedSettingsExt};
use luracs_core::{IoManager, RunManager, SpectrogramManager, SpectrumManager};

/// Opens a native `eframe`/`wgpu` window and runs the desktop GUI until closed.
///
/// # Errors
///
/// Returns an error if `eframe::run_native` fails to initialize the native
/// windowing system or `wgpu` rendering backend.
#[cfg_attr(coverage_nightly, coverage(off))]
#[expect(
    clippy::too_many_arguments,
    reason = "top-level GUI entry point receives all application managers and CLI options"
)]
pub fn run_gui(
    shared_settings: SharedSettings,
    run_manager: RunManager,
    spectrum_manager: SpectrumManager,
    roi_manager: luracs_core::RoiManager,
    spectrogram_manager: SpectrogramManager,
    io_manager: IoManager,
    log_buffer: Arc<LogBuffer>,
    map_url: Option<String>,
    map_file: Option<PathBuf>,
) -> Result<(), Box<dyn std::error::Error>> {
    let title = "LuRaCs";
    let persistence_path = shared_settings
        .read_settings()
        .paths
        .persistence_file
        .clone();

    let options = eframe::NativeOptions {
        // rsplot needs wgpu for its paint callback. Set explicitly so that
        // `CreationContext::wgpu_render_state` is populated in `App::new`.
        renderer: eframe::Renderer::Wgpu,
        persistence_path: Some(persistence_path),
        viewport: egui::ViewportBuilder::default()
            .with_title(title)
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([800.0, 600.0])
            .with_app_id("luracs"),
        ..Default::default()
    };

    eframe::run_native(
        title,
        options,
        Box::new(move |cc| {
            walkers::install_renderer(cc.wgpu_render_state.as_ref());
            let mut app = EguiApp::new(
                cc,
                shared_settings,
                run_manager,
                spectrum_manager,
                roi_manager,
                spectrogram_manager,
                io_manager,
                log_buffer,
            );
            if let Some(url) = map_url {
                let is_vector = url.contains(".pbf");
                app.gui
                    .map_screen
                    .set_online_source(&url, is_vector, &cc.egui_ctx);
            } else if let Some(path) = map_file {
                app.gui.map_screen.set_offline_pmtiles(&path, &cc.egui_ctx);
            }
            Ok(Box::new(app))
        }),
    )?;

    Ok(())
}
