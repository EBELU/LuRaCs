//! Interactive slippy map screen powered by `walkers` with online raster/vector
//! tile sources, offline `.pmtiles` archives, GPS tracking, and LUT-colored
//! survey tracks.

mod kriging;
mod overlay;
#[cfg(test)]
mod tests;
mod tiles;
mod tracks;

pub use kriging::MapFieldLayer;
pub use tiles::LoadOnlineMapDialog;
pub use tracks::MapTrack;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use craft_theme::Variant;
use craft_ui_contract::contract::{Bind, Props as _, Show as _, ShowContainer as _};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::Checkbox;
use eframe::egui;
use egui_histogram_lut::{GradientPreset, HistogramLutState, HistogramLutWidget, Orientation};
use serde_json::Value;
use walkers::{HttpTiles, Map, MapMemory, PmTiles, Position, Style, Tiles, lat_lon};

use luracs_egui_kit::layout::{ScrollMode, SizeSpec, Split, UiMetrics, toolbar};
use luracs_egui_kit::{ConfirmAction, ConfirmModal, InfoModal, Modal, ModalKind, PendingFileSlot};
use luracs_clients::{GpsData, format_gps};
use luracs_core::settings::{SharedSettings, SharedSettingsExt};
use luracs_core::{MappingBuffer, SpectrogramRoi};

use kriging::{KrigingCache, layer_values};
use overlay::TrackOverlayPlugin;
use tiles::{CustomUrlSource, offline_vector_style, pmtiles_is_vector};

enum ActiveTiles {
    Http(HttpTiles),
    PmTiles(PmTiles),
}

/// Interactive map screen displaying GPS position, survey tracks, and a
/// histogram LUT color-scale sidebar.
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
    field_layer: MapFieldLayer,
    kriging_cache: KrigingCache,

    gps_connected: bool,
    latest_gps: Option<GpsData>,
    /// Bounded live GPS breadcrumb trail recorded from incoming valid fixes.
    live_gps_trail: Vec<Position>,
    /// When `true`, continuously re-centers the map on incoming valid GPS fixes.
    pub track_current_location: bool,
    last_move_to_current: Option<Instant>,

    online_dialog: LoadOnlineMapDialog,
    file_slot: PendingFileSlot<Option<PathBuf>>,
    pending_file_op: Option<PendingMapFileOp>,
}

enum PendingMapFileOp {
    OfflineMap,
    ImportTrack,
    ExportGeoJson(Value),
}

fn draw_lut_sidebar(screen: &mut MapScreen, ui: &mut egui::Ui) {
    let metrics = UiMetrics::from_ui(ui);
    let avail_w = ui.available_width().max(100.0);
    let mut preset_sel = screen.lut_state.gradient.preset;
    let resp = luracs_egui_kit::widgets::CraftSelect::pairs(
        "map_colormap_preset",
        &mut preset_sel,
        GradientPreset::ALL.iter().map(|&p| (Some(p), p.label())),
    )
    .a11y_label("Colormap")
    .unlisted_label("custom")
    .width(avail_w)
    .show(ui);
    if resp.changed()
        && let Some(preset) = preset_sel
    {
        screen.lut_state.gradient.load_preset_with_stops(preset, 4);
    }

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
        let field_w = ui.available_width().max(64.0);
        if luracs_egui_kit::widgets::NumberField::new(&mut screen.lut_state.levels.1)
            .id_salt("map_lut_max")
            .speed(0.1)
            .range((screen.lut_state.levels.0 + 0.001)..=1e6)
            .width(field_w)
            .show(ui)
            .changed()
        {
            screen.auto_levels = false;
        }
    });
    ui.horizontal(|ui| {
        ui.label("Min:");
        let field_w = ui.available_width().max(64.0);
        if luracs_egui_kit::widgets::NumberField::new(&mut screen.lut_state.levels.0)
            .id_salt("map_lut_min")
            .speed(0.1)
            .range(0.0..=(screen.lut_state.levels.1 - 0.001).max(0.0))
            .width(field_w)
            .show(ui)
            .changed()
        {
            screen.auto_levels = false;
        }
    });

    if Checkbox::new(Bind::bound(&mut screen.auto_levels))
        .label("Auto")
        .show(ui)
        .value()
        .is_some()
        && screen.auto_levels
    {
        screen.recompute_auto_levels();
    }
}

impl ActiveTiles {
    fn as_tiles_mut(&mut self) -> &mut dyn Tiles {
        match self {
            Self::Http(t) => t,
            Self::PmTiles(t) => t,
        }
    }
}

impl MapScreen {
    /// Returns `true` if a GPS receiver is currently connected.
    #[must_use]
    pub const fn gps_connected(&self) -> bool {
        self.gps_connected
    }

    /// Imports a track file (`.geojson`, `.rctrk`, `.csv`, or `.tsv`) from
    /// `path`, selects it, and recomputes auto-levels.
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be read, has an unsupported
    /// extension, or contains no valid track points.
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

    /// Returns the most recent GPS fix received, if any.
    #[must_use]
    pub const fn latest_gps(&self) -> Option<&GpsData> {
        self.latest_gps.as_ref()
    }

    /// Returns the display name of the currently loaded map tile source.
    #[must_use]
    pub fn loaded_map_name(&self) -> &str {
        &self.loaded_map_name
    }

    /// Centers the map on the latest valid GPS position, if available.
    pub fn move_to_current(&mut self) {
        if let Some(gps) = &self.latest_gps
            && gps.valid
            && let (Some(lat), Some(lon)) = (gps.latitude, gps.longitude)
        {
            self.map_state.center_at(lat_lon(lat, lon));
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

    /// Creates a new map screen with default zoom, center, and Viridis LUT.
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
            field_layer: MapFieldLayer::PointsOnly,
            kriging_cache: KrigingCache::default(),
            gps_connected: false,
            latest_gps: None,
            live_gps_trail: Vec::new(),
            track_current_location: false,
            last_move_to_current: None,
            online_dialog: LoadOnlineMapDialog::default(),
            file_slot: PendingFileSlot::default(),
            pending_file_op: None,
        }
    }
    /// Updates GPS connection state, clearing any cached fix on disconnect.
    pub fn on_gps_connection(&mut self, connected: bool) {
        self.gps_connected = connected;
        if !connected {
            self.latest_gps = None;
            self.live_gps_trail.clear();
        }
    }

    /// Stores the latest GPS fix and re-centers the map on the first valid fix
    /// or whenever live tracking is enabled and at least `max_rate_s` seconds
    /// have elapsed since the last pan.
    pub fn on_gps_updated(&mut self, data: &GpsData, max_rate_s: f64) {
        const MAX_LIVE_GPS_TRAIL_POINTS: usize = 5_000;
        const MIN_TRAIL_STEP_DEG: f64 = 1e-6;

        let had_valid_fix = self.latest_gps.as_ref().is_some_and(|g| g.valid);
        self.gps_connected = true;
        self.latest_gps = Some(data.clone());
        if data.valid
            && let (Some(lat), Some(lon)) = (data.latitude, data.longitude)
        {
            let pos = lat_lon(lat, lon);
            let moved = self.live_gps_trail.last().is_none_or(|prev| {
                (prev.y() - lat).abs() >= MIN_TRAIL_STEP_DEG
                    || (prev.x() - lon).abs() >= MIN_TRAIL_STEP_DEG
            });
            if moved {
                if self.live_gps_trail.len() >= MAX_LIVE_GPS_TRAIL_POINTS {
                    self.live_gps_trail.remove(0);
                }
                self.live_gps_trail.push(pos);
            }
            if !had_valid_fix {
                self.map_state.center_at(pos);
                self.last_move_to_current = Some(Instant::now());
            } else if self.track_current_location {
                let ready = self
                    .last_move_to_current
                    .is_none_or(|t| t.elapsed().as_secs_f64() >= max_rate_s);
                if ready {
                    self.map_state.center_at(pos);
                    self.last_move_to_current = Some(Instant::now());
                }
            }
        }
    }

    /// Replaces the track for `logger_name` from a live [`MappingBuffer`]
    /// snapshot and refreshes auto-levels if it is currently selected.
    pub fn on_map_buffer_updated(&mut self, logger_name: &str, buffer: &MappingBuffer) {
        self.on_spectrogram_added(logger_name);
        let track = MapTrack::from_mapping_buffer(buffer);
        self.tracks.insert(logger_name.to_string(), track);
        if logger_name == self.selected_track {
            self.recompute_auto_levels();
        }
    }

    /// Registers a spectrogram ROI as a selectable map color-scale data series.
    pub fn on_roi_added(&mut self, roi: &SpectrogramRoi) {
        if !self.data_kinds.iter().any(|(_, k)| k == &roi.tag) {
            self.data_kinds.push((roi.alias.clone(), roi.tag.clone()));
        }
    }

    /// Removes a spectrogram ROI from the data-series selector and all tracks.
    pub fn on_roi_removed(&mut self, tag: &str) {
        self.data_kinds.retain(|(_, k)| k != tag);
        if self.selected_data_key == tag {
            self.selected_data_key = "count_rate".into();
        }
        for track in self.tracks.values_mut() {
            track.roi_counts.remove(tag);
        }
    }

    /// Updates the display label of an existing spectrogram ROI data series.
    pub fn on_roi_updated(&mut self, roi: &SpectrogramRoi) {
        if let Some((label, _)) = self.data_kinds.iter_mut().find(|(_, k)| k == &roi.tag) {
            *label = roi.alias.clone();
        }
    }

    /// Registers a spectrogram track entry and selects it if none is active.
    pub fn on_spectrogram_added(&mut self, name: &str) {
        if !self.track_names.iter().any(|n| n == name) {
            self.track_names.push(name.to_string());
        }
        self.tracks.entry(name.to_string()).or_default();
        if self.selected_track.is_empty() {
            self.selected_track = name.to_string();
        }
    }

    /// Removes a closed spectrogram's track and selects the next available one.
    pub fn on_spectrogram_closed(&mut self, name: &str) {
        self.track_names.retain(|n| n != name);
        self.tracks.remove(name);
        if self.selected_track == name {
            self.selected_track = self.track_names.first().cloned().unwrap_or_default();
        }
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
    /// Returns the active geostatistical surface overlay layer.
    #[must_use]
    pub const fn field_layer(&self) -> MapFieldLayer {
        self.field_layer
    }

    /// Switches the geostatistical surface overlay layer and refreshes LUT auto-levels.
    pub fn set_field_layer(&mut self, layer: MapFieldLayer) {
        if self.field_layer != layer {
            self.field_layer = layer;
            self.recompute_auto_levels();
        }
    }

    fn recompute_auto_levels(&mut self) {
        let Some(track) = self.tracks.get(&self.selected_track) else {
            return;
        };
        let vals_owned: Vec<f64>;
        let vals: &[f64] = if self.field_layer != MapFieldLayer::PointsOnly
            && let Some(grid) =
                self.kriging_cache
                    .get_or_fit(&self.selected_track, track, &self.selected_data_key)
        {
            vals_owned = layer_values(grid, self.field_layer).to_vec();
            &vals_owned
        } else {
            let Some(v) = track.values_for(&self.selected_data_key) else {
                return;
            };
            v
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
        // NOTE: auto-leveling clamps to the 1st–99th percentile so isolated
        // radiation spikes do not compress background contrast across the track.
        let lo_idx = ((valid.len() - 1) as f64 * 0.01).round() as usize;
        let hi_idx = ((valid.len() - 1) as f64 * 0.99).round() as usize;
        let lo = valid[lo_idx];
        let hi = valid[hi_idx].max(lo + 0.01);
        self.lut_state.set_levels(lo, hi);
        self.lut_state.auto_range();
    }

    /// Renders the map screen along with its online-map dialog and file dialogs.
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
            let dlg = luracs_egui_kit::FileDialog::open().filter("PMTiles", &["pmtiles"]);
            self.pending_file_op = Some(PendingMapFileOp::OfflineMap);
            self.file_slot.open_file(ui.ctx(), dlg);
        }

        if action_import_track {
            let last_dir = settings.read_settings().paths.last_opened_dir.clone();
            let dialog = luracs_egui_kit::FileDialog::open()
                .filter("Track Files", &["geojson", "rctrk", "csv", "tsv"])
                .directory(luracs_core::initial_dialog_dir(&last_dir));
            self.pending_file_op = Some(PendingMapFileOp::ImportTrack);
            self.file_slot.open_file(ui.ctx(), dialog);
        }

        if action_export_geojson {
            if let Some((track_name, geojson)) = self.selected_track_geojson() {
                let dlg = luracs_egui_kit::FileDialog::save()
                    .filter("GeoJSON", &["geojson"])
                    .file_name(format!("{track_name}.geojson"));
                self.pending_file_op = Some(PendingMapFileOp::ExportGeoJson(geojson));
                self.file_slot.save_file(ui.ctx(), dlg);
            } else {
                modal_stack.push(Modal::root(ModalKind::Info(InfoModal::new(
                    "No Track",
                    "No track selected to export.",
                ))));
            }
        }
    }
    /// Renders the map toolbar, slippy-map canvas, LUT sidebar, and status strip.
    ///
    /// Returns `(load_offline, load_online, import_track, export_geojson)`.
    pub fn render_screen(
        &mut self,
        ui: &mut egui::Ui,
        point_alpha: u8,
    ) -> (bool, bool, bool, bool) {
        let mut action_load_offline = false;
        let mut action_load_online = false;
        let mut action_import_track = false;
        let mut action_export_geojson = false;

        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
        let metrics = UiMetrics::from_ui(ui);
        let pad_x = tokens.size.pad_sm as i8;
        let pad_y = tokens.size.gap_xs as i8;
        egui::Frame::NONE
            .inner_margin(egui::Margin::symmetric(pad_x, pad_y))
            .show(ui, |ui| {
                toolbar(ui, |ui| {
                    let menu_id = ui.scope_id().with("map_options_menu_open");
                    let mut menu_open =
                        ui.data_mut(|d| d.get_temp::<bool>(menu_id).unwrap_or(false));
                    let anchor = Button::new("Map Options")
                        .variant(Variant::SECONDARY)
                        .show(ui);
                    if anchor.clicked() {
                        menu_open = !menu_open;
                    }
                    if menu_open {
                        let mut ran = false;
                        craft_ui_widgets::popover::Popover::new(
                            "Map Options",
                            Bind::bound(&mut menu_open),
                        )
                        .opened_by(&anchor.response)
                        .show(ui, |ui, _| {
                            craft_ui_widgets::menu::Menu::inline("Map Options").show(
                                ui,
                                |ui, _| {
                                    if craft_ui_widgets::menu::MenuItem::new(
                                        "Load Offline Map (.pmtiles)",
                                    )
                                    .show(ui)
                                    .ran
                                    {
                                        action_load_offline = true;
                                        ran = true;
                                    }
                                    if craft_ui_widgets::menu::MenuItem::new("Load Online Map")
                                        .show(ui)
                                        .ran
                                    {
                                        action_load_online = true;
                                        ran = true;
                                    }
                                    craft_ui_widgets::display::Divider::horizontal().show(ui);
                                    if craft_ui_widgets::menu::MenuItem::new("Import Simple Track")
                                        .show(ui)
                                        .ran
                                    {
                                        action_import_track = true;
                                        ran = true;
                                    }
                                    if craft_ui_widgets::menu::MenuItem::new("To .geojson")
                                        .show(ui)
                                        .ran
                                    {
                                        action_export_geojson = true;
                                        ran = true;
                                    }
                                    craft_ui_widgets::display::Divider::horizontal().show(ui);
                                    for layer in MapFieldLayer::ALL {
                                        let label = if self.field_layer == layer {
                                            format!("✓ {}", layer.label())
                                        } else {
                                            layer.label().to_owned()
                                        };
                                        if craft_ui_widgets::menu::MenuItem::new(label)
                                            .show(ui)
                                            .ran
                                        {
                                            self.set_field_layer(layer);
                                            ran = true;
                                        }
                                    }
                                },
                            );
                        });
                        if ran {
                            menu_open = false;
                        }
                    }
                    ui.data_mut(|d| d.insert_temp(menu_id, menu_open));

                    let (lon_str, lat_str) = self.hover_lat_lon.map_or_else(
                        || ("---".to_string(), "---".to_string()),
                        |(lat, lon)| (format!("{lon:.6}"), format!("{lat:.6}")),
                    );
                    ui.label(format!(
                        "Longitude: {lon_str}   Latitude: {lat_str}   Loaded Map: {}",
                        self.loaded_map_name
                    ));

                    let prev_track = self.selected_track.clone();
                    luracs_egui_kit::widgets::CraftSelect::pairs(
                        "map_track_combo",
                        &mut self.selected_track,
                        self.track_names.iter().map(|name| (name.clone(), name.as_str())),
                    )
                    .a11y_label("Track")
                    .unlisted_label("(no track)")
                    .width(metrics.clamp_em(11.0, 130.0, 180.0))
                    .show(ui);
                    if self.selected_track != prev_track {
                        self.recompute_auto_levels();
                    }

                    let prev_key = self.selected_data_key.clone();
                    luracs_egui_kit::widgets::CraftSelect::pairs(
                        "map_data_kind_combo",
                        &mut self.selected_data_key,
                        self.data_kinds
                            .iter()
                            .map(|(label, key)| (key.clone(), label.as_str())),
                    )
                    .a11y_label("Data Kind")
                    .unlisted_label("Count Rate [/s]")
                    .show(ui);
                    if self.selected_data_key != prev_key {
                        self.recompute_auto_levels();
                    }
                });
            });

        craft_ui_widgets::display::Divider::horizontal().show(ui);

        let gps_text = self.latest_gps.as_ref().map_or_else(
            || {
                if self.gps_connected {
                    "GPS: Waiting for fix...".to_string()
                } else {
                    "GPS: Disconnected".to_string()
                }
            },
            format_gps,
        );
        let tile_attribution = self.tiles.as_mut().map(|t| t.as_tiles_mut().attribution());
        let lut_w = metrics.clamp_em(10.5, 136.0, 180.0);
        let status_h = metrics.gap.y.mul_add(2.0, metrics.row_h);
        let screen_cell = std::cell::RefCell::new(&mut *self);

        Split::vertical("map_main_split")
            .pane(SizeSpec::Fill { min: 160.0 }, ScrollMode::None, |ui| {
                Split::horizontal("map_canvas_and_lut")
                    .pane(SizeSpec::Fill { min: 200.0 }, ScrollMode::None, |ui| {
                        let screen = &mut *screen_cell.borrow_mut();
                        let gps_pos = screen
                            .latest_gps
                            .as_ref()
                            .filter(|g| g.valid)
                            .and_then(|g| Some(lat_lon(g.latitude?, g.longitude?)));
                        let my_position =
                            gps_pos.unwrap_or_else(|| lat_lon(55.591_592_4, 12.998_014_9));
                        let mut tiles = screen.tiles.take();

                        let has_tiles = tiles.is_some();
                        let tiles_ref = tiles.as_mut().map(ActiveTiles::as_tiles_mut);
                        let field_layer = screen.field_layer;
                        let active_track = screen.tracks.get(&screen.selected_track);
                        let kriging = if field_layer == MapFieldLayer::PointsOnly {
                            None
                        } else {
                            active_track.and_then(|t| {
                                screen
                                    .kriging_cache
                                    .get_or_fit(&screen.selected_track, t, &screen.selected_data_key)
                                    .map(|g| (g, field_layer))
                            })
                        };
                        let plugin = TrackOverlayPlugin {
                            track: active_track,
                            data_key: &screen.selected_data_key,
                            lut_state: &screen.lut_state,
                            alpha: point_alpha,
                            gps_pos,
                            live_gps_trail: &screen.live_gps_trail,
                            has_tiles,
                            hover_out: &mut screen.hover_lat_lon,
                            kriging,
                        };
                        let map_widget = Map::new(tiles_ref, &mut screen.map_state, my_position)
                            .zoom_with_ctrl(false)
                            .with_plugin(plugin);

                        ui.add(map_widget);
                        screen.tiles = tiles;
                    })
                    .pane(SizeSpec::Fixed(lut_w), ScrollMode::None, |ui| {
                        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
                        egui::Frame::NONE
                            .inner_margin(egui::Margin::same(tokens.size.pad_sm as i8))
                            .show(ui, |ui| {
                                let screen = &mut *screen_cell.borrow_mut();
                                draw_lut_sidebar(screen, ui);
                            });
                    })
                    .show(ui);
            })
            .pane(SizeSpec::Fixed(status_h), ScrollMode::None, |ui| {
                egui::Frame::NONE
                    .inner_margin(egui::Margin::symmetric(pad_x, 0))
                    .show(ui, |ui| {
                        if let Some(attr) = tile_attribution
                            && !attr.text.is_empty()
                        {
                            Split::horizontal("map_status_bar")
                                .pane(SizeSpec::Fill { min: 120.0 }, ScrollMode::None, |ui| {
                                    ui.with_layout(
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.add(egui::Label::new(&gps_text).truncate());
                                        },
                                    );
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
                            ui.with_layout(
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.add(egui::Label::new(&gps_text).truncate());
                                },
                            );
                        }
                    });
            })
            .show(ui);

        (
            action_load_offline,
            action_load_online,
            action_import_track,
            action_export_geojson,
        )
    }

    /// Returns the name of the currently selected track, or an empty string if none.
    #[must_use]
    pub fn selected_track(&self) -> &str {
        &self.selected_track
    }

    /// Serializes the currently selected track as a `GeoJSON` `FeatureCollection`.
    pub fn selected_track_geojson(&self) -> Option<(String, serde_json::Value)> {
        let track_name = self.selected_track.clone();
        self.tracks
            .get(&track_name)
            .map(|track| (track_name, track.to_geojson()))
    }

    /// Loads an offline `.pmtiles` archive from `path`, selecting a vector style
    /// automatically when the archive header indicates vector tiles.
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

    /// Configures an online `{z}/{x}/{y}` HTTP tile source.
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

    /// Returns the number of registered tracks.
    #[must_use]
    pub const fn track_count(&self) -> usize {
        self.track_names.len()
    }
}

impl Default for MapScreen {
    fn default() -> Self {
        Self::new()
    }
}
