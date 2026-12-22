//! Georeferenced survey track storage and import/export for `GeoJSON` and
//! `RadiaCode` `.rctrk` / CSV / TSV formats.

use std::collections::HashMap;
use std::path::Path;

use serde_json::{Value, json};

use luracs_core::MappingBuffer;

/// Georeferenced time-series of radiation rates and optional spectrogram ROI counts.
#[derive(Debug, Clone, Default)]
pub(super) struct MapTrack {
    /// Total count rate in counts/s (`NaN` when unavailable).
    pub(super) count_rate: Vec<f64>,
    /// Ambient dose rate in µSv/h (`NaN` when unavailable).
    pub(super) dose_rate: Vec<f64>,
    /// Sample latitudes in decimal degrees (`None` when GPS fix was invalid).
    pub(super) latitudes: Vec<Option<f64>>,
    /// Sample longitudes in decimal degrees (`None` when GPS fix was invalid).
    pub(super) longitudes: Vec<Option<f64>>,
    /// Per-ROI count series keyed by spectrogram ROI tag.
    pub(super) roi_counts: HashMap<String, Vec<f64>>,
    /// Sample timestamps in Unix epoch seconds.
    pub(super) timestamps: Vec<f64>,
}

#[derive(Clone, Copy)]
struct RctrkLayout {
    cps: Option<usize>,
    dr: usize,
    lat: usize,
    lon: usize,
    min_cols: usize,
    time: Option<usize>,
    ts: usize,
}

impl MapTrack {
    /// Converts a live [`MappingBuffer`] snapshot into a [`MapTrack`], dropping
    /// coordinates for samples without a valid GPS fix.
    #[must_use]
    pub(super) fn from_mapping_buffer(buf: &MappingBuffer) -> Self {
        let longitudes = buf
            .gps
            .iter()
            .map(|gps| {
                gps.as_ref()
                    .filter(|fix| fix.valid)
                    .and_then(|fix| fix.longitude)
            })
            .collect();
        let latitudes = buf
            .gps
            .iter()
            .map(|gps| {
                gps.as_ref()
                    .filter(|fix| fix.valid)
                    .and_then(|fix| fix.latitude)
            })
            .collect();
        Self {
            count_rate: buf.count_rate.clone(),
            dose_rate: buf.dose_rate.clone(),
            latitudes,
            longitudes,
            roi_counts: (*buf.roi_counts).clone(),
            timestamps: buf.timestamps.clone(),
        }
    }

    /// Loads a [`MapTrack`] from a `.geojson`, `.rctrk`, `.csv`, or `.tsv` file.
    ///
    /// # Errors
    ///
    /// Returns an error if `path` cannot be read, its extension is unsupported,
    /// or the file fails to parse or contains no valid track points.
    pub(super) fn import_from_file(path: &Path) -> Result<Self, String> {
        let content = std::fs::read_to_string(path)
            .map_err(|err| format!("Failed to read {}: {err}", path.display()))?;
        let ext = path
            .extension()
            .and_then(|os_str| os_str.to_str())
            .unwrap_or("");

        if ext.eq_ignore_ascii_case("geojson") {
            Self::parse_geojson(&content)
        } else if ext.eq_ignore_ascii_case("rctrk")
            || ext.eq_ignore_ascii_case("csv")
            || ext.eq_ignore_ascii_case("tsv")
        {
            Self::parse_rctrk(&content)
        } else {
            Err(format!(
                "Unsupported file format: {}",
                ext.to_ascii_lowercase()
            ))
        }
    }

    pub(super) fn parse_geojson(content: &str) -> Result<Self, String> {
        let root: Value =
            serde_json::from_str(content).map_err(|err| format!("Invalid GeoJSON: {err}"))?;
        let features = root
            .get("features")
            .and_then(Value::as_array)
            .ok_or_else(|| "GeoJSON missing 'features' array".to_owned())?;

        let mut track = Self::default();
        for feat in features {
            let coords = feat
                .get("geometry")
                .and_then(|geom| geom.get("coordinates"))
                .and_then(Value::as_array);
            let (Some(lon), Some(lat)) = (
                coords.and_then(|arr| arr.first()).and_then(Value::as_f64),
                coords.and_then(|arr| arr.get(1)).and_then(Value::as_f64),
            ) else {
                continue;
            };

            let props = feat.get("properties").and_then(Value::as_object);
            let timestamp = props
                .and_then(|map| map.get("timestamp"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0_f64);
            let cps = props
                .and_then(|map| map.get("count_rate").or_else(|| map.get("cps")))
                .and_then(Value::as_f64)
                .unwrap_or(f64::NAN);
            let dose_rate = props
                .and_then(|map| map.get("dose_rate").or_else(|| map.get("dr")))
                .and_then(Value::as_f64)
                .unwrap_or(f64::NAN);

            track.timestamps.push(timestamp);
            track.longitudes.push(Some(lon));
            track.latitudes.push(Some(lat));
            track.count_rate.push(cps);
            track.dose_rate.push(dose_rate);
        }

        Ok(track)
    }

    pub(super) fn parse_rctrk(content: &str) -> Result<Self, String> {
        if content.trim_start().starts_with('{') {
            return Self::parse_rctrk_json(content);
        }

        let mut track = Self::default();
        let mut header_layout: Option<RctrkLayout> = None;

        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("Track:") {
                continue;
            }
            let sep = if trimmed.contains('\t') { '\t' } else { ',' };
            let cols: Vec<&str> = trimmed.split(sep).map(str::trim).collect();

            if header_layout.is_none()
                && let Some(layout) = layout_from_header(&cols)
            {
                header_layout = Some(layout);
                continue;
            }
            if trimmed.starts_with("Timestamp") {
                continue;
            }

            let layout = header_layout.unwrap_or_else(|| infer_rctrk_layout(&cols));
            if let Some(point) = parse_rctrk_row(&cols, layout) {
                track.timestamps.push(point.0);
                track.longitudes.push(Some(point.1));
                track.latitudes.push(Some(point.2));
                track.count_rate.push(point.3);
                track.dose_rate.push(point.4);
            }
        }
        if track.timestamps.is_empty() {
            return Err("No valid track points found in .rctrk file".into());
        }
        Ok(track)
    }

    fn parse_rctrk_json(content: &str) -> Result<Self, String> {
        let root: Value =
            serde_json::from_str(content).map_err(|err| format!("Invalid .rctrk JSON: {err}"))?;
        let markers = root
            .get("markers")
            .and_then(Value::as_array)
            .ok_or_else(|| "No valid track points found in .rctrk file".to_owned())?;

        let mut points: Vec<(f64, f64, f64, f64, f64)> = Vec::with_capacity(markers.len());
        for marker in markers {
            let (Some(lat), Some(lon)) = (
                marker.get("lat").and_then(Value::as_f64),
                marker.get("lon").and_then(Value::as_f64),
            ) else {
                continue;
            };
            if !lat.is_finite() || !lon.is_finite() || (lat == 0.0_f64 && lon == 0.0_f64) {
                continue;
            }
            let dose_rate = marker
                .get("doseRate")
                .and_then(Value::as_f64)
                .unwrap_or(f64::NAN);
            let cps = marker
                .get("countRate")
                .and_then(Value::as_f64)
                .unwrap_or(f64::NAN);
            if dose_rate < 0.0_f64 || cps < 0.0_f64 {
                continue;
            }
            let timestamp = marker
                .get("date")
                .and_then(Value::as_f64)
                .unwrap_or(0.0_f64);
            points.push((timestamp, lon, lat, cps, dose_rate));
        }

        if points.is_empty() {
            return Err("No valid track points found in .rctrk file".into());
        }
        points.sort_by(|lhs, rhs| lhs.0.total_cmp(&rhs.0));

        let mut track = Self::default();
        for (timestamp, lon, lat, cps, dose_rate) in points {
            track.timestamps.push(timestamp);
            track.longitudes.push(Some(lon));
            track.latitudes.push(Some(lat));
            track.count_rate.push(cps);
            track.dose_rate.push(dose_rate);
        }
        Ok(track)
    }

    /// Serializes all georeferenced points in this track as a `GeoJSON`
    /// `FeatureCollection` of `Point` features.
    #[must_use]
    pub(super) fn to_geojson(&self) -> Value {
        let mut features = Vec::new();
        for (idx, &timestamp) in self.timestamps.iter().enumerate() {
            let (Some(lon), Some(lat)) = (
                self.longitudes.get(idx).copied().flatten(),
                self.latitudes.get(idx).copied().flatten(),
            ) else {
                continue;
            };

            let mut props = serde_json::Map::new();
            props.insert("timestamp".into(), json!(timestamp));
            if let Some(&cps) = self.count_rate.get(idx) {
                props.insert("count_rate".into(), json!(cps));
            }
            if let Some(&dose_rate) = self.dose_rate.get(idx) {
                props.insert("dose_rate".into(), json!(dose_rate));
            }
            let mut roi_tags: Vec<&String> = self.roi_counts.keys().collect();
            roi_tags.sort();
            for tag in roi_tags {
                if let Some(vals) = self.roi_counts.get(tag)
                    && let Some(&val) = vals.get(idx)
                {
                    props.insert(tag.clone(), json!(val));
                }
            }

            features.push(json!({
                "type": "Feature",
                "geometry": {
                    "type": "Point",
                    "coordinates": [lon, lat],
                },
                "properties": props,
            }));
        }

        json!({
            "type": "FeatureCollection",
            "features": features,
        })
    }

    /// Returns the value slice for `"count_rate"`, `"dose_rate"`, or a
    /// spectrogram ROI tag.
    #[must_use]
    pub(super) fn values_for(&self, data_key: &str) -> Option<&[f64]> {
        match data_key {
            "count_rate" => Some(&self.count_rate),
            "dose_rate" => Some(&self.dose_rate),
            tag => self.roi_counts.get(tag).map(Vec::as_slice),
        }
    }
}

fn infer_rctrk_layout(cols: &[&str]) -> RctrkLayout {
    if cols.len() >= 7
        && cols.get(1).is_some_and(|col| col.parse::<f64>().is_err())
        && cols.get(2).is_some_and(|col| col.parse::<f64>().is_ok())
        && cols.get(3).is_some_and(|col| col.parse::<f64>().is_ok())
    {
        // Radiacode 8-column TSV: Timestamp, Time, Latitude, Longitude, Accuracy, DoseRate, CountRate, [Comment]
        RctrkLayout {
            cps: Some(6),
            dr: 5,
            lat: 2,
            lon: 3,
            min_cols: 7,
            time: Some(1),
            ts: 0,
        }
    } else {
        // Legacy 4/5-column format: Timestamp, Lat, Lon, DoseRate, [CPS]
        RctrkLayout {
            cps: Some(4),
            dr: 3,
            lat: 1,
            lon: 2,
            min_cols: 4,
            time: None,
            ts: 0,
        }
    }
}

fn layout_from_header(cols: &[&str]) -> Option<RctrkLayout> {
    let mut ts = None;
    let mut time = None;
    let mut lat = None;
    let mut lon = None;
    let mut dr = None;
    let mut cps = None;
    for (idx, col) in cols.iter().enumerate() {
        match col.to_ascii_lowercase().as_str() {
            "timestamp" => ts = Some(idx),
            "time" => time = Some(idx),
            "latitude" | "lat" => lat = Some(idx),
            "longitude" | "lon" => lon = Some(idx),
            "doserate" | "dose_rate" => dr = Some(idx),
            "countrate" | "count_rate" | "cps" => cps = Some(idx),
            _ => {}
        }
    }
    let (lat_idx, lon_idx) = (lat?, lon?);
    let min_cols = [Some(lat_idx), Some(lon_idx), dr, cps]
        .into_iter()
        .flatten()
        .max()
        .map_or(0, |max_idx| max_idx.saturating_add(1));
    Some(RctrkLayout {
        cps,
        dr: dr.unwrap_or_else(|| lat_idx.saturating_add(2)),
        lat: lat_idx,
        lon: lon_idx,
        min_cols,
        time,
        ts: ts.unwrap_or(0),
    })
}

fn parse_rctrk_row(cols: &[&str], layout: RctrkLayout) -> Option<(f64, f64, f64, f64, f64)> {
    if cols.len() < layout.min_cols {
        return None;
    }
    let lat = cols.get(layout.lat)?.parse::<f64>().ok()?;
    let lon = cols.get(layout.lon)?.parse::<f64>().ok()?;
    if !lat.is_finite() || !lon.is_finite() || (lat == 0.0_f64 && lon == 0.0_f64) {
        return None;
    }
    let dose_rate = cols
        .get(layout.dr)
        .and_then(|val| val.parse::<f64>().ok())
        .unwrap_or(f64::NAN);
    let cps = layout
        .cps
        .and_then(|idx| cols.get(idx))
        .and_then(|val| val.parse::<f64>().ok())
        .unwrap_or(f64::NAN);
    if dose_rate < 0.0_f64 || cps < 0.0_f64 {
        return None;
    }
    let timestamp = parse_rctrk_timestamp(
        cols.get(layout.ts).copied(),
        layout.time.and_then(|idx| cols.get(idx)).copied(),
    );
    Some((timestamp, lon, lat, cps, dose_rate))
}

fn parse_rctrk_timestamp(ts_col: Option<&str>, time_col: Option<&str>) -> f64 {
    const FILETIME_UNIX_DIFF_SECS: f64 = 11_644_473_600.0_f64;
    if let Some(timestamp) = ts_col
        .and_then(|raw| raw.parse::<f64>().ok())
        .filter(|val| val.is_finite())
    {
        // NOTE: RadiaCode `.rctrk` files encode timestamps as Windows
        // FILETIME (100 ns ticks since 1601-01-01, always > 1e16);
        // convert to Unix seconds when above that threshold.
        return if timestamp > 1e16_f64 {
            (timestamp / 10_000_000.0_f64) - FILETIME_UNIX_DIFF_SECS
        } else {
            timestamp
        };
    }
    // NOTE: zone-less `Time` columns are interpreted as UTC.
    if let Some(dt) = time_col.and_then(luracs_domain::datetime::parse_lenient) {
        return crate::i64_to_f64(dt.timestamp().as_second());
    }
    0.0_f64
}
