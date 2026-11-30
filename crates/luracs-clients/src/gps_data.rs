//! Shared GPS fix data type (`GpsData`).

#[derive(Debug, Clone)]
pub struct GpsData {
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub altitude: Option<f64>,
    pub speed: Option<f64>,
    pub course: Option<f64>,

    pub satellites: u32,
    pub satellites_in_view: u32,

    pub hdop: Option<f64>,
    pub vdop: Option<f64>,
    pub pdop: Option<f64>,

    pub fix_type: u32,
    pub valid: bool,
    pub update_rate: f64,

    pub source: String,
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
