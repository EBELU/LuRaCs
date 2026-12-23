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

use luracs_clients::{GpsData, format_gps};
use luracs_core::settings::{SharedSettings, SharedSettingsExt as _};
use luracs_core::{MappingBuffer, SpectrogramRoi};
use luracs_egui_kit::layout::{ScrollMode, SizeSpec, Split, UiMetrics, toolbar};
use luracs_egui_kit::{ConfirmAction, ConfirmModal, InfoModal, Modal, ModalKind, PendingFileSlot};

use kriging::{KrigingCache, layer_values};
use overlay::TrackOverlayPlugin;
use tiles::{CustomUrlSource, LoadOnlineMapDialog, offline_vector_style, pmtiles_is_vector};
use tracks::MapTrack;

enum ActiveTiles {
    Http(HttpTiles),
    PmTiles(PmTiles),
}

enum PendingMapFileOp {
    ExportGeoJson(Value),
    ImportTrack,
    OfflineMap,
}

enum ToolbarAction {
    ExportGeoJson,
    ImportTrack,
    LoadOffline,
    LoadOnline,
}

/// Interactive map screen displaying GPS position, survey tracks, and a
/// histogram LUT color-scale sidebar.
pub struct MapScreen {
    auto_levels: bool,
    data_kinds: Vec<(String, String)>,
    field_layer: MapFieldLayer,
    file_slot: PendingFileSlot<Option<PathBuf>>,
    gps_connected: bool,
    hover_lat_lon: Option<(f64, f64)>,
    kriging_cache: KrigingCache,
    last_move_to_current: Option<Instant>,
    latest_gps: Option<GpsData>,
    /// Bounded live GPS breadcrumb trail recorded from incoming valid fixes.
    live_gps_trail: Vec<Position>,
    loaded_map_name: String,
    lut_state: HistogramLutState,
    map_state: MapMemory,
    online_dialog: LoadOnlineMapDialog,
    pending_file_op: Option<PendingMapFileOp>,
    selected_data_key: String,
    selected_track: String,
    tiles: Option<ActiveTiles>,
    /// When `true`, continuously re-centers the map on incoming valid GPS fixes.
    pub track_current_location: bool,
    track_names: Vec<String>,
    tracks: HashMap<String, MapTrack>,
}

impl std::fmt::Debug for MapScreen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MapScreen")
            .field("auto_levels", &self.auto_levels)
            .field("field_layer", &self.field_layer)
            .field("gps_connected", &self.gps_connected)
            .field("loaded_map_name", &self.loaded_map_name)
            .field("selected_data_key", &self.selected_data_key)
            .field("selected_track", &self.selected_track)
            .field("track_current_location", &self.track_current_location)
            .field("track_names", &self.track_names)
            .finish_non_exhaustive()
    }
}

impl ActiveTiles {
    fn as_tiles_mut(&mut self) -> &mut dyn Tiles {
        match self {
            Self::Http(http_tiles) => http_tiles,
            Self::PmTiles(pm_tiles) => pm_tiles,
        }
    }
}

impl Default for MapScreen {
    fn default() -> Self {
        Self::new()
    }
}

impl MapScreen {
    fn draw_map_canvas(&mut self, ui: &mut egui::Ui, point_alpha: u8) {
        let gps_pos = self
            .latest_gps
            .as_ref()
            .filter(|gps| gps.valid)
            .and_then(|gps| Some(lat_lon(gps.latitude?, gps.longitude?)));
        let my_position = gps_pos.unwrap_or_else(|| lat_lon(55.591_592_4_f64, 12.998_014_9_f64));
        let mut tiles = self.tiles.take();

        let has_tiles = tiles.is_some();
        let tiles_ref = tiles.as_mut().map(ActiveTiles::as_tiles_mut);
        let field_layer = self.field_layer;
        let active_track = self.tracks.get(&self.selected_track);
        let kriging = if field_layer == MapFieldLayer::PointsOnly {
            None
        } else {
            active_track.and_then(|track| {
                self.kriging_cache
                    .get_or_fit(&self.selected_track, track, &self.selected_data_key)
                    .map(|grid| (grid, field_layer))
            })
        };
        let plugin = TrackOverlayPlugin {
            alpha: point_alpha,
            data_key: &self.selected_data_key,
            gps_pos,
            has_tiles,
            hover_out: &mut self.hover_lat_lon,
            kriging,
            live_gps_trail: &self.live_gps_trail,
            lut_state: &self.lut_state,
            track: active_track,
        };
        let map_widget = Map::new(tiles_ref, &mut self.map_state, my_position)
            .zoom_with_ctrl(false)
            .with_plugin(plugin);

        ui.add(map_widget);
        self.tiles = tiles;
    }

    fn draw_map_options_items(
        &mut self,
        ui: &mut egui::Ui,
        action: &mut Option<ToolbarAction>,
    ) -> bool {
        if craft_ui_widgets::menu::MenuItem::new("Load Offline Map (.pmtiles)")
            .show(ui)
            .ran
        {
            *action = Some(ToolbarAction::LoadOffline);
            return true;
        }
        if craft_ui_widgets::menu::MenuItem::new("Load Online Map")
            .show(ui)
            .ran
        {
            *action = Some(ToolbarAction::LoadOnline);
            return true;
        }
        craft_ui_widgets::display::Divider::horizontal().show(ui);
        if craft_ui_widgets::menu::MenuItem::new("Import Simple Track")
            .show(ui)
            .ran
        {
            *action = Some(ToolbarAction::ImportTrack);
            return true;
        }
        if craft_ui_widgets::menu::MenuItem::new("To .geojson")
            .show(ui)
            .ran
        {
            *action = Some(ToolbarAction::ExportGeoJson);
            return true;
        }
        craft_ui_widgets::display::Divider::horizontal().show(ui);
        for layer in MapFieldLayer::ALL {
            let label = if self.field_layer == layer {
                format!("✓ {}", layer.label())
            } else {
                layer.label().to_owned()
            };
            if craft_ui_widgets::menu::MenuItem::new(label).show(ui).ran {
                self.set_field_layer(layer);
                return true;
            }
        }
        false
    }

    fn draw_map_options_menu(&mut self, ui: &mut egui::Ui, action: &mut Option<ToolbarAction>) {
        let menu_id = ui.scope_id().with("map_options_menu_open");
        let mut menu_open = ui.data_mut(|data| data.get_temp::<bool>(menu_id).unwrap_or(false));
        let anchor = Button::new("Map Options")
            .variant(Variant::SECONDARY)
            .show(ui);
        if anchor.clicked() {
            menu_open = !menu_open;
        }
        if menu_open {
            let mut ran = false;
            craft_ui_widgets::popover::Popover::new("Map Options", Bind::bound(&mut menu_open))
                .opened_by(&anchor.response)
                .show(ui, |pop_ui, _| {
                    craft_ui_widgets::menu::Menu::inline("Map Options").show(
                        pop_ui,
                        |menu_ui, _| {
                            ran |= self.draw_map_options_items(menu_ui, action);
                        },
                    );
                });
            if ran {
                menu_open = false;
            }
        }
        ui.data_mut(|data| data.insert_temp(menu_id, menu_open));
    }

    fn draw_toolbar(&mut self, ui: &mut egui::Ui) -> Option<ToolbarAction> {
        let mut action = None;
        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
        let metrics = UiMetrics::from_ui(ui);
        let pad_x = crate::f32_to_i8_clamped(tokens.size.pad_sm);
        let pad_y = crate::f32_to_i8_clamped(tokens.size.gap_xs);
        egui::Frame::NONE
            .inner_margin(egui::Margin::symmetric(pad_x, pad_y))
            .show(ui, |frame_ui| {
                toolbar(frame_ui, |bar_ui| {
                    self.draw_map_options_menu(bar_ui, &mut action);

                    let (lon_str, lat_str) = self.hover_lat_lon.map_or_else(
                        || ("---".to_owned(), "---".to_owned()),
                        |(lat, lon)| (format!("{lon:.6}"), format!("{lat:.6}")),
                    );
                    bar_ui.label(format!(
                        "Longitude: {lon_str}   Latitude: {lat_str}   Loaded Map: {}",
                        self.loaded_map_name
                    ));

                    let prev_track = self.selected_track.clone();
                    luracs_egui_kit::widgets::CraftSelect::pairs(
                        "map_track_combo",
                        &mut self.selected_track,
                        self.track_names
                            .iter()
                            .map(|name| (name.clone(), name.as_str())),
                    )
                    .a11y_label("Track")
                    .unlisted_label("(no track)")
                    .width(metrics.clamp_em(11.0_f32, 130.0_f32, 180.0_f32))
                    .show(bar_ui);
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
                    .show(bar_ui);
                    if self.selected_data_key != prev_key {
                        self.recompute_auto_levels();
                    }
                });
            });
        action
    }

    /// Returns the active geostatistical surface overlay layer.
    #[must_use]
    pub const fn field_layer(&self) -> MapFieldLayer {
        self.field_layer
    }

    /// Returns `true` if a GPS receiver is currently connected.
    #[must_use]
    pub const fn gps_connected(&self) -> bool {
        self.gps_connected
    }

    fn handle_export_geojson(path: &Path, geojson: &Value, modal_stack: &mut Vec<Modal>) {
        match serde_json::to_string_pretty(geojson)
            .map_err(|err| err.to_string())
            .and_then(|json_text| std::fs::write(path, json_text).map_err(|err| err.to_string()))
        {
            Ok(()) => {
                tracing::info!(path = %path.display(), "Exported GeoJSON track");
                modal_stack.push(Modal::root(ModalKind::Info(InfoModal::new(
                    "GeoJSON Exported",
                    format!("Saved track to {}", path.display()),
                ))));
            }
            Err(err) => {
                tracing::error!(path = %path.display(), error = %err, "Failed to export GeoJSON track");
                modal_stack.push(Modal::root(ModalKind::Info(InfoModal::new(
                    "Export Failed",
                    err,
                ))));
            }
        }
    }

    fn handle_import_track(&mut self, path: &Path, modal_stack: &mut Vec<Modal>) {
        if let Err(err) = self.import_track_from_file(path) {
            tracing::error!(path = %path.display(), error = %err, "Failed to import map track");
            modal_stack.push(Modal::root(ModalKind::Info(InfoModal::new(
                "Import Track Failed",
                err,
            ))));
        } else {
            tracing::info!(path = %path.display(), "Imported map track");
        }
    }

    fn handle_online_dialog(
        &mut self,
        ui: &egui::Ui,
        settings: &SharedSettings,
        modal_stack: &mut Vec<Modal>,
    ) {
        let Some((url, mut is_vector, save_url)) = self.online_dialog.render(ui) else {
            return;
        };
        if save_url {
            settings
                .write_settings()
                .session
                .last_map_url
                .clone_from(&url);
        }
        let has_raster_ext = Path::new(&url)
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                ext.eq_ignore_ascii_case("png")
                    || ext.eq_ignore_ascii_case("jpg")
                    || ext.eq_ignore_ascii_case("jpeg")
            });
        if is_vector && has_raster_ext {
            is_vector = false;
            modal_stack.push(Modal::root(ModalKind::Info(InfoModal::new(
                "Raster Detected",
                "The given URL was identified as raster but vector was chosen. The map will be loaded as raster.",
            ))));
        }
        if url.contains("{z}/{x}/{y}") {
            self.set_online_source(&url, is_vector, ui.ctx());
        } else {
            modal_stack.push(Modal::root(ModalKind::Confirm(ConfirmModal::new(
                "Invalid Tile Pattern",
                "The given URL does not contain '{z}/{x}/{y}'. Continue anyway?",
                ConfirmAction::MapOnlineSource {
                    ctx: ui.ctx().clone(),
                    is_vector,
                    url,
                },
            ))));
        }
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
            .and_then(|os_str| os_str.to_str())
            .unwrap_or("Imported Track")
            .to_owned();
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
        drop(map_state.set_zoom(13.0_f64));
        map_state.center_at(lat_lon(55.591_592_4_f64, 12.998_014_9_f64));

        Self {
            auto_levels: true,
            data_kinds: vec![
                ("Count Rate [/s]".into(), "count_rate".into()),
                ("Dose Rate [µSv/h]".into(), "dose_rate".into()),
            ],
            field_layer: MapFieldLayer::PointsOnly,
            file_slot: PendingFileSlot::default(),
            gps_connected: false,
            hover_lat_lon: None,
            kriging_cache: KrigingCache::default(),
            last_move_to_current: None,
            latest_gps: None,
            live_gps_trail: Vec::new(),
            loaded_map_name: String::new(),
            lut_state: {
                let mut lut = HistogramLutState::new_with_stops(GradientPreset::Viridis, 4);
                lut.set_levels(0.0_f64, 0.2_f64);
                lut.view_range = (0.0_f64, 0.2_f64);
                lut
            },
            map_state,
            online_dialog: LoadOnlineMapDialog::default(),
            pending_file_op: None,
            selected_data_key: "count_rate".into(),
            selected_track: String::new(),
            tiles: None,
            track_current_location: false,
            track_names: Vec::new(),
            tracks: HashMap::new(),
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
        const MIN_TRAIL_STEP_DEG: f64 = 1e-6_f64;

        let had_valid_fix = self.latest_gps.as_ref().is_some_and(|gps| gps.valid);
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
                    .is_none_or(|prev_instant| prev_instant.elapsed().as_secs_f64() >= max_rate_s);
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
        self.tracks.insert(logger_name.to_owned(), track);
        if logger_name == self.selected_track {
            self.recompute_auto_levels();
        }
    }

    /// Registers a spectrogram ROI as a selectable map color-scale data series.
    pub fn on_roi_added(&mut self, roi: &SpectrogramRoi) {
        if !self.data_kinds.iter().any(|(_, key)| key == &roi.tag) {
            self.data_kinds.push((roi.alias.clone(), roi.tag.clone()));
        }
    }

    /// Removes a spectrogram ROI from the data-series selector and all tracks.
    pub fn on_roi_removed(&mut self, tag: &str) {
        self.data_kinds.retain(|(_, key)| key != tag);
        if self.selected_data_key == tag {
            self.selected_data_key = "count_rate".into();
        }
        for name in &self.track_names {
            if let Some(track) = self.tracks.get_mut(name) {
                track.roi_counts.remove(tag);
            }
        }
    }

    /// Updates the display label of an existing spectrogram ROI data series.
    pub fn on_roi_updated(&mut self, roi: &SpectrogramRoi) {
        if let Some((label, _)) = self.data_kinds.iter_mut().find(|(_, key)| key == &roi.tag) {
            label.clone_from(&roi.alias);
        }
    }

    /// Registers a spectrogram track entry and selects it if none is active.
    pub fn on_spectrogram_added(&mut self, name: &str) {
        if !self.track_names.iter().any(|existing| existing == name) {
            self.track_names.push(name.to_owned());
        }
        self.tracks.entry(name.to_owned()).or_default();
        if self.selected_track.is_empty() {
            name.clone_into(&mut self.selected_track);
        }
    }

    /// Removes a closed spectrogram's track and selects the next available one.
    pub fn on_spectrogram_closed(&mut self, name: &str) {
        self.track_names.retain(|existing| existing != name);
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
            PendingMapFileOp::OfflineMap => self.set_offline_pmtiles(&path, ctx),
            PendingMapFileOp::ImportTrack => self.handle_import_track(&path, modal_stack),
            PendingMapFileOp::ExportGeoJson(geojson) => {
                Self::handle_export_geojson(&path, &geojson, modal_stack);
            }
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
            let Some(track_vals) = track.values_for(&self.selected_data_key) else {
                return;
            };
            track_vals
        };
        self.lut_state.set_data(vals, 48, false);
        if !self.auto_levels {
            return;
        }
        let mut valid: Vec<f64> = vals.iter().copied().filter(|val| val.is_finite()).collect();
        if valid.is_empty() {
            return;
        }
        valid.sort_by(f64::total_cmp);
        // NOTE: auto-leveling clamps to the 1st–99th percentile so isolated
        // radiation spikes do not compress background contrast across the track.
        let last_idx = crate::usize_to_f64(valid.len().saturating_sub(1));
        let lo_idx = crate::f64_to_usize_saturating((last_idx * 0.01_f64).round());
        let hi_idx = crate::f64_to_usize_saturating((last_idx * 0.99_f64).round());
        let (Some(&lo), Some(&hi_raw)) = (valid.get(lo_idx), valid.get(hi_idx)) else {
            return;
        };
        let hi = hi_raw.max(lo + 0.01_f64);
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

        self.handle_online_dialog(ui, settings, modal_stack);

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
        let action = self.draw_toolbar(ui);

        craft_ui_widgets::display::Divider::horizontal().show(ui);

        let gps_text = self.latest_gps.as_ref().map_or_else(
            || {
                if self.gps_connected {
                    "GPS: Waiting for fix...".to_owned()
                } else {
                    "GPS: Disconnected".to_owned()
                }
            },
            format_gps,
        );
        let tile_attribution = self
            .tiles
            .as_mut()
            .map(|tiles| tiles.as_tiles_mut().attribution());
        let metrics = UiMetrics::from_ui(ui);
        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
        let pad_x = crate::f32_to_i8_clamped(tokens.size.pad_sm);
        let lut_w = metrics.clamp_em(9.5_f32, 132.0_f32, 192.0_f32);
        let status_h = metrics.gap.y.mul_add(2.0_f32, metrics.row_h);
        let screen_cell = std::cell::RefCell::new(&mut *self);

        Split::vertical("map_main_split")
            .pane(
                SizeSpec::Fill { min: 160.0_f32 },
                ScrollMode::None,
                |main_ui| {
                    Split::horizontal("map_canvas_and_lut")
                        .pane(
                            SizeSpec::Fill { min: 200.0_f32 },
                            ScrollMode::None,
                            |canvas_ui| {
                                screen_cell
                                    .borrow_mut()
                                    .draw_map_canvas(canvas_ui, point_alpha);
                            },
                        )
                        .pane(SizeSpec::Fixed(lut_w), ScrollMode::None, |lut_ui| {
                            let pane_tokens =
                                luracs_egui_kit::theme_egui::tokens_from_ctx(lut_ui.ctx());
                            egui::Frame::NONE
                                .inner_margin(egui::Margin::same(crate::f32_to_i8_clamped(
                                    pane_tokens.size.pad_sm,
                                )))
                                .show(lut_ui, |inner_ui| {
                                    draw_lut_sidebar(&mut screen_cell.borrow_mut(), inner_ui);
                                });
                        })
                        .show(main_ui);
                },
            )
            .pane(SizeSpec::Fixed(status_h), ScrollMode::None, |status_ui| {
                draw_status_bar(status_ui, pad_x, &gps_text, tile_attribution);
            })
            .show(ui);

        (
            matches!(action, Some(ToolbarAction::LoadOffline)),
            matches!(action, Some(ToolbarAction::LoadOnline)),
            matches!(action, Some(ToolbarAction::ImportTrack)),
            matches!(action, Some(ToolbarAction::ExportGeoJson)),
        )
    }

    /// Returns the name of the currently selected track, or an empty string if none.
    #[must_use]
    pub fn selected_track(&self) -> &str {
        &self.selected_track
    }

    /// Serializes the currently selected track as a `GeoJSON` `FeatureCollection`.
    #[must_use]
    pub fn selected_track_geojson(&self) -> Option<(String, Value)> {
        let track_name = self.selected_track.clone();
        self.tracks
            .get(&track_name)
            .map(|track| (track_name, track.to_geojson()))
    }

    /// Switches the geostatistical surface overlay layer and refreshes LUT auto-levels.
    pub fn set_field_layer(&mut self, layer: MapFieldLayer) {
        if self.field_layer != layer {
            self.field_layer = layer;
            self.recompute_auto_levels();
        }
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
        path.file_name()
            .and_then(|os_str| os_str.to_str())
            .unwrap_or("offline.pmtiles")
            .clone_into(&mut self.loaded_map_name);
    }

    /// Configures an online `{z}/{x}/{y}` HTTP tile source.
    pub fn set_online_source(&mut self, url: &str, is_vector: bool, ctx: &egui::Context) {
        let source = CustomUrlSource {
            is_vector,
            template: url.to_owned(),
        };
        self.tiles = Some(ActiveTiles::Http(HttpTiles::new(source, ctx.clone())));
        url.trim_start_matches("https://")
            .trim_start_matches("http://")
            .trim_end_matches("/{z}/{x}/{y}.png")
            .trim_end_matches("/{z}/{x}/{y}.pbf")
            .clone_into(&mut self.loaded_map_name);
    }

    /// Returns the number of registered tracks.
    #[must_use]
    pub const fn track_count(&self) -> usize {
        self.track_names.len()
    }
}

fn draw_lut_sidebar(screen: &mut MapScreen, ui: &mut egui::Ui) {
    let metrics = UiMetrics::from_ui(ui);
    let avail_w = ui.available_width().max(76.0_f32);
    let mut preset_sel = screen.lut_state.gradient.preset;
    let preset_resp = luracs_egui_kit::widgets::CraftSelect::pairs(
        "map_colormap_preset",
        &mut preset_sel,
        GradientPreset::ALL
            .iter()
            .map(|&preset| (Some(preset), preset.label())),
    )
    .a11y_label("Colormap")
    .unlisted_label("custom")
    .width(avail_w)
    .show(ui);
    if preset_resp.changed()
        && let Some(preset) = preset_sel
    {
        screen.lut_state.gradient.load_preset_with_stops(preset, 4);
    }

    let footer_reserve = metrics.row_h.mul_add(3.5_f32, metrics.gap.y * 4.0_f32);
    let lut_h = (ui.available_height() - footer_reserve).max(80.0_f32);
    let lut_resp = HistogramLutWidget::new("map_lut_widget")
        .orientation(Orientation::Vertical)
        .size(egui::vec2(avail_w, lut_h))
        .show(ui, &mut screen.lut_state);
    if lut_resp.levels_changed {
        screen.auto_levels = false;
    }

    ui.horizontal(|row_ui| {
        row_ui.label("Max:");
        let field_w = row_ui.available_width().max(44.0_f32);
        if luracs_egui_kit::widgets::NumberField::new(&mut screen.lut_state.levels.1)
            .id_salt("map_lut_max")
            .speed(0.1_f64)
            .range((screen.lut_state.levels.0 + 0.001_f64)..=1e6_f64)
            .width(field_w)
            .show(row_ui)
            .changed()
        {
            screen.auto_levels = false;
        }
    });
    ui.horizontal(|row_ui| {
        row_ui.label("Min:");
        let field_w = row_ui.available_width().max(44.0_f32);
        if luracs_egui_kit::widgets::NumberField::new(&mut screen.lut_state.levels.0)
            .id_salt("map_lut_min")
            .speed(0.1_f64)
            .range(0.0_f64..=(screen.lut_state.levels.1 - 0.001_f64).max(0.0_f64))
            .width(field_w)
            .show(row_ui)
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

fn draw_status_bar(
    ui: &mut egui::Ui,
    pad_x: i8,
    gps_text: &str,
    tile_attribution: Option<walkers::sources::Attribution>,
) {
    egui::Frame::NONE
        .inner_margin(egui::Margin::symmetric(pad_x, 0))
        .show(ui, |frame_ui| {
            if let Some(attr) = tile_attribution
                && !attr.text.is_empty()
            {
                Split::horizontal("map_status_bar")
                    .pane(
                        SizeSpec::Fill { min: 120.0_f32 },
                        ScrollMode::None,
                        |left_ui| {
                            left_ui.with_layout(
                                egui::Layout::left_to_right(egui::Align::Center),
                                |row_ui| {
                                    row_ui.add(egui::Label::new(gps_text).truncate());
                                },
                            );
                        },
                    )
                    .pane(
                        SizeSpec::Fraction {
                            max: Some(360.0_f32),
                            min: 100.0_f32,
                            ratio: 0.4_f32,
                        },
                        ScrollMode::None,
                        |right_ui| {
                            right_ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |row_ui| {
                                    if attr.url.is_empty() {
                                        row_ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(attr.text).small(),
                                            )
                                            .truncate(),
                                        );
                                    } else {
                                        row_ui.hyperlink_to(
                                            egui::RichText::new(attr.text).small(),
                                            attr.url,
                                        );
                                    }
                                },
                            );
                        },
                    )
                    .show(frame_ui);
            } else {
                frame_ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |row_ui| {
                    row_ui.add(egui::Label::new(gps_text).truncate());
                });
            }
        });
}
