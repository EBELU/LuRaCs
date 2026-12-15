//! NMEA GPS reader.
//!
//! Combines two responsibilities from the Python original:
//! - Pure NMEA parsing (`parse_gps`) and coordinate helpers
//! - A `Gps` handle that owns the serial port and maintains merge state
//!
//! Replaces Qt's `QSerialPort` + `sigUpdated` signal with a `poll()` method
//! the GUI calls once per frame. No threads, no channels; the serial read
//! is non-blocking via `bytes_to_read`.
//!
//! ## Merge behaviour preserved from Python
//!
//! - `Some(x)` fields overwrite; `None` fields keep their old value.
//! - `satellites`, `satellites_in_view`, `fix_type`: value `0` means
//!   "not reported" and keeps the old value (so a GGA with 0 sats doesn't
//!   erase the count from a previous fix).
//! - `valid`: updated only by sentences that report fix validity (GGA / RMC / GSA);
//!   sentences without fix status (such as GSV) preserve the previous `valid` state.
//! - `timestamp`: only advances when a new latitude arrives.
//! - `update_rate`: `round(packets / max(elapsed_secs, 1))`.
//!
//! ## One deliberate fix vs Python
//!
//! `open()` resets `packets_received` and `update_rate`. Python didn't, so
//! reopening the port after a session left the rate spiralling for the
//! first few sentences. The merge state (`data`) is preserved across open /
//! close to match Python's behaviour.

use std::time::{Instant, SystemTime, UNIX_EPOCH};

use thiserror::Error;

// ---------------------------------------------------------------------------
// GPSData
// ---------------------------------------------------------------------------

pub use crate::gps_data::GpsData;

// ---------------------------------------------------------------------------
// NMEA parsing (pure)
// ---------------------------------------------------------------------------

const MAX_NMEA_BUFFER_BYTES: usize = 4096;
const VALID_GNSS_TALKERS: &[&str] = &["$GP", "$GN", "$GL", "$GA", "$GB", "$BD"];

// ---------------------------------------------------------------------------
// Gps handle
// ---------------------------------------------------------------------------

pub struct Gps {
    port: PlatformSerialPort,
    mock: Option<super::mock_gps::MockGps>,
    buffer: Vec<u8>,
    state: GpsState,
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug, Error)]
pub enum GpsError {
    #[cfg(not(target_os = "android"))]
    #[error("serial port: {0}")]
    Serial(#[from] serialport::Error),

    #[error("GPS transport unsupported on this platform: {0}")]
    Unsupported(String),
}

// ---------------------------------------------------------------------------
// Merge state
// ---------------------------------------------------------------------------

#[derive(Default)]
struct GpsState {
    data: GpsData,
    packets_received: u64,
    connection_time: Option<Instant>,
}

struct ParsedNmea {
    data: GpsData,
    valid: Option<bool>,
    matched: bool,
}

#[cfg(not(target_os = "android"))]
#[derive(Default)]
struct PlatformSerialPort {
    port: Option<Box<dyn SerialByteSource>>,
}

#[cfg(target_os = "android")]
#[derive(Default)]
struct PlatformSerialPort;

pub type Result<T> = std::result::Result<T, GpsError>;

// ---------------------------------------------------------------------------
// Platform serial port adapter
// ---------------------------------------------------------------------------

#[cfg(not(target_os = "android"))]
trait SerialByteSource: Send {
    fn bytes_to_read(&self) -> std::io::Result<u32>;
    fn read_bytes(&mut self, buf: &mut [u8]) -> std::io::Result<usize>;
}

// ---------------------------------------------------------------------------
// Formatting
// ---------------------------------------------------------------------------

fn fmt_opt(v: Option<f64>, width: usize, decimals: usize) -> String {
    v.map_or_else(
        || format!("{:>1$}", "---", width),
        |x| format!("{:>1$.2$}", x, width, decimals),
    )
}

/// Human-readable one-line GPS status. Matches the Python `format_gps`.
pub fn format_gps(data: &GpsData) -> String {
    format!(
        "Source: {} | Lat: {} | Lon: {} | Alt: {} m | Speed: {} m/s | Course: {}° | Sats: {:2}/{:2} | HDOP: {} | Rate: {} Hz | Fix: {}",
        data.source,
        fmt_opt(data.latitude, 10, 6),
        fmt_opt(data.longitude, 10, 6),
        fmt_opt(data.altitude, 7, 1),
        fmt_opt(data.speed, 6, 2),
        fmt_opt(data.course, 6, 1),
        data.satellites,
        data.satellites_in_view,
        fmt_opt(data.hdop, 4, 1),
        fmt_opt(Some(data.update_rate), 3, 1),
        if data.valid { "YES" } else { "NO " },
    )
}

/// Convert NMEA `DDMM.MMMM` / `DDDMM.MMMM` to decimal degrees with strict
/// hemisphere (`N`/`S` for latitude, `E`/`W` for longitude), finiteness, and
/// range (`-90..=90` / `-180..=180`) validation.
fn nmea_coord(value: &str, hemisphere: &str) -> Option<f64> {
    if value.is_empty() {
        return None;
    }
    let (sign, max_deg) = match hemisphere {
        "N" => (1.0, 90.0),
        "S" => (-1.0, 90.0),
        "E" => (1.0, 180.0),
        "W" => (-1.0, 180.0),
        _ => return None,
    };
    let v = parse_finite_f64(value)?;
    if v < 0.0 {
        return None;
    }
    let degrees = (v / 100.0).floor();
    let minutes = degrees.mul_add(-100.0, v);
    if !minutes.is_finite() || !(0.0..60.0).contains(&minutes) {
        return None;
    }
    let result = sign * (degrees + minutes / 60.0);
    if !result.is_finite() || !(-max_deg..=max_deg).contains(&result) {
        return None;
    }
    Some(result)
}

fn nmea_lat(value: &str, hemisphere: &str) -> Option<f64> {
    if !matches!(hemisphere, "N" | "S") {
        return None;
    }
    nmea_coord(value, hemisphere)
}

fn nmea_lon(value: &str, hemisphere: &str) -> Option<f64> {
    if !matches!(hemisphere, "E" | "W") {
        return None;
    }
    nmea_coord(value, hemisphere)
}

fn parse_finite_f64(value: &str) -> Option<f64> {
    value.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Parse one or more NMEA sentences into a `GpsData`.
///
/// Supported: GGA, RMC, GSA, GSV across GNSS talkers (`$GP`, `$GN`, `$GL`,
/// `$GA`, `$GB`, `$BD`). Multiple sentences in `nmea` are merged into the
/// returned value (later fields override earlier ones, with the specific
/// exceptions documented at the top of this module).
pub fn parse_gps(nmea: &str) -> GpsData {
    parse_nmea(nmea).data
}

fn parse_nmea(nmea: &str) -> ParsedNmea {
    let mut lat = None;
    let mut lon = None;
    let mut alt = None;
    let mut speed = None;
    let mut course = None;
    let mut satellites: u32 = 0;
    let mut satellites_in_view: u32 = 0;
    let mut hdop = None;
    let mut vdop = None;
    let mut pdop = None;
    let mut fix_type: u32 = 0;
    let mut valid: Option<bool> = None;
    let mut matched = false;

    for line in nmea.lines() {
        let line = line.trim();
        let Some(sentence) = verify_and_strip_nmea_checksum(line) else {
            continue;
        };
        let fields: Vec<&str> = sentence.split(',').collect();
        let Some(&stype) = fields.first() else {
            continue;
        };
        if !stype.is_ascii() || stype.len() != 6 || !VALID_GNSS_TALKERS.contains(&&stype[..3]) {
            continue;
        }

        match &stype[3..] {
            "GGA" => {
                if fields.len() < 10 {
                    continue;
                }
                lat = nmea_lat(fields[2], fields[3]);
                lon = nmea_lon(fields[4], fields[5]);
                let fix: i32 = fields[6].parse().unwrap_or(0);
                satellites = fields[7].parse().unwrap_or(0);
                hdop = parse_finite_f64(fields[8]);
                alt = parse_finite_f64(fields[9]);
                valid = Some(fix > 0);
                matched = true;
            }
            "RMC" => {
                if fields.len() < 9 {
                    continue;
                }
                valid = Some(fields[2] == "A");
                let rmc_lat = nmea_lat(fields[3], fields[4]);
                let rmc_lon = nmea_lon(fields[5], fields[6]);
                if lat.is_none() {
                    lat = rmc_lat;
                    lon = rmc_lon;
                }
                // RMC speed is in knots; convert to m/s.
                speed = parse_finite_f64(fields[7]).map(|v| v * 0.514_444);
                course = parse_finite_f64(fields[8]);
                matched = true;
            }
            "GSA" => {
                if fields.len() < 18 {
                    continue;
                }
                fix_type = fields[2].parse().unwrap_or(0);
                satellites = fields[3..15].iter().filter(|s| !s.is_empty()).count() as u32;
                pdop = parse_finite_f64(fields[15]);
                hdop = parse_finite_f64(fields[16]);
                vdop = parse_finite_f64(fields[17]);
                valid = Some(matches!(fix_type, 2 | 3));
                matched = true;
            }
            "GSV" => {
                if fields.len() < 4 {
                    continue;
                }
                satellites_in_view = fields[3].parse().unwrap_or(0);
                matched = true;
            }
            _ => {}
        }
    }

    ParsedNmea {
        data: GpsData {
            latitude: lat,
            longitude: lon,
            altitude: alt,
            speed,
            course,
            satellites,
            satellites_in_view,
            hdop,
            vdop,
            pdop,
            fix_type,
            valid: valid.unwrap_or(false),
            update_rate: 0.0,
            source: "USB GPS".to_string(),
            timestamp: 0,
        },
        valid,
        matched,
    }
}

/// Verify an NMEA `*XX` XOR checksum when present and return the sentence without `*XX`.
///
/// If no `*` is present, the sentence is returned unchanged. If `*` is present,
/// the trailing checksum must be exactly two ASCII hex digits matching the XOR
/// of all bytes between `$` and `*`.
fn verify_and_strip_nmea_checksum(line: &str) -> Option<&str> {
    let after_dollar = line.strip_prefix('$')?;
    match after_dollar.split_once('*') {
        Some((body, checksum_hex)) => {
            if checksum_hex.len() != 2 || !checksum_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            let expected = u8::from_str_radix(checksum_hex, 16).ok()?;
            let computed = body.bytes().fold(0u8, |acc, b| acc ^ b);
            if computed != expected {
                return None;
            }
            Some(&line[..1 + body.len()])
        }
        None => Some(line),
    }
}

#[cfg(not(target_os = "android"))]
impl SerialByteSource for Box<dyn serialport::SerialPort> {
    fn bytes_to_read(&self) -> std::io::Result<u32> {
        serialport::SerialPort::bytes_to_read(self.as_ref()).map_err(std::io::Error::from)
    }

    fn read_bytes(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        std::io::Read::read(self.as_mut(), buf)
    }
}

impl Gps {
    pub fn close(&mut self) {
        let was_open = self.is_open();
        self.port.close();
        if let Some(m) = self.mock.as_mut() {
            m.close();
        }
        self.mock = None;
        self.buffer.clear();
        if was_open {
            tracing::debug!("Closed GPS");
        }
    }

    pub fn data(&self) -> &GpsData {
        self.mock
            .as_ref()
            .map_or(&self.state.data, super::mock_gps::MockGps::data)
    }

    pub(crate) fn feed_nmea_bytes(&mut self, bytes: &[u8]) -> bool {
        self.buffer.extend_from_slice(bytes);
        if self.buffer.len() > MAX_NMEA_BUFFER_BYTES {
            let excess = self.buffer.len() - MAX_NMEA_BUFFER_BYTES;
            self.buffer.drain(..excess);
        }

        let mut updated = false;
        while let Some(pos) = self.buffer.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = self.buffer.drain(..=pos).collect();
            let raw = line_bytes[..pos]
                .strip_suffix(b"\r")
                .unwrap_or(&line_bytes[..pos]);
            let Ok(sentence) = std::str::from_utf8(raw) else {
                continue;
            };
            let sentence = sentence.trim();
            if sentence.is_empty() || !sentence.starts_with('$') {
                continue;
            }
            let parsed = parse_nmea(sentence);
            if parsed.matched {
                self.state.merge(parsed);
                updated = true;
            }
        }
        updated
    }

    pub const fn is_mock(&self) -> bool {
        self.mock.is_some()
    }

    pub fn is_open(&self) -> bool {
        self.port.is_open()
            || self
                .mock
                .as_ref()
                .is_some_and(super::mock_gps::MockGps::is_open)
    }

    pub fn new() -> Self {
        Self {
            port: PlatformSerialPort::default(),
            mock: None,
            buffer: Vec::new(),
            state: GpsState::default(),
        }
    }

    /// Open a mock GPS simulation.
    pub fn new_mock() -> Self {
        let mut gps = Self::new();
        gps.open_mock();
        gps
    }

    /// Open the serial port (or a simulated GPS if `port_name` is `"Mock"`).
    /// A short timeout lets each `poll()` return promptly even if no data arrives.
    pub fn open(&mut self, port_name: &str, baud_rate: u32) -> Result<()> {
        if port_name.eq_ignore_ascii_case("mock") {
            self.open_mock();
            return Ok(());
        }

        self.mock = None;
        self.port.open(port_name, baud_rate)?;
        // Preserve data across reopen (matching Python), but reset the
        // rate counter — the Python bug was rate inflation across sessions.
        self.state.reset_rate();
        tracing::info!(port = %port_name, baud_rate, "Opened serial GPS");
        Ok(())
    }

    /// Open a simulated GPS client directly.
    pub fn open_mock(&mut self) {
        let mut mock = super::mock_gps::MockGps::new();
        mock.open();
        self.mock = Some(mock);
        self.port.close();
        self.buffer.clear();
        tracing::info!("Opened mock GPS");
    }

    pub fn packets_received(&self) -> u64 {
        self.mock.as_ref().map_or(
            self.state.packets_received,
            super::mock_gps::MockGps::packets_received,
        )
    }

    /// Drain available bytes from the port, parse complete lines, and merge
    /// them into the current state (or advance the mock GPS simulation).
    ///
    /// Returns `true` if at least one sentence was parsed or a new mock fix was generated.
    pub fn poll(&mut self) -> bool {
        match self.poll_checked() {
            Ok(Some(_)) => true,
            Ok(None) => false,
            Err(e) => {
                tracing::warn!(error = %e, "GPS poll failed");
                false
            }
        }
    }

    /// Drain available bytes from the port, parse complete lines, and merge
    /// them into the current state (or advance the mock GPS simulation).
    ///
    /// Returns:
    /// - `Ok(Some(data))` if at least one valid sentence was parsed or a new mock fix was generated.
    /// - `Ok(None)` if no new complete sentence arrived (including transient timeouts).
    /// - `Err(msg)` on fatal serial I/O errors (e.g. disconnected USB GPS).
    pub fn poll_checked(&mut self) -> std::result::Result<Option<GpsData>, String> {
        if let Some(mock) = self.mock.as_mut() {
            return Ok(mock.poll().then(|| mock.data().clone()));
        }

        let mut buf = [0u8; 512];
        let n = self
            .port
            .read_available(&mut buf)
            .map_err(|e| format!("GPS serial I/O error: {e}"))?;
        if n == 0 {
            return Ok(None);
        }
        if self.feed_nmea_bytes(&buf[..n]) {
            Ok(Some(self.state.data.clone()))
        } else {
            Ok(None)
        }
    }
}

impl Default for Gps {
    fn default() -> Self {
        Self::new()
    }
}

impl GpsState {
    fn merge(&mut self, parsed: ParsedNmea) {
        let new = parsed.data;
        self.packets_received += 1;

        let elapsed_secs = self
            .connection_time
            .map(|t| t.elapsed().as_secs_f64())
            .unwrap_or(0.0)
            .max(1.0);
        let update_rate = (self.packets_received as f64 / elapsed_secs).round_ties_even();

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        self.data = GpsData {
            latitude: new.latitude.or(self.data.latitude),
            longitude: new.longitude.or(self.data.longitude),
            altitude: new.altitude.or(self.data.altitude),
            speed: new.speed.or(self.data.speed),
            course: new.course.or(self.data.course),
            satellites: if new.satellites != 0 {
                new.satellites
            } else {
                self.data.satellites
            },
            satellites_in_view: if new.satellites_in_view != 0 {
                new.satellites_in_view
            } else {
                self.data.satellites_in_view
            },
            hdop: new.hdop.or(self.data.hdop),
            vdop: new.vdop.or(self.data.vdop),
            pdop: new.pdop.or(self.data.pdop),
            fix_type: if new.fix_type != 0 {
                new.fix_type
            } else {
                self.data.fix_type
            },
            valid: parsed.valid.unwrap_or(self.data.valid),
            update_rate,
            source: self.data.source.clone(),
            timestamp: if new.latitude.is_some() {
                now
            } else {
                self.data.timestamp
            },
        };
    }

    fn reset_rate(&mut self) {
        self.packets_received = 0;
        self.connection_time = Some(Instant::now());
    }
}

#[cfg(not(target_os = "android"))]
impl PlatformSerialPort {
    fn close(&mut self) {
        self.port = None;
    }

    const fn is_open(&self) -> bool {
        self.port.is_some()
    }

    fn open(&mut self, port_name: &str, baud_rate: u32) -> Result<()> {
        let port = serialport::new(port_name, baud_rate)
            .timeout(std::time::Duration::from_millis(2))
            .open()?;
        self.port = Some(Box::new(port));
        Ok(())
    }

    fn read_available(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let Some(port) = self.port.as_mut() else {
            return Ok(0);
        };
        match port.bytes_to_read() {
            Ok(0) => return Ok(0),
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::Interrupted
                ) =>
            {
                return Ok(0);
            }
            Err(e) => return Err(e),
        }
        match port.read_bytes(buf) {
            Ok(n) => Ok(n),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::Interrupted
                ) =>
            {
                Ok(0)
            }
            Err(e) => Err(e),
        }
    }
}

#[cfg(target_os = "android")]
impl PlatformSerialPort {
    fn close(&mut self) {}

    const fn is_open(&self) -> bool {
        false
    }

    fn open(&mut self, _port_name: &str, _baud_rate: u32) -> Result<()> {
        Err(GpsError::Unsupported(
            "serial GPS is not available on this platform; push fixes via external GPS".to_string(),
        ))
    }

    fn read_available(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
        Ok(0)
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gps_gpgsv_does_not_reset_valid_to_false() {
        let mut gps = Gps::new();
        assert!(gps.feed_nmea_bytes(
            b"$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47\r\n"
        ));
        assert!(gps.data().valid);

        // Follow-up GSV sentence reports satellites in view and must NOT clear `valid`.
        assert!(gps.feed_nmea_bytes(
            b"$GPGSV,2,1,08,01,40,083,46,02,17,308,41,12,07,344,39,14,22,228,45*75\r\n"
        ));
        assert_eq!(gps.data().satellites_in_view, 8);
        assert!(
            gps.data().valid,
            "GPGSV must not reset valid fix back to false"
        );
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn gps_propagates_fatal_serial_io_error() {
        struct FailingPort {
            kind: std::io::ErrorKind,
        }

        impl SerialByteSource for FailingPort {
            fn bytes_to_read(&self) -> std::io::Result<u32> {
                Ok(16)
            }

            fn read_bytes(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::new(self.kind, "simulated serial failure"))
            }
        }

        // Transient timeout / would-block returns Ok(None).
        let mut gps = Gps::new();
        gps.port.port = Some(Box::new(FailingPort {
            kind: std::io::ErrorKind::TimedOut,
        }));
        assert!(gps.poll_checked().expect("TimedOut is transient").is_none());

        gps.port.port = Some(Box::new(FailingPort {
            kind: std::io::ErrorKind::WouldBlock,
        }));
        assert!(
            gps.poll_checked()
                .expect("WouldBlock is transient")
                .is_none()
        );

        gps.port.port = Some(Box::new(FailingPort {
            kind: std::io::ErrorKind::Interrupted,
        }));
        assert!(
            gps.poll_checked()
                .expect("Interrupted is transient")
                .is_none()
        );

        // Fatal serial I/O error (e.g. BrokenPipe / unplugged USB dongle) returns Err.
        gps.port.port = Some(Box::new(FailingPort {
            kind: std::io::ErrorKind::BrokenPipe,
        }));
        let err = gps
            .poll_checked()
            .expect_err("fatal serial I/O error must propagate");
        assert!(
            err.contains("simulated serial failure"),
            "unexpected error message: {err}"
        );
    }

    #[test]
    fn gps_rejects_bad_xor_checksum_invalid_coords_and_caps_buffer_at_4kib() {
        // Bad XOR checksum must be rejected.
        let bad_cs = parse_gps("$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*48");
        assert!(!bad_cs.valid);
        assert!(bad_cs.latitude.is_none());

        // Signed non-hex checksum like "+F" must be rejected even though u8::from_str_radix accepts "+".
        assert!(verify_and_strip_nmea_checksum("$GPGGA,0*+F").is_none());

        // Strict coordinate checks: invalid hemisphere, non-finite, out-of-bounds.
        assert!(nmea_coord("4807.038", "X").is_none());
        assert!(nmea_coord("NaN", "N").is_none());
        assert!(nmea_coord("inf", "E").is_none());
        assert!(nmea_coord("-4807.038", "N").is_none());
        assert!(nmea_coord("9100.000", "N").is_none()); // > 90 deg lat
        assert!(nmea_coord("18100.000", "E").is_none()); // > 180 deg lon

        // Multibyte UTF-8 header straddling byte index 3 must not panic.
        let multibyte = parse_gps("$aébc,1,2");
        assert!(!multibyte.valid);
        assert!(multibyte.latitude.is_none());
        let mut gps = Gps::new();
        assert!(!gps.feed_nmea_bytes("$aébc,1,2\n".as_bytes()));

        // Buffer cap at 4 KiB: feeding > 4 KiB without newline drops oldest bytes
        // and keeps buffer <= 4096 bytes, while still parsing a subsequent valid sentence.
        let mut gps = Gps::new();
        let garbage = vec![b'A'; 6000];
        assert!(!gps.feed_nmea_bytes(&garbage));
        assert!(
            gps.buffer.len() <= 4096,
            "buffer grew to {} bytes (> 4096)",
            gps.buffer.len()
        );
        assert!(gps.feed_nmea_bytes(
            b"\n$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47\n"
        ));
        assert!(gps.data().valid);
    }

    #[test]
    fn gps_supports_all_gnss_talkers_and_lf_only_sentences() {
        for talker in ["$GP", "$GN", "$GL", "$GA", "$GB", "$BD"] {
            let body = format!(
                "{}GGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,",
                &talker[1..]
            );
            let cs = body.bytes().fold(0u8, |acc, b| acc ^ b);
            let sentence = format!("${body}*{cs:02X}\n");
            let mut gps = Gps::new();
            assert!(
                gps.feed_nmea_bytes(sentence.as_bytes()),
                "failed to parse LF-only sentence for talker {talker}"
            );
            assert!(gps.data().valid, "talker {talker} should produce valid fix");
            assert!(gps.data().latitude.is_some());
            assert!(gps.data().longitude.is_some());
        }
    }

    #[test]
    fn test_gps_mock_integration() {
        let mut gps = Gps::new();
        assert!(!gps.is_open());
        assert!(!gps.is_mock());

        assert!(gps.open("Mock", 9600).is_ok());
        assert!(gps.is_open());
        assert!(gps.is_mock());

        let data = gps.data();
        assert_eq!(data.source, "Mock GPS");
        assert!(data.valid);

        gps.close();
        assert!(!gps.is_open());
        assert!(!gps.is_mock());
    }

    #[test]
    fn test_gps_new_mock_poll_and_format() {
        let mut closed = Gps::new();
        assert!(!closed.poll());
        assert_eq!(closed.packets_received(), 0);

        let mut gps = Gps::new_mock();
        assert!(gps.is_open());
        assert!(gps.is_mock());
        let _ = gps.poll();
        let data = gps.data();
        let formatted = format_gps(data);
        assert!(!formatted.is_empty());
        gps.close();

        // Default, reset_rate, fmt_opt(None)
        let def_gps = Gps::default();
        assert!(!def_gps.is_open());
        let mut st = GpsState::default();
        st.data.update_rate = 5.0;
        st.reset_rate();
        let empty_fmt = format_gps(&GpsData::default());
        assert!(empty_fmt.contains("---"));
    }

    #[test]
    fn test_gps_nmea_edge_cases_and_serial_feed() {
        // S / W negative coordinates & short/invalid NMEA coord
        assert!(nmea_coord("", "N").is_none());
        assert!(nmea_coord("4875.0", "N").is_none());
        let south = nmea_coord("3352.1234", "S").unwrap();
        assert!(south < 0.0);
        let west = nmea_coord("15112.5678", "W").unwrap();
        assert!(west < 0.0);

        // Non-GGA/RMC/GSA/GSV sentence -> default empty GpsData
        assert!(!parse_gps("$GPZDA,123456.00,01,01,2026*00").valid);

        // feed_nmea_bytes: invalid UTF-8, blank/non-$ lines, and valid $GPGGA
        let mut gps = Gps::new();
        gps.state.connection_time = Some(std::time::Instant::now());
        assert!(!gps.feed_nmea_bytes(b"\xff\xfe\r\n   \r\nNO_DOLLAR\r\n"));
        assert!(gps.feed_nmea_bytes(
            b"$GPGGA,123519,4807.038,S,01131.000,W,1,08,0.9,545.4,M,46.9,M,,*48\r\n"
        ));
        assert!(gps.data().latitude.unwrap() < 0.0);
        assert!(gps.data().longitude.unwrap() < 0.0);
        assert_eq!(gps.packets_received(), 1);

        // Missing serial port returns Err cleanly
        assert!(gps.open("/dev/nonexistent_tty_luracs_xyz", 9600).is_err());
    }

    #[test]
    fn test_parse_gps_sentences_and_merge() {
        let gga = parse_gps("$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47");
        assert!(gga.valid);
        assert!(gga.latitude.is_some());
        assert!(gga.longitude.is_some());
        assert_eq!(gga.satellites, 8);

        let rmc = parse_gps("$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A");
        assert!(rmc.valid);
        assert!(rmc.speed.is_some());

        let gsa = parse_gps("$GPGSA,A,3,04,05,,09,12,,,24,,,,,2.5,1.3,2.1*39");
        assert!(gsa.valid);
        assert_eq!(gsa.fix_type, 3);

        let gsv = parse_gps("$GPGSV,2,1,08,01,40,083,46,02,17,308,41,12,07,344,39,14,22,228,45*75");
        assert_eq!(gsv.satellites_in_view, 8);

        let bad = parse_gps("NOT_NMEA\n$GPGGA,short\n$GPRMC,short\n$GPGSA,short\n$GPGSV,1");
        assert!(!bad.valid);

        let mut state = GpsState::default();
        state.merge(parse_nmea(
            "$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47",
        ));
        assert!(state.data.valid);
        state.merge(parse_nmea(
            "$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A",
        ));
        state.merge(parse_nmea(
            "$GPGSA,A,3,04,05,,09,12,,,24,,,,,2.5,1.3,2.1*39",
        ));
        state.merge(parse_nmea(
            "$GPGSV,2,1,08,01,40,083,46,02,17,308,41,12,07,344,39,14,22,228,45*75",
        ));
        assert_eq!(state.data.satellites_in_view, 8);
        assert!(state.data.valid);
    }
}
