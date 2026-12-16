//! Field measurement report data structures exported to ANSI N42 and text reports.

use serde::{Deserialize, Serialize};

/// Time-series and integrated summary of a single foreground or background ground measurement.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GroundMeasurement {
    /// Name of the detector used for this measurement.
    pub detector_name: String,

    /// Acquisition start timestamp, or `None` when this ground measurement has
    /// not been recorded.
    ///
    /// When `None`, the XML report writer omits the ground section while the
    /// plain-text report still prints the block with `None` for `Start`.
    #[serde(with = "crate::datetime::serde_zoned::optional")]
    pub start_time: Option<jiff::ZonedDateTime>,

    /// Total elapsed measurement duration in seconds (`s`).
    pub measurement_time: f64,
    /// Total integrated detector counts over the measurement interval.
    pub accumulated_counts: f64,
    /// Total integrated dose over the measurement interval (in `uSv`).
    pub accumulated_dose: f64,
    /// Mean count rate over the measurement interval (`counts/s`).
    pub mean_count_rate: f64,
    /// Mean dose rate over the measurement interval (`uSv/h`).
    pub mean_dose_rate: f64,

    /// End-of-interval timestamps for each recorded rate sample.
    #[serde(with = "crate::datetime::serde_zoned::vec")]
    pub stop_timestamps: Vec<jiff::ZonedDateTime>,
    /// Per-interval count rate samples (`counts/s`), parallel to [`Self::rate_axis`].
    pub count_rate_data: Vec<f64>,
    /// Per-interval dose rate samples (`uSv/h`), parallel to [`Self::rate_axis`].
    pub dose_rate_data: Vec<f64>,
    /// Elapsed time axis in seconds (`s`) for the rate time series.
    pub rate_axis: Vec<f64>,
}

/// Complete field measurement report combining site metadata, weather, and
/// foreground/background ground measurements.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeasurementReport {
    /// Report creation or measurement date-time.
    #[serde(with = "crate::datetime::serde_zoned::required")]
    pub date: jiff::ZonedDateTime,
    /// Name of the operator or report author.
    pub author_name: String,
    /// Human-readable site or measurement location name.
    pub location: String,
    /// WGS 84 longitude in decimal degrees.
    pub longitude: f64,
    /// WGS 84 latitude in decimal degrees.
    pub latitude: f64,

    /// Free-text weather conditions description.
    pub weather: String,
    /// Cardinal or bearing wind direction description.
    pub wind_direction: String,
    /// Wind speed in meters per second (`m/s`).
    pub wind_speed: f64,
    /// Ambient air temperature in degrees Celsius (`°C`).
    pub air_temperature: f64,

    /// Free-text operator remarks.
    pub remark: String,

    /// Foreground ground measurement data.
    pub fg_measurement: GroundMeasurement,
    /// Background ground measurement data.
    pub bg_measurement: GroundMeasurement,
}

impl Default for MeasurementReport {
    fn default() -> Self {
        Self {
            date: crate::datetime::now(),
            author_name: String::new(),
            location: String::new(),
            longitude: 0.0,
            latitude: 0.0,
            weather: String::new(),
            wind_direction: String::new(),
            wind_speed: 0.0,
            air_temperature: 0.0,
            remark: String::new(),
            fg_measurement: GroundMeasurement::default(),
            bg_measurement: GroundMeasurement::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_measurement_report_default_and_serde() {
        let mut rep = MeasurementReport {
            author_name: "Tester".to_string(),
            ..Default::default()
        };
        rep.fg_measurement.detector_name = "Det-1".to_string();
        rep.fg_measurement.start_time = Some(crate::datetime::now());

        let json = serde_json::to_string(&rep).unwrap();
        let decoded: MeasurementReport = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.author_name, "Tester");
        assert_eq!(decoded.fg_measurement.detector_name, "Det-1");
        assert!(decoded.bg_measurement.start_time.is_none());
    }
}
