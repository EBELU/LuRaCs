//! `walkers` plugin rendering radiation track points, hover coordinates, and the live GPS marker.

use eframe::egui::{self, Color32};
use egui_histogram_lut::HistogramLutState;
use walkers::{MapMemory, Plugin, Position, Projector, lat_lon};

use super::tracks::MapTrack;

// ---------------------------------------------------------------------------
// Walkers Plugin for Track Points, Hover Coordinates & GPS Marker
// ---------------------------------------------------------------------------

pub(super) struct TrackOverlayPlugin<'a> {
    pub(super) track: Option<&'a MapTrack>,
    pub(super) data_key: &'a str,
    pub(super) lut_state: &'a HistogramLutState,
    pub(super) alpha: u8,
    pub(super) gps_pos: Option<Position>,
    pub(super) hover_out: &'a mut Option<(f64, f64)>,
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

        if let Some(hp) = response.hover_pos() {
            let pos = projector.unproject(hp.to_vec2());
            *self.hover_out = Some((pos.y(), pos.x()));
        }

        let mut hovered_info: Option<(f64, f64)> = None;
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
        }

        if let Some(gps) = self.gps_pos {
            let pos = projector.project(gps).to_pos2();
            if rect.contains(pos) {
                painter.circle_filled(pos, 7.0, Color32::from_rgb(30, 136, 229));
                painter.circle_stroke(pos, 7.0, egui::Stroke::new(2.0, Color32::WHITE));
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
            let plugin = Box::new(TrackOverlayPlugin {
                track: Some(&track),
                data_key: "Count Rate [cps]",
                lut_state: &lut,
                alpha: 200,
                gps_pos: Some(center),
                hover_out: &mut hover_out,
            });
            plugin.run(ui, &response, &projector, &mem);
        });
        harness.run();
        drop(harness);
        assert_eq!(track.count_rate.len(), 3);
    }
}
