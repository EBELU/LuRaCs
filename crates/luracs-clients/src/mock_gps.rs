//! Simulated GPS client moving in a circular orbit around a geographic center.
//!
//! Generates realistic NMEA-equivalent [`GpsData`] fixes at a configurable
//! interval (1 Hz by default) for offline development and testing.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::gps_data::GpsData;

/// Default orbit center latitude in decimal degrees (Lund University, Sweden).
pub const DEFAULT_CENTER_LAT: f64 = 55.589_443_533_631_39;
/// Default orbit center longitude in decimal degrees (Lund University, Sweden).
pub const DEFAULT_CENTER_LON: f64 = 13.001_056_311_555_528;
/// Default circular orbit radius in meters.
pub const DEFAULT_RADIUS_METERS: f64 = 25.0;
/// Default tangential speed along the orbit in `m/s`.
pub const DEFAULT_SPEED_MPS: f64 = 1.0;
/// Default interval between generated GPS fixes (`1 s`).
pub const DEFAULT_UPDATE_INTERVAL: Duration = Duration::from_millis(1000);
/// Approximate meridional arc length per degree of latitude in meters.
pub const METERS_PER_DEGREE_LAT: f64 = 111_320.0;

/// Simulated GPS receiver that orbits a fixed geographic center at constant
/// speed and radius.
///
/// # Examples
///
/// ```
/// use luracs_clients::MockGps;
///
/// let mut gps = MockGps::new();
/// assert!(gps.open());
/// assert!(gps.data().valid);
/// assert!(gps.to_nmea_sentences().contains("$GPGGA,"));
/// ```
#[derive(Debug, Clone)]
pub struct MockGps {
    /// Orbit center latitude in decimal degrees.
    pub center_lat: f64,
    /// Orbit center longitude in decimal degrees.
    pub center_lon: f64,
    /// Orbit radius in meters.
    pub radius: f64,
    /// Tangential speed along the orbit in `m/s`.
    pub speed: f64,
    /// Minimum elapsed time between successive simulated fixes.
    pub update_interval: Duration,

    start_time: Option<Instant>,
    last_update: Option<Instant>,
    angle: f64,
    packets_received: u64,
    data: GpsData,
    is_open: bool,
}

impl Default for MockGps {
    fn default() -> Self {
        Self::new()
    }
}

impl MockGps {
    /// Creates a simulated GPS client with default Lund University coordinates.
    pub fn new() -> Self {
        Self::with_params(
            DEFAULT_CENTER_LAT,
            DEFAULT_CENTER_LON,
            DEFAULT_RADIUS_METERS,
            DEFAULT_SPEED_MPS,
            DEFAULT_UPDATE_INTERVAL,
        )
    }

    /// Creates a simulated GPS client with custom circular orbit parameters.
    ///
    /// `center_lat` and `center_lon` are in decimal degrees, `radius` is in
    /// meters, and `speed` is in `m/s`.
    pub fn with_params(
        center_lat: f64,
        center_lon: f64,
        radius: f64,
        speed: f64,
        update_interval: Duration,
    ) -> Self {
        let now_ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let initial_data = GpsData {
            latitude: Some(center_lat),
            longitude: Some(center_lon),
            altitude: Some(35.0),
            speed: Some(0.0),
            course: Some(0.0),
            satellites: 12,
            satellites_in_view: 16,
            hdop: Some(0.8),
            vdop: Some(1.2),
            pdop: Some(1.5),
            fix_type: 3,
            valid: true,
            update_rate: 1.0,
            source: "Mock GPS".to_string(),
            timestamp: now_ts,
        };

        Self {
            center_lat,
            center_lon,
            radius,
            speed,
            update_interval,
            start_time: None,
            last_update: None,
            angle: 0.0,
            packets_received: 0,
            data: initial_data,
            is_open: false,
        }
    }

    /// Starts the GPS simulation and generates the initial fix.
    ///
    /// Always returns `true`.
    pub fn open(&mut self) -> bool {
        if self.is_open {
            return true;
        }

        let now = Instant::now();
        self.start_time = Some(now);
        self.last_update = Some(now);
        self.packets_received = 0;
        self.angle = 0.0;
        self.is_open = true;

        self.update_position(now);
        true
    }

    /// Stops the GPS simulation and clears its timing state.
    pub const fn close(&mut self) {
        self.is_open = false;
        self.start_time = None;
        self.last_update = None;
    }

    /// Returns `true` if the simulation is currently running.
    pub const fn is_open(&self) -> bool {
        self.is_open
    }

    /// Returns a reference to the latest simulated [`GpsData`] fix.
    pub const fn data(&self) -> &GpsData {
        &self.data
    }

    /// Returns the number of simulated fixes generated since [`Self::open`].
    pub const fn packets_received(&self) -> u64 {
        self.packets_received
    }

    /// Advances the simulation if [`Self::update_interval`] has elapsed and
    /// returns `true` when a new fix was generated.
    pub fn poll(&mut self) -> bool {
        if !self.is_open {
            return false;
        }

        let now = Instant::now();
        let should_update = match self.last_update {
            Some(last) => now.duration_since(last) >= self.update_interval,
            None => true,
        };

        if should_update {
            self.last_update = Some(now);
            self.update_position(now);
            true
        } else {
            false
        }
    }

    fn update_position(&mut self, now: Instant) {
        let elapsed = self
            .start_time
            .map_or(0.0, |t| now.duration_since(t).as_secs_f64());

        // Angular velocity (radians/second)
        let angular_velocity = if self.radius > 0.0 {
            self.speed / self.radius
        } else {
            0.0
        };

        // Circular movement
        self.angle = angular_velocity * elapsed;

        // Position relative to circle center
        let east = self.radius * self.angle.cos();
        let north = self.radius * self.angle.sin();

        // Convert meters to geographic coordinates
        let latitude = self.center_lat + north / METERS_PER_DEGREE_LAT;
        let lat_rad = self.center_lat.to_radians();
        let meters_per_deg_lon = METERS_PER_DEGREE_LAT * lat_rad.cos();
        let longitude = if meters_per_deg_lon.abs() > 1e-9 {
            self.center_lon + east / meters_per_deg_lon
        } else {
            self.center_lon
        };

        // Calculate direction of movement (degrees from north)
        let course = (-self.angle.sin())
            .atan2(self.angle.cos())
            .to_degrees()
            .rem_euclid(360.0);

        self.packets_received += 1;
        let update_rate = self.packets_received as f64 / elapsed.max(1.0);

        // Small simulated altitude variation
        let altitude = 1.5f64.mul_add((self.angle * 2.0).sin(), 35.0);

        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        self.data = GpsData {
            latitude: Some(latitude),
            longitude: Some(longitude),
            altitude: Some(altitude),
            speed: Some(self.speed),
            course: Some(course),
            satellites: 12,
            satellites_in_view: 16,
            hdop: Some(0.8),
            vdop: Some(1.2),
            pdop: Some(1.5),
            fix_type: 3,
            valid: true,
            update_rate,
            source: "Mock GPS".to_string(),
            timestamp,
        };
    }

    /// Renders the current simulated fix as checksummed NMEA-0183 sentences
    /// (`$GPGGA`, `$GPRMC`, `$GPGSA`, `$GPGSV`) suitable for feeding into
    /// `crate::gps::Gps::feed_nmea_bytes` or [`crate::parse_gps`].
    #[must_use]
    pub fn to_nmea_sentences(&self) -> String {
        let d = &self.data;
        let (lat_str, lat_hemi) = d.latitude.map_or_else(
            || (String::new(), "N"),
            |lat| format_nmea_coord(lat, true),
        );
        let (lon_str, lon_hemi) = d.longitude.map_or_else(
            || (String::new(), "E"),
            |lon| format_nmea_coord(lon, false),
        );
        let fix_q = u8::from(d.valid);
        let status = if d.valid { "A" } else { "V" };
        let hdop = d.hdop.unwrap_or(1.0);
        let vdop = d.vdop.unwrap_or(1.2);
        let pdop = d.pdop.unwrap_or(1.5);
        let alt = d.altitude.unwrap_or(0.0);
        let speed_knots = d.speed.unwrap_or(0.0) / 0.514_444;
        let course = d.course.unwrap_or(0.0);

        let gga = with_nmea_checksum(&format!(
            "GPGGA,120000,{lat_str},{lat_hemi},{lon_str},{lon_hemi},{fix_q},{:02},{hdop:.1},{alt:.1},M,0.0,M,,",
            d.satellites
        ));
        let rmc = with_nmea_checksum(&format!(
            "GPRMC,120000,{status},{lat_str},{lat_hemi},{lon_str},{lon_hemi},{speed_knots:.2},{course:.1},010126,0.0,E"
        ));

        let sat_slots: Vec<String> = (1..=12u32)
            .map(|i| {
                if i <= d.satellites.min(12) {
                    format!("{i:02}")
                } else {
                    String::new()
                }
            })
            .collect();
        let gsa = with_nmea_checksum(&format!(
            "GPGSA,A,{},{},{pdop:.1},{hdop:.1},{vdop:.1}",
            d.fix_type,
            sat_slots.join(",")
        ));
        let gsv = with_nmea_checksum(&format!(
            "GPGSV,1,1,{:02},01,40,083,46",
            d.satellites_in_view
        ));

        format!("{gga}{rmc}{gsa}{gsv}")
    }

    /// Round-trips the current simulated fix through the NMEA-0183 parser, XOR
    /// checksum verifier, and merge state.
    #[must_use]
    pub fn round_trip_through_nmea(&self) -> GpsData {
        let mut gps = crate::gps::Gps::new();
        let sentences = self.to_nmea_sentences();
        let _ = gps.feed_nmea_bytes(sentences.as_bytes());
        gps.data().clone()
    }
}

fn with_nmea_checksum(body: &str) -> String {
    let checksum = body.bytes().fold(0u8, |acc, b| acc ^ b);
    format!("${body}*{checksum:02X}\r\n")
}

fn format_nmea_coord(decimal_deg: f64, is_lat: bool) -> (String, &'static str) {
    let hemi = if is_lat {
        if decimal_deg >= 0.0 { "N" } else { "S" }
    } else if decimal_deg >= 0.0 {
        "E"
    } else {
        "W"
    };
    let abs = decimal_deg.abs();
    let mut deg = abs.floor() as u32;
    let mut min = (abs - f64::from(deg)) * 60.0;
    if min >= 59.999_95 {
        deg += 1;
        min = 0.0;
    }
    let formatted = if is_lat {
        format!("{deg:02}{min:07.4}")
    } else {
        format!("{deg:03}{min:07.4}")
    };
    (formatted, hemi)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mock_gps_lifecycle() {
        let mut mock = MockGps::new();
        assert!(!mock.is_open());

        assert!(mock.open());
        assert!(mock.is_open());
        assert_eq!(mock.packets_received(), 1);

        let data = mock.data();
        assert!(data.valid);
        assert_eq!(data.source, "Mock GPS");
        assert!(data.latitude.is_some());
        assert!(data.longitude.is_some());

        // Calling poll immediately should return false (interval not reached)
        assert!(!mock.poll());

        mock.close();
        assert!(!mock.is_open());
        assert!(!mock.poll());
    }

    #[test]
    fn test_mock_gps_circular_motion() {
        let mut mock = MockGps::with_params(55.0, 13.0, 25.0, 1.0, Duration::from_millis(10));
        mock.open();

        let lat0 = mock.data().latitude.unwrap();
        let lon0 = mock.data().longitude.unwrap();

        // At angle 0 (start): east = radius, north = 0
        // lat should equal center_lat
        assert!((lat0 - 55.0).abs() < 1e-6);
        // lon should be greater than center_lon
        assert!(lon0 > 13.0);
    }

    #[test]
    fn test_mock_gps_nmea_round_trip() {
        let mut mock = MockGps::new();
        mock.open();

        let sentences = mock.to_nmea_sentences();
        assert!(sentences.contains("$GPGGA,"));
        assert!(sentences.contains("$GPRMC,"));
        assert!(sentences.contains("$GPGSA,"));
        assert!(sentences.contains("$GPGSV,"));

        let parsed = mock.round_trip_through_nmea();
        let orig = mock.data();
        assert!(parsed.valid);
        assert!(
            (parsed.latitude.unwrap() - orig.latitude.unwrap()).abs() < 1e-4,
            "lat mismatch: {:?} vs {:?}",
            parsed.latitude,
            orig.latitude
        );
        assert!(
            (parsed.longitude.unwrap() - orig.longitude.unwrap()).abs() < 1e-4,
            "lon mismatch: {:?} vs {:?}",
            parsed.longitude,
            orig.longitude
        );
        assert!((parsed.altitude.unwrap() - orig.altitude.unwrap()).abs() < 0.2);
        assert!((parsed.speed.unwrap() - orig.speed.unwrap()).abs() < 0.1);
        assert!((parsed.course.unwrap() - orig.course.unwrap()).abs() < 0.2);
        assert_eq!(parsed.satellites, orig.satellites);
        assert_eq!(parsed.satellites_in_view, orig.satellites_in_view);
        assert_eq!(parsed.fix_type, orig.fix_type);

        // Also verify Southern / Western hemisphere round-trip.
        let mut sw_mock =
            MockGps::with_params(-33.8688, -151.2093, 15.0, 2.5, Duration::from_millis(50));
        sw_mock.open();
        let sw_parsed = sw_mock.round_trip_through_nmea();
        let sw_orig = sw_mock.data();
        assert!(sw_parsed.valid);
        assert!(sw_parsed.latitude.unwrap() < 0.0);
        assert!(sw_parsed.longitude.unwrap() < 0.0);
        assert!((sw_parsed.latitude.unwrap() - sw_orig.latitude.unwrap()).abs() < 1e-4);
        assert!((sw_parsed.longitude.unwrap() - sw_orig.longitude.unwrap()).abs() < 1e-4);
    }
}
