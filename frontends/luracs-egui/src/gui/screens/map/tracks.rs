//! Georeferenced survey track storage and import/export for `GeoJSON` and
//! `RadiaCode` `.rctrk` / CSV / TSV formats.

use std::collections::HashMap;
use std::path::Path;

use serde_json::{Value, json};

use luracs_core::MappingBuffer;

/// Georeferenced time-series of radiation rates and optional spectrogram ROI counts.
#[derive(Debug, Clone, Default)]
pub struct MapTrack {
    /// Sample timestamps in Unix epoch seconds.
    pub timestamps: Vec<f64>,
    /// Sample longitudes in decimal degrees (`None` when GPS fix was invalid).
    pub longitudes: Vec<Option<f64>>,
    /// Sample latitudes in decimal degrees (`None` when GPS fix was invalid).
    pub latitudes: Vec<Option<f64>>,
    /// Total count rate in counts/s (`NaN` when unavailable).
    pub count_rate: Vec<f64>,
    /// Ambient dose rate in µSv/h (`NaN` when unavailable).
    pub dose_rate: Vec<f64>,
    /// Per-ROI count series keyed by spectrogram ROI tag.
    pub roi_counts: HashMap<String, Vec<f64>>,
}

impl MapTrack {
    /// Converts a live [`MappingBuffer`] snapshot into a [`MapTrack`], dropping
    /// coordinates for samples without a valid GPS fix.
    #[must_use]
    pub fn from_mapping_buffer(buf: &MappingBuffer) -> Self {
        let longitudes = buf
            .gps
            .iter()
            .map(|g| g.as_ref().filter(|d| d.valid).and_then(|d| d.longitude))
            .collect();
        let latitudes = buf
            .gps
            .iter()
            .map(|g| g.as_ref().filter(|d| d.valid).and_then(|d| d.latitude))
            .collect();
        Self {
            timestamps: buf.timestamps.clone(),
            longitudes,
            latitudes,
            count_rate: buf.count_rate.clone(),
            dose_rate: buf.dose_rate.clone(),
            roi_counts: (*buf.roi_counts).clone(),
        }
    }

    /// Loads a [`MapTrack`] from a `.geojson`, `.rctrk`, `.csv`, or `.tsv` file.
    ///
    /// # Errors
    ///
    /// Returns an error if `path` cannot be read, its extension is unsupported,
    /// or the file fails to parse or contains no valid track points.
    pub fn import_from_file(path: &Path) -> Result<Self, String> {
        let content = std::fs::read_to_string(path)
            .map_err(|e| format!("Failed to read {}: {e}", path.display()))?;
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();

        if ext == "geojson" {
            Self::parse_geojson(&content)
        } else if matches!(ext.as_str(), "rctrk" | "csv" | "tsv") {
            Self::parse_rctrk(&content)
        } else {
            Err(format!("Unsupported file format: {ext}"))
        }
    }

    pub(super) fn parse_geojson(content: &str) -> Result<Self, String> {
        let root: Value =
            serde_json::from_str(content).map_err(|e| format!("Invalid GeoJSON: {e}"))?;
        let features = root
            .get("features")
            .and_then(Value::as_array)
            .ok_or_else(|| "GeoJSON missing 'features' array".to_string())?;

        let mut track = Self::default();
        for feat in features {
            let coords = feat
                .get("geometry")
                .and_then(|g| g.get("coordinates"))
                .and_then(Value::as_array);
            let (Some(lon), Some(lat)) = (
                coords.and_then(|c| c.first()).and_then(Value::as_f64),
                coords.and_then(|c| c.get(1)).and_then(Value::as_f64),
            ) else {
                continue;
            };

            let props = feat.get("properties").and_then(Value::as_object);
            let ts = props
                .and_then(|p| p.get("timestamp"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let cps = props
                .and_then(|p| p.get("count_rate").or_else(|| p.get("cps")))
                .and_then(Value::as_f64)
                .unwrap_or(f64::NAN);
            let dr = props
                .and_then(|p| p.get("dose_rate").or_else(|| p.get("dr")))
                .and_then(Value::as_f64)
                .unwrap_or(f64::NAN);

            track.timestamps.push(ts);
            track.longitudes.push(Some(lon));
            track.latitudes.push(Some(lat));
            track.count_rate.push(cps);
            track.dose_rate.push(dr);
        }

        Ok(track)
    }

    pub(super) fn parse_rctrk(content: &str) -> Result<Self, String> {
        if content.trim_start().starts_with('{') {
            return Self::parse_rctrk_json(content);
        }
        #[derive(Clone, Copy)]
        struct RctrkLayout {
            ts: usize,
            time: Option<usize>,
            lat: usize,
            lon: usize,
            dr: usize,
            cps: Option<usize>,
            min_cols: usize,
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
            let (lat, lon) = (lat?, lon?);
            let min_cols = [Some(lat), Some(lon), dr, cps]
                .into_iter()
                .flatten()
                .max()
                .map_or(0, |m| m + 1);
            Some(RctrkLayout {
                ts: ts.unwrap_or(0),
                time,
                lat,
                lon,
                dr: dr.unwrap_or(lat + 2),
                cps,
                min_cols,
            })
        }

        fn parse_rctrk_timestamp(ts_col: Option<&str>, time_col: Option<&str>) -> f64 {
            const FILETIME_UNIX_DIFF_SECS: f64 = 11_644_473_600.0;
            if let Some(ts) = ts_col
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|v| v.is_finite())
            {
                // NOTE: RadiaCode `.rctrk` files encode timestamps as Windows
                // FILETIME (100 ns ticks since 1601-01-01, always > 1e16);
                // convert to Unix seconds when above that threshold.
                return if ts > 1e16 {
                    (ts / 10_000_000.0) - FILETIME_UNIX_DIFF_SECS
                } else {
                    ts
                };
            }
            // NOTE: zone-less `Time` columns are interpreted as UTC.
            if let Some(dt) = time_col.and_then(luracs_domain::datetime::parse_lenient) {
                return dt.timestamp().as_second() as f64;
            }
            0.0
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

            let layout = header_layout.unwrap_or_else(|| {
                if cols.len() >= 7
                    && cols[1].parse::<f64>().is_err()
                    && cols[2].parse::<f64>().is_ok()
                    && cols[3].parse::<f64>().is_ok()
                {
                    // Radiacode 8-column TSV: Timestamp, Time, Latitude, Longitude, Accuracy, DoseRate, CountRate, [Comment]
                    RctrkLayout {
                        ts: 0,
                        time: Some(1),
                        lat: 2,
                        lon: 3,
                        dr: 5,
                        cps: Some(6),
                        min_cols: 7,
                    }
                } else {
                    // Legacy 4/5-column format: Timestamp, Lat, Lon, DoseRate, [CPS]
                    RctrkLayout {
                        ts: 0,
                        time: None,
                        lat: 1,
                        lon: 2,
                        dr: 3,
                        cps: Some(4),
                        min_cols: 4,
                    }
                }
            });

            if cols.len() < layout.min_cols {
                continue;
            }
            let Ok(lat) = cols[layout.lat].parse::<f64>() else {
                continue;
            };
            let Ok(lon) = cols[layout.lon].parse::<f64>() else {
                continue;
            };
            if !lat.is_finite() || !lon.is_finite() || (lat == 0.0 && lon == 0.0) {
                continue;
            }
            let dr = cols
                .get(layout.dr)
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(f64::NAN);
            let cps = layout
                .cps
                .and_then(|i| cols.get(i))
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(f64::NAN);
            if dr < 0.0 || cps < 0.0 {
                continue;
            }
            let ts = parse_rctrk_timestamp(
                cols.get(layout.ts).copied(),
                layout.time.and_then(|i| cols.get(i)).copied(),
            );

            track.timestamps.push(ts);
            track.longitudes.push(Some(lon));
            track.latitudes.push(Some(lat));
            track.count_rate.push(cps);
            track.dose_rate.push(dr);
        }
        if track.timestamps.is_empty() {
            return Err("No valid track points found in .rctrk file".into());
        }
        Ok(track)
    }

    fn parse_rctrk_json(content: &str) -> Result<Self, String> {
        let root: Value =
            serde_json::from_str(content).map_err(|e| format!("Invalid .rctrk JSON: {e}"))?;
        let markers = root
            .get("markers")
            .and_then(Value::as_array)
            .ok_or_else(|| "No valid track points found in .rctrk file".to_string())?;

        let mut points: Vec<(f64, f64, f64, f64, f64)> = Vec::with_capacity(markers.len());
        for m in markers {
            let (Some(lat), Some(lon)) = (
                m.get("lat").and_then(Value::as_f64),
                m.get("lon").and_then(Value::as_f64),
            ) else {
                continue;
            };
            if !lat.is_finite() || !lon.is_finite() || (lat == 0.0 && lon == 0.0) {
                continue;
            }
            let dr = m
                .get("doseRate")
                .and_then(Value::as_f64)
                .unwrap_or(f64::NAN);
            let cps = m
                .get("countRate")
                .and_then(Value::as_f64)
                .unwrap_or(f64::NAN);
            if dr < 0.0 || cps < 0.0 {
                continue;
            }
            let ts = m.get("date").and_then(Value::as_f64).unwrap_or(0.0);
            points.push((ts, lon, lat, cps, dr));
        }

        if points.is_empty() {
            return Err("No valid track points found in .rctrk file".into());
        }
        points.sort_by(|a, b| a.0.total_cmp(&b.0));

        let mut track = Self::default();
        for (ts, lon, lat, cps, dr) in points {
            track.timestamps.push(ts);
            track.longitudes.push(Some(lon));
            track.latitudes.push(Some(lat));
            track.count_rate.push(cps);
            track.dose_rate.push(dr);
        }
        Ok(track)
    }

    /// Serializes all georeferenced points in this track as a `GeoJSON`
    /// `FeatureCollection` of `Point` features.
    #[must_use]
    pub fn to_geojson(&self) -> Value {
        let mut features = Vec::new();
        for i in 0..self.timestamps.len() {
            let (Some(lon), Some(lat)) = (
                self.longitudes.get(i).copied().flatten(),
                self.latitudes.get(i).copied().flatten(),
            ) else {
                continue;
            };

            let mut props = serde_json::Map::new();
            props.insert("timestamp".into(), json!(self.timestamps[i]));
            if let Some(&cps) = self.count_rate.get(i) {
                props.insert("count_rate".into(), json!(cps));
            }
            if let Some(&dr) = self.dose_rate.get(i) {
                props.insert("dose_rate".into(), json!(dr));
            }
            for (tag, vals) in &self.roi_counts {
                if let Some(&v) = vals.get(i) {
                    props.insert(tag.clone(), json!(v));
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
    pub fn values_for(&self, data_key: &str) -> Option<&[f64]> {
        match data_key {
            "count_rate" => Some(&self.count_rate),
            "dose_rate" => Some(&self.dose_rate),
            tag => self.roi_counts.get(tag).map(Vec::as_slice),
        }
    }
}
