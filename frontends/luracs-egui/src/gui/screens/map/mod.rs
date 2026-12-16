//! Map screen powered by `walkers` (native `egui` Slippy Map with raster,
//! MVT vector, and `.pmtiles` support — no `WebEngine` required).

mod overlay;
#[cfg(test)]
mod tests;
mod tiles;
mod tracks;

pub use tiles::LoadOnlineMapDialog;
pub use tracks::MapTrack;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use eframe::egui;
use egui_histogram_lut::{GradientPreset, HistogramLutState, HistogramLutWidget, Orientation};
use serde_json::Value;
use walkers::{HttpTiles, Map, MapMemory, PmTiles, Style, Tiles, lat_lon};

use crate::gui::layout::{ScrollMode, SizeSpec, Split, UiMetrics, toolbar};
use crate::gui::{ConfirmAction, ConfirmModal, InfoModal, Modal, ModalKind, PendingFileSlot};
use luracs_clients::{GpsData, format_gps};
use luracs_core::settings::{SharedSettings, SharedSettingsExt};
use luracs_core::{MappingBuffer, SpectrogramRoi};

use overlay::TrackOverlayPlugin;
use tiles::{CustomUrlSource, offline_vector_style, pmtiles_is_vector};

// ---------------------------------------------------------------------------
// MapScreen
// ---------------------------------------------------------------------------

enum ActiveTiles {
    Http(HttpTiles),
    PmTiles(PmTiles),
}

impl ActiveTiles {
    fn as_tiles_mut(&mut self) -> &mut dyn Tiles {
        match self {
            Self::Http(t) => t,
            Self::PmTiles(t) => t,
        }
    }
}

enum PendingMapFileOp {
    OfflineMap,
    ImportTrack,
    ExportGeoJson(Value),
}

/// Geographic map screen rendering radiation tracks, GPS position, and color-scale LUT controls.
pub struct MapScreen {
    map_state: MapMemory,
    tiles: Option<ActiveTiles>,
    loaded_map_name: String,
    hover_lat_lon: Option<(f64, f64)>,

    tracks: HashMap<String, MapTrack>,
    track_names: Vec<String>,
    selected_track: String,
    data_kinds: Vec<(String, String)>,
    selected_data_key: String,

    lut_state: HistogramLutState,
    auto_levels: bool,

    gps_connected: bool,
    latest_gps: Option<GpsData>,
    /// Whether the map automatically centers on incoming valid GPS fixes.
    pub track_current_location: bool,
    last_move_to_current: Option<Instant>,

    online_dialog: LoadOnlineMapDialog,
    file_slot: PendingFileSlot<Option<PathBuf>>,
    pending_file_op: Option<PendingMapFileOp>,
}

impl Default for MapScreen {
    fn default() -> Self {
        Self::new()
    }
}

impl MapScreen {
    /// Creates a new [`MapScreen`] centered on Lund/Malmö with default Viridis LUT levels.
    #[must_use]
    pub fn new() -> Self {
        let mut map_state = MapMemory::default();
        drop(map_state.set_zoom(13.0));
        map_state.center_at(lat_lon(55.591_592_4, 12.998_014_9));

        Self {
            map_state,
            tiles: None,
            loaded_map_name: String::new(),
            hover_lat_lon: None,
            tracks: HashMap::new(),
            track_names: Vec::new(),
            selected_track: String::new(),
            data_kinds: vec![
                ("Count Rate [/s]".into(), "count_rate".into()),
                ("Dose Rate [µSv/h]".into(), "dose_rate".into()),
            ],
            selected_data_key: "count_rate".into(),
            lut_state: {
                let mut s = HistogramLutState::new_with_stops(GradientPreset::Viridis, 4);
                s.set_levels(0.0, 0.2);
                s.view_range = (0.0, 0.2);
                s
            },
            auto_levels: true,
            gps_connected: false,
            latest_gps: None,
            track_current_location: false,
            last_move_to_current: None,
            online_dialog: LoadOnlineMapDialog::default(),
            file_slot: PendingFileSlot::default(),
            pending_file_op: None,
        }
    }
    /// Registers a track slot when a spectrogram logger starts.
    pub fn on_spectrogram_added(&mut self, name: &str) {
        if !self.track_names.iter().any(|n| n == name) {
            self.track_names.push(name.to_string());
        }
        self.tracks.entry(name.to_string()).or_default();
        if self.selected_track.is_empty() {
            self.selected_track = name.to_string();
        }
    }

    /// Removes the track associated with a closed spectrogram logger.
    pub fn on_spectrogram_closed(&mut self, name: &str) {
        self.track_names.retain(|n| n != name);
        self.tracks.remove(name);
        if self.selected_track == name {
            self.selected_track = self.track_names.first().cloned().unwrap_or_default();
        }
    }

    /// Adds a spectrogram ROI as a selectable color-mapping data channel.
    pub fn on_roi_added(&mut self, roi: &SpectrogramRoi) {
        if !self.data_kinds.iter().any(|(_, k)| k == &roi.tag) {
            self.data_kinds.push((roi.alias.clone(), roi.tag.clone()));
        }
    }

    /// Updates the display label of an existing spectrogram ROI data channel.
    pub fn on_roi_updated(&mut self, roi: &SpectrogramRoi) {
        if let Some((label, _)) = self.data_kinds.iter_mut().find(|(_, k)| k == &roi.tag) {
            *label = roi.alias.clone();
        }
    }

    /// Removes a deleted spectrogram ROI from selectable channels and track payloads.
    pub fn on_roi_removed(&mut self, tag: &str) {
        self.data_kinds.retain(|(_, k)| k != tag);
        if self.selected_data_key == tag {
            self.selected_data_key = "count_rate".into();
        }
        for track in self.tracks.values_mut() {
            track.roi_counts.remove(tag);
        }
    }

    /// Replaces the track points for `logger_name` from a freshly published [`MappingBuffer`].
    pub fn on_map_buffer_updated(&mut self, logger_name: &str, buffer: &MappingBuffer) {
        self.on_spectrogram_added(logger_name);
        let track = MapTrack::from_mapping_buffer(buffer);
        self.tracks.insert(logger_name.to_string(), track);
        if logger_name == self.selected_track {
            self.recompute_auto_levels();
        }
    }

    /// Updates GPS connection state and clears the cached fix on disconnect.
    pub fn on_gps_connection(&mut self, connected: bool) {
        self.gps_connected = connected;
        if !connected {
            self.latest_gps = None;
        }
    }

    /// Stores the latest GPS fix and optionally pans the map when tracking is enabled.
    pub fn on_gps_updated(&mut self, data: &GpsData, max_rate_s: f64) {
        self.latest_gps = Some(data.clone());
        if self.track_current_location
            && data.valid
            && let (Some(lat), Some(lon)) = (data.latitude, data.longitude)
        {
            let ready = self
                .last_move_to_current
                .is_none_or(|t| t.elapsed().as_secs_f64() >= max_rate_s);
            if ready {
                self.map_state.center_at(lat_lon(lat, lon));
                self.last_move_to_current = Some(Instant::now());
            }
        }
    }

    /// Centers the map on the latest valid GPS fix, if available.
    pub fn move_to_current(&mut self) {
        if let Some(gps) = &self.latest_gps
            && gps.valid
            && let (Some(lat), Some(lon)) = (gps.latitude, gps.longitude)
        {
            self.map_state.center_at(lat_lon(lat, lon));
        }
    }

    /// Centers the map on the first valid coordinate of the selected track.
    pub fn move_to_start(&mut self) {
        let Some(track) = self.tracks.get(&self.selected_track) else {
            return;
        };
        for (lon_opt, lat_opt) in track.longitudes.iter().zip(track.latitudes.iter()) {
            if let (Some(lon), Some(lat)) = (lon_opt, lat_opt) {
                self.map_state.center_at(lat_lon(*lat, *lon));
                return;
            }
        }
    }

    /// Centers the map on the last valid coordinate of the selected track.
    pub fn move_to_end(&mut self) {
        let Some(track) = self.tracks.get(&self.selected_track) else {
            return;
        };
        for (lon_opt, lat_opt) in track.longitudes.iter().zip(track.latitudes.iter()).rev() {
            if let (Some(lon), Some(lat)) = (lon_opt, lat_opt) {
                self.map_state.center_at(lat_lon(*lat, *lon));
                return;
            }
        }
    }

    /// Configures an HTTP Slippy Map tile source (raster or MVT vector).
    pub fn set_online_source(&mut self, url: &str, is_vector: bool, ctx: &egui::Context) {
        let source = CustomUrlSource {
            template: url.to_string(),
            is_vector,
        };
        self.tiles = Some(ActiveTiles::Http(HttpTiles::new(source, ctx.clone())));
        self.loaded_map_name = url
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .trim_end_matches("/{z}/{x}/{y}.png")
            .trim_end_matches("/{z}/{x}/{y}.pbf")
            .to_string();
    }

    /// Configures an offline `.pmtiles` archive as the active map tile source.
    pub fn set_offline_pmtiles(&mut self, path: &Path, ctx: &egui::Context) {
        let style = if pmtiles_is_vector(path) {
            offline_vector_style()
        } else {
            Style::default()
        };
        self.tiles = Some(ActiveTiles::PmTiles(PmTiles::with_style(
            path,
            style,
            ctx.clone(),
        )));
        self.loaded_map_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("offline.pmtiles")
            .to_string();
    }

    /// Imports a radiation track from a `GeoJSON` or CSV file and selects it.
    ///
    /// # Errors
    ///
    /// Returns an error message if `path` cannot be read or fails to parse as a valid track file.
    pub fn import_track_from_file(&mut self, path: &Path) -> Result<(), String> {
        let track = MapTrack::import_from_file(path)?;
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Imported Track")
            .to_string();
        self.on_spectrogram_added(&name);
        self.tracks.insert(name.clone(), track);
        self.selected_track = name;
        self.recompute_auto_levels();
        Ok(())
    }

    /// Serializes the currently selected track to `GeoJSON`, returning `(track_name, geojson)`.
    pub fn selected_track_geojson(&self) -> Option<(String, serde_json::Value)> {
        let track_name = self.selected_track.clone();
        self.tracks
            .get(&track_name)
            .map(|track| (track_name, track.to_geojson()))
    }

    /// Renders the map toolbar, canvas, and histogram LUT sidebar, returning toolbar button clicks.
    pub fn render_screen(
        &mut self,
        ui: &mut egui::Ui,
        point_alpha: u8,
    ) -> (bool, bool, bool, bool) {
        let mut action_load_offline = false;
        let mut action_load_online = false;
        let mut action_import_track = false;
        let mut action_export_geojson = false;

        // --- 1. Top Toolbar ---
        let metrics = UiMetrics::from_ui(ui);
        toolbar(ui, |ui| {
            ui.menu_button("Map Options", |ui| {
                if ui.button("Load Offline Map (.pmtiles)").clicked() {
                    action_load_offline = true;
                    ui.close();
                }
                if ui.button("Load Online Map").clicked() {
                    action_load_online = true;
                    ui.close();
                }
                ui.separator();
                if ui.button("Import Simple Track").clicked() {
                    action_import_track = true;
                    ui.close();
                }
                if ui.button("To .geojson").clicked() {
                    action_export_geojson = true;
                    ui.close();
                }
            });

            let (lon_str, lat_str) = self.hover_lat_lon.map_or_else(
                || ("---".to_string(), "---".to_string()),
                |(lat, lon)| (format!("{lon:.6}"), format!("{lat:.6}")),
            );
            ui.label(format!(
                "Longitude: {lon_str}   Latitude: {lat_str}   Loaded Map: {}",
                self.loaded_map_name
            ));

            let prev_track = self.selected_track.clone();
            egui::ComboBox::from_id_salt("map_track_combo")
                .width(metrics.clamp_em(11.0, 130.0, 180.0))
                .selected_text(if prev_track.is_empty() {
                    "(no track)"
                } else {
                    &prev_track
                })
                .show_ui(ui, |ui| {
                    for name in &self.track_names {
                        ui.selectable_value(&mut self.selected_track, name.clone(), name);
                    }
                });
            if self.selected_track != prev_track {
                self.recompute_auto_levels();
            }

            let curr_label = self
                .data_kinds
                .iter()
                .find(|(_, k)| k == &self.selected_data_key)
                .map_or("Count Rate [/s]", |(l, _)| l.as_str())
                .to_string();
            let prev_key = self.selected_data_key.clone();
            egui::ComboBox::from_id_salt("map_data_kind_combo")
                .selected_text(curr_label)
                .show_ui(ui, |ui| {
                    for (label, key) in &self.data_kinds {
                        ui.selectable_value(&mut self.selected_data_key, key.clone(), label);
                    }
                });
            if self.selected_data_key != prev_key {
                self.recompute_auto_levels();
            }
        });

        ui.separator();

        // --- 2. Walkers Map + Right LUT Bar + Bottom GPS / Attribution Status Strip ---
        let gps_text = self
            .latest_gps
            .as_ref()
            .map_or_else(|| "GPS: Disconnected".to_string(), format_gps);
        let tile_attribution = self.tiles.as_mut().map(|t| t.as_tiles_mut().attribution());
        let lut_w = metrics.clamp_em(10.5, 136.0, 180.0);
        let status_h = metrics.gap.y.mul_add(2.0, metrics.row_h);
        let screen_cell = std::cell::RefCell::new(&mut *self);

        Split::vertical("map_main_split")
            .pane(SizeSpec::Fill { min: 160.0 }, ScrollMode::None, |ui| {
                Split::horizontal("map_canvas_and_lut")
                    .pane(SizeSpec::Fill { min: 200.0 }, ScrollMode::None, |ui| {
                        let screen = &mut *screen_cell.borrow_mut();
                        let gps_pos = if screen.gps_connected {
                            screen
                                .latest_gps
                                .as_ref()
                                .filter(|g| g.valid)
                                .and_then(|g| Some(lat_lon(g.latitude?, g.longitude?)))
                        } else {
                            None
                        };
                        let my_position =
                            gps_pos.unwrap_or_else(|| lat_lon(55.591_592_4, 12.998_014_9));
                        let mut tiles = screen.tiles.take();

                        let has_map = tiles.is_some();
                        let tiles_ref = tiles.as_mut().map(ActiveTiles::as_tiles_mut);
                        let mut map_widget =
                            Map::new(tiles_ref, &mut screen.map_state, my_position)
                                .zoom_with_ctrl(false);
                        if has_map {
                            let active_track = screen.tracks.get(&screen.selected_track);
                            let plugin = TrackOverlayPlugin {
                                track: active_track,
                                data_key: &screen.selected_data_key,
                                lut_state: &screen.lut_state,
                                alpha: point_alpha,
                                gps_pos,
                                hover_out: &mut screen.hover_lat_lon,
                            };
                            map_widget = map_widget.with_plugin(plugin);
                        }

                        ui.add(map_widget);
                        screen.tiles = tiles;
                    })
                    .pane(SizeSpec::Fixed(lut_w), ScrollMode::None, |ui| {
                        let screen = &mut *screen_cell.borrow_mut();
                        draw_lut_sidebar(screen, ui);
                    })
                    .show(ui);
            })
            .pane(SizeSpec::Fixed(status_h), ScrollMode::None, |ui| {
                if let Some(attr) = tile_attribution
                    && !attr.text.is_empty()
                {
                    Split::horizontal("map_status_bar")
                        .pane(SizeSpec::Fill { min: 120.0 }, ScrollMode::None, |ui| {
                            ui.add(egui::Label::new(&gps_text).truncate());
                        })
                        .pane(
                            SizeSpec::Fraction {
                                ratio: 0.4,
                                min: 100.0,
                                max: Some(360.0),
                            },
                            ScrollMode::None,
                            |ui| {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if attr.url.is_empty() {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(attr.text).small(),
                                                )
                                                .truncate(),
                                            );
                                        } else {
                                            ui.hyperlink_to(
                                                egui::RichText::new(attr.text).small(),
                                                attr.url,
                                            );
                                        }
                                    },
                                );
                            },
                        )
                        .show(ui);
                } else {
                    ui.add(egui::Label::new(&gps_text).truncate());
                }
            })
            .show(ui);

        (
            action_load_offline,
            action_load_online,
            action_import_track,
            action_export_geojson,
        )
    }
    /// Renders the map screen along with its online-map and file dialogs.
    pub fn render(
        &mut self,
        ui: &mut egui::Ui,
        settings: &SharedSettings,
        modal_stack: &mut Vec<Modal>,
    ) {
        self.poll_file_slot(ui.ctx(), modal_stack);

        let point_alpha = settings.read_settings().gps.point_alpha;
        let (action_load_offline, action_load_online, action_import_track, action_export_geojson) =
            self.render_screen(ui, point_alpha);

        if action_load_online {
            let last_url = settings.read_settings().session.last_map_url.clone();
            self.online_dialog.open_with_url(&last_url);
        }

        if let Some((url, mut is_vector, save_url)) = self.online_dialog.render(ui) {
            if save_url {
                settings.write_settings().session.last_map_url = url.clone();
            }
            if is_vector
                && (url.ends_with(".png") || url.ends_with(".jpg") || url.ends_with(".jpeg"))
            {
                is_vector = false;
                modal_stack.push(Modal::root(ModalKind::Info(InfoModal::new(
                    "Raster Detected",
                    "The given URL was identified as raster but vector was chosen. The map will be loaded as raster.",
                ))));
            }
            if !url.contains("{z}/{x}/{y}") {
                modal_stack.push(Modal::root(ModalKind::Confirm(ConfirmModal::new(
                    "Invalid Tile Pattern",
                    "The given URL does not contain '{z}/{x}/{y}'. Continue anyway?",
                    ConfirmAction::MapOnlineSource {
                        url,
                        is_vector,
                        ctx: ui.ctx().clone(),
                    },
                ))));
            } else {
                self.set_online_source(&url, is_vector, ui.ctx());
            }
        }

        if action_load_offline {
            let dlg = rfd::FileDialog::new().add_filter("PMTiles", &["pmtiles"]);
            self.pending_file_op = Some(PendingMapFileOp::OfflineMap);
            self.file_slot.spawn(ui.ctx(), move || dlg.pick_file());
        }

        if action_import_track {
            let last_dir = settings.read_settings().paths.last_opened_dir.clone();
            let dialog = rfd::FileDialog::new()
                .add_filter("Track Files", &["geojson", "rctrk", "csv", "tsv"])
                .set_directory(luracs_core::initial_dialog_dir(&last_dir));
            self.pending_file_op = Some(PendingMapFileOp::ImportTrack);
            self.file_slot.spawn(ui.ctx(), move || dialog.pick_file());
        }

        if action_export_geojson {
            if let Some((track_name, geojson)) = self.selected_track_geojson() {
                let dlg = rfd::FileDialog::new()
                    .add_filter("GeoJSON", &["geojson"])
                    .set_file_name(format!("{track_name}.geojson"));
                self.pending_file_op = Some(PendingMapFileOp::ExportGeoJson(geojson));
                self.file_slot.spawn(ui.ctx(), move || dlg.save_file());
            } else {
                modal_stack.push(Modal::root(ModalKind::Info(InfoModal::new(
                    "No Track",
                    "No track selected to export.",
                ))));
            }
        }
    }
    fn recompute_auto_levels(&mut self) {
        let Some(track) = self.tracks.get(&self.selected_track) else {
            return;
        };
        let Some(vals) = track.values_for(&self.selected_data_key) else {
            return;
        };
        self.lut_state.set_data(vals, 48, false);
        if !self.auto_levels {
            return;
        }
        let mut valid: Vec<f64> = vals.iter().copied().filter(|v| v.is_finite()).collect();
        if valid.is_empty() {
            return;
        }
        valid.sort_by(f64::total_cmp);
        let lo_idx = ((valid.len() - 1) as f64 * 0.01).round() as usize;
        let hi_idx = ((valid.len() - 1) as f64 * 0.99).round() as usize;
        let lo = valid[lo_idx];
        let hi = valid[hi_idx].max(lo + 0.01);
        self.lut_state.set_levels(lo, hi);
        self.lut_state.auto_range();
    }
    fn poll_file_slot(&mut self, ctx: &egui::Context, modal_stack: &mut Vec<Modal>) {
        let Some(Some(path)) = self.file_slot.take_ready() else {
            return;
        };
        let Some(op) = self.pending_file_op.take() else {
            return;
        };
        match op {
            PendingMapFileOp::OfflineMap => {
                self.set_offline_pmtiles(&path, ctx);
            }
            PendingMapFileOp::ImportTrack => {
                if let Err(e) = self.import_track_from_file(&path) {
                    tracing::error!(path = %path.display(), error = %e, "Failed to import map track");
                    modal_stack.push(Modal::root(ModalKind::Info(InfoModal::new(
                        "Import Track Failed",
                        e,
                    ))));
                } else {
                    tracing::info!(path = %path.display(), "Imported map track");
                }
            }
            PendingMapFileOp::ExportGeoJson(geojson) => {
                match serde_json::to_string_pretty(&geojson)
                    .map_err(|e| e.to_string())
                    .and_then(|s| std::fs::write(&path, s).map_err(|e| e.to_string()))
                {
                    Ok(()) => {
                        tracing::info!(path = %path.display(), "Exported GeoJSON track");
                        modal_stack.push(Modal::root(ModalKind::Info(InfoModal::new(
                            "GeoJSON Exported",
                            format!("Saved track to {}", path.display()),
                        ))));
                    }
                    Err(e) => {
                        tracing::error!(path = %path.display(), error = %e, "Failed to export GeoJSON track");
                        modal_stack.push(Modal::root(ModalKind::Info(InfoModal::new(
                            "Export Failed",
                            e,
                        ))));
                    }
                }
            }
        }
    }
}

fn draw_lut_sidebar(screen: &mut MapScreen, ui: &mut egui::Ui) {
    let metrics = UiMetrics::from_ui(ui);
    let avail_w = ui.available_width().max(100.0);
    let selected_label = screen
        .lut_state
        .gradient
        .preset
        .map_or("custom", GradientPreset::label);
    egui::ComboBox::from_id_salt("map_colormap_preset")
        .width(avail_w)
        .selected_text(selected_label)
        .show_ui(ui, |ui| {
            for preset in GradientPreset::ALL {
                if ui
                    .selectable_label(
                        screen.lut_state.gradient.preset == Some(preset),
                        preset.label(),
                    )
                    .clicked()
                {
                    screen.lut_state.gradient.load_preset_with_stops(preset, 4);
                }
            }
        });

    let footer_reserve = metrics.row_h.mul_add(3.5, metrics.gap.y * 4.0);
    let lut_h = (ui.available_height() - footer_reserve).max(80.0);
    let resp = HistogramLutWidget::new("map_lut_widget")
        .orientation(Orientation::Vertical)
        .size(egui::vec2(avail_w, lut_h))
        .show(ui, &mut screen.lut_state);
    if resp.levels_changed {
        screen.auto_levels = false;
    }

    ui.horizontal(|ui| {
        ui.label("Max:");
        if ui
            .add(
                egui::DragValue::new(&mut screen.lut_state.levels.1)
                    .speed(0.1)
                    .range((screen.lut_state.levels.0 + 0.001)..=1e6),
            )
            .changed()
        {
            screen.auto_levels = false;
        }
    });
    ui.horizontal(|ui| {
        ui.label("Min:");
        if ui
            .add(
                egui::DragValue::new(&mut screen.lut_state.levels.0)
                    .speed(0.1)
                    .range(0.0..=(screen.lut_state.levels.1 - 0.001).max(0.0)),
            )
            .changed()
        {
            screen.auto_levels = false;
        }
    });

    if ui.checkbox(&mut screen.auto_levels, "Auto").changed() && screen.auto_levels {
        screen.recompute_auto_levels();
    }
}
