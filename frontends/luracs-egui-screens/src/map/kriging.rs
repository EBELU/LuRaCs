//! Cached 2D Universal Kriging & `FITC` sparse GP field overlay for [`super::MapScreen`].

use luracs_core::{
    SpatialKrigingConfig, SpatialKrigingGrid, SpatialSample, fit_spatial_kriging,
};

use super::tracks::MapTrack;

/// Continuous geostatistical field overlay rendered underneath discrete track markers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MapFieldLayer {
    /// Render discrete GPS survey track markers only.
    #[default]
    PointsOnly,
    /// Render the 2D Universal Kriging posterior predictive mean field.
    KrigingMean,
    /// Render the 2D Universal Kriging posterior $1\sigma$ predictive uncertainty heatmap.
    KrigingUncertainty,
}

impl MapFieldLayer {
    /// All selectable overlay modes in menu order.
    pub const ALL: [Self; 3] = [
        Self::PointsOnly,
        Self::KrigingMean,
        Self::KrigingUncertainty,
    ];

    /// Human-readable menu label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::PointsOnly => "Surface: Points Only",
            Self::KrigingMean => "Surface: Kriging Mean (GP)",
            Self::KrigingUncertainty => "Surface: Kriging 1σ Uncertainty",
        }
    }
}

#[derive(Default)]
pub(super) struct KrigingCache {
    entry: Option<(u64, Option<SpatialKrigingGrid>)>,
}

fn track_fingerprint(track_name: &str, track: &MapTrack, data_key: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mix = |acc: u64, v: u64| (acc ^ v).wrapping_mul(0x0100_0000_01b3);
    for b in track_name.as_bytes() {
        h = mix(h, u64::from(*b));
    }
    h = mix(h, 0xff);
    for b in data_key.as_bytes() {
        h = mix(h, u64::from(*b));
    }
    if let Some(vals) = track.values_for(data_key) {
        h = mix(h, vals.len() as u64);
        let step = (vals.len() / 16).max(1);
        for i in (0..vals.len()).step_by(step) {
            h = mix(h, vals[i].to_bits());
            h = mix(
                h,
                track
                    .latitudes
                    .get(i)
                    .copied()
                    .flatten()
                    .unwrap_or(f64::NAN)
                    .to_bits(),
            );
            h = mix(
                h,
                track
                    .longitudes
                    .get(i)
                    .copied()
                    .flatten()
                    .unwrap_or(f64::NAN)
                    .to_bits(),
            );
        }
        if let Some(&last) = vals.last() {
            h = mix(h, last.to_bits());
        }
    }
    h
}

impl KrigingCache {
    pub(super) fn get_or_fit(
        &mut self,
        track_name: &str,
        track: &MapTrack,
        data_key: &str,
    ) -> Option<&SpatialKrigingGrid> {
        let fp = track_fingerprint(track_name, track, data_key);
        let needs_fit = self.entry.as_ref().is_none_or(|(k, _)| *k != fp);
        if needs_fit {
            let grid = extract_samples(track, data_key).and_then(|samples| {
                fit_spatial_kriging(&samples, &SpatialKrigingConfig::default()).ok()
            });
            self.entry = Some((fp, grid));
        }
        self.entry.as_ref().and_then(|(_, g)| g.as_ref())
    }
}

fn extract_samples(track: &MapTrack, data_key: &str) -> Option<Vec<SpatialSample>> {
    let vals = track.values_for(data_key)?;
    let mut out = Vec::with_capacity(vals.len());
    for (i, &value) in vals.iter().enumerate() {
        if !value.is_finite() {
            continue;
        }
        let (Some(lat), Some(lon)) = (
            track.latitudes.get(i).copied().flatten(),
            track.longitudes.get(i).copied().flatten(),
        ) else {
            continue;
        };
        out.push(SpatialSample { lat, lon, value });
    }
    (out.len() >= 3).then_some(out)
}

pub(super) fn layer_values(grid: &SpatialKrigingGrid, layer: MapFieldLayer) -> &[f64] {
    match layer {
        MapFieldLayer::PointsOnly | MapFieldLayer::KrigingMean => &grid.mean,
        MapFieldLayer::KrigingUncertainty => &grid.stderr,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use eframe::egui;
    use egui_histogram_lut::HistogramLutState;
    use walkers::{MapMemory, Plugin, Projector, lat_lon};

    use super::*;
    use crate::map::overlay::TrackOverlayPlugin;

    fn synthetic_hotspot_track() -> MapTrack {
        let mut timestamps = Vec::new();
        let mut latitudes = Vec::new();
        let mut longitudes = Vec::new();
        let mut dose_rate = Vec::new();
        let mut count_rate = Vec::new();

        for r in -3..=3 {
            for c in -3..=3 {
                let lat = (r as f64).mul_add(0.0002, 55.7047);
                let lon = (c as f64).mul_add(0.0003, 13.1910);
                let r2 = f64::from(r * r + c * c);
                let dr = 1.8f64.mul_add((-0.25 * r2).exp(), 0.08);
                timestamps.push(1_700_000_000.0 + (timestamps.len() as f64));
                latitudes.push(Some(lat));
                longitudes.push(Some(lon));
                dose_rate.push(dr);
                count_rate.push(dr * 120.0);
            }
        }
        MapTrack {
            timestamps,
            longitudes,
            latitudes,
            count_rate,
            dose_rate,
            roi_counts: HashMap::new(),
        }
    }

    #[test]
    fn kriging_cache_memoizes_and_overlay_renders_mean_and_uncertainty_layers() {
        let track = synthetic_hotspot_track();
        let mut cache = KrigingCache::default();
        let grid = cache
            .get_or_fit("survey_1", &track, "dose_rate")
            .expect("Kriging fit should succeed")
            .clone();
        assert_eq!(grid.rows, 32);
        assert_eq!(grid.cols, 32);
        assert!(grid.mean_range.1 > 1.2);
        assert!(grid.stderr_range.1 > grid.stderr_range.0);

        // Second call with identical track hits cache without changing grid.
        let cached_again = cache
            .get_or_fit("survey_1", &track, "dose_rate")
            .unwrap();
        assert_eq!(cached_again, &grid);

        // Render both KrigingMean and KrigingUncertainty overlays through TrackOverlayPlugin.
        let mut lut = HistogramLutState::default();
        lut.set_levels(grid.mean_range.0, grid.mean_range.1);
        let mem = MapMemory::default();
        let center = lat_lon(55.7047, 13.1910);

        for layer in [MapFieldLayer::KrigingMean, MapFieldLayer::KrigingUncertainty] {
            let mut harness = egui_kittest::Harness::new_ui(|ui| {
                let (rect, response) = ui.allocate_exact_size(
                    egui::Vec2::new(320.0, 220.0),
                    egui::Sense::hover(),
                );
                let projector = Projector::new(rect, &walkers::MercatorProjection, &mem, center);
                let mut hover_out = None;
                let plugin = Box::new(TrackOverlayPlugin {
                    track: Some(&track),
                    data_key: "dose_rate",
                    lut_state: &lut,
                    alpha: 200,
                    gps_pos: Some(center),
                    live_gps_trail: &[],
                    has_tiles: true,
                    hover_out: &mut hover_out,
                    kriging: Some((&grid, layer)),
                });
                plugin.run(ui, &response, &projector, &mem);
            });
            harness.run();
        }
    }
}
