//! Native desktop GUI frontend for `LuRaCs`, built on `eframe`/`egui` and `wgpu`.
//!
//! This crate owns the interactive gamma-spectroscopy workbench, connecting
//! `luracs_core` managers and domain types to retained `rsplot` plots, a
//! dockable panel layout, keyboard shortcuts, and native OS dialogs.
//!
//! # Architecture
//!
//! - [`run_gui`] — top-level entry point that opens the `eframe`/wgpu window and
//!   constructs [`EguiApp`].
//! - [`app`] — [`EguiApp`] (`eframe::App` implementation), [`Gui`] state
//!   container, command dispatch, global shortcut routing, and toast queue.
//! - [`gui::workbench`] — dockable workbench state, layout presets, command
//!   palette, inspector, ribbon, navigation rail, connections hub, and tab
//!   viewer.
//! - [`gui::screens`], [`gui::tabs`], [`gui::widgets`], [`gui::windows`] —
//!   spectrum/spectrogram/map/measure views, inspector/status tabs, reusable
//!   plot/table/modal widgets, and floating tool dialogs (including settings).
//! - [`theme_egui`] — adapters between `luracs_domain` / `luracs_core::theme`
//!   palettes and [`craft_theme::Resolved`] tokens.
//!
//! # Quickstart
//!
//! ```
//! use eframe::egui;
//! use luracs_core::theme::catppuccin_mocha;
//! use luracs_egui::theme_egui::{CraftAppearance, apply_appearance};
//!
//! let ctx = egui::Context::default();
//! apply_appearance(&ctx, &catppuccin_mocha(), CraftAppearance::default(), 14.0);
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

extern crate craft_ui_contract as craft_ui;

pub mod app;
pub mod gui;
pub use luracs_egui_kit::theme_egui;

pub use app::{EguiApp, Gui};

use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui;
use luracs_core::logging::LogBuffer;
use luracs_core::settings::{SharedSettings, SharedSettingsExt};
use luracs_core::{IoManager, RunManager, SpectrogramManager, SpectrumManager};

/// Opens a native `eframe`/wgpu window and runs the desktop GUI until closed.
///
/// # Errors
///
/// Returns an error if `eframe::run_native` fails to create the native window
/// or initialize the `wgpu` rendering backend.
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

    let window_decision = craft_window::policy::decide_for(
        craft_window::Prefix::new("LURACS"),
        craft_window::desktop::Backend::from_env(),
        craft_window::policy::TitleBarPref::System,
    );
    let viewport = craft_window::policy::apply(
        egui::ViewportBuilder::default()
            .with_title(title)
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([800.0, 600.0])
            .with_app_id("luracs"),
        &window_decision.frame,
    );

    let options = eframe::NativeOptions {
        // rsplot needs wgpu for its paint callback. Set explicitly so that
        // `CreationContext::wgpu_render_state` is populated in `App::new`.
        renderer: eframe::Renderer::Wgpu,
        persistence_path: Some(persistence_path),
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        title,
        options,
        Box::new(move |cc| {
            luracs_egui_screens::install_map_renderer(cc.wgpu_render_state.as_ref());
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
