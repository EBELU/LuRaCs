//! Field-measurement report structures consumed by N42 and text report writers.

use serde::{Deserialize, Serialize};

/// Summary and time-series data for a single foreground or background ground measurement.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GroundMeasurement {
    /// Name or identifier of the detector used for the measurement.
    pub detector_name: String,

    /// Acquisition start timestamp, or `None` when no measurement was recorded.
    ///
    /// When `None`, N42 XML writers omit the measurement block while text
    /// report writers still emit it with `None` for the start field.
    #[serde(with = "crate::datetime::serde_zoned::optional")]
    pub start_time: Option<jiff::ZonedDateTime>,

    /// Total measurement duration in seconds (`s`).
    pub measurement_time: f64,
    /// Total accumulated counts over the measurement interval.
    pub accumulated_counts: f64,
    /// Total accumulated dose over the measurement interval.
    pub accumulated_dose: f64,
    /// Mean count rate in counts per second (`counts/s`).
    pub mean_count_rate: f64,
    /// Mean dose rate over the measurement interval.
    pub mean_dose_rate: f64,

    /// End timestamps for each time-series interval.
    // INVARIANT: `stop_timestamps`, `count_rate_data`, `dose_rate_data`, and `rate_axis`
    // are parallel time-series vectors of equal length.
    #[serde(with = "crate::datetime::serde_zoned::vec")]
    pub stop_timestamps: Vec<jiff::ZonedDateTime>,
    /// Time-series count rate samples in `counts/s`.
    pub count_rate_data: Vec<f64>,
    /// Time-series dose rate samples.
    pub dose_rate_data: Vec<f64>,
    /// Elapsed time axis in seconds (`s`) aligned with [`Self::count_rate_data`] and [`Self::dose_rate_data`].
    pub rate_axis: Vec<f64>,
}

/// Complete field-survey report combining site metadata with foreground and background measurements.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeasurementReport {
    /// Report creation or survey date-time.
    #[serde(with = "crate::datetime::serde_zoned::required")]
    pub date: jiff::ZonedDateTime,
    /// Operator or author name.
    pub author_name: String,
    /// Human-readable survey site name or description.
    pub location: String,
    /// Site longitude in decimal degrees (WGS 84).
    pub longitude: f64,
    /// Site latitude in decimal degrees (WGS 84).
    pub latitude: f64,

    /// Qualitative weather conditions during the survey.
    pub weather: String,
    /// Prevailing wind direction description (e.g., `"NW"`).
    pub wind_direction: String,
    /// Wind speed in meters per second (`m/s`).
    pub wind_speed: f64,
    /// Ambient air temperature in degrees Celsius (`°C`).
    pub air_temperature: f64,

    /// Free-text survey notes or observations.
    pub remark: String,

    /// Foreground ground measurement data.
    pub fg_measurement: GroundMeasurement,
    /// Background reference ground measurement data.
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
