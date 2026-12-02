use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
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

#[cfg(mobile)]
#[derive(Debug, Serialize)]
pub(crate) struct StartGpsRequest {
    pub min_time_ms: u64,
    pub min_distance_m: f32,
}

#[cfg(mobile)]
#[derive(Debug, Deserialize)]
pub(crate) struct GpsActiveResponse {
    pub active: bool,
}

#[cfg(mobile)]
#[derive(Debug, Deserialize)]
pub(crate) struct LatestGpsFixResponse {
    pub fix: Option<AndroidGpsFix>,
}
