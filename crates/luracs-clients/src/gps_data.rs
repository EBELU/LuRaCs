//! Shared GPS fix data type ([`GpsData`]).

/// Merged GNSS position, velocity, and quality snapshot.
#[derive(Debug, Clone)]
pub struct GpsData {
    /// WGS-84 latitude in decimal degrees (`-90.0..=90.0`), if available.
    pub latitude: Option<f64>,
    /// WGS-84 longitude in decimal degrees (`-180.0..=180.0`), if available.
    pub longitude: Option<f64>,
    /// Altitude above mean sea level in meters (`m`), if available.
    pub altitude: Option<f64>,
    /// Ground speed in meters per second (`m/s`), if available.
    pub speed: Option<f64>,
    /// Track angle / course over ground in degrees clockwise from true north (`0.0..360.0`), if available.
    pub course: Option<f64>,

    /// Number of satellites currently used in the navigation solution.
    pub satellites: u32,
    /// Total number of satellites in view.
    pub satellites_in_view: u32,

    /// Horizontal dilution of precision (HDOP), if reported.
    pub hdop: Option<f64>,
    /// Vertical dilution of precision (VDOP), if reported.
    pub vdop: Option<f64>,
    /// Position (3D) dilution of precision (PDOP), if reported.
    pub pdop: Option<f64>,

    /// GNSS fix type (`0` = none, `1` = no fix, `2` = 2D fix, `3` = 3D fix).
    pub fix_type: u32,
    /// Whether the receiver currently reports a valid navigation fix.
    pub valid: bool,
    /// Estimated sentence arrival rate in hertz (`Hz`).
    pub update_rate: f64,

    /// Human-readable source label (e.g. `"USB GPS"`, `"Mock GPS"`).
    pub source: String,
    /// Unix epoch timestamp (seconds) of the most recent latitude update.
    pub timestamp: u64,
}

impl Default for GpsData {
    fn default() -> Self {
        Self {
            latitude: None,
            longitude: None,
            altitude: None,
            speed: None,
            course: None,
            satellites: 0,
            satellites_in_view: 0,
            hdop: None,
            vdop: None,
            pdop: None,
            fix_type: 0,
            valid: false,
            update_rate: 0.0,
            source: "USB GPS".to_string(),
            timestamp: 0,
        }
    }
}
