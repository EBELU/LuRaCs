//! Android native GPS location fix wire models.

use serde::{Deserialize, Serialize};

/// Location fix reported by Android's `LocationManager`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AndroidGpsFix {
    /// WGS84 latitude in decimal degrees.
    pub latitude: f64,
    /// WGS84 longitude in decimal degrees.
    pub longitude: f64,
    /// Altitude above the WGS84 ellipsoid in meters, if available.
    pub altitude: Option<f64>,
    /// Ground speed in meters per second, if available.
    pub speed_mps: Option<f64>,
    /// Bearing in degrees clockwise from true north, if available.
    pub bearing: Option<f64>,
    /// Estimated horizontal accuracy radius in meters (68% confidence), if available.
    pub accuracy_m: Option<f64>,
    /// Fix timestamp in milliseconds since the Unix epoch.
    pub timestamp_ms: u64,
    /// Android location provider name (e.g. `"gps"` or `"fused"`).
    pub provider: String,
}

#[cfg(any(mobile, test))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct StartGpsRequest {
    pub min_time_ms: u64,
    pub min_distance_m: f32,
}

#[cfg(any(mobile, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct GpsActiveResponse {
    pub active: bool,
}

#[cfg(any(mobile, test))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct LatestGpsFixResponse {
    pub fix: Option<AndroidGpsFix>,
}
