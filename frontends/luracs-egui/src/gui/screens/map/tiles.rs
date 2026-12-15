use std::path::Path;

use eframe::egui;
use walkers::sources::{Attribution, TileSource};
use walkers::{Style, TileId};

use crate::gui::chrome::{ViewportShell, WindowPolicy};
use crate::gui::widgets::form_grid::form_grid;

// ---------------------------------------------------------------------------
// Walkers Custom TileSource (supports any online raster or vector {z}/{x}/{y} URL)
// ---------------------------------------------------------------------------

pub(super) struct CustomUrlSource {
    pub(super) template: String,
    pub(super) is_vector: bool,
}

#[derive(Debug, Clone)]
pub struct LoadOnlineMapDialog {
    pub open: bool,
    pub url: String,
    pub is_vector: bool,
    pub save_url: bool,
}

// ---------------------------------------------------------------------------
// Load Online Map Dialog
// ---------------------------------------------------------------------------

pub(super) fn offline_vector_style() -> Style {
    Style::openfreemap_bright()
}

/// Returns `true` if `path` has a PMTiles v3 header with a vector tile type (MVT/MLT).
pub(super) fn pmtiles_is_vector(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut header = [0u8; 100];
    if file.read_exact(&mut header).is_err() || &header[..8] != b"PMTiles\x03" {
        return false;
    }
    // PMTiles v3 header byte 99: 1 = MVT, 6 = MLT; 2..=5 = PNG/JPEG/WebP/AVIF.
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
                if ui.button("Cancel").clicked() {
                    close_requested = true;
                }
                if ui
                    .add_enabled(!dlg.url.trim().is_empty(), egui::Button::new("OK"))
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
            ui.add(
                egui::TextEdit::singleline(&mut self.url)
                    .desired_width(360.0)
                    .hint_text("https://tile.openstreetmap.org/{z}/{x}/{y}.png"),
            );
            ui.end_row();

            ui.label("Tile Type:");
            luracs_ui_kit::CraftSelect::new(
                "online_map_tile_type",
                if self.is_vector {
                    "Vector Tiles"
                } else {
                    "Raster Tiles"
                },
            )
            .show(ui, |ui| {
                luracs_ui_kit::CraftSelect::option_value(
                    ui,
                    &mut self.is_vector,
                    false,
                    "Raster Tiles",
                );
                luracs_ui_kit::CraftSelect::option_value(
                    ui,
                    &mut self.is_vector,
                    true,
                    "Vector Tiles",
                );
            });
            ui.end_row();

            ui.label("");
            ui.checkbox(&mut self.save_url, "Save URL");
            ui.end_row();
        });
    }
    pub fn render_contents(&mut self, ui: &mut egui::Ui) -> (Option<(String, bool, bool)>, bool) {
        let mut submitted = None;
        let mut close_requested = false;

        self.render_body(ui);

        ui.add_space(10.0);
        luracs_ui_kit::Divider::horizontal().show(ui);

        ui.horizontal(|ui| {
            if ui
                .add_enabled(!self.url.trim().is_empty(), egui::Button::new("OK"))
                .clicked()
            {
                submitted = Some((self.url.trim().to_string(), self.is_vector, self.save_url));
                close_requested = true;
            }
            if ui.button("Cancel").clicked() {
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
