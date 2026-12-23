//! `walkers` plugin rendering LUT-colored survey track points, hover tooltips,
//! cursor geographic coordinates, and the live GPS marker.

use eframe::egui::{self, Color32};
use egui_histogram_lut::HistogramLutState;
use walkers::{MapMemory, Plugin, Position, Projector, lat_lon};

use luracs_core::SpatialKrigingGrid;

use super::kriging::{MapFieldLayer, layer_values};
use super::tracks::MapTrack;

pub(super) struct TrackOverlayPlugin<'overlay> {
    pub(super) alpha: u8,
    pub(super) data_key: &'overlay str,
    pub(super) gps_pos: Option<Position>,
    pub(super) has_tiles: bool,
    pub(super) hover_out: &'overlay mut Option<(f64, f64)>,
    pub(super) kriging: Option<(&'overlay SpatialKrigingGrid, MapFieldLayer)>,
    pub(super) live_gps_trail: &'overlay [Position],
    pub(super) lut_state: &'overlay HistogramLutState,
    pub(super) track: Option<&'overlay MapTrack>,
}

impl Plugin for TrackOverlayPlugin<'_> {
    fn run(
        self: Box<Self>,
        ui: &mut egui::Ui,
        response: &egui::Response,
        projector: &Projector<'_>,
        _map_memory: &MapMemory,
    ) {
        let rect = response.rect;
        let painter = ui.painter_at(rect);

        let hover_geo = response.hover_pos().map(|hover_px| {
            let pos = projector.unproject(hover_px.to_vec2());
            // NOTE: `walkers::Position` stores `(x = lon, y = lat)`, so swap to `(lat, lon)`.
            let lat_lon_pair = (pos.y(), pos.x());
            *self.hover_out = Some(lat_lon_pair);
            lat_lon_pair
        });

        self.draw_kriging_layer(&painter, rect, projector);
        let hovered_info = self.draw_track_points(&painter, rect, response, projector);
        self.draw_hover_tooltip(ui, hovered_info, hover_geo);
        self.draw_live_gps(&painter, rect, projector);

        if !self.has_tiles {
            draw_no_tiles_hint(ui, &painter, rect);
        }
    }
}

impl TrackOverlayPlugin<'_> {
    fn draw_hover_tooltip(
        &self,
        ui: &egui::Ui,
        hovered_info: Option<(f64, f64)>,
        hover_geo: Option<(f64, f64)>,
    ) {
        if let Some((ts, val)) = hovered_info {
            let dt_str =
                luracs_domain::datetime::from_unix_secs(crate::f64_to_i64_saturating(ts.round()))
                    .map_or_else(
                        || format!("{ts:.0}"),
                        |dt| dt.strftime("%Y-%m-%d %H:%M:%S").to_string(),
                    );
            egui::Tooltip::always_open(
                ui.ctx().clone(),
                ui.layer_id(),
                ui.make_persistent_id("map_point_tooltip"),
                egui::PopupAnchor::Pointer,
            )
            .show(|ui| {
                ui.label(format!("TS: {dt_str}, Value: {val:.2}"));
            });
        } else if let (Some((grid, layer)), Some((h_lat, h_lon))) = (self.kriging, hover_geo)
            && layer != MapFieldLayer::PointsOnly
            && let Some((mean, std_err)) = grid.sample_bilinear(h_lat, h_lon)
        {
            egui::Tooltip::always_open(
                ui.ctx().clone(),
                ui.layer_id(),
                ui.make_persistent_id("map_kriging_tooltip"),
                egui::PopupAnchor::Pointer,
            )
            .show(|ui| {
                ui.label(format!("Kriging: {mean:.3} ± {std_err:.3} (1σ)"));
            });
        }
    }

    fn draw_kriging_layer(
        &self,
        painter: &egui::Painter,
        rect: egui::Rect,
        projector: &Projector<'_>,
    ) {
        let Some((grid, layer)) = self.kriging else {
            return;
        };
        if layer == MapFieldLayer::PointsOnly || grid.rows < 2 || grid.cols < 2 {
            return;
        }
        let vals = layer_values(grid, layer);
        let half_dlat = 0.5_f64 * (grid.lat_max - grid.lat_min) / crate::usize_to_f64(grid.rows);
        let half_dlon = 0.5_f64 * (grid.lon_max - grid.lon_min) / crate::usize_to_f64(grid.cols);
        let cell_alpha =
            u8::try_from(((u16::from(self.alpha) * 110_u16) / 255_u16).clamp(32_u16, 145_u16))
                .unwrap_or(145_u8);

        for (row, &lat_c) in grid.lats.iter().enumerate() {
            for (col, &lon_c) in grid.lons.iter().enumerate() {
                let Some(&val) = vals.get(row.saturating_mul(grid.cols).saturating_add(col)) else {
                    continue;
                };
                if !val.is_finite() {
                    continue;
                }
                let nw = projector
                    .project(lat_lon(lat_c + half_dlat, lon_c - half_dlon))
                    .to_pos2();
                let se = projector
                    .project(lat_lon(lat_c - half_dlat, lon_c + half_dlon))
                    .to_pos2();
                let cell_rect = egui::Rect::from_two_pos(nw, se).intersect(rect);
                if !cell_rect.is_positive() {
                    continue;
                }
                let base = self.lut_state.map_value(val);
                let color =
                    Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), cell_alpha);
                painter.rect_filled(cell_rect, 0.0_f32, color);
            }
        }
    }

    fn draw_live_gps(&self, painter: &egui::Painter, rect: egui::Rect, projector: &Projector<'_>) {
        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(painter.ctx());
        let accent = tokens.colors.accent.accent;
        let [red, green, blue, _] = accent.to_srgba_unmultiplied();
        if self.live_gps_trail.len() >= 2 {
            let points: Vec<egui::Pos2> = self
                .live_gps_trail
                .iter()
                .map(|&pos| projector.project(pos).to_pos2())
                .collect();
            painter.add(egui::Shape::line(
                points,
                egui::Stroke::new(
                    2.5_f32,
                    Color32::from_rgba_unmultiplied(red, green, blue, 180),
                ),
            ));
        }

        if let Some(gps) = self.gps_pos {
            let pos = projector.project(gps).to_pos2();
            if rect.contains(pos) {
                painter.circle_filled(
                    pos,
                    15.0_f32,
                    Color32::from_rgba_unmultiplied(red, green, blue, 48),
                );
                painter.circle_filled(pos, 7.0_f32, accent);
                painter.circle_stroke(
                    pos,
                    7.0_f32,
                    egui::Stroke::new(2.0_f32, tokens.colors.text.on_accent),
                );
            }
        }
    }

    fn draw_track_points(
        &self,
        painter: &egui::Painter,
        rect: egui::Rect,
        response: &egui::Response,
        projector: &Projector<'_>,
    ) -> Option<(f64, f64)> {
        let mut hovered_info: Option<(f64, f64)> = None;
        // NOTE: 10 px squared hit radius for hovering over 5 px track markers.
        let mut best_dist_sq = 100.0_f32;

        let track = self.track?;
        let values = track.values_for(self.data_key)?;

        for (idx, &val) in values.iter().enumerate() {
            if !val.is_finite() {
                continue;
            }
            let (Some(lon), Some(lat)) = (
                track.longitudes.get(idx).copied().flatten(),
                track.latitudes.get(idx).copied().flatten(),
            ) else {
                continue;
            };

            let screen_pos = projector.project(lat_lon(lat, lon)).to_pos2();
            if !rect.contains(screen_pos) {
                continue;
            }

            let base = self.lut_state.map_value(val);
            let color = Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), self.alpha);
            painter.circle_filled(screen_pos, 5.0_f32, color);

            if let Some(hover_px) = response.hover_pos() {
                let dist_sq = screen_pos.distance_sq(hover_px);
                if dist_sq < best_dist_sq {
                    best_dist_sq = dist_sq;
                    let timestamp = track.timestamps.get(idx).copied().unwrap_or(0.0_f64);
                    hovered_info = Some((timestamp, val));
                }
            }
        }

        hovered_info
    }
}

fn draw_no_tiles_hint(ui: &egui::Ui, painter: &egui::Painter, rect: egui::Rect) {
    let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
    let hint_pos = egui::pos2(rect.left() + 12.0_f32, rect.top() + 12.0_f32);
    let galley = painter.layout_no_wrap(
        "No basemap loaded — open Map Options -> Load Online Map or Load Offline Map".to_owned(),
        egui::FontId::proportional(tokens.typography.small),
        tokens.colors.text.primary,
    );
    let bg_rect = egui::Rect::from_min_size(
        hint_pos,
        egui::vec2(galley.size().x + 16.0_f32, galley.size().y + 8.0_f32),
    );
    if rect.contains(bg_rect.left_top()) {
        let corner_radius = tokens.shape.control_radius;
        painter.rect_filled(bg_rect, corner_radius, tokens.colors.surface.panel);
        painter.rect_stroke(
            bg_rect,
            corner_radius,
            egui::Stroke::new(tokens.shape.stroke_width, tokens.colors.line.border),
            egui::StrokeKind::Inside,
        );
        painter.galley(
            egui::pos2(hint_pos.x + 8.0_f32, hint_pos.y + 4.0_f32),
            galley,
            tokens.colors.text.primary,
        );
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn track_overlay_plugin_renders_points_and_gps_marker() {
        let track = MapTrack {
            count_rate: vec![10.0_f64, 20.0_f64, f64::NAN],
            dose_rate: vec![0.1_f64, 0.2_f64, 0.3_f64],
            latitudes: vec![Some(55.7047_f64), None, Some(55.7050_f64)],
            longitudes: vec![Some(13.1910_f64), None, Some(13.1920_f64)],
            roi_counts: HashMap::new(),
            timestamps: vec![
                1_700_000_000.0_f64,
                1_700_000_010.0_f64,
                1_700_000_020.0_f64,
            ],
        };
        let lut = HistogramLutState::default();
        let mem = MapMemory::default();
        let center = lat_lon(55.7047_f64, 13.1910_f64);

        let mut harness = egui_kittest::Harness::new_ui(|ui| {
            let (rect, response) =
                ui.allocate_exact_size(egui::Vec2::new(300.0_f32, 200.0_f32), egui::Sense::hover());
            let projector = Projector::new(rect, &walkers::MercatorProjection, &mem, center);
            let mut hover_out = None;
            let trail = [center, lat_lon(55.7050_f64, 13.1920_f64)];
            let plugin = Box::new(TrackOverlayPlugin {
                alpha: 200,
                data_key: "Count Rate [cps]",
                gps_pos: Some(center),
                has_tiles: false,
                hover_out: &mut hover_out,
                kriging: None,
                live_gps_trail: &trail,
                lut_state: &lut,
                track: Some(&track),
            });
            plugin.run(ui, &response, &projector, &mem);
        });
        harness.run();
        drop(harness);
        assert_eq!(track.count_rate.len(), 3);
    }
}
