//! Non-blocking NMEA-0183 serial GPS reader and pure sentence parser.
//!
//! Provides [`parse_gps`] for stateless NMEA parsing (GGA, RMC, GSA, GSV across
//! `$GP`/`$GN`/`$GL`/`$GA`/`$GB`/`$BD` talkers) and [`Gps`] for non-blocking
//! frame-driven polling over a serial port or [`MockGps`](crate::MockGps).
//!
//! Merge semantics across sequential sentences: `Some(x)` fields overwrite while
//! `None` and zero counts (`satellites`, `satellites_in_view`, `fix_type`) preserve
//! prior values; `valid` is updated only by sentences that report fix status
//! (GGA/RMC/GSA); `timestamp` advances only when a new latitude arrives.

#[cfg(not(target_os = "android"))]
use std::time::Duration;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use thiserror::Error;

pub use crate::gps_data::GpsData;

const MAX_NMEA_BUFFER_BYTES: usize = 4096;
const VALID_GNSS_TALKERS: &[&str] = &["$GP", "$GN", "$GL", "$GA", "$GB", "$BD"];
/// Candidate baud rates probed in order when [`Gps::open`] is called with `baud_rate == 0` (Auto).
pub const AUTO_BAUD_CANDIDATES: &[u32] = &[9600, 4800, 38400, 115_200, 57600, 19200, 2400, 1200];
#[cfg(not(target_os = "android"))]
const AUTO_BAUD_DWELL: Duration = Duration::from_millis(1600);
#[cfg(not(target_os = "android"))]
const AUTO_BAUD_FAST_ADVANCE: Duration = Duration::from_millis(500);
#[cfg(not(target_os = "android"))]
const AUTO_BAUD_GARBAGE_THRESHOLD: usize = 96;

/// Convenience result alias using [`GpsError`].
pub type Result<T> = std::result::Result<T, GpsError>;

#[cfg(not(target_os = "android"))]
trait SerialByteSource: Send {
    fn bytes_to_read(&self) -> std::io::Result<u32>;
    fn clear_input(&mut self) -> std::io::Result<()> {
        Ok(())
    }
    fn read_bytes(&mut self, buf: &mut [u8]) -> std::io::Result<usize>;
    fn set_baud_rate(&mut self, _baud_rate: u32) -> std::io::Result<()> {
        Ok(())
    }
}

/// Errors returned when opening a serial GPS device.
#[derive(Debug, Error)]
pub enum GpsError {
    /// Underlying serial-port open or configuration failure.
    #[cfg(not(target_os = "android"))]
    #[error("serial port: {0}")]
    Serial(#[from] tokio_serial::Error),

    /// Serial GPS transport is not supported on the current target platform.
    #[error("GPS transport unsupported on this platform: {0}")]
    Unsupported(String),
}

#[cfg(not(target_os = "android"))]
#[derive(Debug)]
struct AutoBaudState {
    bytes_seen: usize,
    candidate_idx: usize,
    switched_at: Instant,
}

/// Non-blocking NMEA-0183 GPS handle backed by a serial port or [`MockGps`](crate::MockGps).
#[derive(Debug)]
pub struct Gps {
    active_baud_rate: Option<u32>,
    #[cfg(not(target_os = "android"))]
    auto_baud: Option<AutoBaudState>,
    buffer: Vec<u8>,
    mock: Option<super::mock_gps::MockGps>,
    #[cfg(not(target_os = "android"))]
    port: PlatformSerialPort,
    state: GpsState,
}

#[derive(Debug, Default)]
struct GpsState {
    connection_time: Option<Instant>,
    data: GpsData,
    fix_epochs_received: u64,
    last_epoch_utc: Option<String>,
    packets_received: u64,
}

struct NmeaParseAcc {
    alt: Option<f64>,
    course: Option<f64>,
    epoch_utc: Option<String>,
    fix_type: u32,
    gga_satellites: bool,
    hdop: Option<f64>,
    lat: Option<f64>,
    lon: Option<f64>,
    matched: bool,
    pdop: Option<f64>,
    satellites: u32,
    satellites_in_view: u32,
    speed: Option<f64>,
    valid: Option<bool>,
    valid_authoritative: bool,
    vdop: Option<f64>,
}

struct ParsedNmea {
    data: GpsData,
    /// UTC fix timestamp (`HHMMSS.ss`) from `GGA`/`RMC`, used to deduplicate multi-sentence epochs.
    epoch_utc: Option<String>,
    matched: bool,
    valid: Option<bool>,
    /// True when `valid` came from an overall fix sentence (`GGA`/`RMC`) rather than
    /// a per-constellation `GSA` sentence.
    valid_authoritative: bool,
}

#[cfg(not(target_os = "android"))]
#[derive(Default)]
struct PlatformSerialPort {
    port: Option<Box<dyn SerialByteSource>>,
}

#[cfg(not(target_os = "android"))]
impl std::fmt::Debug for PlatformSerialPort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlatformSerialPort")
            .field("is_open", &self.port.is_some())
            .finish()
    }
}

impl Gps {
    /// Returns the currently configured (or auto-detected) serial baud rate, if open on serial.
    #[must_use]
    pub const fn baud_rate(&self) -> Option<u32> {
        self.active_baud_rate
    }

    /// Closes the active serial port or mock GPS and clears the line buffer.
    pub fn close(&mut self) {
        let was_open = self.is_open();
        #[cfg(not(target_os = "android"))]
        self.port.close();
        if let Some(mock) = self.mock.as_mut() {
            mock.close();
        }
        self.mock = None;
        self.buffer.clear();
        self.active_baud_rate = None;
        #[cfg(not(target_os = "android"))]
        {
            self.auto_baud = None;
        }
        if was_open {
            tracing::debug!("Closed GPS");
        }
    }

    /// Returns the most recently merged [`GpsData`] fix.
    #[must_use]
    pub fn data(&self) -> &GpsData {
        self.mock
            .as_ref()
            .map_or(&self.state.data, super::mock_gps::MockGps::data)
    }

    #[cfg(not(target_os = "android"))]
    fn drain_serial_chunks(&mut self) -> std::result::Result<bool, String> {
        let mut buf = [0_u8; 512];
        let mut any_updated = false;
        // Drain up to 16 chunks (8 KiB) per poll so multi-constellation 5–10 Hz GNSS bursts
        // do not fall behind at 1 Hz UI poll rates while still bounding work on noisy lines.
        for _ in 0..16_u8 {
            let bytes_read = self
                .port
                .read_available(&mut buf)
                .map_err(|err| format!("GPS serial I/O error: {err}"))?;
            if bytes_read == 0 {
                break;
            }
            if let Some(ab) = self.auto_baud.as_mut() {
                ab.bytes_seen = ab.bytes_seen.saturating_add(bytes_read);
            }
            let chunk = buf.get(..bytes_read).unwrap_or(&buf);
            if self.feed_nmea_bytes(chunk) {
                any_updated = true;
                self.lock_auto_baud_rate();
            }
            if bytes_read < buf.len() {
                break;
            }
        }
        Ok(any_updated)
    }

    pub(crate) fn feed_nmea_bytes(&mut self, bytes: &[u8]) -> bool {
        self.buffer.extend_from_slice(bytes);
        // INVARIANT: Cap the incomplete-line buffer at 4 KiB by dropping the oldest bytes
        // so a noisy serial stream without newlines cannot grow memory without bound.
        if self.buffer.len() > MAX_NMEA_BUFFER_BYTES {
            let excess = self.buffer.len().saturating_sub(MAX_NMEA_BUFFER_BYTES);
            self.buffer.drain(..excess);
        }

        let require_checksum = self.is_auto_baud_probing();
        let mut updated = false;
        while let Some(pos) = self.buffer.iter().position(|&byte| byte == b'\n') {
            let line_bytes: Vec<u8> = self.buffer.drain(..=pos).collect();
            let line_prefix = line_bytes.get(..pos).unwrap_or(&line_bytes);
            let raw = line_prefix.strip_suffix(b"\r").unwrap_or(line_prefix);
            // Locate the last `$` start-of-sentence marker so leading UART startup, baud-switch,
            // or 4 KiB-truncation bytes on the same line do not discard a valid NMEA sentence.
            let Some(dollar_idx) = raw.iter().rposition(|&byte| byte == b'$') else {
                continue;
            };
            let Some(raw_sentence) = raw.get(dollar_idx..) else {
                continue;
            };
            let Ok(sentence) = std::str::from_utf8(raw_sentence) else {
                continue;
            };
            let sentence = sentence.trim();
            if sentence.is_empty() || (require_checksum && !sentence.contains('*')) {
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

    /// Returns `true` while [`Gps`] is still cycling through [`AUTO_BAUD_CANDIDATES`]
    /// waiting for the first valid NMEA sentence.
    #[must_use]
    pub const fn is_auto_baud_probing(&self) -> bool {
        #[cfg(not(target_os = "android"))]
        {
            self.auto_baud.is_some()
        }
        #[cfg(target_os = "android")]
        {
            matches!(self.active_baud_rate, Some(0))
        }
    }

    /// Returns `true` if this handle is currently backed by [`MockGps`](crate::MockGps).
    #[must_use]
    pub const fn is_mock(&self) -> bool {
        self.mock.is_some()
    }

    /// Returns `true` if either a serial port or a mock GPS session is open.
    #[must_use]
    pub fn is_open(&self) -> bool {
        #[cfg(not(target_os = "android"))]
        let serial_open = self.port.is_open();
        #[cfg(target_os = "android")]
        let serial_open = false;

        serial_open
            || self
                .mock
                .as_ref()
                .is_some_and(super::mock_gps::MockGps::is_open)
    }

    #[cfg(not(target_os = "android"))]
    fn lock_auto_baud_rate(&mut self) {
        if self.auto_baud.take().is_some() {
            tracing::info!(
                baud_rate = self.active_baud_rate.unwrap_or(0),
                "Auto-detected serial GPS baud rate"
            );
        }
    }

    #[cfg(not(target_os = "android"))]
    fn maybe_advance_auto_baud(&mut self) -> std::result::Result<(), String> {
        let Some(ab) = self.auto_baud.as_mut() else {
            return Ok(());
        };
        let elapsed = ab.switched_at.elapsed();
        let should_advance = elapsed >= AUTO_BAUD_DWELL
            || (ab.bytes_seen >= AUTO_BAUD_GARBAGE_THRESHOLD && elapsed >= AUTO_BAUD_FAST_ADVANCE);
        if !should_advance {
            return Ok(());
        }
        ab.candidate_idx = ab
            .candidate_idx
            .saturating_add(1)
            .checked_rem(AUTO_BAUD_CANDIDATES.len())
            .unwrap_or(0);
        let next_baud = AUTO_BAUD_CANDIDATES
            .get(ab.candidate_idx)
            .copied()
            .unwrap_or(9600);
        ab.switched_at = Instant::now();
        ab.bytes_seen = 0;
        self.buffer.clear();
        self.port
            .set_baud_rate(next_baud)
            .map_err(|err| format!("GPS auto-baud switch error: {err}"))?;
        self.active_baud_rate = Some(next_baud);
        tracing::debug!(
            baud_rate = next_baud,
            "Auto-baud probing next GPS baud rate"
        );
        Ok(())
    }

    /// Creates a closed [`Gps`] handle with default empty fix state.
    #[must_use]
    pub fn new() -> Self {
        Self {
            active_baud_rate: None,
            #[cfg(not(target_os = "android"))]
            auto_baud: None,
            buffer: Vec::new(),
            mock: None,
            #[cfg(not(target_os = "android"))]
            port: PlatformSerialPort::default(),
            state: GpsState::default(),
        }
    }

    /// Creates a [`Gps`] handle immediately opened against a simulated [`MockGps`](crate::MockGps).
    #[must_use]
    pub fn new_mock() -> Self {
        let mut gps = Self::new();
        gps.open_mock();
        gps
    }

    /// Opens a serial port (or switches to [`MockGps`](crate::MockGps) when `port_name` is `"Mock"`).
    ///
    /// Pass `baud_rate == 0` to enable non-blocking automatic baud-rate detection across
    /// [`AUTO_BAUD_CANDIDATES`] (locks onto the first rate that yields a valid NMEA sentence).
    ///
    /// Opening a hardware serial port requires an active Tokio runtime context; when calling
    /// from synchronous code outside a runtime, use [`Self::open_with_handle`].
    ///
    /// Preserves the last merged fix across reopens while resetting the update-rate counter.
    ///
    /// # Errors
    ///
    /// Returns [`GpsError::Serial`] if opening or configuring the OS serial port fails (or if
    /// no Tokio runtime is active), or [`GpsError::Unsupported`] on platforms without serial
    /// GPS support (Android).
    pub fn open(&mut self, port_name: &str, baud_rate: u32) -> Result<()> {
        if port_name.eq_ignore_ascii_case("mock") {
            self.open_mock();
            return Ok(());
        }

        #[cfg(target_os = "android")]
        {
            let _ = baud_rate;
            Err(GpsError::Unsupported(
                "serial GPS is not available on this platform; push fixes via external GPS"
                    .to_owned(),
            ))
        }

        #[cfg(not(target_os = "android"))]
        {
            // Close any previously open port first so reopening the same TTY/COM port (e.g. when
            // changing baud rate) never fails with exclusive-lock `EBUSY` / `ERROR_ACCESS_DENIED`.
            self.port.close();
            self.mock = None;
            self.buffer.clear();
            self.active_baud_rate = None;
            self.auto_baud = None;
            let initial_baud = if baud_rate == 0 {
                AUTO_BAUD_CANDIDATES.first().copied().unwrap_or(9600)
            } else {
                baud_rate
            };
            self.port.open(port_name, initial_baud)?;
            self.active_baud_rate = Some(initial_baud);
            self.auto_baud = (baud_rate == 0).then(|| AutoBaudState {
                bytes_seen: 0,
                candidate_idx: 0,
                switched_at: Instant::now(),
            });
            // NOTE: Preserve last fix across reopen, but reset rate counters so a new session
            // does not inherit a stale elapsed-time denominator.
            self.state.reset_rate();
            if baud_rate == 0 {
                tracing::info!(
                    port = %port_name,
                    initial_baud,
                    "Opened serial GPS (auto-baud probing)"
                );
            } else {
                tracing::info!(port = %port_name, baud_rate, "Opened serial GPS");
            }
            Ok(())
        }
    }

    /// Opens a simulated [`MockGps`](crate::MockGps) source and closes any active serial port.
    pub fn open_mock(&mut self) {
        let mut mock = super::mock_gps::MockGps::new();
        mock.open();
        self.mock = Some(mock);
        #[cfg(not(target_os = "android"))]
        self.port.close();
        self.buffer.clear();
        self.active_baud_rate = None;
        #[cfg(not(target_os = "android"))]
        {
            self.auto_baud = None;
        }
        tracing::info!("Opened mock GPS");
    }

    /// Opens a serial port using the provided Tokio runtime `handle` to register the
    /// underlying [`tokio_serial::SerialStream`](https://docs.rs/tokio-serial) reactor handle.
    ///
    /// Equivalent to entering `handle` and calling [`Self::open`].
    ///
    /// # Errors
    ///
    /// Propagates any [`GpsError`] returned by [`Self::open`].
    pub fn open_with_handle(
        &mut self,
        handle: &tokio::runtime::Handle,
        port_name: &str,
        baud_rate: u32,
    ) -> Result<()> {
        let _guard = handle.enter();
        self.open(port_name, baud_rate)
    }

    /// Returns the total number of matched NMEA sentences (or mock fixes) received since open.
    #[must_use]
    pub fn packets_received(&self) -> u64 {
        self.mock.as_ref().map_or(
            self.state.packets_received,
            super::mock_gps::MockGps::packets_received,
        )
    }

    /// Drains available serial bytes, merges any complete NMEA sentences, and returns `true` on update.
    ///
    /// Logs and swallows fatal serial I/O errors; use [`Self::poll_checked`] when callers
    /// need to detect disconnects.
    pub fn poll(&mut self) -> bool {
        match self.poll_checked() {
            Ok(Some(_)) => true,
            Ok(None) => false,
            Err(err) => {
                tracing::warn!(error = %err, "GPS poll failed");
                false
            }
        }
    }

    /// Drains available serial bytes (or advances the mock GPS) and returns the updated fix.
    ///
    /// Returns `Ok(Some(data))` when at least one valid sentence or mock fix was processed,
    /// or `Ok(None)` when no complete sentence arrived (including transient timeouts).
    ///
    /// # Errors
    ///
    /// Returns an error string on fatal serial I/O failures (such as a disconnected USB dongle).
    pub fn poll_checked(&mut self) -> std::result::Result<Option<GpsData>, String> {
        if let Some(mock) = self.mock.as_mut() {
            return Ok(mock.poll().then(|| mock.data().clone()));
        }

        #[cfg(target_os = "android")]
        {
            Ok(None)
        }

        #[cfg(not(target_os = "android"))]
        {
            if self.drain_serial_chunks()? {
                return Ok(Some(self.state.data.clone()));
            }
            self.maybe_advance_auto_baud()?;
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
        self.packets_received = self.packets_received.saturating_add(1);
        if parsed.valid_authoritative {
            let is_new_epoch = parsed
                .epoch_utc
                .as_deref()
                .is_none_or(|utc| self.last_epoch_utc.as_deref() != Some(utc));
            if is_new_epoch {
                self.fix_epochs_received = self.fix_epochs_received.saturating_add(1);
                if let Some(utc) = parsed.epoch_utc {
                    self.last_epoch_utc = Some(utc);
                }
            }
        }

        let elapsed_secs = self
            .connection_time
            .map_or(0.0_f64, |ts| ts.elapsed().as_secs_f64())
            .max(1.0_f64);
        let rate_num = if self.fix_epochs_received > 0 {
            self.fix_epochs_received
        } else {
            // Before any GGA/RMC fix sentence arrives, avoid inflating rate with GSA/GSV bursts.
            0
        };
        let rate_f64 = f64::from(u32::try_from(rate_num).unwrap_or(u32::MAX));
        let update_rate = (rate_f64 / elapsed_secs).round_ties_even();

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |dur| dur.as_secs());

        let (latitude, longitude, has_new_coords) =
            if let (Some(lat_deg), Some(lon_deg)) = (new.latitude, new.longitude) {
                (Some(lat_deg), Some(lon_deg), true)
            } else {
                (self.data.latitude, self.data.longitude, false)
            };

        self.data = GpsData {
            altitude: new.altitude.or(self.data.altitude),
            course: new.course.or(self.data.course),
            fix_type: if new.fix_type != 0 {
                new.fix_type
            } else {
                self.data.fix_type
            },
            hdop: new.hdop.or(self.data.hdop),
            latitude,
            longitude,
            pdop: new.pdop.or(self.data.pdop),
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
            source: if self.data.source.is_empty() {
                new.source
            } else {
                self.data.source.clone()
            },
            speed: new.speed.or(self.data.speed),
            timestamp: if has_new_coords {
                now
            } else {
                self.data.timestamp
            },
            update_rate,
            valid: if parsed.valid_authoritative {
                parsed.valid.unwrap_or(self.data.valid)
            } else if parsed.valid == Some(true) {
                true
            } else {
                self.data.valid
            },
            vdop: new.vdop.or(self.data.vdop),
        };
    }

    #[cfg(not(target_os = "android"))]
    fn reset_rate(&mut self) {
        self.packets_received = 0;
        self.fix_epochs_received = 0;
        self.last_epoch_utc = None;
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
        if tokio::runtime::Handle::try_current().is_err() {
            return Err(GpsError::Serial(tokio_serial::Error::new(
                tokio_serial::ErrorKind::Io(std::io::ErrorKind::Other),
                "opening a serial GPS requires an active Tokio runtime",
            )));
        }
        let builder = tokio_serial::new(port_name, baud_rate)
            .data_bits(tokio_serial::DataBits::Eight)
            .parity(tokio_serial::Parity::None)
            .stop_bits(tokio_serial::StopBits::One)
            .flow_control(tokio_serial::FlowControl::None);
        let port = tokio_serial::SerialStream::open(&builder)?;
        self.port = Some(Box::new(port));
        Ok(())
    }

    fn read_available(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let Some(port) = self.port.as_mut() else {
            return Ok(0);
        };
        match port.read_bytes(buf) {
            Ok(0) => {}
            Ok(bytes_read) => return Ok(bytes_read),
            Err(err) if is_transient_io_error(&err) => {}
            Err(err) => return Err(err),
        }
        // Probe port liveness when no bytes were read so unplugged USB dongles
        // surface a fatal I/O error instead of silently appearing idle.
        match port.bytes_to_read() {
            Ok(_) => Ok(0),
            Err(err) if is_transient_io_error(&err) => Ok(0),
            Err(err) => Err(err),
        }
    }

    fn set_baud_rate(&mut self, baud_rate: u32) -> std::io::Result<()> {
        let Some(port) = self.port.as_mut() else {
            return Ok(());
        };
        port.set_baud_rate(baud_rate)?;
        drop(port.clear_input());
        Ok(())
    }
}

#[cfg(target_os = "android")]
const fn _android_stub_marker() {}

#[cfg(not(target_os = "android"))]
impl SerialByteSource for tokio_serial::SerialStream {
    fn bytes_to_read(&self) -> std::io::Result<u32> {
        tokio_serial::SerialPort::bytes_to_read(self).map_err(std::io::Error::from)
    }

    fn clear_input(&mut self) -> std::io::Result<()> {
        tokio_serial::SerialPort::clear(self, tokio_serial::ClearBuffer::Input)
            .map_err(std::io::Error::from)
    }

    fn read_bytes(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.try_read(buf)
    }

    fn set_baud_rate(&mut self, baud_rate: u32) -> std::io::Result<()> {
        tokio_serial::SerialPort::set_baud_rate(self, baud_rate).map_err(std::io::Error::from)
    }
}

fn apply_gga(acc: &mut NmeaParseAcc, fields: &[&str]) {
    let [
        _,
        utc_str,
        lat_str,
        lat_hemi,
        lon_str,
        lon_hemi,
        fix_str,
        sats_str,
        hdop_str,
        alt_str,
        ..,
    ] = fields
    else {
        return;
    };
    let coords = nmea_lat(lat_str, lat_hemi).zip(nmea_lon(lon_str, lon_hemi));
    if let Some((lat_deg, lon_deg)) = coords {
        acc.lat = Some(lat_deg);
        acc.lon = Some(lon_deg);
    }
    let fix: i32 = fix_str.parse().unwrap_or(0_i32);
    if let Ok(sats) = sats_str.parse::<u32>() {
        acc.satellites = sats;
        acc.gga_satellites = true;
    }
    if let Some(hdop_val) = parse_finite_f64(hdop_str) {
        acc.hdop = Some(hdop_val);
    }
    if let Some(alt_val) = parse_finite_f64(alt_str) {
        acc.alt = Some(alt_val);
    }
    if !utc_str.is_empty() {
        acc.epoch_utc = Some((*utc_str).to_owned());
    }
    acc.valid = Some(fix > 0_i32 && coords.is_some());
    acc.valid_authoritative = true;
    acc.matched = true;
}

fn apply_gsa(acc: &mut NmeaParseAcc, fields: &[&str]) {
    let [
        _,
        _,
        fix_str,
        sat_1,
        sat_2,
        sat_3,
        sat_4,
        sat_5,
        sat_6,
        sat_7,
        sat_8,
        sat_9,
        sat_10,
        sat_11,
        sat_12,
        pdop_str,
        hdop_str,
        vdop_str,
        ..,
    ] = fields
    else {
        return;
    };
    let parsed_fix: u32 = fix_str.parse().unwrap_or(0);
    acc.fix_type = acc.fix_type.max(parsed_fix);
    let gsa_count = [
        sat_1, sat_2, sat_3, sat_4, sat_5, sat_6, sat_7, sat_8, sat_9, sat_10, sat_11, sat_12,
    ]
    .iter()
    .filter(|slot| !slot.is_empty())
    .count();
    let gsa_sats = u32::try_from(gsa_count).unwrap_or(u32::MAX);
    if !acc.gga_satellites && gsa_sats > 0 {
        acc.satellites = acc.satellites.max(gsa_sats);
    }
    if let Some(pdop_val) = parse_finite_f64(pdop_str) {
        acc.pdop = Some(pdop_val);
    }
    if let Some(hdop_val) = parse_finite_f64(hdop_str) {
        acc.hdop = Some(hdop_val);
    }
    if let Some(vdop_val) = parse_finite_f64(vdop_str) {
        acc.vdop = Some(vdop_val);
    }
    let gsa_valid = matches!(parsed_fix, 2 | 3);
    if !acc.valid_authoritative && (gsa_valid || acc.valid.is_none()) {
        acc.valid = Some(gsa_valid);
    }
    acc.matched = true;
}

fn apply_gsv(acc: &mut NmeaParseAcc, fields: &[&str]) {
    let [_, _, _, in_view_str, ..] = fields else {
        return;
    };
    let Ok(in_view) = in_view_str.parse::<u32>() else {
        return;
    };
    if in_view > 0 || acc.satellites_in_view == 0 {
        acc.satellites_in_view = acc.satellites_in_view.max(in_view);
    }
    acc.matched = true;
}

fn apply_rmc(acc: &mut NmeaParseAcc, fields: &[&str]) {
    let [
        _,
        utc_str,
        status_str,
        lat_str,
        lat_hemi,
        lon_str,
        lon_hemi,
        speed_str,
        course_str,
        ..,
    ] = fields
    else {
        return;
    };
    if acc.epoch_utc.is_none() && !utc_str.is_empty() {
        acc.epoch_utc = Some((*utc_str).to_owned());
    }
    let coords = nmea_lat(lat_str, lat_hemi).zip(nmea_lon(lon_str, lon_hemi));
    if acc.lat.is_none()
        && let Some((lat_deg, lon_deg)) = coords
    {
        acc.lat = Some(lat_deg);
        acc.lon = Some(lon_deg);
    }
    acc.valid = Some(*status_str == "A" && (coords.is_some() || acc.lat.is_some()));
    acc.valid_authoritative = true;
    // RMC speed is in knots; convert to m/s.
    if let Some(spd) = parse_finite_f64(speed_str).map(|knots| knots * 0.514_444_f64) {
        acc.speed = Some(spd);
    }
    if let Some(crs) = parse_finite_f64(course_str) {
        acc.course = Some(crs);
    }
    acc.matched = true;
}

fn fmt_opt(value: Option<f64>, width: usize, decimals: usize) -> String {
    value.map_or_else(
        || format!("{:>width$}", "---"),
        |num| format!("{num:>width$.decimals$}"),
    )
}

/// Formats a [`GpsData`] snapshot as a single human-readable status line.
#[must_use]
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

#[cfg(not(target_os = "android"))]
fn is_transient_io_error(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::TimedOut
            | std::io::ErrorKind::WouldBlock
            | std::io::ErrorKind::Interrupted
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
        "N" => (1.0_f64, 90.0_f64),
        "S" => (-1.0_f64, 90.0_f64),
        "E" => (1.0_f64, 180.0_f64),
        "W" => (-1.0_f64, 180.0_f64),
        _ => return None,
    };
    let parsed = parse_finite_f64(value)?;
    if parsed < 0.0_f64 {
        return None;
    }
    let degrees = (parsed / 100.0_f64).floor();
    let minutes = degrees.mul_add(-100.0_f64, parsed);
    if !minutes.is_finite() || !(0.0_f64..60.0_f64).contains(&minutes) {
        return None;
    }
    let result = sign * (degrees + minutes / 60.0_f64);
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
    value.parse::<f64>().ok().filter(|num| num.is_finite())
}

/// Parses one or more NMEA-0183 sentences into a [`GpsData`] snapshot.
///
/// Supports `GGA`, `RMC`, `GSA`, and `GSV` sentences across standard GNSS talkers
/// (`$GP`, `$GN`, `$GL`, `$GA`, `$GB`, `$BD`). Sentences with a `*XX` checksum are
/// verified via XOR before parsing.
///
/// # Examples
///
/// ```
/// use luracs_clients::parse_gps;
///
/// let gga = "$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47";
/// let fix = parse_gps(gga);
/// assert!(fix.valid);
/// assert_eq!(fix.satellites, 8);
/// assert!((fix.latitude.unwrap() - 48.1173).abs() < 1e-4);
/// ```
#[must_use]
pub fn parse_gps(nmea: &str) -> GpsData {
    parse_nmea(nmea).data
}

fn parse_nmea(nmea: &str) -> ParsedNmea {
    let mut acc = NmeaParseAcc {
        alt: None,
        course: None,
        epoch_utc: None,
        fix_type: 0,
        gga_satellites: false,
        hdop: None,
        lat: None,
        lon: None,
        matched: false,
        pdop: None,
        satellites: 0,
        satellites_in_view: 0,
        speed: None,
        valid: None,
        valid_authoritative: false,
        vdop: None,
    };

    for raw_line in nmea.lines() {
        let Some(sentence) = verify_and_strip_nmea_checksum(raw_line.trim()) else {
            continue;
        };
        let fields: Vec<&str> = sentence.split(',').collect();
        let Some(&stype) = fields.first() else {
            continue;
        };
        if !stype.is_ascii() || stype.len() != 6 {
            continue;
        }
        let Some((talker, msg_type)) = stype.split_at_checked(3) else {
            continue;
        };
        if !VALID_GNSS_TALKERS.contains(&talker) {
            continue;
        }

        match msg_type {
            "GGA" => apply_gga(&mut acc, &fields),
            "RMC" => apply_rmc(&mut acc, &fields),
            "GSA" => apply_gsa(&mut acc, &fields),
            "GSV" => apply_gsv(&mut acc, &fields),
            _ => {}
        }
    }

    ParsedNmea {
        data: GpsData {
            altitude: acc.alt,
            course: acc.course,
            fix_type: acc.fix_type,
            hdop: acc.hdop,
            latitude: acc.lat,
            longitude: acc.lon,
            pdop: acc.pdop,
            satellites: acc.satellites,
            satellites_in_view: acc.satellites_in_view,
            source: "USB GPS".to_owned(),
            speed: acc.speed,
            timestamp: 0,
            update_rate: 0.0_f64,
            valid: acc.valid.unwrap_or(false),
            vdop: acc.vdop,
        },
        epoch_utc: acc.epoch_utc,
        matched: acc.matched,
        valid: acc.valid,
        valid_authoritative: acc.valid_authoritative,
    }
}

fn verify_and_strip_nmea_checksum(line: &str) -> Option<&str> {
    let after_dollar = line.strip_prefix('$')?;
    match after_dollar.split_once('*') {
        Some((body, checksum_hex)) => {
            // INVARIANT: Require exactly two ASCII hex digits because `u8::from_str_radix`
            // accepts a leading `+` sign (e.g. `"+F"`), which is not a valid NMEA checksum.
            if checksum_hex.len() != 2 || !checksum_hex.bytes().all(|byte| byte.is_ascii_hexdigit())
            {
                return None;
            }
            let expected = u8::from_str_radix(checksum_hex, 16).ok()?;
            let computed = body.bytes().fold(0_u8, |acc, byte| acc ^ byte);
            if computed != expected {
                return None;
            }
            line.get(..body.len().saturating_add(1))
        }
        None => Some(line),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_os = "android"))]
    #[test]
    fn gps_auto_baud_switches_from_garbage_and_locks_on_valid_nmea() {
        use std::sync::{Arc, Mutex};

        struct SimulatedBaudPort {
            baud: Arc<Mutex<u32>>,
            clears: Arc<Mutex<usize>>,
            target_baud: u32,
        }

        impl SerialByteSource for SimulatedBaudPort {
            fn bytes_to_read(&self) -> std::io::Result<u32> {
                Ok(128)
            }

            fn clear_input(&mut self) -> std::io::Result<()> {
                let mut guard = self
                    .clears
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *guard = guard.saturating_add(1);
                drop(guard);
                Ok(())
            }

            fn read_bytes(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let cur = {
                    *self
                        .baud
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                };
                let payload: &[u8] = if cur == self.target_baud {
                    b"$GPGGA,195843.502,,,,,0,00,,,M,0.0,M,,0000*53\r\n"
                } else {
                    // Simulated garbled bytes at wrong baud rate
                    &[0xFF; 110]
                };
                let count = payload.len().min(buf.len());
                if let (Some(dst), Some(src)) = (buf.get_mut(..count), payload.get(..count)) {
                    dst.copy_from_slice(src);
                }
                Ok(count)
            }

            fn set_baud_rate(&mut self, baud_rate: u32) -> std::io::Result<()> {
                *self
                    .baud
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = baud_rate;
                Ok(())
            }
        }

        let initial_baud = AUTO_BAUD_CANDIDATES.first().copied().unwrap_or(9600);
        let baud = Arc::new(Mutex::new(initial_baud));
        let clears = Arc::new(Mutex::new(0_usize));
        let mut gps = Gps::new();
        gps.port.port = Some(Box::new(SimulatedBaudPort {
            baud: Arc::clone(&baud),
            clears: Arc::clone(&clears),
            target_baud: 4800,
        }));
        gps.active_baud_rate = Some(initial_baud);
        gps.auto_baud = Some(AutoBaudState {
            bytes_seen: 0,
            candidate_idx: 0,
            switched_at: Instant::now()
                .checked_sub(AUTO_BAUD_FAST_ADVANCE)
                .unwrap_or_else(Instant::now),
        });

        // First poll at 9600 receives garbage -> fast-advances to 4800.
        assert!(gps.poll_checked().unwrap().is_none());
        assert_eq!(*baud.lock().unwrap(), 4800);
        assert_eq!(gps.baud_rate(), Some(4800));
        assert!(gps.is_auto_baud_probing());
        assert_eq!(*clears.lock().unwrap(), 1);

        // Second poll at 4800 decodes valid NMEA, locks baud rate, and sets source = "USB GPS".
        let data = gps
            .poll_checked()
            .unwrap()
            .expect("valid NMEA at 4800 should emit GpsData");
        assert!(!gps.is_auto_baud_probing());
        assert_eq!(gps.baud_rate(), Some(4800));
        assert_eq!(data.source, "USB GPS");
    }

    #[test]
    fn gps_multi_gnss_gsa_no_fix_does_not_clobber_valid_gga_fix() {
        let with_cs = |body: &str| {
            let cs = body.bytes().fold(0_u8, |acc, byte| acc ^ byte);
            format!("${body}*{cs:02X}\r\n")
        };

        let mut gps = Gps::new();
        assert!(gps.feed_nmea_bytes(
            with_cs("GNGGA,123519,4807.038,N,01131.000,E,1,10,0.9,545.4,M,46.9,M,,").as_bytes()
        ));
        assert!(gps.data().valid);

        // Secondary constellation GSA (e.g. Galileo/BeiDou with fix_type = 1) must NOT clear `valid`.
        assert!(gps.feed_nmea_bytes(with_cs("GNGSA,A,1,,,,,,,,,,,,,99.9,99.9,99.9,3").as_bytes()));
        assert!(
            gps.data().valid,
            "per-constellation GSA with fix_type=1 must not clear a valid GGA/RMC fix"
        );

        // Authoritative RMC with void status 'V' MUST still clear `valid`.
        assert!(gps.feed_nmea_bytes(with_cs("GNRMC,123520,V,,,,,,,230394,,,N").as_bytes()));
        assert!(!gps.data().valid, "RMC status 'V' must clear valid fix");
    }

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
        let mut multibyte_gps = Gps::new();
        assert!(!multibyte_gps.feed_nmea_bytes("$aébc,1,2\n".as_bytes()));

        // Buffer cap at 4 KiB: feeding > 4 KiB without newline drops oldest bytes
        // and keeps buffer <= 4096 bytes, while still parsing a subsequent valid sentence.
        let mut capped_gps = Gps::new();
        let garbage = vec![b'A'; 6000];
        assert!(!capped_gps.feed_nmea_bytes(&garbage));
        assert!(
            capped_gps.buffer.len() <= 4096,
            "buffer grew to {} bytes (> 4096)",
            capped_gps.buffer.len()
        );
        assert!(capped_gps.feed_nmea_bytes(
            b"\n$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47\n"
        ));
        assert!(capped_gps.data().valid);
    }

    #[test]
    fn gps_supports_all_gnss_talkers_and_lf_only_sentences() {
        for talker in ["$GP", "$GN", "$GL", "$GA", "$GB", "$BD"] {
            let talker_code = talker.strip_prefix('$').unwrap_or(talker);
            let body =
                format!("{talker_code}GGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,");
            let cs = body.bytes().fold(0_u8, |acc, byte| acc ^ byte);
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
    fn gps_mock_integration() {
        let mut gps = Gps::new();
        assert!(!gps.is_open());
        assert!(!gps.is_mock());

        gps.open("Mock", 9600).unwrap();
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
    fn gps_new_mock_poll_and_format() {
        let mut closed = Gps::new();
        assert!(!closed.poll());
        assert_eq!(closed.packets_received(), 0);

        let mut gps = Gps::new_mock();
        assert!(gps.is_open());
        assert!(gps.is_mock());
        let _ = gps.poll();
        let data = gps.data();
        let formatted = format_gps(data);
        assert_ne!(formatted, "");
        gps.close();

        // Default, reset_rate, fmt_opt(None)
        let def_gps = Gps::default();
        assert!(!def_gps.is_open());
        let mut st = GpsState::default();
        st.data.update_rate = 5.0_f64;
        st.reset_rate();
        let empty_fmt = format_gps(&GpsData::default());
        assert!(empty_fmt.contains("---"));
    }

    #[test]
    fn gps_nmea_edge_cases_and_serial_feed() {
        // S / W negative coordinates & short/invalid NMEA coord
        assert!(nmea_coord("", "N").is_none());
        assert!(nmea_coord("4875.0", "N").is_none());
        let south = nmea_coord("3352.1234", "S").unwrap();
        assert!(south < 0.0_f64);
        let west = nmea_coord("15112.5678", "W").unwrap();
        assert!(west < 0.0_f64);

        // Non-GGA/RMC/GSA/GSV sentence -> default empty GpsData
        assert!(!parse_gps("$GPZDA,123456.00,01,01,2026*00").valid);

        // feed_nmea_bytes: invalid UTF-8, blank/non-$ lines, and valid $GPGGA
        let mut gps = Gps::new();
        gps.state.connection_time = Some(Instant::now());
        assert!(!gps.feed_nmea_bytes(b"\xff\xfe\r\n   \r\nNO_DOLLAR\r\n"));
        assert!(gps.feed_nmea_bytes(
            b"$GPGGA,123519,4807.038,S,01131.000,W,1,08,0.9,545.4,M,46.9,M,,*48\r\n"
        ));
        assert!(gps.data().latitude.unwrap() < 0.0_f64);
        assert!(gps.data().longitude.unwrap() < 0.0_f64);
        assert_eq!(gps.packets_received(), 1);

        // Missing serial port returns Err cleanly
        drop(
            gps.open("/dev/nonexistent_tty_luracs_xyz", 9600)
                .unwrap_err(),
        );
    }

    #[test]
    fn parse_gps_sentences_and_merge() {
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

    #[test]
    fn gps_recovers_after_line_noise_preserves_multignss_burst_and_rejects_coordless_valid() {
        // 1. Leading UART/baud-switch noise before '$' on the same line must not drop the sentence.
        let mut gps = Gps::new();
        assert!(gps.feed_nmea_bytes(
            b"\xff\xfegarbage$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47\r\n"
        ));
        assert!(gps.data().valid);
        assert!(gps.data().latitude.is_some());
        assert!(gps.data().longitude.is_some());

        // 2. GGA with fix=1 or RMC with 'A' but empty/invalid coordinates must NOT set valid=true.
        let no_coords_gga = {
            let body = "GPGGA,123519,,,,,1,08,0.9,545.4,M,46.9,M,,";
            let cs = body.bytes().fold(0_u8, |acc, byte| acc ^ byte);
            format!("${body}*{cs:02X}")
        };
        let parsed_no_coords = parse_gps(&no_coords_gga);
        assert!(!parsed_no_coords.valid);
        assert!(parsed_no_coords.latitude.is_none());

        // 3. Torn coordinate (valid lat, invalid lon) must not update latitude alone onto stale longitude.
        let mut torn_gps = Gps::new();
        assert!(torn_gps.feed_nmea_bytes(
            b"$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47\r\n"
        ));
        let orig_lat = torn_gps.data().latitude;
        let orig_lon = torn_gps.data().longitude;
        let torn_body = "GPGGA,123520,5500.000,N,99999.000,E,1,08,0.9,545.4,M,46.9,M,,";
        let torn_cs = torn_body.bytes().fold(0_u8, |acc, byte| acc ^ byte);
        let torn_line = format!("${torn_body}*{torn_cs:02X}\r\n");
        let _ = torn_gps.feed_nmea_bytes(torn_line.as_bytes());
        assert_eq!(torn_gps.data().latitude, orig_lat);
        assert_eq!(torn_gps.data().longitude, orig_lon);

        // 4. Multi-GNSS burst passed to parse_gps must not let empty secondary GSA/GSV zero out GGA sats/HDOP.
        let with_cs = |body: &str| {
            let cs = body.bytes().fold(0_u8, |acc, byte| acc ^ byte);
            format!("${body}*{cs:02X}")
        };
        let burst = format!(
            "{}\n{}\n{}",
            with_cs("GNGGA,123519,4807.038,N,01131.000,E,1,10,0.9,545.4,M,46.9,M,,"),
            with_cs("GAGSA,A,1,,,,,,,,,,,,,,,4"),
            with_cs("GAGSV,1,1,00")
        );
        let burst_data = parse_gps(&burst);
        assert!(burst_data.valid);
        assert_eq!(burst_data.satellites, 10);
        assert_eq!(burst_data.hdop, Some(0.9_f64));
    }

    #[test]
    fn gps_update_rate_counts_position_fix_epochs_not_auxiliary_sentences() {
        let with_cs = |body: &str| {
            let cs = body.bytes().fold(0_u8, |acc, byte| acc ^ byte);
            format!("${body}*{cs:02X}\r\n")
        };

        let mut gps = Gps::new();
        gps.state.reset_rate();

        // Feed a single 1 Hz multi-sentence GNSS epoch (1 GGA + 1 RMC + 3 GSA + 4 GSV = 9 sentences)
        // sharing the same UTC fix timestamp `123519.00`.
        let epoch1 = [
            with_cs("GNGGA,123519.00,4807.038,N,01131.000,E,1,10,0.9,545.4,M,46.9,M,,"),
            with_cs("GNRMC,123519.00,A,4807.038,N,01131.000,E,000.0,000.0,230394,003.1,W"),
            with_cs("GNGSA,A,3,04,05,,09,12,,,24,,,,,2.5,1.3,2.1"),
            with_cs("GLGSA,A,3,65,66,67,,,,,,,,,,2.5,1.3,2.1"),
            with_cs("GAGSA,A,1,,,,,,,,,,,,,,,4"),
            with_cs("GPGSV,2,1,08,01,40,083,46,02,17,308,41,12,07,344,39,14,22,228,45"),
            with_cs("GPGSV,2,2,08,15,20,120,40,18,35,200,42,21,50,100,44,24,60,050,48"),
            with_cs("GLGSV,1,1,03,65,30,100,40,66,45,200,42,67,60,300,44"),
            with_cs("GAGSV,1,1,00"),
        ]
        .concat();

        assert!(gps.feed_nmea_bytes(epoch1.as_bytes()));
        assert_eq!(
            gps.packets_received(),
            9,
            "packets_received() must still count all 9 matched NMEA sentences"
        );
        assert!(
            (gps.data().update_rate - 1.0_f64).abs() < 1e-6_f64,
            "1 Hz multi-sentence GNSS epoch must report update_rate == 1.0 Hz, got {} Hz",
            gps.data().update_rate
        );

        // Advance to second UTC epoch `123520.00` within the first 1.0s clamping window -> 2.0 Hz
        let epoch2 = [
            with_cs("GNGGA,123520.00,4807.039,N,01131.001,E,1,10,0.9,545.4,M,46.9,M,,"),
            with_cs("GNRMC,123520.00,A,4807.039,N,01131.001,E,000.0,000.0,230394,003.1,W"),
        ]
        .concat();
        assert!(gps.feed_nmea_bytes(epoch2.as_bytes()));
        assert!(
            (gps.data().update_rate - 2.0_f64).abs() < 1e-6_f64,
            "second UTC epoch within 1s floor must report 2.0 Hz, got {} Hz",
            gps.data().update_rate
        );
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn gps_open_without_tokio_runtime_returns_error_without_panicking() {
        let mut gps = Gps::new();
        let err = gps
            .open("/dev/nonexistent_tty_luracs_no_rt", 9600)
            .expect_err("opening a serial port without a Tokio runtime must return Err");
        assert!(
            err.to_string().contains("Tokio runtime"),
            "unexpected error: {err}"
        );
    }

    #[cfg(all(unix, not(target_os = "android")))]
    #[tokio::test]
    async fn gps_reads_nmea_from_tokio_serial_stream_pair() {
        use tokio::io::AsyncWriteExt as _;

        let (mut writer, reader) = tokio_serial::SerialStream::pair()
            .expect("creating a unix PTY pair via tokio_serial should succeed");

        let mut gps = Gps::new();
        gps.port.port = Some(Box::new(reader));
        gps.active_baud_rate = Some(9600);
        gps.state.reset_rate();

        // Idle port must return Ok(None) without blocking.
        assert!(
            gps.poll_checked()
                .expect("idle poll should succeed")
                .is_none()
        );

        writer
            .write_all(b"$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47\r\n")
            .await
            .expect("writing NMEA sentence to PTY master should succeed");
        writer
            .flush()
            .await
            .expect("flushing PTY master should succeed");

        // Poll briefly until the kernel PTY buffer delivers the sentence to the slave fd.
        let mut received = None;
        for _ in 0..20_usize {
            if let Some(fix) = gps.poll_checked().expect("PTY read should succeed") {
                received = Some(fix);
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let fix =
            received.expect("Gps::poll_checked should decode NMEA over tokio_serial::SerialStream");
        assert!(fix.valid);
        assert_eq!(fix.satellites, 8);
        assert!((fix.latitude.expect("latitude present") - 48.1173_f64).abs() < 1e-4_f64);
    }
}
