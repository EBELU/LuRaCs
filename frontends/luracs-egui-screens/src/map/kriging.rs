//! Cached 2D Universal Kriging & `FITC` sparse GP field overlay for [`super::MapScreen`].

use luracs_core::{SpatialKrigingConfig, SpatialKrigingGrid, SpatialSample, fit_spatial_kriging};

use super::tracks::MapTrack;

/// Continuous geostatistical field overlay rendered underneath discrete track markers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MapFieldLayer {
    /// Render the 2D Universal Kriging posterior predictive mean field.
    KrigingMean,
    /// Render the 2D Universal Kriging posterior $1\sigma$ predictive uncertainty heatmap.
    KrigingUncertainty,
    /// Render discrete GPS survey track markers only.
    #[default]
    PointsOnly,
}

#[derive(Default)]
pub(super) struct KrigingCache {
    entry: Option<(u64, Option<SpatialKrigingGrid>)>,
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

impl KrigingCache {
    pub(super) fn get_or_fit(
        &mut self,
        track_name: &str,
        track: &MapTrack,
        data_key: &str,
    ) -> Option<&SpatialKrigingGrid> {
        let fingerprint = track_fingerprint(track_name, track, data_key);
        let needs_fit = self
            .entry
            .as_ref()
            .is_none_or(|(key, _)| *key != fingerprint);
        if needs_fit {
            let grid = extract_samples(track, data_key).and_then(|samples| {
                fit_spatial_kriging(&samples, &SpatialKrigingConfig::default()).ok()
            });
            self.entry = Some((fingerprint, grid));
        }
        self.entry.as_ref().and_then(|(_, grid)| grid.as_ref())
    }
}

fn extract_samples(track: &MapTrack, data_key: &str) -> Option<Vec<SpatialSample>> {
    let vals = track.values_for(data_key)?;
    let mut out = Vec::with_capacity(vals.len());
    for (idx, &value) in vals.iter().enumerate() {
        if !value.is_finite() {
            continue;
        }
        let (Some(lat), Some(lon)) = (
            track.latitudes.get(idx).copied().flatten(),
            track.longitudes.get(idx).copied().flatten(),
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

fn track_fingerprint(track_name: &str, track: &MapTrack, data_key: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mix = |acc: u64, val: u64| (acc ^ val).wrapping_mul(0x0100_0000_01b3);
    for byte in track_name.as_bytes() {
        hash = mix(hash, u64::from(*byte));
    }
    hash = mix(hash, 0xff);
    for byte in data_key.as_bytes() {
        hash = mix(hash, u64::from(*byte));
    }
    if let Some(vals) = track.values_for(data_key) {
        hash = mix(hash, u64::try_from(vals.len()).unwrap_or(u64::MAX));
        let step = (vals.len() / 16).max(1);
        for (idx, val) in vals.iter().enumerate().step_by(step) {
            hash = mix(hash, val.to_bits());
            hash = mix(
                hash,
                track
                    .latitudes
                    .get(idx)
                    .copied()
                    .flatten()
                    .unwrap_or(f64::NAN)
                    .to_bits(),
            );
            hash = mix(
                hash,
                track
                    .longitudes
                    .get(idx)
                    .copied()
                    .flatten()
                    .unwrap_or(f64::NAN)
                    .to_bits(),
            );
        }
        if let Some(&last) = vals.last() {
            hash = mix(hash, last.to_bits());
        }
    }
    hash
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use eframe::egui;
    use egui_histogram_lut::HistogramLutState;
    use walkers::{MapMemory, Plugin as _, Projector, lat_lon};

    use super::*;
    use crate::map::overlay::TrackOverlayPlugin;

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
        assert!(grid.mean_range.1 > 1.2_f64);
        assert!(grid.stderr_range.1 > grid.stderr_range.0);

        // Second call with identical track hits cache without changing grid.
        let cached_again = cache.get_or_fit("survey_1", &track, "dose_rate").unwrap();
        assert_eq!(cached_again, &grid);

        // Render both KrigingMean and KrigingUncertainty overlays through TrackOverlayPlugin.
        let mut lut = HistogramLutState::default();
        lut.set_levels(grid.mean_range.0, grid.mean_range.1);
        let mem = MapMemory::default();
        let center = lat_lon(55.7047_f64, 13.1910_f64);

        for layer in [
            MapFieldLayer::KrigingMean,
            MapFieldLayer::KrigingUncertainty,
        ] {
            let mut harness = egui_kittest::Harness::new_ui(|ui| {
                let (rect, response) = ui.allocate_exact_size(
                    egui::Vec2::new(320.0_f32, 220.0_f32),
                    egui::Sense::hover(),
                );
                let projector = Projector::new(rect, &walkers::MercatorProjection, &mem, center);
                let mut hover_out = None;
                let plugin = Box::new(TrackOverlayPlugin {
                    alpha: 200,
                    data_key: "dose_rate",
                    gps_pos: Some(center),
                    has_tiles: true,
                    hover_out: &mut hover_out,
                    kriging: Some((&grid, layer)),
                    live_gps_trail: &[],
                    lut_state: &lut,
                    track: Some(&track),
                });
                plugin.run(ui, &response, &projector, &mem);
            });
            harness.run();
        }
    }

    fn synthetic_hotspot_track() -> MapTrack {
        let mut timestamps = Vec::new();
        let mut latitudes = Vec::new();
        let mut longitudes = Vec::new();
        let mut dose_rate = Vec::new();
        let mut count_rate = Vec::new();

        for row in -3_i32..=3_i32 {
            for col in -3_i32..=3_i32 {
                let lat = f64::from(row).mul_add(0.0002_f64, 55.7047_f64);
                let lon = f64::from(col).mul_add(0.0003_f64, 13.1910_f64);
                let radius_sq = f64::from(
                    row.saturating_mul(row)
                        .saturating_add(col.saturating_mul(col)),
                );
                let dose = 1.8_f64.mul_add((-0.25_f64 * radius_sq).exp(), 0.08_f64);
                timestamps.push(1_700_000_000.0_f64 + crate::usize_to_f64(timestamps.len()));
                latitudes.push(Some(lat));
                longitudes.push(Some(lon));
                dose_rate.push(dose);
                count_rate.push(dose * 120.0_f64);
            }
        }
        MapTrack {
            count_rate,
            dose_rate,
            latitudes,
            longitudes,
            roi_counts: HashMap::new(),
            timestamps,
        }
    }
}
