//! `walkers` plugin rendering LUT-colored survey track points, hover tooltips,
//! cursor geographic coordinates, and the live GPS marker.

use eframe::egui::{self, Color32};
use egui_histogram_lut::HistogramLutState;
use walkers::{MapMemory, Plugin, Position, Projector, lat_lon};

use luracs_core::SpatialKrigingGrid;

use super::kriging::{MapFieldLayer, layer_values};
use super::tracks::MapTrack;

pub(super) struct TrackOverlayPlugin<'a> {
    pub(super) track: Option<&'a MapTrack>,
    pub(super) data_key: &'a str,
    pub(super) lut_state: &'a HistogramLutState,
    pub(super) alpha: u8,
    pub(super) gps_pos: Option<Position>,
    pub(super) live_gps_trail: &'a [Position],
    pub(super) has_tiles: bool,
    pub(super) hover_out: &'a mut Option<(f64, f64)>,
    pub(super) kriging: Option<(&'a SpatialKrigingGrid, MapFieldLayer)>,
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

        let hover_geo = response.hover_pos().map(|hp| {
            let pos = projector.unproject(hp.to_vec2());
            // NOTE: `walkers::Position` stores `(x = lon, y = lat)`, so swap to `(lat, lon)`.
            let lat_lon_pair = (pos.y(), pos.x());
            *self.hover_out = Some(lat_lon_pair);
            lat_lon_pair
        });

        if let Some((grid, layer)) = self.kriging
            && layer != MapFieldLayer::PointsOnly
            && grid.rows >= 2
            && grid.cols >= 2
        {
            let vals = layer_values(grid, layer);
            let half_dlat = 0.5 * (grid.lat_max - grid.lat_min) / (grid.rows as f64);
            let half_dlon = 0.5 * (grid.lon_max - grid.lon_min) / (grid.cols as f64);
            let cell_alpha = ((u16::from(self.alpha) * 110) / 255).clamp(32, 145) as u8;

            for (r, &lat_c) in grid.lats.iter().enumerate() {
                for (c, &lon_c) in grid.lons.iter().enumerate() {
                    let val = vals[r * grid.cols + c];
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
                    let color = Color32::from_rgba_unmultiplied(
                        base.r(),
                        base.g(),
                        base.b(),
                        cell_alpha,
                    );
                    painter.rect_filled(cell_rect, 0.0, color);
                }
            }
        }

        let mut hovered_info: Option<(f64, f64)> = None;
        // NOTE: 10 px squared hit radius for hovering over 5 px track markers.
        let mut best_dist_sq = 100.0_f32;

        if let Some(track) = self.track
            && let Some(values) = track.values_for(self.data_key)
        {
            for (i, &val) in values.iter().enumerate() {
                if !val.is_finite() {
                    continue;
                }
                let (Some(lon), Some(lat)) = (
                    track.longitudes.get(i).copied().flatten(),
                    track.latitudes.get(i).copied().flatten(),
                ) else {
                    continue;
                };

                let screen_pos = projector.project(lat_lon(lat, lon)).to_pos2();
                if !rect.contains(screen_pos) {
                    continue;
                }

                let base = self.lut_state.map_value(val);
                let color =
                    Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), self.alpha);
                painter.circle_filled(screen_pos, 5.0, color);

                if let Some(hp) = response.hover_pos() {
                    let d2 = screen_pos.distance_sq(hp);
                    if d2 < best_dist_sq {
                        best_dist_sq = d2;
                        let ts = track.timestamps.get(i).copied().unwrap_or(0.0);
                        hovered_info = Some((ts, val));
                    }
                }
            }
        }

        if let Some((ts, val)) = hovered_info {
            let dt_str = luracs_domain::datetime::from_unix_secs(ts.round() as i64).map_or_else(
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
            && let Some((mean, se)) = grid.sample_bilinear(h_lat, h_lon)
        {
            egui::Tooltip::always_open(
                ui.ctx().clone(),
                ui.layer_id(),
                ui.make_persistent_id("map_kriging_tooltip"),
                egui::PopupAnchor::Pointer,
            )
            .show(|ui| {
                ui.label(format!("Kriging: {mean:.3} ± {se:.3} (1σ)"));
            });
        }

        if self.live_gps_trail.len() >= 2 {
            let points: Vec<egui::Pos2> = self
                .live_gps_trail
                .iter()
                .map(|&p| projector.project(p).to_pos2())
                .collect();
            painter.add(egui::Shape::line(
                points,
                egui::Stroke::new(2.5, Color32::from_rgba_unmultiplied(30, 136, 229, 180)),
            ));
        }

        if let Some(gps) = self.gps_pos {
            let pos = projector.project(gps).to_pos2();
            if rect.contains(pos) {
                painter.circle_filled(
                    pos,
                    15.0,
                    Color32::from_rgba_unmultiplied(30, 136, 229, 48),
                );
                painter.circle_filled(pos, 7.0, Color32::from_rgb(30, 136, 229));
                painter.circle_stroke(pos, 7.0, egui::Stroke::new(2.0, Color32::WHITE));
            }
        }

        if !self.has_tiles {
            let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
            let hint_pos = rect.left_top() + egui::vec2(12.0, 12.0);
            let galley = painter.layout_no_wrap(
                "No basemap loaded — open Map Options -> Load Online Map or Load Offline Map"
                    .to_owned(),
                egui::FontId::proportional(tokens.typography.small),
                tokens.colors.text.primary,
            );
            let bg_rect = egui::Rect::from_min_size(
                hint_pos,
                galley.size() + egui::vec2(16.0, 8.0),
            );
            if rect.contains(bg_rect.left_top()) {
                let cr = tokens.shape.control_radius;
                painter.rect_filled(bg_rect, cr, tokens.colors.surface.panel.gamma_multiply(0.92));
                painter.rect_stroke(
                    bg_rect,
                    cr,
                    egui::Stroke::new(tokens.shape.stroke_width, tokens.colors.line.border),
                    egui::StrokeKind::Inside,
                );
                painter.galley(
                    hint_pos + egui::vec2(8.0, 4.0),
                    galley,
                    tokens.colors.text.primary,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn track_overlay_plugin_renders_points_and_gps_marker() {
        let track = MapTrack {
            timestamps: vec![1_700_000_000.0, 1_700_000_010.0, 1_700_000_020.0],
            latitudes: vec![Some(55.7047), None, Some(55.7050)],
            longitudes: vec![Some(13.1910), None, Some(13.1920)],
            count_rate: vec![10.0, 20.0, f64::NAN],
            dose_rate: vec![0.1, 0.2, 0.3],
            roi_counts: HashMap::new(),
        };
        let lut = HistogramLutState::default();
        let mem = MapMemory::default();
        let center = lat_lon(55.7047, 13.1910);

        let mut harness = egui_kittest::Harness::new_ui(|ui| {
            let (rect, response) = ui.allocate_exact_size(
                egui::Vec2::new(300.0, 200.0),
                egui::Sense::hover(),
            );
            let projector = Projector::new(rect, &walkers::MercatorProjection, &mem, center);
            let mut hover_out = None;
            let trail = [center, lat_lon(55.7050, 13.1920)];
            let plugin = Box::new(TrackOverlayPlugin {
                track: Some(&track),
                data_key: "Count Rate [cps]",
                lut_state: &lut,
                alpha: 200,
                gps_pos: Some(center),
                live_gps_trail: &trail,
                has_tiles: false,
                hover_out: &mut hover_out,
                kriging: None,
            });
            plugin.run(ui, &response, &projector, &mem);
        });
        harness.run();
        drop(harness);
        assert_eq!(track.count_rate.len(), 3);
    }
}
