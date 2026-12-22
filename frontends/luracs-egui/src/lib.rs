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

extern crate craft_ui_contract as craft_ui;

pub mod app;
pub mod gui;
pub use luracs_egui_kit::theme_egui;

pub use app::{EguiApp, Gui};

use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui;
use luracs_core::logging::LogBuffer;
use luracs_core::settings::{SharedSettings, SharedSettingsExt as _};
use luracs_core::{IoManager, RunManager, SpectrogramManager, SpectrumManager};

const APP_ICON_SIZE_PX: u16 = 256;
const APP_ICON_SIZE: u32 = APP_ICON_SIZE_PX as u32;
const APP_LOGO_SVG: &[u8] = include_bytes!("../../../main_icon_green.svg");

/// Rasterizes the embedded `LuRaCs` SVG logo into RGBA window icon data.
fn load_app_icon() -> Option<Arc<egui::IconData>> {
    use craft_svg::tree::draw::{resvg, tiny_skia};
    use craft_svg::tree::usvg;

    let options = usvg::Options::default();
    let tree = match usvg::Tree::from_data(APP_LOGO_SVG, &options) {
        Ok(tree) => tree,
        Err(err) => {
            tracing::warn!(%err, "Failed to parse embedded app logo SVG");
            return None;
        }
    };

    let mut pixmap = tiny_skia::Pixmap::new(APP_ICON_SIZE, APP_ICON_SIZE)?;
    let size = tree.size();
    let icon_size_f32 = f32::from(APP_ICON_SIZE_PX);
    let sx = icon_size_f32 / size.width();
    let sy = icon_size_f32 / size.height();
    let scale = sx.min(sy);
    let tx = size.width().mul_add(-scale, icon_size_f32) * 0.5;
    let ty = size.height().mul_add(-scale, icon_size_f32) * 0.5;
    let transform = tiny_skia::Transform::from_scale(scale, scale).post_translate(tx, ty);
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    // `tiny_skia` renders premultiplied RGBA; convert to straight sRGBA for `egui::IconData`.
    let rgba: Vec<u8> = pixmap
        .pixels()
        .iter()
        .flat_map(|px| {
            egui::Color32::from_rgba_premultiplied(px.red(), px.green(), px.blue(), px.alpha())
                .to_srgba_unmultiplied()
        })
        .collect();

    Some(Arc::new(egui::IconData {
        rgba,
        width: APP_ICON_SIZE,
        height: APP_ICON_SIZE,
    }))
}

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
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size([1280.0, 800.0])
        .with_min_inner_size([800.0, 600.0])
        .with_app_id("luracs");
    if let Some(icon) = load_app_icon() {
        viewport = viewport.with_icon(icon);
    }
    let viewport = craft_window::policy::apply(viewport, &window_decision.frame);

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

#[cfg(test)]
mod tests {
    use std::error::Error;

    use super::*;

    #[test]
    fn app_logo_svg_rasterizes_to_icon_data() {
        let icon = load_app_icon().expect("embedded main_icon_green.svg should rasterize");
        assert_eq!(icon.width, APP_ICON_SIZE);
        assert_eq!(icon.height, APP_ICON_SIZE);
        assert_eq!(
            icon.rgba.len(),
            (APP_ICON_SIZE as usize) * (APP_ICON_SIZE as usize) * 4
        );
        // Verify non-transparent content is rendered (center of icon is opaque dark fill)
        let center_offset =
            (((APP_ICON_SIZE / 2) * APP_ICON_SIZE + (APP_ICON_SIZE / 2)) as usize) * 4;
        assert_eq!(icon.rgba.get(center_offset + 3).copied(), Some(255));
    }

    #[test]
    fn run_gui_entrypoint_signature_matches_contract() {
        type Entry = fn(
            SharedSettings,
            RunManager,
            SpectrumManager,
            luracs_core::RoiManager,
            SpectrogramManager,
            IoManager,
            Arc<LogBuffer>,
            Option<String>,
            Option<PathBuf>,
        ) -> Result<(), Box<dyn Error>>;
        let entrypoint: Entry = run_gui;
        assert_eq!(size_of_val(&entrypoint), size_of::<usize>());
    }
}
