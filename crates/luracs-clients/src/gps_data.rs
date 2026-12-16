//! Shared GPS fix data type ([`GpsData`]).

/// Geographic position, velocity, and fix-quality snapshot from a GNSS receiver
/// or simulated GPS source.
#[derive(Debug, Clone)]
pub struct GpsData {
    /// WGS-84 latitude in decimal degrees (`-90.0..=90.0`), positive north.
    pub latitude: Option<f64>,
    /// WGS-84 longitude in decimal degrees (`-180.0..=180.0`), positive east.
    pub longitude: Option<f64>,
    /// Altitude above mean sea level in meters.
    pub altitude: Option<f64>,
    /// Ground speed in `m/s`.
    pub speed: Option<f64>,
    /// Course over ground in degrees clockwise from true north (`0.0..360.0`).
    pub course: Option<f64>,

    /// Number of satellites used in the current fix (`0` when unreported).
    pub satellites: u32,
    /// Total number of satellites currently in view (`0` when unreported).
    pub satellites_in_view: u32,

    /// Horizontal dilution of precision (dimensionless).
    pub hdop: Option<f64>,
    /// Vertical dilution of precision (dimensionless).
    pub vdop: Option<f64>,
    /// Position (3D) dilution of precision (dimensionless).
    pub pdop: Option<f64>,

    /// NMEA GSA fix type (`0` = unknown, `1` = no fix, `2` = 2D, `3` = 3D).
    pub fix_type: u32,
    /// Whether the receiver currently reports a valid position fix.
    pub valid: bool,
    /// Estimated packet update rate in `Hz`.
    pub update_rate: f64,

    /// Human-readable label identifying the GPS source (e.g. `"USB GPS"`, `"Mock GPS"`).
    pub source: String,
    /// Unix timestamp in seconds of the most recent latitude update.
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
