use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AndroidGpsFix {
    pub latitude: f64,
    pub longitude: f64,
    pub altitude: Option<f64>,
    pub speed_mps: Option<f64>,
    pub bearing: Option<f64>,
    pub accuracy_m: Option<f64>,
    pub timestamp_ms: u64,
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
