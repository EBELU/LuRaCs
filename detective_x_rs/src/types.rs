//! Shared domain, readout, telemetry, calibration, and optional CONNECTIONS-32 ASCII types.
//!
//! These types are shared across the USB (`Detective-X` / legacy `Detective`-family), network
//! HTTP/JSON (`/remote/v1/...`), and unified facade APIs, maintaining type and method
//! consistency with sibling `_rs` crates (`digidart_rs` and `digibase_rs`).

use std::time::Duration;

/// Bit 31 (`0x8000_0000`) encodes the Region-of-Interest (ROI) flag in 32-bit spectrum words.
pub const ROI_BIT: u32 = 0x8000_0000;

/// Bits `0..=30` (`0x7FFF_FFFF`) carry the unsigned 31-bit channel count in 32-bit spectrum words.
pub const COUNT_MASK: u32 = 0x7FFF_FFFF;

/// Result of a hardware setter whose in-range request may be quantized to a discrete hardware step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct RoundedOutcome<T> {
    /// Quantized value actually written to the hardware.
    pub applied: T,
    /// Original value requested by the caller.
    pub requested: T,
    /// `true` when `applied` differs from `requested` due to discrete hardware step resolution.
    pub rounded: bool,
}

impl<T> RoundedOutcome<T> {
    /// Creates an unrounded [`RoundedOutcome`] where `applied` equals `requested`.
    #[must_use]
    pub const fn exact(value: T) -> Self
    where
        T: Copy,
    {
        Self {
            applied: value,
            requested: value,
            rounded: false,
        }
    }

    /// Consumes the outcome and returns the applied hardware value.
    #[must_use]
    pub fn into_applied(self) -> T {
        self.applied
    }

    /// Returns `true` if the requested value had to be quantized to a discrete hardware step.
    #[must_use]
    pub const fn is_rounded(&self) -> bool {
        self.rounded
    }

    /// Maps both `requested` and `applied` through `mapper`, preserving the `rounded` flag.
    #[must_use]
    pub fn map<U, F: FnMut(T) -> U>(self, mut mapper: F) -> RoundedOutcome<U> {
        RoundedOutcome {
            applied: mapper(self.applied),
            requested: mapper(self.requested),
            rounded: self.rounded,
        }
    }

    /// Creates a [`RoundedOutcome`] from explicit `requested`, `applied`, and `rounded` values.
    #[must_use]
    pub const fn new(requested: T, applied: T, rounded: bool) -> Self {
        Self {
            applied,
            requested,
            rounded,
        }
    }

    /// Creates a rounded [`RoundedOutcome`] recording both `requested` and quantized `applied`.
    #[must_use]
    pub const fn rounded(requested: T, applied: T) -> Self {
        Self {
            applied,
            requested,
            rounded: true,
        }
    }
}

/// Transport retry safety policy for wire commands and HTTP requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum RetryPolicy {
    /// Safe to retry on transient transport errors or timeouts (read-only queries, HTTP `GET`).
    Idempotent,
    /// Must never be re-transmitted once sent (mutations, HTTP `PUT`, FIFO reads, clears).
    NonIdempotent,
}

/// Operating acquisition mode of a Detective-family spectrometer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum AcquisitionMode {
    /// Time-stamped List Mode event streaming (`eLIST = 2`).
    List,
    /// Pulse-Height Analysis histogramming mode (`ePHA = 0`).
    Pha,
    /// Oscilloscope / `InSight` waveform sampling mode (`eSAMPLE = 1`).
    Sample,
}

/// Live acquisition status snapshot returned by the hardware.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AcquisitionStatus {
    /// Computed or reported dead-time percentage in `0.0..=100.0`, if available.
    pub dead_time_pct: Option<f64>,
    /// Elapsed live time reported by the spectrometer.
    pub live_time: Duration,
    /// Active operating mode (`Pha`, `Sample`, or `List`).
    pub mode: AcquisitionMode,
    /// Elapsed real (true) time reported by the spectrometer.
    pub real_time: Duration,
    /// `true` when acquisition is currently active.
    pub running: bool,
}

/// Signal or high-voltage bias polarity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Polarity {
    /// Negative polarity.
    Negative,
    /// Positive polarity.
    Positive,
}

/// High-voltage power supply status snapshot.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct HighVoltageStatus {
    /// Measured actual HV read back from the hardware ADC in volts.
    pub actual_volts: f64,
    /// `true` when the HV output is enabled.
    pub enabled: bool,
    /// Reported HV polarity, if provided by the device.
    pub polarity: Option<Polarity>,
    /// Configured target HV in volts.
    pub target_volts: f64,
}

/// Acquisition live-time and real-time preset configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Presets {
    /// Live-time preset (`None` when disabled / zero).
    pub live_time: Option<Duration>,
    /// Real-time preset (`None` when disabled / zero).
    pub real_time: Option<Duration>,
}

/// Configuration for a single spectrum stabilizer window (gain or zero).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct StabilizerWindow {
    /// Center channel of the stabilization peak window.
    pub center_channel: u16,
    /// `true` when this stabilizer loop is enabled.
    pub enabled: bool,
    /// Total channel width of the stabilization window.
    pub width_channels: u16,
}

/// Combined gain and zero stabilizer status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct StabilizerStatus {
    /// Gain stabilizer window configuration and enable state.
    pub gain: StabilizerWindow,
    /// Zero stabilizer window configuration and enable state.
    pub zero: StabilizerWindow,
}

/// Per-channel Region-of-Interest (ROI) mask.
///
/// On Detective-family USB instruments, hardware ROI flags occupy bit 31 ([`ROI_BIT`])
/// of each 32-bit PHA channel word.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct RoiMask {
    /// Per-channel boolean flags (`true` = channel is marked as an ROI).
    pub channels: Vec<bool>,
}

impl RoiMask {
    /// Overlays this mask onto `counts` (starting at channel `0`), preserving bits `0..=30`
    /// and setting bit 31 ([`ROI_BIT`]) for each ROI channel.
    #[must_use]
    pub fn apply_to_counts(&self, counts: &[u32]) -> Vec<u32> {
        self.apply_to_counts_at(0, counts)
    }

    /// Overlays this mask onto a sub-range of `counts` starting at `start_channel`.
    #[must_use]
    pub fn apply_to_counts_at(&self, start_channel: usize, counts: &[u32]) -> Vec<u32> {
        counts
            .iter()
            .enumerate()
            .map(|(offset, &count)| {
                let clean = count & COUNT_MASK;
                let flagged = start_channel
                    .checked_add(offset)
                    .is_some_and(|ch| self.is_roi(ch));
                if flagged { clean | ROI_BIT } else { clean }
            })
            .collect()
    }

    /// Clears all ROI flags across every channel.
    pub fn clear_all(&mut self) {
        self.channels.fill(false);
    }

    /// Clears the half-open channel range `start..start + len`, clamping at [`Self::len`].
    pub fn clear_range(&mut self, start: usize, len: usize) {
        let total = self.channels.len();
        let begin = start.min(total);
        let end = start.saturating_add(len).min(total);
        if let Some(slice) = self.channels.get_mut(begin..end) {
            slice.fill(false);
        }
    }

    /// Returns the number of channels currently marked as ROI.
    #[must_use]
    pub fn count_marked(&self) -> usize {
        self.channels.iter().filter(|&&flag| flag).count()
    }

    /// Extracts an [`RoiMask`] from raw 32-bit spectrum words by testing [`ROI_BIT`] (bit 31).
    #[must_use]
    pub fn from_raw_words(words: &[u32]) -> Self {
        Self {
            channels: words.iter().map(|&w| (w & ROI_BIT) != 0).collect(),
        }
    }

    /// Returns `true` if this mask tracks zero channels.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.channels.is_empty()
    }

    /// Returns `true` if `channel` is within bounds and marked as an ROI.
    #[must_use]
    pub fn is_roi(&self, channel: usize) -> bool {
        self.channels.get(channel).copied().unwrap_or(false)
    }

    /// Returns the number of channels tracked by this mask.
    #[must_use]
    pub fn len(&self) -> usize {
        self.channels.len()
    }

    /// Creates an all-cleared ROI mask covering `len` channels.
    #[must_use]
    pub fn new(len: usize) -> Self {
        Self {
            channels: vec![false; len],
        }
    }

    /// Marks the half-open channel range `start..start + len` as ROI, clamping at [`Self::len`].
    pub fn set_range(&mut self, start: usize, len: usize) {
        let total = self.channels.len();
        let begin = start.min(total);
        let end = start.saturating_add(len).min(total);
        if let Some(slice) = self.channels.get_mut(begin..end) {
            slice.fill(true);
        }
    }
}

/// Decoded Pulse-Height Analysis (PHA) spectrum slice with separated 31-bit counts and ROI flags.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Spectrum {
    /// Clean 31-bit channel counts (with [`ROI_BIT`] stripped).
    pub counts: Vec<u32>,
    /// Optional live time captured alongside the spectrum.
    pub live_time: Option<Duration>,
    /// Optional real (true) time captured alongside the spectrum.
    pub real_time: Option<Duration>,
    /// Per-channel ROI flags extracted from [`ROI_BIT`].
    pub roi_flags: Vec<bool>,
    /// First channel index represented by `counts[0]`.
    pub start_channel: u16,
}

impl Spectrum {
    /// Decodes raw 32-bit ORTEC spectrum words starting at `start_channel`, separating
    /// 31-bit counts from bit-31 ROI flags.
    #[must_use]
    pub fn from_raw_words(start_channel: u16, words: &[u32]) -> Self {
        let mut counts = Vec::with_capacity(words.len());
        let mut roi_flags = Vec::with_capacity(words.len());
        for &word in words {
            counts.push(word & COUNT_MASK);
            roi_flags.push((word & ROI_BIT) != 0);
        }
        Self {
            start_channel,
            counts,
            roi_flags,
            live_time: None,
            real_time: None,
        }
    }

    /// Returns `true` if this spectrum contains zero channels.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.counts.is_empty()
    }

    /// Returns the number of channels in this spectrum.
    #[must_use]
    pub fn len(&self) -> usize {
        self.counts.len()
    }

    /// Re-encodes `counts` and `roi_flags` into ORTEC 32-bit spectrum words with [`ROI_BIT`]
    /// in bit 31 and 31-bit counts in bits `0..=30`.
    #[must_use]
    pub fn with_roi_bits(&self) -> Vec<u32> {
        self.counts
            .iter()
            .enumerate()
            .map(|(idx, &count)| {
                let clean = count & COUNT_MASK;
                if self.roi_flags.get(idx).copied().unwrap_or(false) {
                    clean | ROI_BIT
                } else {
                    clean
                }
            })
            .collect()
    }
}

/// Raw 32-bit List Mode FIFO word returned by a Detective-family spectrometer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ListEvent {
    /// Raw 32-bit word read from the device's List Mode FIFO.
    pub raw: u32,
}

impl ListEvent {
    /// Bit 31 (`0x8000_0000`) marks a timestamp/rollover word in ORTEC List Mode streams.
    pub const TIME_WORD_BIT: u32 = 0x8000_0000;

    /// Wraps a raw 32-bit List Mode FIFO word.
    #[must_use]
    pub const fn from_raw(raw: u32) -> Self {
        Self { raw }
    }

    /// Returns `true` if bit 31 (`0x8000_0000`) is set, indicating a time word rather than an
    /// amplitude/event word.
    #[must_use]
    pub const fn is_time_word(self) -> bool {
        (self.raw & Self::TIME_WORD_BIT) != 0
    }

    /// Returns the raw 32-bit FIFO word.
    #[must_use]
    pub const fn raw(self) -> u32 {
        self.raw
    }
}

impl From<u32> for ListEvent {
    fn from(raw: u32) -> Self {
        Self::from_raw(raw)
    }
}

impl From<ListEvent> for u32 {
    fn from(event: ListEvent) -> Self {
        event.raw
    }
}

/// Batch of List Mode FIFO events returned by a single readout call.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ListBatch {
    /// Total raw byte count read from the transport for this batch.
    pub bytes_read: usize,
    /// Decoded list events in FIFO order.
    pub events: Vec<ListEvent>,
    /// Optional 64-bit Windows `FILETIME` host timestamp (`100 ns` ticks since
    /// `1601-01-01T00:00:00Z`) matching the 3-word timestamp header (`0x0100_0000..0x0300_0000`).
    pub host_filetime: Option<u64>,
}

impl ListBatch {
    /// Builds a [`ListBatch`] from a slice of raw little-endian 32-bit FIFO words.
    #[must_use]
    pub fn from_raw_words(words: &[u32], bytes_read: usize) -> Self {
        Self {
            events: words.iter().copied().map(ListEvent::from_raw).collect(),
            bytes_read,
            host_filetime: None,
        }
    }

    /// Returns `true` if no events were read in this batch.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Returns the number of events in this batch.
    #[must_use]
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// Attaches an optional 64-bit Windows `FILETIME` host timestamp to this batch.
    #[must_use]
    pub const fn with_host_filetime(mut self, host_filetime: Option<u64>) -> Self {
        self.host_filetime = host_filetime;
        self
    }
}

/// Decoded `InSight` / Sample oscilloscope waveform capture.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct InsightWaveform {
    /// Verbatim 32-bit words as read from the hardware.
    pub raw_words: Vec<u32>,
    /// Signed waveform sample amplitudes.
    pub samples: Vec<i32>,
}

impl InsightWaveform {
    /// Returns `true` if the waveform contains zero samples.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// Returns the number of waveform samples.
    #[must_use]
    pub fn len(&self) -> usize {
        self.samples.len()
    }
}

/// Energy calibration equation reported by the instrument.
///
/// Stores the instrument's native ascending polynomial coefficients `[a0, a1, a2, ...]`
/// in keV so that `E(ch) = a0 + a1 * ch + a2 * ch^2 + ...`.
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Calibration {
    /// Native ascending polynomial coefficients `[a0, a1, ...]` in keV.
    pub coefficients: Vec<f64>,
    /// Calibration model name reported by the instrument (typically `"Polynomial"`).
    pub model: String,
}

impl Calibration {
    /// Returns a copy of [`Self::coefficients`] in descending degree order `[a_n, ..., a1, a0]`.
    #[must_use]
    pub fn coefficients_descending(&self) -> Vec<f64> {
        self.coefficients.iter().rev().copied().collect()
    }

    /// Evaluates the calibration polynomial at `channel` in keV using Horner's method.
    ///
    /// Returns `0.0` if [`Self::coefficients`] is empty.
    #[must_use]
    pub fn eval_kev(&self, channel: f64) -> f64 {
        self.coefficients
            .iter()
            .rev()
            .fold(0.0_f64, |acc, &coeff| acc.mul_add(channel, coeff))
    }
}

/// Validated WGS-84 geographic coordinates reported by the instrument.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct GpsFix {
    /// Latitude in decimal degrees (`-90.0..=90.0`).
    pub latitude: f64,
    /// Longitude in decimal degrees (`-180.0..=180.0`).
    pub longitude: f64,
}

/// Instantaneous count rate and dose rate for a single detector channel (Gamma or Neutron).
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ChannelRate {
    /// Count rate in counts per second (`cps`).
    pub count_rate_cps: f64,
    /// Dose rate normalized to microsieverts per hour (`µSv/h`).
    pub dose_rate_usv_h: f64,
}

/// Combined Gamma and optional Neutron dose/count rate telemetry snapshot.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DoseCountRate {
    /// Gamma detector count and dose rate.
    pub gamma: ChannelRate,
    /// Optional Neutron detector count and dose rate (present on neutron-equipped units).
    pub neutron: Option<ChannelRate>,
}

/// Portable HPGe crystal, battery, and GPS telemetry snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct CrystalTelemetry {
    /// Battery charge percentage (`0..=100`), if available and valid.
    pub battery_pct: Option<u8>,
    /// HPGe crystal temperature in degrees Celsius, if available and valid.
    pub crystal_temp_c: Option<f64>,
    /// Validated GPS coordinates, if a fix is available.
    pub gps: Option<GpsFix>,
}

/// Identification metadata reported by a USB or HTTP `Detective-X` / `Detective`-family unit.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DeviceInfo {
    /// Transport endpoint description (for example, HTTP base URL or USB descriptor info).
    pub endpoint: Option<String>,
    /// Firmware or logic version string, if available.
    pub firmware_version: Option<String>,
    /// Hardware model string (for example, `"Detective-X"`, `"MicroDetective"`, or `"LDM"`).
    pub model: String,
    /// Device serial number, if available.
    pub serial: Option<String>,
}

/// Structured result of a CONNECTIONS-32 `send_ascii` command.
///
/// Protocol-level rejections (`%129`, `%130`, `%131`) are returned as `Ok(AsciiResponse)` with
/// `macro_code != 0`, whereas transport/I/O errors return `Err(DetectiveXError)`.
#[cfg(feature = "ascii")]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AsciiResponse {
    /// Optional payload record (`$...` or labeled line) returned by query/list commands.
    pub data: Option<String>,
    /// Raw ORTEC macro status code (`0` = OK; `129`/`130`/`131` = protocol error).
    pub macro_code: u8,
    /// Raw ORTEC micro status/warning code.
    pub micro_code: u8,
    /// Formatted ORTEC `%MMMmmmccc` status record (for example, `"%000000069"`).
    pub status: String,
}

#[cfg(feature = "ascii")]
impl AsciiResponse {
    /// Constructs an error [`AsciiResponse`] with no payload data.
    #[must_use]
    pub fn error(macro_code: u8, micro_code: u8) -> Self {
        Self::with_status(None, macro_code, micro_code)
    }

    /// Returns `true` when `macro_code == 0`.
    #[must_use]
    pub const fn is_ok(&self) -> bool {
        self.macro_code == 0
    }

    /// Constructs a successful (`macro_code = 0, micro_code = 0`) [`AsciiResponse`].
    #[must_use]
    pub fn ok(data: Option<String>) -> Self {
        Self::with_status(data, 0, 0)
    }

    /// Formats the complete CONNECTIONS-32 wire response (optional `\n`-terminated payload
    /// followed by `\r`-terminated `%MMMmmmccc` status record).
    #[must_use]
    pub fn raw_wire(&self) -> String {
        let mut out = String::new();
        if let Some(data) = &self.data {
            out.push_str(data);
            if !data.ends_with('\n') && !data.ends_with('\r') {
                out.push('\n');
            }
        }
        out.push_str(&self.status);
        if !self.status.ends_with('\r') && !self.status.ends_with('\n') {
            out.push('\r');
        }
        out
    }

    /// Constructs an [`AsciiResponse`] from optional payload data and `(macro_code, micro_code)`.
    #[must_use]
    pub fn with_status(data: Option<String>, macro_code: u8, micro_code: u8) -> Self {
        Self {
            data,
            status: format_status(macro_code, micro_code),
            macro_code,
            micro_code,
        }
    }
}

/// Formats an ORTEC CONNECTIONS-32 `%MMMmmmccc` status record (without trailing CR).
///
/// For example, `(0, 0)` formats as `"%000000069"`, and `(131, 129)` formats as `"%131129086"`.
#[cfg(feature = "ascii")]
#[must_use]
pub fn format_status(macro_code: u8, micro_code: u8) -> String {
    let body = format!("%{macro_code:03}{micro_code:03}");
    let cs = ortec_checksum(&body);
    format!("{body}{cs:03}")
}

/// Computes the ORTEC CONNECTIONS-32 8-bit wrapping checksum.
///
/// Sums every byte of `body` modulo `256`.
#[cfg(feature = "ascii")]
#[must_use]
pub fn ortec_checksum(body: &str) -> u8 {
    body.bytes().fold(0_u8, u8::wrapping_add)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounded_outcome_helpers_work() {
        let exact = RoundedOutcome::exact(4.0_f64);
        assert_eq!(exact.requested, 4.0_f64);
        assert_eq!(exact.applied, 4.0_f64);
        assert!(!exact.is_rounded());
        assert_eq!(exact.into_applied(), 4.0_f64);

        let rounded = RoundedOutcome::rounded(4.15_f64, 4.2_f64);
        assert!(rounded.is_rounded());
        assert_eq!(rounded.requested, 4.15_f64);
        assert_eq!(rounded.applied, 4.2_f64);

        let mapped = RoundedOutcome::new(10_u32, 12_u32, true).map(|val| val * 2);
        assert_eq!(mapped, RoundedOutcome::new(20_u32, 24_u32, true));
    }

    #[test]
    fn roi_mask_set_clear_bounds_and_bit31_overlay() {
        let mut mask = RoiMask::new(8);
        assert_eq!(mask.len(), 8);
        assert!(!mask.is_empty());
        assert_eq!(mask.count_marked(), 0);
        assert!(RoiMask::new(0).is_empty());

        mask.set_range(2, 3);
        mask.set_range(6, 100);
        assert_eq!(
            mask.channels,
            vec![false, false, true, true, true, false, true, true]
        );
        assert_eq!(mask.count_marked(), 5);
        assert!(mask.is_roi(2));
        assert!(!mask.is_roi(5));
        assert!(!mask.is_roi(999));

        mask.clear_range(3, 2);
        assert_eq!(
            mask.channels,
            vec![false, false, true, false, false, false, true, true]
        );

        let counts = [0x8000_0001, 2, 3, 4, 5, 6, 7, 8];
        let applied = mask.apply_to_counts(&counts);
        assert_eq!(
            applied,
            vec![1, 2, 3 | ROI_BIT, 4, 5, 6, 7 | ROI_BIT, 8 | ROI_BIT]
        );

        let extracted = RoiMask::from_raw_words(&applied);
        assert_eq!(extracted, mask);

        assert_eq!(
            mask.apply_to_counts_at(5, &[10, 20, 30]),
            vec![10, 0x14 | ROI_BIT, 0x1E | ROI_BIT]
        );
        mask.set_range(usize::MAX, 5);
        mask.clear_range(2, usize::MAX);
        assert_eq!(mask.count_marked(), 0);
        assert_eq!(mask.apply_to_counts_at(usize::MAX, &[1, 2]), vec![1, 2]);

        mask.clear_all();
        assert_eq!(mask.count_marked(), 0);
    }

    #[test]
    fn spectrum_strips_and_restores_bit31_roi_flags() {
        let raw = [0x0000_000A, 0x8000_0014, 0x7FFF_FFFF, 0xFFFF_FFFF];
        let spectrum = Spectrum::from_raw_words(100, &raw);
        assert_eq!(spectrum.start_channel, 100);
        assert_eq!(spectrum.len(), 4);
        assert!(!spectrum.is_empty());
        assert_eq!(spectrum.counts, vec![10, 20, 0x7FFF_FFFF, 0x7FFF_FFFF]);
        assert_eq!(spectrum.roi_flags, vec![false, true, false, true]);
        assert_eq!(spectrum.live_time, None);
        assert_eq!(spectrum.real_time, None);
        assert_eq!(spectrum.with_roi_bits(), raw);
    }

    #[test]
    fn list_event_and_batch_preserve_raw_words_and_filetime() {
        let ev = ListEvent::from_raw(0x0001_0203);
        assert!(!ev.is_time_word());
        assert_eq!(ev.raw(), 0x0001_0203);
        assert_eq!(u32::from(ev), 0x0001_0203);

        let tw = ListEvent::from(0x8000_0042);
        assert!(tw.is_time_word());

        let batch = ListBatch::from_raw_words(&[0x0001_0203, 0x8000_0042], 8)
            .with_host_filetime(Some(0x01DB_0000_1234_5678));
        assert_eq!(batch.len(), 2);
        assert!(!batch.is_empty());
        assert_eq!(batch.bytes_read, 8);
        assert_eq!(batch.host_filetime, Some(0x01DB_0000_1234_5678));
        assert_eq!(batch.events, vec![ev, tw]);
    }

    #[test]
    fn calibration_evaluates_ascending_and_exports_descending() {
        let empty = Calibration::default();
        assert_eq!(empty.eval_kev(100.0_f64), 0.0_f64);
        assert_eq!(empty.coefficients_descending(), Vec::<f64>::new());

        let cal = Calibration {
            model: "Polynomial".to_owned(),
            coefficients: vec![0.12_f64, 0.183_1_f64, 1.2e-7_f64],
        };
        let ch = 1_000.0_f64;
        let expected = (1.2e-7_f64 * ch).mul_add(ch, 0.183_1_f64.mul_add(ch, 0.12_f64));
        assert!((cal.eval_kev(ch) - expected).abs() < 1e-12_f64);
        assert_eq!(
            cal.coefficients_descending(),
            vec![1.2e-7_f64, 0.183_1_f64, 0.12_f64]
        );
    }

    #[test]
    fn insight_waveform_len_helpers_work() {
        let empty = InsightWaveform::default();
        assert!(empty.is_empty());
        assert_eq!(empty.len(), 0);

        let wave = InsightWaveform {
            samples: vec![-100_i32, 0_i32, 512_i32],
            raw_words: vec![0xFFFF_FF9C, 0, 512],
        };
        assert!(!wave.is_empty());
        assert_eq!(wave.len(), 3);
    }

    #[cfg(feature = "ascii")]
    #[test]
    fn ortec_checksum_and_format_status_match_protocol_vectors() {
        assert_eq!(ortec_checksum("%000000"), 69);
        assert_eq!(format_status(0, 0), "%000000069");
        assert_eq!(format_status(0, 64), "%000064079");
        assert_eq!(format_status(129, 1), "%129001082");
        assert_eq!(format_status(130, 128), "%130128084");
        assert_eq!(format_status(131, 128), "%131128085");
        assert_eq!(format_status(131, 129), "%131129086");
        assert_eq!(format_status(131, 133), "%131133081");
        assert_eq!(format_status(131, 135), "%131135083");
    }

    #[cfg(feature = "ascii")]
    #[test]
    fn ascii_response_formats_wire_replies() {
        let ok = AsciiResponse::ok(Some("$C16384097".to_owned()));
        assert!(ok.is_ok());
        assert_eq!(ok.macro_code, 0);
        assert_eq!(ok.micro_code, 0);
        assert_eq!(ok.status, "%000000069");
        assert_eq!(ok.raw_wire(), "$C16384097\n%000000069\r");

        let ok_with_nl = AsciiResponse::ok(Some("$FTRUE\n".to_owned()));
        assert_eq!(ok_with_nl.raw_wire(), "$FTRUE\n%000000069\r");

        let err = AsciiResponse::error(131, 135);
        assert!(!err.is_ok());
        assert_eq!(err.data, None);
        assert_eq!(err.status, "%131135083");
        assert_eq!(err.raw_wire(), "%131135083\r");
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serde_round_trip_covers_acquisition_and_spectrum_types() {
        let rounded = RoundedOutcome::rounded(1.0_f64, 0.99998_f64);
        assert_eq!(
            serde_json::from_str::<RoundedOutcome<f64>>(&serde_json::to_string(&rounded).unwrap())
                .unwrap(),
            rounded
        );

        let policy = RetryPolicy::NonIdempotent;
        assert_eq!(
            serde_json::from_str::<RetryPolicy>(&serde_json::to_string(&policy).unwrap()).unwrap(),
            policy
        );

        let status = AcquisitionStatus {
            running: true,
            live_time: Duration::from_millis(1200),
            real_time: Duration::from_millis(1240),
            mode: AcquisitionMode::Pha,
            dead_time_pct: Some(3.225_f64),
        };
        assert_eq!(
            serde_json::from_str::<AcquisitionStatus>(&serde_json::to_string(&status).unwrap())
                .unwrap(),
            status
        );

        let hv = HighVoltageStatus {
            enabled: true,
            target_volts: 2500.0_f64,
            actual_volts: 2498.5_f64,
            polarity: Some(Polarity::Positive),
        };
        assert_eq!(
            serde_json::from_str::<HighVoltageStatus>(&serde_json::to_string(&hv).unwrap())
                .unwrap(),
            hv
        );

        let presets = Presets {
            live_time: Some(Duration::from_secs(60)),
            real_time: None,
        };
        assert_eq!(
            serde_json::from_str::<Presets>(&serde_json::to_string(&presets).unwrap()).unwrap(),
            presets
        );

        let stab = StabilizerStatus {
            gain: StabilizerWindow {
                enabled: true,
                center_channel: 4096,
                width_channels: 25,
            },
            zero: StabilizerWindow {
                enabled: false,
                center_channel: 40,
                width_channels: 8,
            },
        };
        assert_eq!(
            serde_json::from_str::<StabilizerStatus>(&serde_json::to_string(&stab).unwrap())
                .unwrap(),
            stab
        );

        let spectrum = Spectrum::from_raw_words(0, &[1, 2 | ROI_BIT]);
        assert_eq!(
            serde_json::from_str::<Spectrum>(&serde_json::to_string(&spectrum).unwrap()).unwrap(),
            spectrum
        );

        let batch = ListBatch::from_raw_words(&[0x0010, 0x8000_0001], 8)
            .with_host_filetime(Some(133_500_000_000_000_000));
        assert_eq!(
            serde_json::from_str::<ListBatch>(&serde_json::to_string(&batch).unwrap()).unwrap(),
            batch
        );

        let wave = InsightWaveform {
            samples: vec![-42_i32, 0_i32, 1_024_i32],
            raw_words: vec![0xFFFF_FFD6, 0, 1024],
        };
        assert_eq!(
            serde_json::from_str::<InsightWaveform>(&serde_json::to_string(&wave).unwrap())
                .unwrap(),
            wave
        );
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serde_round_trip_covers_telemetry_and_ascii_types() {
        let cal = Calibration {
            model: "Polynomial".to_owned(),
            coefficients: vec![0.12_f64, 0.183_1_f64, 1.2e-7_f64],
        };
        assert_eq!(
            serde_json::from_str::<Calibration>(&serde_json::to_string(&cal).unwrap()).unwrap(),
            cal
        );

        let dose = DoseCountRate {
            gamma: ChannelRate {
                count_rate_cps: 88.0_f64,
                dose_rate_usv_h: 0.15_f64,
            },
            neutron: Some(ChannelRate {
                count_rate_cps: 1.2_f64,
                dose_rate_usv_h: 0.02_f64,
            }),
        };
        assert_eq!(
            serde_json::from_str::<DoseCountRate>(&serde_json::to_string(&dose).unwrap()).unwrap(),
            dose
        );

        let telemetry = CrystalTelemetry {
            crystal_temp_c: Some(-185.0_f64),
            battery_pct: Some(88),
            gps: Some(GpsFix {
                latitude: 52.52_f64,
                longitude: 13.405_f64,
            }),
        };
        assert_eq!(
            serde_json::from_str::<CrystalTelemetry>(&serde_json::to_string(&telemetry).unwrap())
                .unwrap(),
            telemetry
        );

        let info = DeviceInfo {
            model: "Detective-X".to_owned(),
            serial: Some("DX-0042".to_owned()),
            firmware_version: Some("DETX-410".to_owned()),
            endpoint: Some("http://192.168.1.50".to_owned()),
        };
        assert_eq!(
            serde_json::from_str::<DeviceInfo>(&serde_json::to_string(&info).unwrap()).unwrap(),
            info
        );

        #[cfg(feature = "ascii")]
        {
            let ascii = AsciiResponse::ok(Some("$FDETX-410\n".to_owned()));
            assert_eq!(
                serde_json::from_str::<AsciiResponse>(&serde_json::to_string(&ascii).unwrap())
                    .unwrap(),
                ascii
            );
        }

        let mut roi_mask = RoiMask::new(16);
        roi_mask.set_range(2, 5);
        assert_eq!(
            serde_json::from_str::<RoiMask>(&serde_json::to_string(&roi_mask).unwrap()).unwrap(),
            roi_mask
        );
    }
}
