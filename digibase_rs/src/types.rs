//! Shared domain, readout, status, and CONNECTIONS-32 ASCII response types.
//!
//! These types are shared across the USB (`digiBASE` / `digiBASE-RH`), Ethernet
//! (`digiBASE-E`), and unified facade APIs.

#[cfg(feature = "serde")]
use std::fmt;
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

    /// Maps both `requested` and `applied` through `map_fn`, preserving the `rounded` flag.
    #[must_use]
    pub fn map<U, Func: FnMut(T) -> U>(self, mut map_fn: Func) -> RoundedOutcome<U> {
        RoundedOutcome {
            applied: map_fn(self.applied),
            requested: map_fn(self.requested),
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

/// Transport retry safety policy for wire commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum RetryPolicy {
    /// Safe to reconnect and re-transmit on transport timeout or broken pipe (read-only queries).
    Idempotent,
    /// Must never be re-transmitted once bytes have been sent (mutations, flash writes, FIFO reads).
    NonIdempotent,
}

/// Common acquisition modes supported by both USB `digiBASE` and Ethernet `digiBASE-E`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum AcquisitionMode {
    /// Time-stamped List Mode event streaming.
    List,
    /// Pulse-Height Analysis histogramming mode.
    Pha,
    /// Oscilloscope / `InSight` waveform sampling mode.
    Sample,
}

/// Acquisition modes supported by Ethernet `digiBASE-E`, including hardware test mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum EthernetAcquisitionMode {
    /// Time-stamped List Mode event streaming.
    List,
    /// Pulse-Height Analysis histogramming mode.
    Pha,
    /// Oscilloscope / `InSight` waveform sampling mode.
    Sample,
    /// Hardware diagnostic test mode (Ethernet `digiBASE-E` only).
    Test,
}

impl EthernetAcquisitionMode {
    /// Converts this mode into the cross-family [`AcquisitionMode`], returning `None` for [`Self::Test`].
    #[must_use]
    pub const fn as_common(self) -> Option<AcquisitionMode> {
        match self {
            Self::Pha => Some(AcquisitionMode::Pha),
            Self::List => Some(AcquisitionMode::List),
            Self::Sample => Some(AcquisitionMode::Sample),
            Self::Test => None,
        }
    }
}

impl From<AcquisitionMode> for EthernetAcquisitionMode {
    fn from(mode: AcquisitionMode) -> Self {
        match mode {
            AcquisitionMode::Pha => Self::Pha,
            AcquisitionMode::List => Self::List,
            AcquisitionMode::Sample => Self::Sample,
        }
    }
}

impl TryFrom<EthernetAcquisitionMode> for AcquisitionMode {
    type Error = EthernetAcquisitionMode;

    fn try_from(mode: EthernetAcquisitionMode) -> Result<Self, Self::Error> {
        mode.as_common().ok_or(mode)
    }
}

/// Live acquisition run state reported by the hardware.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum AcquisitionState {
    /// Acquisition is stopped / idle.
    #[default]
    Idle,
    /// Acquisition is actively running.
    Running,
}

/// Live acquisition status snapshot returned by the hardware.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AcquisitionStatus {
    /// `true` when an `InSight` waveform capture is ready to read.
    pub insight_ready: bool,
    /// `true` when the live-time preset is enabled.
    pub live_preset_enabled: bool,
    /// Elapsed live time reported by the MCA.
    pub live_time: Duration,
    /// `true` when the real-time preset is enabled.
    pub real_preset_enabled: bool,
    /// Elapsed real (true) time reported by the MCA.
    pub real_time: Duration,
    /// Current acquisition run state (`Idle` or `Running`).
    pub state: AcquisitionState,
}

impl AcquisitionStatus {
    /// Returns `true` when acquisition is currently active (`state == AcquisitionState::Running`).
    #[must_use]
    pub const fn is_running(self) -> bool {
        matches!(self.state, AcquisitionState::Running)
    }
}

#[cfg(feature = "serde")]
#[derive(serde::Deserialize)]
#[serde(field_identifier, rename_all = "snake_case")]
enum AcquisitionStatusField {
    InsightReady,
    LivePresetEnabled,
    LiveTime,
    RealPresetEnabled,
    RealTime,
    Running,
    #[serde(other)]
    Unknown,
}

#[cfg(feature = "serde")]
struct AcquisitionStatusVisitor;

#[cfg(feature = "serde")]
impl<'visit> serde::de::Visitor<'visit> for AcquisitionStatusVisitor {
    type Value = AcquisitionStatus;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("struct AcquisitionStatus")
    }

    fn visit_map<Map: serde::de::MapAccess<'visit>>(
        self,
        mut map: Map,
    ) -> Result<Self::Value, Map::Error> {
        let mut running = None;
        let mut live_time = None;
        let mut real_time = None;
        let mut live_preset_enabled = None;
        let mut real_preset_enabled = None;
        let mut insight_ready = None;

        while let Some(key) = map.next_key()? {
            match key {
                AcquisitionStatusField::Unknown => {
                    let _: serde::de::IgnoredAny = map.next_value()?;
                }
                AcquisitionStatusField::Running => {
                    set_unique_field(&mut running, map.next_value()?, "running")?;
                }
                AcquisitionStatusField::LiveTime => {
                    set_unique_field(&mut live_time, map.next_value()?, "live_time")?;
                }
                AcquisitionStatusField::RealTime => {
                    set_unique_field(&mut real_time, map.next_value()?, "real_time")?;
                }
                AcquisitionStatusField::LivePresetEnabled => {
                    set_unique_field(
                        &mut live_preset_enabled,
                        map.next_value()?,
                        "live_preset_enabled",
                    )?;
                }
                AcquisitionStatusField::RealPresetEnabled => {
                    set_unique_field(
                        &mut real_preset_enabled,
                        map.next_value()?,
                        "real_preset_enabled",
                    )?;
                }
                AcquisitionStatusField::InsightReady => {
                    set_unique_field(&mut insight_ready, map.next_value()?, "insight_ready")?;
                }
            }
        }

        let is_running = running.ok_or_else(|| serde::de::Error::missing_field("running"))?;
        Ok(AcquisitionStatus {
            insight_ready: insight_ready
                .ok_or_else(|| serde::de::Error::missing_field("insight_ready"))?,
            live_preset_enabled: live_preset_enabled
                .ok_or_else(|| serde::de::Error::missing_field("live_preset_enabled"))?,
            live_time: live_time.ok_or_else(|| serde::de::Error::missing_field("live_time"))?,
            real_preset_enabled: real_preset_enabled
                .ok_or_else(|| serde::de::Error::missing_field("real_preset_enabled"))?,
            real_time: real_time.ok_or_else(|| serde::de::Error::missing_field("real_time"))?,
            state: if is_running {
                AcquisitionState::Running
            } else {
                AcquisitionState::Idle
            },
        })
    }

    fn visit_seq<Seq: serde::de::SeqAccess<'visit>>(
        self,
        mut seq: Seq,
    ) -> Result<Self::Value, Seq::Error> {
        let is_running: bool = seq
            .next_element()?
            .ok_or_else(|| serde::de::Error::invalid_length(0, &self))?;
        let live_time = seq
            .next_element()?
            .ok_or_else(|| serde::de::Error::invalid_length(1, &self))?;
        let real_time = seq
            .next_element()?
            .ok_or_else(|| serde::de::Error::invalid_length(2, &self))?;
        let live_preset_enabled = seq
            .next_element()?
            .ok_or_else(|| serde::de::Error::invalid_length(3, &self))?;
        let real_preset_enabled = seq
            .next_element()?
            .ok_or_else(|| serde::de::Error::invalid_length(4, &self))?;
        let insight_ready = seq
            .next_element()?
            .ok_or_else(|| serde::de::Error::invalid_length(5, &self))?;
        Ok(AcquisitionStatus {
            insight_ready,
            live_preset_enabled,
            live_time,
            real_preset_enabled,
            real_time,
            state: if is_running {
                AcquisitionState::Running
            } else {
                AcquisitionState::Idle
            },
        })
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for AcquisitionStatus {
    fn serialize<Ser: serde::Serializer>(&self, serializer: Ser) -> Result<Ser::Ok, Ser::Error> {
        use serde::ser::SerializeStruct as _;

        let mut state = serializer.serialize_struct("AcquisitionStatus", 6)?;
        state.serialize_field("running", &self.is_running())?;
        state.serialize_field("live_time", &self.live_time)?;
        state.serialize_field("real_time", &self.real_time)?;
        state.serialize_field("live_preset_enabled", &self.live_preset_enabled)?;
        state.serialize_field("real_preset_enabled", &self.real_preset_enabled)?;
        state.serialize_field("insight_ready", &self.insight_ready)?;
        state.end()
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for AcquisitionStatus {
    fn deserialize<De: serde::Deserializer<'de>>(deserializer: De) -> Result<Self, De::Error> {
        const FIELDS: &[&str] = &[
            "running",
            "live_time",
            "real_time",
            "live_preset_enabled",
            "real_preset_enabled",
            "insight_ready",
        ];
        deserializer.deserialize_struct("AcquisitionStatus", FIELDS, AcquisitionStatusVisitor)
    }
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
/// On USB `digiBASE`/`digiBASE-RH`, ROIs are tracked host-side and overlaid onto
/// bit 31 ([`ROI_BIT`]) of each PHA channel word. On Ethernet `digiBASE-E`, bit 31
/// is stored directly in hardware spectrum memory.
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
            channels: words.iter().map(|&word| (word & ROI_BIT) != 0).collect(),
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
            counts,
            live_time: None,
            real_time: None,
            roi_flags,
            start_channel,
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

/// Raw 32-bit List Mode FIFO word returned by USB `digiBASE` or Ethernet `digiBASE-E`.
///
/// Both USB and Ethernet wire protocols stream packed 32-bit little-endian FIFO words directly
/// from the hardware, so [`ListEvent`] preserves the verbatim word while exposing bit-level
/// classification helpers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ListEvent {
    /// Raw 32-bit word read from the device's List Mode FIFO.
    pub raw: u32,
}

impl ListEvent {
    /// Bit 31 (`0x8000_0000`) marks a timestamp rollover/time word in ORTEC List Mode streams.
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
}

impl ListBatch {
    /// Builds a [`ListBatch`] from a slice of raw little-endian 32-bit FIFO words.
    #[must_use]
    pub fn from_raw_words(words: &[u32], bytes_read: usize) -> Self {
        Self {
            bytes_read,
            events: words.iter().copied().map(ListEvent::from_raw).collect(),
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
}

/// Decoded `InSight` / oscilloscope waveform capture.
///
/// On USB `digiBASE`/`digiBASE-RH`, each capture contains 256 sign-extended 23-bit signed ADC
/// samples (`-4_194_304..=4_194_303`) with bit 23 extracted into [`Self::markers`]. On Ethernet
/// `digiBASE-E`, each capture contains 1,024 samples.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct InsightWaveform {
    /// Per-sample trigger/ROI marker flags (bit 23 on USB).
    pub markers: Vec<bool>,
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

/// Identification metadata reported by a `digiBASE`, `digiBASE-RH`, or `digiBASE-E` unit.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DeviceInfo {
    /// Firmware or FPGA version string, if available.
    pub firmware_version: Option<String>,
    /// IEEE 6-byte MAC address (Ethernet `digiBASE-E` only).
    pub mac_address: Option<[u8; 6]>,
    /// Hardware model string (for example, `"digiBASE"`, `"digiBASE-RH"`, or `"DIGIBASEE"`).
    pub model: String,
    /// Device serial number, if available.
    pub serial: Option<String>,
}

/// Structured result of a CONNECTIONS-32 `send_ascii` command.
///
/// Protocol-level rejections (`%129`, `%130`, `%131`) are returned as `Ok(AsciiResponse)` with
/// `macro_code != 0`, whereas transport/I/O or unconfigured-FPGA errors return `Err(DigiBaseError)`.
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
    /// followed by `\r`-terminated `%MMmmmccc` status record).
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
            macro_code,
            micro_code,
            status: format_status(macro_code, micro_code),
        }
    }
}

/// Computes the ORTEC CONNECTIONS-32 8-bit wrapping checksum.
///
/// Sums every byte of `body` modulo `256`.
#[cfg(feature = "ascii")]
#[must_use]
pub fn ortec_checksum(body: &str) -> u8 {
    body.bytes().fold(0_u8, u8::wrapping_add)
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

#[cfg(feature = "serde")]
fn set_unique_field<T, Err: serde::de::Error>(
    slot: &mut Option<T>,
    value: T,
    name: &'static str,
) -> Result<(), Err> {
    if slot.is_some() {
        return Err(serde::de::Error::duplicate_field(name));
    }
    *slot = Some(value);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounded_outcome_helpers_work() {
        let exact = RoundedOutcome::exact(500.0_f64);
        assert_eq!(exact.requested, 500.0_f64);
        assert_eq!(exact.applied, 500.0_f64);
        assert!(!exact.is_rounded());
        assert_eq!(exact.into_applied(), 500.0_f64);

        let rounded = RoundedOutcome::rounded(500.4_f64, 500.0_f64);
        assert!(rounded.is_rounded());
        assert_eq!(rounded.requested, 500.4_f64);
        assert_eq!(rounded.applied, 500.0_f64);

        let mapped = RoundedOutcome::new(10_u32, 12_u32, true).map(|val| val * 2);
        assert_eq!(mapped, RoundedOutcome::new(20_u32, 24_u32, true));
    }

    #[test]
    fn acquisition_mode_conversions_handle_test_mode() {
        assert_eq!(
            EthernetAcquisitionMode::from(AcquisitionMode::Pha),
            EthernetAcquisitionMode::Pha
        );
        assert_eq!(
            EthernetAcquisitionMode::from(AcquisitionMode::List),
            EthernetAcquisitionMode::List
        );
        assert_eq!(
            EthernetAcquisitionMode::from(AcquisitionMode::Sample),
            EthernetAcquisitionMode::Sample
        );
        assert_eq!(
            AcquisitionMode::try_from(EthernetAcquisitionMode::List),
            Ok(AcquisitionMode::List)
        );
        assert_eq!(
            AcquisitionMode::try_from(EthernetAcquisitionMode::Test),
            Err(EthernetAcquisitionMode::Test)
        );
    }

    #[test]
    fn roi_mask_set_clear_bounds_and_bit31_overlay() {
        let mut mask = RoiMask::new(8);
        assert_eq!(mask.len(), 8);
        assert!(!mask.is_empty());
        assert_eq!(mask.count_marked(), 0);
        assert!(RoiMask::new(0).is_empty());

        // Set range with out-of-bounds clamping (should not panic).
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

        // Clear sub-range with clamping.
        mask.clear_range(3, 2);
        assert_eq!(
            mask.channels,
            vec![false, false, true, false, false, false, true, true]
        );

        // Apply to counts strips pre-existing bit 31 where mask is false and sets it where true.
        let counts = [0x8000_0001, 2, 3, 4, 5, 6, 7, 8];
        let applied = mask.apply_to_counts(&counts);
        assert_eq!(
            applied,
            vec![1, 2, 3 | ROI_BIT, 4, 5, 6, 7 | ROI_BIT, 8 | ROI_BIT,]
        );

        // Round-trip through from_raw_words.
        let extracted = RoiMask::from_raw_words(&applied);
        assert_eq!(extracted, mask);

        // Offset sub-range overlay and usize::MAX overflow safety.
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
    fn list_event_and_batch_preserve_raw_words_and_time_bit() {
        let ev = ListEvent::from_raw(0x0001_0203);
        assert!(!ev.is_time_word());
        assert_eq!(ev.raw(), 0x0001_0203);
        assert_eq!(u32::from(ev), 0x0001_0203);

        let tw = ListEvent::from(0x8000_0042);
        assert!(tw.is_time_word());

        let batch = ListBatch::from_raw_words(&[0x0001_0203, 0x8000_0042], 8);
        assert_eq!(batch.len(), 2);
        assert!(!batch.is_empty());
        assert_eq!(batch.bytes_read, 8);
        assert_eq!(batch.events, vec![ev, tw]);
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
    fn ascii_response_formats_ok_and_error_records() {
        let ok = AsciiResponse::ok(Some("$C01024094".to_owned()));
        assert!(ok.is_ok());
        assert_eq!(ok.macro_code, 0);
        assert_eq!(ok.micro_code, 0);
        assert_eq!(ok.status, "%000000069");
        assert_eq!(ok.raw_wire(), "$C01024094\n%000000069\r");

        let ok_with_nl = AsciiResponse::ok(Some("$FTRUE\n".to_owned()));
        assert_eq!(ok_with_nl.raw_wire(), "$FTRUE\n%000000069\r");

        let err = AsciiResponse::error(131, 135);
        assert!(!err.is_ok());
        assert_eq!(err.data, None);
        assert_eq!(err.status, "%131135083");
        assert_eq!(err.raw_wire(), "%131135083\r");
    }

    #[cfg(feature = "serde")]
    fn assert_json_round_trip<T>(value: &T)
    where
        T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + fmt::Debug,
    {
        let json = serde_json::to_string(value).unwrap();
        let decoded: T = serde_json::from_str(&json).unwrap();
        assert_eq!(&decoded, value);
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serde_round_trip_covers_all_shared_domain_types() {
        assert_json_round_trip(&RoundedOutcome::rounded(1.0_f64, 0.99998_f64));
        assert_json_round_trip(&RetryPolicy::NonIdempotent);
        assert_json_round_trip(&EthernetAcquisitionMode::Test);

        let status = AcquisitionStatus {
            state: AcquisitionState::Running,
            live_time: Duration::from_millis(1200),
            real_time: Duration::from_millis(1240),
            live_preset_enabled: true,
            real_preset_enabled: false,
            insight_ready: true,
        };
        assert!(status.is_running());
        assert_json_round_trip(&status);

        assert_json_round_trip(&HighVoltageStatus {
            enabled: true,
            target_volts: 850.0,
            actual_volts: 848.75,
            polarity: Some(Polarity::Positive),
        });
        assert_json_round_trip(&Presets {
            live_time: Some(Duration::from_secs(60)),
            real_time: None,
        });
        assert_json_round_trip(&StabilizerStatus {
            gain: StabilizerWindow {
                enabled: true,
                center_channel: 512,
                width_channels: 15,
            },
            zero: StabilizerWindow {
                enabled: false,
                center_channel: 20,
                width_channels: 5,
            },
        });
        assert_json_round_trip(&Spectrum::from_raw_words(0, &[1, 2 | ROI_BIT]));
        assert_json_round_trip(&ListBatch::from_raw_words(&[0x0010, 0x8000_0001], 8));
        assert_json_round_trip(&InsightWaveform {
            samples: vec![-42_i32, 0_i32, 1024_i32],
            markers: vec![false, true, false],
            raw_words: vec![0x007F_FFD6, 0x0080_0000, 0x0000_0400],
        });
        assert_json_round_trip(&DeviceInfo {
            model: "DIGIBASEE".to_owned(),
            serial: Some("12345".to_owned()),
            firmware_version: Some("DBAE-001".to_owned()),
            mac_address: Some([0x00, 0x11, 0x22, 0x33, 0x44, 0x55]),
        });
        #[cfg(feature = "ascii")]
        assert_json_round_trip(&AsciiResponse::ok(Some("$FDBAS-001\n".to_owned())));
    }

    #[cfg(feature = "serde")]
    #[test]
    fn acquisition_status_serde_preserves_legacy_wire_format() {
        let legacy_json = r#"{"running":true,"live_time":{"secs":5,"nanos":0},"real_time":{"secs":6,"nanos":0},"live_preset_enabled":true,"real_preset_enabled":false,"insight_ready":true}"#;
        let decoded: AcquisitionStatus = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(
            decoded,
            AcquisitionStatus {
                state: AcquisitionState::Running,
                live_time: Duration::from_secs(5),
                real_time: Duration::from_secs(6),
                live_preset_enabled: true,
                real_preset_enabled: false,
                insight_ready: true,
            }
        );

        let serialized = serde_json::to_string(&decoded).unwrap();
        assert_eq!(serialized, legacy_json);
        assert!(serialized.contains("\"running\":true"));
        assert!(!serialized.contains("\"state\""));

        let idle_decoded: AcquisitionStatus = serde_json::from_str(
            r#"{"insight_ready":false,"real_preset_enabled":true,"live_preset_enabled":false,"real_time":{"secs":2,"nanos":0},"live_time":{"secs":1,"nanos":0},"running":false}"#,
        )
        .unwrap();
        assert!(!idle_decoded.is_running());
        assert_eq!(idle_decoded.state, AcquisitionState::Idle);
    }
}
