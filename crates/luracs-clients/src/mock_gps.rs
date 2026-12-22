//! Simulated circular-track GPS client compatible with [`Gps`](crate::Gps).
//!
//! Moves around a geographic center (Lund University by default) at a configurable
//! radius and ground speed, generating [`GpsData`] fixes and checksummed NMEA-0183
//! sentences at a fixed interval.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::gps_data::GpsData;

/// Default orbit center latitude in decimal degrees (Lund University, Sweden).
pub const DEFAULT_CENTER_LAT: f64 = 55.589_443_533_631_39;
/// Default orbit center longitude in decimal degrees (Lund University, Sweden).
pub const DEFAULT_CENTER_LON: f64 = 13.001_056_311_555_528;
/// Default circular orbit radius in meters (`m`).
pub const DEFAULT_RADIUS_METERS: f64 = 25.0;
/// Default simulated ground speed in meters per second (`m/s`).
pub const DEFAULT_SPEED_MPS: f64 = 1.0;
/// Default interval between generated fixes (`1 Hz`).
pub const DEFAULT_UPDATE_INTERVAL: Duration = Duration::from_millis(1000);
/// Approximate arc length of one degree of latitude in meters (`m/deg`).
pub const METERS_PER_DEGREE_LAT: f64 = 111_320.0;

/// Simulated GPS receiver that orbits a geographic center at constant speed.
///
/// # Examples
///
/// ```
/// use luracs_clients::MockGps;
///
/// let mut mock = MockGps::new();
/// assert!(mock.open());
/// assert!(mock.data().valid);
/// assert!(mock.to_nmea_sentences().contains("$GPGGA,"));
/// mock.close();
/// assert!(!mock.is_open());
/// ```
#[derive(Debug, Clone)]
pub struct MockGps {
    angle: f64,
    /// Orbit center latitude in decimal degrees.
    pub center_lat: f64,
    /// Orbit center longitude in decimal degrees.
    pub center_lon: f64,
    data: GpsData,
    is_open: bool,
    last_update: Option<Instant>,
    packets_received: u64,
    /// Circular orbit radius in meters (`m`).
    pub radius: f64,
    /// Ground speed along the circular track in meters per second (`m/s`).
    pub speed: f64,
    start_time: Option<Instant>,
    /// Minimum elapsed time between successive simulated fixes.
    pub update_interval: Duration,
}

impl MockGps {
    /// Stops the GPS simulation and clears timing state.
    pub const fn close(&mut self) {
        self.is_open = false;
        self.start_time = None;
        self.last_update = None;
    }

    /// Returns the most recently generated [`GpsData`] fix.
    #[must_use]
    pub const fn data(&self) -> &GpsData {
        &self.data
    }

    /// Returns `true` if the simulation is currently open.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.is_open
    }

    /// Creates a simulated GPS client orbiting the default Lund University coordinates.
    #[must_use]
    pub fn new() -> Self {
        Self::with_params(
            DEFAULT_CENTER_LAT,
            DEFAULT_CENTER_LON,
            DEFAULT_RADIUS_METERS,
            DEFAULT_SPEED_MPS,
            DEFAULT_UPDATE_INTERVAL,
        )
    }

    /// Starts the GPS simulation and immediately computes an initial fix.
    pub fn open(&mut self) -> bool {
        if self.is_open {
            return true;
        }

        let now = Instant::now();
        self.start_time = Some(now);
        self.last_update = Some(now);
        self.packets_received = 0;
        self.angle = 0.0_f64;
        self.is_open = true;

        self.update_position(now);
        true
    }

    /// Returns the number of simulated fixes generated since [`Self::open`].
    #[must_use]
    pub const fn packets_received(&self) -> u64 {
        self.packets_received
    }

    /// Advances the simulation if `update_interval` has elapsed, returning `true` when updated.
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

    /// Round-trips the current simulated fix through the NMEA-0183 parser and merge state.
    #[must_use]
    pub fn round_trip_through_nmea(&self) -> GpsData {
        let mut gps = crate::gps::Gps::new();
        let sentences = self.to_nmea_sentences();
        let _ = gps.feed_nmea_bytes(sentences.as_bytes());
        gps.data().clone()
    }

    /// Renders the current simulated fix as checksummed NMEA-0183 sentences
    /// (`$GPGGA`, `$GPRMC`, `$GPGSA`, `$GPGSV`) parseable by [`crate::parse_gps`].
    #[must_use]
    pub fn to_nmea_sentences(&self) -> String {
        let fix = &self.data;
        let (lat_str, lat_hemi) = fix
            .latitude
            .map_or_else(|| (String::new(), "N"), |lat| format_nmea_coord(lat, true));
        let (lon_str, lon_hemi) = fix
            .longitude
            .map_or_else(|| (String::new(), "E"), |lon| format_nmea_coord(lon, false));
        let fix_q = u8::from(fix.valid);
        let status = if fix.valid { "A" } else { "V" };
        let hdop = fix.hdop.unwrap_or(1.0_f64);
        let vdop = fix.vdop.unwrap_or(1.2_f64);
        let pdop = fix.pdop.unwrap_or(1.5_f64);
        let alt = fix.altitude.unwrap_or(0.0_f64);
        let speed_knots = fix.speed.unwrap_or(0.0_f64) / 0.514_444_f64;
        let course = fix.course.unwrap_or(0.0_f64);

        let gga = with_nmea_checksum(&format!(
            "GPGGA,120000,{lat_str},{lat_hemi},{lon_str},{lon_hemi},{fix_q},{:02},{hdop:.1},{alt:.1},M,0.0,M,,",
            fix.satellites
        ));
        let rmc = with_nmea_checksum(&format!(
            "GPRMC,120000,{status},{lat_str},{lat_hemi},{lon_str},{lon_hemi},{speed_knots:.2},{course:.1},010126,0.0,E"
        ));

        let sat_slots: Vec<String> = (1..=12_u32)
            .map(|slot| {
                if slot <= fix.satellites.min(12) {
                    format!("{slot:02}")
                } else {
                    String::new()
                }
            })
            .collect();
        let gsa = with_nmea_checksum(&format!(
            "GPGSA,A,{},{},{pdop:.1},{hdop:.1},{vdop:.1}",
            fix.fix_type,
            sat_slots.join(",")
        ));
        let gsv = with_nmea_checksum(&format!(
            "GPGSV,1,1,{:02},01,40,083,46",
            fix.satellites_in_view
        ));

        format!("{gga}{rmc}{gsa}{gsv}")
    }

    fn update_position(&mut self, now: Instant) {
        let elapsed = self
            .start_time
            .map_or(0.0_f64, |ts| now.duration_since(ts).as_secs_f64());

        // Angular velocity (radians/second)
        let angular_velocity = if self.radius > 0.0_f64 {
            self.speed / self.radius
        } else {
            0.0_f64
        };

        // Circular movement
        self.angle = angular_velocity * elapsed;

        // Position relative to circle center
        let east = self.radius * self.angle.cos();
        let north = self.radius * self.angle.sin();

        // Convert meters to geographic coordinates, clamped/wrapped to valid WGS-84 bounds
        let latitude = (self.center_lat + north / METERS_PER_DEGREE_LAT).clamp(-90.0_f64, 90.0_f64);
        let lat_rad = self.center_lat.to_radians();
        let meters_per_deg_lon = METERS_PER_DEGREE_LAT * lat_rad.cos();
        let raw_lon = if meters_per_deg_lon.abs() > 1e-9_f64 {
            self.center_lon + east / meters_per_deg_lon
        } else {
            self.center_lon
        };
        let longitude = (raw_lon + 180.0_f64).rem_euclid(360.0_f64) - 180.0_f64;

        // Calculate direction of movement (degrees from north)
        let course = (-self.angle.sin())
            .atan2(self.angle.cos())
            .to_degrees()
            .rem_euclid(360.0_f64);

        self.packets_received = self.packets_received.saturating_add(1);
        let packets_f64 = f64::from(u32::try_from(self.packets_received).unwrap_or(u32::MAX));
        let update_rate = packets_f64 / elapsed.max(1.0_f64);

        // Small simulated altitude variation
        let altitude = 1.5_f64.mul_add((self.angle * 2.0_f64).sin(), 35.0_f64);

        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |dur| dur.as_secs());

        self.data = GpsData {
            altitude: Some(altitude),
            course: Some(course),
            fix_type: 3,
            hdop: Some(0.8_f64),
            latitude: Some(latitude),
            longitude: Some(longitude),
            pdop: Some(1.5_f64),
            satellites: 12,
            satellites_in_view: 16,
            source: "Mock GPS".to_owned(),
            speed: Some(self.speed),
            timestamp,
            update_rate,
            valid: true,
            vdop: Some(1.2_f64),
        };
    }

    /// Creates a simulated GPS client with custom circular-orbit parameters.
    #[must_use]
    pub fn with_params(
        center_lat: f64,
        center_lon: f64,
        radius: f64,
        speed: f64,
        update_interval: Duration,
    ) -> Self {
        let now_ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |dur| dur.as_secs());

        let initial_data = GpsData {
            altitude: Some(35.0_f64),
            course: Some(0.0_f64),
            fix_type: 3,
            hdop: Some(0.8_f64),
            latitude: Some(center_lat),
            longitude: Some(center_lon),
            pdop: Some(1.5_f64),
            satellites: 12,
            satellites_in_view: 16,
            source: "Mock GPS".to_owned(),
            speed: Some(0.0_f64),
            timestamp: now_ts,
            update_rate: 1.0_f64,
            valid: true,
            vdop: Some(1.2_f64),
        };

        Self {
            angle: 0.0_f64,
            center_lat,
            center_lon,
            data: initial_data,
            is_open: false,
            last_update: None,
            packets_received: 0,
            radius,
            speed,
            start_time: None,
            update_interval,
        }
    }
}

impl Default for MockGps {
    fn default() -> Self {
        Self::new()
    }
}

fn f64_floor_to_u32(val: f64) -> u32 {
    if !val.is_finite() || val < 1.0_f64 {
        return 0;
    }
    if val >= f64::from(u32::MAX) {
        return u32::MAX;
    }
    let bits = val.to_bits();
    let biased_exp = u32::try_from((bits >> 52_u32) & 0x7FF_u64).unwrap_or(0);
    let Some(exp) = biased_exp.checked_sub(1023) else {
        return 0;
    };
    let mantissa = (bits & ((1_u64 << 52_u32) - 1)) | (1_u64 << 52_u32);
    let Some(shift) = 52_u32.checked_sub(exp) else {
        return u32::MAX;
    };
    u32::try_from(mantissa >> shift).unwrap_or(u32::MAX)
}

fn format_nmea_coord(decimal_deg: f64, is_lat: bool) -> (String, &'static str) {
    let hemi = if is_lat {
        if decimal_deg >= 0.0_f64 { "N" } else { "S" }
    } else if decimal_deg >= 0.0_f64 {
        "E"
    } else {
        "W"
    };
    let abs = decimal_deg.abs();
    let mut deg = f64_floor_to_u32(abs.floor());
    let mut min = (abs - f64::from(deg)) * 60.0_f64;
    if min >= 59.999_95_f64 {
        deg = deg.saturating_add(1);
        min = 0.0_f64;
    }
    let formatted = if is_lat {
        format!("{deg:02}{min:07.4}")
    } else {
        format!("{deg:03}{min:07.4}")
    };
    (formatted, hemi)
}

fn with_nmea_checksum(body: &str) -> String {
    let checksum = body.bytes().fold(0_u8, |acc, byte| acc ^ byte);
    format!("${body}*{checksum:02X}\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_round_trip(mock: &MockGps) {
        let parsed = mock.round_trip_through_nmea();
        let orig = mock.data();
        assert!(parsed.valid);
        assert!(
            (parsed.latitude.unwrap() - orig.latitude.unwrap()).abs() < 1e-4_f64,
            "lat mismatch: {:?} vs {:?}",
            parsed.latitude,
            orig.latitude
        );
        assert!(
            (parsed.longitude.unwrap() - orig.longitude.unwrap()).abs() < 1e-4_f64,
            "lon mismatch: {:?} vs {:?}",
            parsed.longitude,
            orig.longitude
        );
        assert!((parsed.altitude.unwrap() - orig.altitude.unwrap()).abs() < 0.2_f64);
        assert!((parsed.speed.unwrap() - orig.speed.unwrap()).abs() < 0.1_f64);
        assert!((parsed.course.unwrap() - orig.course.unwrap()).abs() < 0.2_f64);
        assert_eq!(parsed.satellites, orig.satellites);
        assert_eq!(parsed.satellites_in_view, orig.satellites_in_view);
        assert_eq!(parsed.fix_type, orig.fix_type);
    }

    #[test]
    fn mock_gps_circular_motion() {
        let mut mock = MockGps::with_params(55.0, 13.0, 25.0, 1.0, Duration::from_millis(10));
        mock.open();

        let lat0 = mock.data().latitude.unwrap();
        let lon0 = mock.data().longitude.unwrap();

        // At angle 0 (start): east = radius, north = 0
        // lat should equal center_lat
        assert!((lat0 - 55.0).abs() < 1e-6_f64);
        // lon should be greater than center_lon
        assert!(lon0 > 13.0_f64);
    }

    #[test]
    fn mock_gps_lifecycle() {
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
    fn mock_gps_nmea_round_trip() {
        let mut mock = MockGps::new();
        mock.open();

        let sentences = mock.to_nmea_sentences();
        assert!(sentences.contains("$GPGGA,"));
        assert!(sentences.contains("$GPRMC,"));
        assert!(sentences.contains("$GPGSA,"));
        assert!(sentences.contains("$GPGSV,"));

        assert_round_trip(&mock);

        // Also verify Southern / Western hemisphere round-trip.
        let mut sw_mock =
            MockGps::with_params(-33.8688, -151.2093, 15.0, 2.5, Duration::from_millis(50));
        sw_mock.open();
        assert_round_trip(&sw_mock);
        let sw_parsed = sw_mock.round_trip_through_nmea();
        assert!(sw_parsed.latitude.unwrap() < 0.0_f64);
        assert!(sw_parsed.longitude.unwrap() < 0.0_f64);
    }
}
