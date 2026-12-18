//! Online `{z}/{x}/{y}` tile source adapter, offline `.pmtiles` header
//! inspection, and the online map configuration dialog.

use std::path::Path;

use craft_theme::Variant;
use craft_ui_contract::contract::{Bind, Props as _, Show as _, Sizing};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::Checkbox;
use craft_ui_widgets::text::TextField;
use eframe::egui;
use walkers::sources::{Attribution, TileSource};
use walkers::{Style, TileId};

use luracs_egui_kit::chrome::{ViewportShell, WindowPolicy};
use luracs_egui_kit::widgets::form_grid::form_grid;

pub(super) struct CustomUrlSource {
    pub(super) template: String,
    pub(super) is_vector: bool,
}

/// Modal dialog for entering an online `{z}/{x}/{y}` map tile URL and tile type.
#[derive(Debug, Clone)]
pub struct LoadOnlineMapDialog {
    /// Whether the dialog is currently open.
    pub open: bool,
    /// Tile URL template (e.g., `https://tile.openstreetmap.org/{z}/{x}/{y}.png`).
    pub url: String,
    /// `true` for vector tiles (`.pbf`/MVT), `false` for raster tiles.
    pub is_vector: bool,
    /// Whether to persist the submitted URL in application settings.
    pub save_url: bool,
}

pub(super) fn offline_vector_style() -> Style {
    Style::openfreemap_bright()
}

/// Returns `true` if `path` has a `PMTiles` v3 header with a vector tile type (MVT/MLT).
pub(super) fn pmtiles_is_vector(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut header = [0u8; 100];
    if file.read_exact(&mut header).is_err() || &header[..8] != b"PMTiles\x03" {
        return false;
    }
    // NOTE: PMTiles v3 spec stores `tile_type` at byte offset 99:
    // 1 = MVT, 6 = MLT (vector); 2..=5 = PNG/JPEG/WebP/AVIF (raster).
    matches!(header[99], 1 | 6)
}

impl TileSource for CustomUrlSource {
    fn attribution(&self) -> Attribution {
        let lower = self.template.to_ascii_lowercase();
        let (text, url) = if lower.contains("openstreetmap.org") {
            (
                "© OpenStreetMap contributors",
                "https://www.openstreetmap.org/copyright",
            )
        } else if lower.contains("opentopomap.org") {
            (
                "© OpenStreetMap contributors, SRTM | © OpenTopoMap (CC-BY-SA)",
                "https://opentopomap.org/credits",
            )
        } else if lower.contains("arcgisonline.com") {
            (
                "Tiles © Esri — Esri, Maxar, Earthstar Geographics",
                "https://www.esri.com",
            )
        } else if lower.contains("cartocdn.com") {
            (
                "© OpenStreetMap contributors © CARTO",
                "https://carto.com/attributions",
            )
        } else {
            ("Custom Map", "")
        };
        Attribution {
            text,
            url,
            logo_light: None,
            logo_dark: None,
        }
    }

    fn tile_size(&self) -> u32 {
        // NOTE: Mapbox/OpenFreeMap vector tiles use 512 px logical tiles,
        // whereas standard slippy raster tiles (OSM, Esri, etc.) are 256 px.
        if self.is_vector { 512 } else { 256 }
    }

    fn tile_url(&self, tile_id: TileId) -> String {
        self.template
            .replace("{z}", &tile_id.zoom.to_string())
            .replace("{x}", &tile_id.x.to_string())
            .replace("{y}", &tile_id.y.to_string())
    }
}

impl LoadOnlineMapDialog {
    /// Opens the dialog, pre-populating `url` from `last_url` (or OpenStreetMap
    /// by default) when the field is currently empty.
    pub fn open_with_url(&mut self, last_url: &str) {
        if self.url.is_empty() {
            if last_url.is_empty() {
                self.url = "https://tile.openstreetmap.org/{z}/{x}/{y}.png".into();
            } else {
                self.url = last_url.to_string();
            }
        }
        self.open = true;
    }
    pub(super) fn render(&mut self, ui: &egui::Ui) -> Option<(String, bool, bool)> {
        if !self.open {
            return None;
        }

        let mut submitted = None;
        let mut close_requested = false;
        let dialog_cell = std::cell::RefCell::new(&mut *self);

        let outcome = ViewportShell::new(
            "map_load_online_dialog",
            "Load Online Map",
            WindowPolicy::Fixed {
                base_size: [560.0, 195.0],
            },
        )
        .show(
            ui,
            |ui| dialog_cell.borrow_mut().render_body(ui),
            |_| {},
            |ui| {
                let dlg = dialog_cell.borrow();
                if Button::new("Cancel")
                    .variant(Variant::SECONDARY)
                    .show(ui)
                    .clicked()
                {
                    close_requested = true;
                }
                if Button::new("OK")
                    .variant(Variant::PRIMARY)
                    .enabled(!dlg.url.trim().is_empty())
                    .show(ui)
                    .clicked()
                {
                    submitted = Some((dlg.url.trim().to_string(), dlg.is_vector, dlg.save_url));
                    close_requested = true;
                }
            },
        );

        if outcome.close_requested || close_requested {
            self.open = false;
        }

        submitted
    }
    fn render_body(&mut self, ui: &mut egui::Ui) {
        form_grid(ui, "load_online_map_grid", 2, |ui| {
            ui.label("Source URL (+ API Key):");
            ui.allocate_ui(egui::vec2(360.0, ui.spacing().interact_size.y), |ui| {
                TextField::new("Source URL", Bind::bound(&mut self.url))
                    .placeholder("https://tile.openstreetmap.org/{z}/{x}/{y}.png")
                    .sizing(Sizing::FillWidth)
                    .show(ui);
            });
            ui.end_row();

            ui.label("Tile Type:");
            luracs_egui_kit::widgets::CraftSelect::pairs(
                "online_map_tile_type",
                &mut self.is_vector,
                [(false, "Raster Tiles"), (true, "Vector Tiles")],
            )
            .a11y_label("Tile Type")
            .show(ui);
            ui.end_row();

            ui.label("");
            Checkbox::new(Bind::bound(&mut self.save_url))
                .label("Save URL")
                .show(ui);
            ui.end_row();
        });
    }
    /// Renders the dialog form and buttons inline, returning
    /// `(submitted_payload, close_requested)`.
    pub fn render_contents(&mut self, ui: &mut egui::Ui) -> (Option<(String, bool, bool)>, bool) {
        let mut submitted = None;
        let mut close_requested = false;

        self.render_body(ui);

        ui.add_space(10.0);
        craft_ui_widgets::display::Divider::horizontal().show(ui);

        ui.horizontal(|ui| {
            if Button::new("OK")
                .variant(Variant::PRIMARY)
                .enabled(!self.url.trim().is_empty())
                .show(ui)
                .clicked()
            {
                submitted = Some((self.url.trim().to_string(), self.is_vector, self.save_url));
                close_requested = true;
            }
            if Button::new("Cancel")
                .variant(Variant::SECONDARY)
                .show(ui)
                .clicked()
            {
                close_requested = true;
            }
        });

        (submitted, close_requested)
    }
}

impl Default for LoadOnlineMapDialog {
    fn default() -> Self {
        Self {
            open: false,
            url: String::new(),
            is_vector: false,
            save_url: true,
        }
    }
}
