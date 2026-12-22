//! Low-level `RaySID` BLE Transparent UART packet encoders, decoders, and checksums.

use uuid::{Uuid, uuid};

use crate::driver::DeviceError;

const CALIB_POLY_DEGREE: usize = 12;
const CALIB_POLY_TERMS: usize = CALIB_POLY_DEGREE + 1;

/// Nominal `RaySID` reference stabilization threshold (`Source.java:76`, `SpectrumUtils.java:362`).
pub const DEFAULT_CHANNEL_TH_AVG: f64 = 847.0_f64;
/// Upper clamp bound for `channelThAvg` preserving strictly ordered calibration knots across all ranges.
pub const MAX_CHANNEL_TH_AVG: f64 = 880.0_f64;
/// Maximum plausible single-acquisition uptime (`1` year in seconds); rejects uninitialized or corrupted tick words.
pub const MAX_PLAUSIBLE_UPTIME_SECS: f64 = 31_536_000.0_f64;
/// Maximum payload bytes in a TX2 packet (total framed length = `payload + 8 <= 255`).
pub const MAX_TX2_PAYLOAD_LEN: usize = 247;
/// Lower clamp bound for `channelThAvg` preserving strictly ordered calibration knots across all ranges.
pub const MIN_CHANNEL_TH_AVG: f64 = 660.0_f64;
/// Number of MCA channels in a `RaySID` spectrum (`1800`).
pub const NUM_CHANNELS: usize = 1800;
/// Minimum count-rate floor (`counts/s`) surfaced when `RaySID` asserts its radiation overload flag.
pub const OVERLOAD_MIN_CPS: f64 = 1_000_000.0_f64;
/// Minimum ambient dose-rate floor (`µSv/h`) surfaced when `RaySID` asserts its radiation overload flag.
pub const OVERLOAD_MIN_DOSE_USV_H: f64 = 100_000.0_f64;
/// Optional trailing frame delimiter byte emitted after `checksum3` by modern `RaySID` firmware.
pub const PACKET_DELIMITER: u8 = 0x55;
/// BLE GATT notify characteristic UUID (`RX` from peripheral).
pub const RX_UUID: Uuid = uuid!("49535343-1e4d-4bd9-ba61-23c647249616");
/// BLE Microchip Transparent UART service UUID.
pub const SERVICE_UUID: Uuid = uuid!("49535343-fe7d-4ae5-8fa9-9fafd205e455");
/// BLE GATT write characteristic UUID (`TX` to peripheral).
pub const TX_UUID: Uuid = uuid!("49535343-8841-43f4-a8d4-ecbe34729bb3");

/// Bitmask flags for `RaySID` alarm notification channels (`LED`, `Sound`, `Vibro`, `Ticks`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AlarmFlags(u8);

/// Per-alarm enable flag, notification channels, and threshold (`CPS` or `µR/h`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlarmConfig {
    /// Alarm enabled (`TX 0x17` for Alarm 1, `TX 0x18` for Alarm 2).
    pub enabled: bool,
    /// Alarm notification channel flags (`LED`, `Sound`, `Vibro`, `Ticks`).
    pub flags: AlarmFlags,
    /// Alarm threshold (`CPS` for Alarm 1 or `µR/h = 0.01 µSv/h` for Alarm 2; `0` = Dynamic).
    pub threshold: u16,
}

/// Decoded count-rate and dose-rate telemetry from a `0x17` packet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DecodedCps {
    /// Gamma count rate in `counts/s`.
    pub cps: f64,
    /// Ambient dose rate in `uSv/h`.
    pub dose_rate: f64,
    /// Whether the hardware radiation overload / saturation flag (`data[len - 4] > 1`) is active.
    pub overloaded: bool,
}

/// Decoded spectrum metadata from a `0x01` packet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DecodedMeta {
    /// Total accumulated gamma counts.
    pub counts: u32,
    /// Cumulative deposited energy register value.
    pub energy: u32,
    /// Counts above the upper energy threshold.
    pub high_energy_counts: u32,
    /// Acquisition uptime in seconds (`12 Hz` hardware ticks).
    pub uptime_secs: f64,
}

/// Decoded hardware settings snapshot from a `0x0A` packet (reply to `TX 1B 01`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodedSettings {
    /// Alarm 1 (CPS) configuration.
    pub alarm1: AlarmConfig,
    /// Alarm 2 (dose rate) configuration.
    pub alarm2: AlarmConfig,
    /// CPS/dose smoothing ("Sensitivity / Accuracy", `TX 0x39`).
    pub averaging_level: AveragingLevel,
    /// BLE connection / advertising interval mode (`TX 0x5C`).
    pub ble_mode: BleMode,
    /// Double-press button function (`TX 0x3A 02`).
    pub button_double: ButtonFunction,
    /// Single-press button function (`TX 0x3A 01`).
    pub button_single: ButtonFunction,
    /// Triple-press button function (`TX 0x3A 03`).
    pub button_triple: ButtonFunction,
    /// Active firmware operating mode (`3` = normal spectrum mode).
    pub current_mode: u8,
    /// Analog opamp gain / energy range (`TX 0x1E`).
    pub energy_range: EnergyRange,
    /// Count tick LED flash duration in `10 ms` UI units (`1..=20`, `TX 0x32`).
    pub led_flash_10ms: u16,
    /// Noise filter range (`20..=100`, default `30`, `TX 0x4B`).
    pub noise_filter_range: u8,
    /// Spectrum auto-reset mode (`TX 0x5A`).
    pub spectrum_auto_reset: SpectrumAutoReset,
    /// Spectrum transfer detalization (`TX 0x3F`).
    pub spectrum_detail: SpectrumDetail,
    /// Count tick configuration.
    pub ticks: TickConfig,
}

/// Decoded range of spectrum channels from a `0x30`..=`0x32` or `0x64`..=`0x93` packet.
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedSpectrumChunk {
    /// Ending channel index (exclusive) after decoding all deltas.
    pub end_ch: usize,
    /// First channel index (inclusive) covered by `values`.
    pub start_ch: usize,
    /// Expanded per-channel count values.
    pub values: Vec<f64>,
}

/// Decoded hardware status from a `0x02` packet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DecodedStatus {
    /// Battery charge percentage (`0..=100`).
    pub battery: u8,
    /// Whether at least one MCA channel counter has saturated.
    pub channel_full: bool,
    /// Temperature-compensated reference channel threshold (`700.0 + i16_le(frame[9..11]) / 100.0`, `Main.java:4485`).
    pub channel_th_avg: Option<f64>,
    /// Whether the battery is currently charging.
    pub charging: bool,
    /// Whether crystal temperature is within nominal operating bounds.
    pub temp_ok: bool,
    /// Internal temperature in degrees Celsius (`°C`).
    pub temperature: f64,
    /// Cumulative internal UART framing error counter.
    pub uart_errors: u16,
}

/// Decoded single-channel (or `div`-grouped) live count update from a `0x94`..=`0xAB` (`148..=171`) packet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SparseSpectrumEntry {
    /// Channel grouping width (`1`, `3`, or `9`).
    pub channel_div: usize,
    /// Unpacked per-channel count value (`unpack_value(raw) / channel_div`).
    pub scaled_value: f64,
    /// First channel index updated (`0..NUM_CHANNELS`).
    pub start_ch: usize,
}

/// Accumulates 1,800-channel spectrum chunks and metadata from `RaySID`.
#[derive(Debug, Clone)]
pub struct SpectrumAccumulator {
    /// Total accumulated counts from the latest metadata packet.
    pub counts: u32,
    /// Cumulative deposited energy register value.
    pub energy: u32,
    /// Counts above the upper energy threshold.
    pub high_energy_counts: u32,
    /// Full 1,800-channel spectrum buffer.
    pub spectrum: Vec<f64>,
    /// Accumulated acquisition uptime in seconds (`s`).
    pub uptime_secs: f64,
}

struct SpectrumDecodeState<'acc> {
    channel_div: usize,
    current_value: i32,
    pos: usize,
    values: &'acc mut Vec<f64>,
    x_pos: usize,
}

/// Count-tick enable, indicator, divider, and sound preset configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TickConfig {
    /// Sound buzzer on count ticks (`TX 0x03`).
    pub buzzer: bool,
    /// Master count ticks enable flag (`TX 0x15`).
    pub enabled: bool,
    /// Flash LED on count ticks (`TX 0x02`).
    pub led: bool,
    /// Count tick divider: 1 tick per `N` counts (`1..=250`, `TX 0x16`).
    pub scale: u8,
    /// Buzzer sound click preset (`TX 0x19`).
    pub sound_type: TickSoundType,
}

/// `RaySID` CPS/dose smoothing ("Sensitivity / Accuracy") preset (`TX 0x39`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum AveragingLevel {
    /// High sensitivity / low accuracy (`1`).
    HighSens = 1,
    /// Medium sensitivity / accuracy (`4`).
    Medium = 4,
    /// Low sensitivity / high accuracy (`16`).
    LowSens = 16,
    /// Deep smoothing / very high accuracy (`64`).
    VeryHighAcc = 64,
}

/// `RaySID` BLE advertising interval / power mode (`TX 0x5C`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum BleMode {
    /// Fast connection & longer range (`50 ms`).
    Fast = 1,
    /// Medium connection speed & distance (`150 ms`, default).
    Medium = 2,
    /// Slow connection & battery saving (`450 ms`).
    BatterySaving = 3,
}

/// `RaySID` physical button press action (`TX 0x3A`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ButtonFunction {
    /// No action (`0`).
    None = 0,
    /// Toggle count clicks sound (`1`).
    ClicksSound = 1,
    /// Toggle alarms on/off (`2`).
    AlarmsToggle = 2,
    /// Restart accumulated spectrum (`3`).
    RestartSpectrum = 3,
    /// Reboot BLE module (`4`).
    RebootBt = 4,
}

/// `RaySID` spectrum energy range presets (`TX 0x1E` to change range, `TX 0x10` to clear spectrum).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum EnergyRange {
    /// Low range (`25..1000 keV`).
    Low = 8,
    /// Mid range (`30..2000 keV`).
    Mid = 4,
    /// High range (`45..3500 keV`).
    High = 2,
}

/// `RaySID` spectrum auto-reset behavior (`TX 0x5A`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum SpectrumAutoReset {
    /// Disabled (`0`).
    Off = 0,
    /// Auto-reset enabled (`1`).
    On = 1,
    /// Auto-reset enabled with audible beep (`2`).
    OnWithBeep = 2,
}

/// `RaySID` spectrum channel resolution (`TX 0x3F`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum SpectrumDetail {
    /// Automatic resolution (`0`).
    Auto = 0,
    /// Full 1,800-channel resolution (`1`).
    Full1800 = 1,
    /// 600-channel resolution (`3`).
    Medium600 = 3,
    /// 200-channel resolution (`9`).
    Coarse200 = 9,
}

/// `RaySID` buzzer sound click preset (`TX 0x19 MSB LSB`, `0x0A` bytes `8..10` LE).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum TickSoundType {
    /// Sound click preset 1 (`1`).
    Type1 = 1,
    /// Sound click preset 2 (`2`).
    Type2 = 2,
    /// Sound click preset 3 (`3`, default).
    Type3 = 3,
    /// Sound click preset 4 (`4`).
    Type4 = 4,
    /// Sound click preset 5 (`5`).
    Type5 = 5,
    /// Sound click preset 6 (`11`).
    Type6 = 11,
    /// Sound click preset 7 (`12`).
    Type7 = 12,
    /// Sound click preset 8 (`13`).
    Type8 = 13,
    /// Sound click preset 9 (`14`).
    Type9 = 14,
    /// Sound click preset 10 (`15`).
    Type10 = 15,
}

impl AlarmFlags {
    /// LED alarm notification bit.
    pub const LED: u8 = 1 << 0;
    /// Audible buzzer alarm notification bit.
    pub const SOUND: u8 = 1 << 1;
    /// Geiger clicks alarm notification bit.
    pub const TICKS: u8 = 1 << 3;
    /// Vibration alarm notification bit.
    pub const VIBRO: u8 = 1 << 2;

    /// Constructs alarm flags from raw [`Self::LED`] / [`Self::SOUND`] / [`Self::VIBRO`] / [`Self::TICKS`] bits.
    #[must_use]
    pub const fn from_bits(bits: u8) -> Self {
        Self(bits & (Self::LED | Self::SOUND | Self::VIBRO | Self::TICKS))
    }

    /// Returns `true` if the Red LED indicator is enabled.
    #[must_use]
    pub const fn led(self) -> bool {
        (self.0 & Self::LED) != 0
    }

    const fn set_bit(&mut self, mask: u8, on: bool) {
        if on {
            self.0 |= mask;
        } else {
            self.0 &= !mask;
        }
    }

    /// Sets or clears the Red LED indicator flag.
    pub const fn set_led(&mut self, on: bool) {
        self.set_bit(Self::LED, on);
    }

    /// Sets or clears the audible buzzer indicator flag.
    pub const fn set_sound(&mut self, on: bool) {
        self.set_bit(Self::SOUND, on);
    }

    /// Sets or clears the Geiger clicks indicator flag.
    pub const fn set_ticks(&mut self, on: bool) {
        self.set_bit(Self::TICKS, on);
    }

    /// Sets or clears the vibration indicator flag.
    pub const fn set_vibro(&mut self, on: bool) {
        self.set_bit(Self::VIBRO, on);
    }

    /// Returns `true` if the buzzer sound indicator is enabled.
    #[must_use]
    pub const fn sound(self) -> bool {
        (self.0 & Self::SOUND) != 0
    }

    /// Returns `true` if the Geiger clicks indicator is enabled.
    #[must_use]
    pub const fn ticks(self) -> bool {
        (self.0 & Self::TICKS) != 0
    }

    /// Returns `true` if the vibration indicator is enabled.
    #[must_use]
    pub const fn vibro(self) -> bool {
        (self.0 & Self::VIBRO) != 0
    }
}

impl Default for DecodedSettings {
    fn default() -> Self {
        Self {
            alarm1: AlarmConfig {
                enabled: true,
                flags: AlarmFlags::from_bits(AlarmFlags::VIBRO),
                threshold: 50,
            },
            alarm2: AlarmConfig {
                enabled: true,
                flags: AlarmFlags::from_bits(
                    AlarmFlags::LED | AlarmFlags::SOUND | AlarmFlags::VIBRO | AlarmFlags::TICKS,
                ),
                threshold: 50,
            },
            averaging_level: AveragingLevel::Medium,
            ble_mode: BleMode::Medium,
            button_double: ButtonFunction::None,
            button_single: ButtonFunction::None,
            button_triple: ButtonFunction::None,
            current_mode: 3,
            energy_range: EnergyRange::Mid,
            led_flash_10ms: 2,
            noise_filter_range: 30,
            spectrum_auto_reset: SpectrumAutoReset::Off,
            spectrum_detail: SpectrumDetail::Auto,
            ticks: TickConfig {
                buzzer: true,
                enabled: true,
                led: true,
                scale: 20,
                sound_type: TickSoundType::Type3,
            },
        }
    }
}

impl AveragingLevel {
    /// Returns the canonical UI choice label.
    #[must_use]
    pub const fn as_setting_str(self) -> &'static str {
        match self {
            Self::HighSens => "High Sensitivity / Low Accuracy",
            Self::Medium => "Medium",
            Self::LowSens => "Low Sensitivity / High Accuracy",
            Self::VeryHighAcc => "Very High Accuracy (Deep Smoothing)",
        }
    }

    /// Parses a UI choice label into an [`AveragingLevel`].
    #[must_use]
    pub fn from_setting_str(label: &str) -> Option<Self> {
        match label {
            "High Sensitivity / Low Accuracy" => Some(Self::HighSens),
            "Medium" => Some(Self::Medium),
            "Low Sensitivity / High Accuracy" => Some(Self::LowSens),
            "Very High Accuracy (Deep Smoothing)" => Some(Self::VeryHighAcc),
            _ => None,
        }
    }

    /// Decodes the wire `averagingLevel` byte.
    #[must_use]
    pub const fn from_wire(wire: u8) -> Self {
        match wire {
            1 => Self::HighSens,
            16 => Self::LowSens,
            64 => Self::VeryHighAcc,
            _ => Self::Medium,
        }
    }
}

impl BleMode {
    /// Returns the canonical UI choice label.
    #[must_use]
    pub const fn as_setting_str(self) -> &'static str {
        match self {
            Self::Fast => "Fast / Long Range (50 ms)",
            Self::Medium => "Medium (150 ms)",
            Self::BatterySaving => "Battery Saving (450 ms)",
        }
    }

    /// Parses a UI choice label into a [`BleMode`].
    #[must_use]
    pub fn from_setting_str(label: &str) -> Option<Self> {
        match label {
            "Fast / Long Range (50 ms)" => Some(Self::Fast),
            "Medium (150 ms)" => Some(Self::Medium),
            "Battery Saving (450 ms)" => Some(Self::BatterySaving),
            _ => None,
        }
    }

    /// Decodes the wire `advertisingInterval` byte (`1..=3`).
    #[must_use]
    pub const fn from_wire(wire: u8) -> Self {
        match wire {
            1 => Self::Fast,
            3 => Self::BatterySaving,
            _ => Self::Medium,
        }
    }
}

impl ButtonFunction {
    /// Returns the canonical UI choice label.
    #[must_use]
    pub const fn as_setting_str(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::ClicksSound => "Clicks Sound On/Off",
            Self::AlarmsToggle => "Alarms On/Off",
            Self::RestartSpectrum => "Restart Spectrum",
            Self::RebootBt => "Reboot Bluetooth",
        }
    }

    /// Parses a UI choice label into a [`ButtonFunction`].
    #[must_use]
    pub fn from_setting_str(label: &str) -> Option<Self> {
        match label {
            "None" => Some(Self::None),
            "Clicks Sound On/Off" => Some(Self::ClicksSound),
            "Alarms On/Off" => Some(Self::AlarmsToggle),
            "Restart Spectrum" => Some(Self::RestartSpectrum),
            "Reboot Bluetooth" => Some(Self::RebootBt),
            _ => None,
        }
    }

    /// Decodes the wire button function byte (`0..=4`).
    #[must_use]
    pub const fn from_wire(wire: u8) -> Self {
        match wire {
            1 => Self::ClicksSound,
            2 => Self::AlarmsToggle,
            3 => Self::RestartSpectrum,
            4 => Self::RebootBt,
            _ => Self::None,
        }
    }
}

impl EnergyRange {
    /// Returns the canonical UI setting label matching `settings_schema`.
    #[must_use]
    pub const fn as_setting_str(self) -> &'static str {
        match self {
            Self::Low => "Low (25-1000 keV)",
            Self::Mid => "Mid (30-2000 keV)",
            Self::High => "High (45-3500 keV)",
        }
    }

    /// Parses a UI setting choice string into an [`EnergyRange`].
    #[must_use]
    pub fn from_setting_str(label: &str) -> Option<Self> {
        match label {
            "Low (25-1000 keV)" | "Low" => Some(Self::Low),
            "Mid (30-2000 keV)" | "Mid" => Some(Self::Mid),
            "High (45-3500 keV)" | "High (40-3500 keV)" | "High" => Some(Self::High),
            _ => None,
        }
    }

    /// Decodes the wire `opamp` byte (`8`=Low, `4`=Mid, `2`=High).
    #[must_use]
    pub const fn from_wire(wire: u8) -> Option<Self> {
        match wire {
            8 => Some(Self::Low),
            4 => Some(Self::Mid),
            2 => Some(Self::High),
            _ => None,
        }
    }
}

impl SpectrumAccumulator {
    /// Copies a decoded spectrum chunk into the corresponding channel slice of `self.spectrum`.
    pub fn insert(&mut self, chunk: &DecodedSpectrumChunk) {
        if (chunk.start_ch == 0 && chunk.end_ch == 0) || chunk.start_ch >= self.spectrum.len() {
            return;
        }
        let end = chunk.end_ch.min(self.spectrum.len());
        let len = end.saturating_sub(chunk.start_ch).min(chunk.values.len());
        if let (Some(dst), Some(src)) = (
            self.spectrum
                .get_mut(chunk.start_ch..chunk.start_ch.saturating_add(len)),
            chunk.values.get(..len),
        ) {
            dst.copy_from_slice(src);
        }
    }

    /// Applies sparse live channel updates (`148..=171` packets) into `self.spectrum`.
    pub fn insert_sparse(&mut self, entries: &[SparseSpectrumEntry]) {
        for entry in entries {
            if entry.channel_div > 0
                && let Some(end) = entry.start_ch.checked_add(entry.channel_div)
                && let Some(dst) = self.spectrum.get_mut(entry.start_ch..end)
            {
                dst.fill(entry.scaled_value);
            }
        }
    }

    /// Creates a zero-initialized 1,800-channel accumulator.
    #[must_use]
    pub fn new() -> Self {
        Self {
            counts: 0,
            energy: 0,
            high_energy_counts: 0,
            spectrum: vec![0.0_f64; NUM_CHANNELS],
            uptime_secs: 0.0_f64,
        }
    }

    /// Zeros all channel counts and metadata counters.
    pub fn reset(&mut self) {
        self.spectrum.fill(0.0_f64);
        self.counts = 0;
        self.uptime_secs = 0.0_f64;
        self.energy = 0;
        self.high_energy_counts = 0;
    }

    /// Updates total counts, uptime, and energy metadata from a decoded `0x01` packet,
    /// clearing stale spectrum bins when a device-initiated spectrum restart is detected.
    pub fn update_meta(&mut self, meta: &DecodedMeta) {
        if u64::from(meta.counts).saturating_mul(2) < u64::from(self.counts) {
            self.spectrum.fill(0.0_f64);
        }
        self.counts = meta.counts;
        self.uptime_secs = meta.uptime_secs;
        self.energy = meta.energy;
        self.high_energy_counts = meta.high_energy_counts;
    }
}

impl Default for SpectrumAccumulator {
    fn default() -> Self {
        Self::new()
    }
}

impl SpectrumAutoReset {
    /// Returns the canonical UI choice label.
    #[must_use]
    pub const fn as_setting_str(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::On => "On",
            Self::OnWithBeep => "On + Beep",
        }
    }

    /// Parses a UI choice label into a [`SpectrumAutoReset`].
    #[must_use]
    pub fn from_setting_str(label: &str) -> Option<Self> {
        match label {
            "Off" => Some(Self::Off),
            "On" => Some(Self::On),
            "On + Beep" => Some(Self::OnWithBeep),
            _ => None,
        }
    }

    /// Decodes the wire 2-bit `spectrumAutoReset` value.
    #[must_use]
    pub const fn from_wire(wire: u8) -> Self {
        match wire {
            1 => Self::On,
            2 => Self::OnWithBeep,
            _ => Self::Off,
        }
    }
}

impl SpectrumDecodeState<'_> {
    fn decode_12bit_deltas(&mut self, pkt: &[u8], point_amount: usize) -> Option<()> {
        let mut count = 0_usize;
        while count < point_amount {
            let b0 = *pkt.get(self.pos)?;
            let b1 = *pkt.get(self.pos.saturating_add(1))?;
            let mut diff1 = (i32::from(b0) << 4_i32) | (i32::from(b1) >> 4_i32);
            if diff1 >= 0x800_i32 {
                diff1 = diff1.saturating_sub(0x1000_i32);
            }
            self.push_delta(diff1)?;
            count = count.saturating_add(1);
            self.pos = self.pos.saturating_add(2);

            if count < point_amount {
                let prev = *pkt.get(self.pos.saturating_sub(1))?;
                let byte = *pkt.get(self.pos)?;
                let mut diff2 = ((i32::from(prev) & 0x0F_i32) << 8_i32) | i32::from(byte);
                if diff2 >= 0x800_i32 {
                    diff2 = diff2.saturating_sub(0x1000_i32);
                }
                self.push_delta(diff2)?;
                count = count.saturating_add(1);
                self.pos = self.pos.saturating_add(1);
            }
        }
        Some(())
    }

    fn decode_delta_block(
        &mut self,
        pkt: &[u8],
        point_type: u8,
        point_amount: usize,
    ) -> Option<()> {
        match point_type {
            0 => self.decode_nibble_deltas(pkt, point_amount),
            1 => {
                for _ in 0..point_amount {
                    let byte = *pkt.get(self.pos)?;
                    self.push_delta(i32::from(byte.cast_signed()))?;
                    self.pos = self.pos.saturating_add(1);
                }
                Some(())
            }
            2 => self.decode_12bit_deltas(pkt, point_amount),
            3 => {
                for _ in 0..point_amount {
                    let lo = *pkt.get(self.pos)?;
                    let hi = *pkt.get(self.pos.saturating_add(1))?;
                    let diff = i32::from(i16::from_le_bytes([lo, hi]));
                    self.push_delta(diff)?;
                    self.pos = self.pos.saturating_add(2);
                }
                Some(())
            }
            4 => {
                let b0 = *pkt.get(self.pos)?;
                let b1 = *pkt.get(self.pos.saturating_add(1))?;
                let b2 = *pkt.get(self.pos.saturating_add(2))?;
                let mut diff = i32::from(b2) | (i32::from(b1) << 8_i32) | (i32::from(b0) << 16_i32);
                if diff > 0x7F_FFFF_i32 {
                    diff = diff.saturating_sub(0x0100_0000_i32);
                }
                self.push_delta(diff)?;
                self.pos = self.pos.saturating_add(3);
                Some(())
            }
            _ => None,
        }
    }

    fn decode_nibble_deltas(&mut self, pkt: &[u8], point_amount: usize) -> Option<()> {
        let mut count = 0_usize;
        while count < point_amount {
            let byte = *pkt.get(self.pos)?;
            let hi_nibble = i32::from(byte >> 4_u8);
            let diff1 = if hi_nibble > 7_i32 {
                hi_nibble.saturating_sub(16_i32)
            } else {
                hi_nibble
            };
            self.push_delta(diff1)?;
            count = count.saturating_add(1);

            if count < point_amount {
                let lo_nibble = i32::from(byte & 0x0F_u8);
                let diff2 = if lo_nibble > 7_i32 {
                    lo_nibble.saturating_sub(16_i32)
                } else {
                    lo_nibble
                };
                self.push_delta(diff2)?;
                count = count.saturating_add(1);
            }
            self.pos = self.pos.saturating_add(1);
        }
        Some(())
    }

    fn push_delta(&mut self, diff: i32) -> Option<()> {
        self.current_value = self.current_value.checked_add(diff)?;
        self.push_div();
        Some(())
    }

    fn push_div(&mut self) {
        let scaled = (f64::from(self.current_value) / usize_to_f64(self.channel_div)).max(0.0_f64);
        for _ in 0..self.channel_div {
            if self.x_pos < NUM_CHANNELS {
                self.values.push(scaled);
            }
            self.x_pos = self.x_pos.saturating_add(1);
        }
    }
}

impl SpectrumDetail {
    /// Returns the canonical UI choice label.
    #[must_use]
    pub const fn as_setting_str(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Full1800 => "1800 ch (Full)",
            Self::Medium600 => "600 ch (Medium)",
            Self::Coarse200 => "200 ch (Coarse)",
        }
    }

    /// Parses a UI choice label into a [`SpectrumDetail`].
    #[must_use]
    pub fn from_setting_str(label: &str) -> Option<Self> {
        match label {
            "Auto" => Some(Self::Auto),
            "1800 ch (Full)" => Some(Self::Full1800),
            "600 ch (Medium)" => Some(Self::Medium600),
            "200 ch (Coarse)" => Some(Self::Coarse200),
            _ => None,
        }
    }

    /// Decodes the wire `spectrumDetalization` byte.
    #[must_use]
    pub const fn from_wire(wire: u8) -> Self {
        match wire {
            1 => Self::Full1800,
            3 => Self::Medium600,
            9 => Self::Coarse200,
            _ => Self::Auto,
        }
    }
}

impl TickSoundType {
    /// Ordered list of all 10 official `RaySID` click sound presets.
    pub const ALL: [Self; 10] = [
        Self::Type1,
        Self::Type2,
        Self::Type3,
        Self::Type4,
        Self::Type5,
        Self::Type6,
        Self::Type7,
        Self::Type8,
        Self::Type9,
        Self::Type10,
    ];

    /// Returns the canonical UI choice label matching the official `RaySID` app.
    #[must_use]
    pub const fn as_setting_str(self) -> &'static str {
        match self {
            Self::Type1 => "Type 1",
            Self::Type2 => "Type 2",
            Self::Type3 => "Type 3",
            Self::Type4 => "Type 4",
            Self::Type5 => "Type 5",
            Self::Type6 => "Type 6",
            Self::Type7 => "Type 7",
            Self::Type8 => "Type 8",
            Self::Type9 => "Type 9",
            Self::Type10 => "Type 10",
        }
    }

    /// Parses a UI choice label into a [`TickSoundType`].
    #[must_use]
    pub fn from_setting_str(label: &str) -> Option<Self> {
        match label {
            "Type 1" => Some(Self::Type1),
            "Type 2" => Some(Self::Type2),
            "Type 3" => Some(Self::Type3),
            "Type 4" => Some(Self::Type4),
            "Type 5" => Some(Self::Type5),
            "Type 6" => Some(Self::Type6),
            "Type 7" => Some(Self::Type7),
            "Type 8" => Some(Self::Type8),
            "Type 9" => Some(Self::Type9),
            "Type 10" => Some(Self::Type10),
            _ => None,
        }
    }

    /// Decodes the 16-bit wire `tick_length` preset (`1..=5`, `11..=15`).
    #[must_use]
    pub const fn from_wire(wire: u16) -> Self {
        match wire {
            1 => Self::Type1,
            2 => Self::Type2,
            4 => Self::Type4,
            5 => Self::Type5,
            11 => Self::Type6,
            12 => Self::Type7,
            13 => Self::Type8,
            14 => Self::Type9,
            15 => Self::Type10,
            _ => Self::Type3,
        }
    }
}

fn usize_to_f64(value: usize) -> f64 {
    f64::from(u32::try_from(value).unwrap_or(u32::MAX))
}

/// Builds a keepalive and active-tab ping command (`0x12`).
#[must_use]
pub fn build_ping_packet(active_tab: u8, unix_secs: u32) -> Vec<u8> {
    let mut data = Vec::with_capacity(6);
    data.push(0x12);
    data.push(active_tab);
    data.extend_from_slice(&unix_secs.to_be_bytes());
    data
}

/// Builds a persistent energy-range selection command (`0x1E`, also clears the device spectrum).
#[must_use]
pub const fn build_energy_range_packet(range: EnergyRange) -> [u8; 2] {
    [0x1E, range as u8]
}

/// Builds a spectrum clear command (`0x10`) for the specified [`EnergyRange`].
#[must_use]
pub const fn build_reset_packet(range: EnergyRange) -> [u8; 2] {
    [0x10, range as u8]
}

/// Builds a settings read request (`1B 01` → RX `0x0A`).
#[must_use]
pub const fn build_request_settings_packet() -> [u8; 2] {
    [0x1B, 0x01]
}

/// Builds a factory-reset-settings command (`0x0F 0x00`).
#[must_use]
pub const fn build_factory_reset_settings_packet() -> [u8; 2] {
    [0x0F, 0x00]
}

/// Builds a single-byte boolean command (`[opcode, 0|1]`).
#[must_use]
pub const fn build_bool_command(opcode: u8, on: bool) -> [u8; 2] {
    [opcode, if on { 1 } else { 0 }]
}

/// Builds a count ticks scale / divider command (`0x16`, clamped to `1..=250`).
#[must_use]
pub const fn build_ticks_scale_packet(scale: u8) -> [u8; 2] {
    let clamped = if scale < 1 {
        1
    } else if scale > 250 {
        250
    } else {
        scale
    };
    [0x16, clamped]
}

/// Builds a buzzer sound click type command (`0x19 MSB LSB`).
#[must_use]
pub const fn build_tick_sound_type_packet(kind: TickSoundType) -> [u8; 3] {
    let [msb, lsb] = (kind as u16).to_be_bytes();
    [0x19, msb, lsb]
}

/// Builds an LED flash duration command (`0x32 MSB LSB`, units of `10 ms`).
#[must_use]
pub const fn build_led_flash_duration_packet(units_10ms: u16) -> [u8; 3] {
    let [msb, lsb] = units_10ms.to_be_bytes();
    [0x32, msb, lsb]
}

/// Builds an Alarm 1 (CPS) threshold command (`0x13 MSB LSB`; `0` = Dynamic).
#[must_use]
pub const fn build_alarm1_level_packet(cps: u16) -> [u8; 3] {
    let [msb, lsb] = cps.to_be_bytes();
    [0x13, msb, lsb]
}

/// Builds an Alarm 2 (dose rate in `µR/h` = `0.01 µSv/h`) threshold command (`0x14 MSB LSB`; `0` = Dynamic).
#[must_use]
pub const fn build_alarm2_level_packet(ur_h: u16) -> [u8; 3] {
    let [msb, lsb] = ur_h.to_be_bytes();
    [0x14, msb, lsb]
}

/// Builds a CPS/dose smoothing ("Sensitivity / Accuracy") command (`0x39`).
#[must_use]
pub const fn build_averaging_level_packet(level: AveragingLevel) -> [u8; 2] {
    [0x39, level as u8]
}

/// Builds a spectrum detalization command (`0x3F`).
#[must_use]
pub const fn build_spectrum_detail_packet(detail: SpectrumDetail) -> [u8; 2] {
    [0x3F, detail as u8]
}

/// Builds a spectrum auto-reset mode command (`0x5A`).
#[must_use]
pub const fn build_spectrum_auto_reset_packet(mode: SpectrumAutoReset) -> [u8; 2] {
    [0x5A, mode as u8]
}

/// Builds a noise filter range command (`0x4B`, clamped to `20..=100`).
#[must_use]
pub const fn build_noise_filter_packet(range: u8) -> [u8; 2] {
    let clamped = if range < 20 {
        20
    } else if range > 100 {
        100
    } else {
        range
    };
    [0x4B, clamped]
}

/// Builds a BLE advertising / connection mode command (`0x5C`).
#[must_use]
pub const fn build_ble_mode_packet(mode: BleMode) -> [u8; 2] {
    [0x5C, mode as u8]
}

/// Builds a physical button mapping command (`0x3A [which=1|2|3] [func=0..=4]`).
#[must_use]
pub const fn build_button_function_packet(press_count: u8, func: ButtonFunction) -> [u8; 3] {
    let which = if press_count < 1 {
        1
    } else if press_count > 3 {
        3
    } else {
        press_count
    };
    [0x3A, which, func as u8]
}

/// Builds a reset-accumulated-dose command (`0x41`).
#[must_use]
pub const fn build_reset_dose_packet() -> [u8; 1] {
    [0x41]
}

/// Builds the official 1-byte full-spectrum sync request (`0x3E`, `Tab2.java:4317`).
#[must_use]
pub const fn build_spectrum_request_full() -> [u8; 1] {
    [0x3E]
}

/// Builds a legacy 5-byte spectrum range request (`0x3E`, inclusive `start_ch..=end_ch`).
#[must_use]
pub fn build_spectrum_request(start_ch: u16, end_ch: u16) -> Vec<u8> {
    let end_excl = end_ch.saturating_add(1);
    let mut data = Vec::with_capacity(5);
    data.push(0x3E);
    data.extend_from_slice(&start_ch.to_be_bytes());
    data.extend_from_slice(&end_excl.to_be_bytes());
    data
}

/// Builds a TX2-framed `RaySID` command packet (`[0xFF][crc2][0xEE][crc1: u32 BE][data...][total_len: u8]`).
///
/// # Errors
///
/// Returns [`DeviceError::Protocol`] if `data.len() > MAX_TX2_PAYLOAD_LEN` (`247` bytes).
pub fn build_tx2_packet(data: &[u8]) -> Result<Vec<u8>, DeviceError> {
    if data.len() > MAX_TX2_PAYLOAD_LEN {
        return Err(DeviceError::Protocol(format!(
            "TX2 payload length {} exceeds maximum {MAX_TX2_PAYLOAD_LEN}",
            data.len()
        )));
    }
    let crc1 = calculate_array_crc(data);
    let inner_len = data.len().saturating_add(5);
    let mut inner = Vec::with_capacity(inner_len);
    inner.push(0xEE);
    inner.extend_from_slice(&crc1.to_be_bytes());
    inner.extend_from_slice(data);

    let chk2 = crc2(&inner);
    let total_len = inner_len.saturating_add(3);
    let total_len_u8 = u8::try_from(total_len).map_err(|err| {
        DeviceError::Protocol(format!("TX2 packet length {total_len} exceeds u8: {err}"))
    })?;

    let mut pkt = Vec::with_capacity(total_len);
    pkt.push(0xFF);
    pkt.push(chk2);
    pkt.extend_from_slice(&inner);
    pkt.push(total_len_u8);
    Ok(pkt)
}

fn calculate_array_crc(data: &[u8]) -> u32 {
    let mut crc = 0_u32;
    for chunk in data.chunks(4) {
        let mut word = 0_u32;
        for (byte_idx, &byte) in chunk.iter().enumerate() {
            let shift = u32::try_from(byte_idx.saturating_mul(8)).unwrap_or(0_u32);
            word |= u32::from(byte) << shift;
        }
        crc = crc.wrapping_add(word);
    }
    crc
}

/// Computes the 24-bit XOR checksum over 3-byte big-endian words used by `RaySID` RX frames.
#[must_use]
pub fn checksum_decode(data: &[u8]) -> u32 {
    let mut out = 0_u32;
    for chunk in data.chunks(3) {
        let b0 = chunk.first().copied().map_or(0_u32, u32::from);
        let b1 = chunk.get(1).copied().map_or(0_u32, u32::from);
        let b2 = chunk.get(2).copied().map_or(0_u32, u32::from);
        out ^= (b0 << 16_u32) | (b1 << 8_u32) | b2;
    }
    out & 0x00FF_FFFF
}

fn crc2(data: &[u8]) -> u8 {
    data.iter().fold(0_u8, |acc, &byte| acc ^ byte)
}

/// Returns `true` if `pkt_type` (`frame[1]`) is a known `RaySID` firmware RX packet opcode.
#[must_use]
pub const fn is_known_rx_packet_type(pkt_type: u8) -> bool {
    matches!(
        pkt_type,
        0x01..=0x03
            | 0x05..=0x0A
            | 0x0E
            | 0x0F
            | 0x11..=0x23
            | 0x25..=0x2D
            | 0x30..=0x32
            | 0x34
            | 0x54..=0x5C
            | 0x60
            | 0x64..=0xAB
    )
}

fn strip_optional_delimiter(packet: &[u8]) -> Option<&[u8]> {
    let first = *packet.first()?;
    if packet.len() < 4 {
        return None;
    }
    let expected_len = if first == 0 { 256 } else { usize::from(first) };
    if expected_len < 4 {
        return None;
    }
    if packet.len() == expected_len {
        Some(packet)
    } else if packet.len() == expected_len.saturating_add(1)
        && packet.get(expected_len).copied() == Some(PACKET_DELIMITER)
    {
        packet.get(..expected_len)
    } else {
        None
    }
}

/// Verifies the 24-bit `checksum3` stored little-endian in the final 3 bytes of a `RaySID` RX frame.
///
/// Accepts either an exact `L`-byte frame (`L == packet[0]`, or `256` when `0`) or an `L + 1`-byte
/// slice that still includes the trailing `0x55` [`PACKET_DELIMITER`].
#[must_use]
pub fn verify_packet_checksum(packet: &[u8]) -> bool {
    let Some(frame) = strip_optional_delimiter(packet) else {
        return false;
    };
    let Some(split_pos) = frame.len().checked_sub(3) else {
        return false;
    };
    let Some((payload, chk)) = frame.split_at_checked(split_pos) else {
        return false;
    };
    let Some((&[c0, c1, c2], _)) = chk.split_first_chunk::<3>() else {
        return false;
    };
    let calc = checksum_decode(payload);
    let expected = u32::from(c0) | (u32::from(c1) << 8_u32) | (u32::from(c2) << 16_u32);
    calc > 0 && calc == expected
}

/// Decodes a `0x17` CPS and dose-rate packet, surfacing high saturation values when overloaded (`frame[len - 4] > 1`).
#[must_use]
pub fn decode_cps_packet(data: &[u8]) -> Option<DecodedCps> {
    let frame = strip_optional_delimiter(data).unwrap_or(data);
    if frame.len() < 8 {
        return None;
    }
    let overload_idx = frame.len().saturating_sub(4);
    let overloaded = frame.len() >= 18 && frame.get(overload_idx).copied().unwrap_or(0) > 1;

    let mut cps = None;
    let mut dose = None;
    let sets = if frame.len() > 20 { 12_usize } else { 2_usize };
    let entries_end = if frame.len() >= 18 {
        overload_idx
    } else {
        frame.len()
    };

    for set_idx in 0..sets {
        let base = set_idx.saturating_mul(3).saturating_add(2);
        if base.saturating_add(2) >= entries_end {
            break;
        }
        let dtype = *frame.get(base)?;
        let lo = *frame.get(base.saturating_add(1))?;
        let hi = *frame.get(base.saturating_add(2))?;
        let raw_u16 = u16::from_le_bytes([lo, hi]);
        let value = unpack_value(raw_u16) / 600.0_f64;
        if dtype == 0 {
            cps = Some(value);
        } else if dtype == 1 {
            dose = Some(value * 10.0_f64 / 1000.0_f64);
        }
    }

    if overloaded {
        let sat_cps = cps.unwrap_or(0.0_f64).max(OVERLOAD_MIN_CPS);
        let sat_dose = dose.unwrap_or(0.0_f64).max(OVERLOAD_MIN_DOSE_USV_H);
        return Some(DecodedCps {
            cps: sat_cps,
            dose_rate: sat_dose,
            overloaded: true,
        });
    }

    Some(DecodedCps {
        cps: cps?,
        dose_rate: dose?,
        overloaded: false,
    })
}

/// Decodes a `0x01` spectrum metadata packet.
#[must_use]
pub fn decode_meta_packet(data: &[u8]) -> Option<DecodedMeta> {
    let frame = strip_optional_delimiter(data).unwrap_or(data);
    let (_, rest) = frame.split_at_checked(2)?;
    let (&counts_bytes, rest) = rest.split_first_chunk::<4>()?;
    let (&uptime_bytes, rest) = rest.split_first_chunk::<4>()?;
    let (&energy_bytes, rest) = rest.split_first_chunk::<4>()?;
    let (&he_bytes, _) = rest.split_first_chunk::<3>()?;

    let counts = u32::from_le_bytes(counts_bytes);
    let uptime_raw = u32::from_le_bytes(uptime_bytes);
    // NOTE: RaySID firmware increments the uptime counter at 12 Hz.
    let uptime_secs = f64::from(uptime_raw) / 12.0_f64;
    if !uptime_secs.is_finite() || !(0.0_f64..=MAX_PLAUSIBLE_UPTIME_SECS).contains(&uptime_secs) {
        return None;
    }
    let energy = u32::from_le_bytes(energy_bytes);
    let high_energy_counts = u32::from(he_bytes[0])
        | (u32::from(he_bytes[1]) << 8_u32)
        | (u32::from(he_bytes[2]) << 16_u32);

    Some(DecodedMeta {
        counts,
        energy,
        high_energy_counts,
        uptime_secs,
    })
}

/// Decodes a `0x30`, `0x31`, or `0x32` delta-compressed spectrum chunk packet.
#[must_use]
pub fn decode_spectrum_packet(data: &[u8]) -> Option<DecodedSpectrumChunk> {
    let first = *data.first()?;
    if data.len() < 7 {
        return None;
    }
    let pkt = strip_optional_delimiter(data).unwrap_or_else(|| {
        let total_bytes = if first == 0 { 256 } else { usize::from(first) };
        if total_bytes >= 7 && data.len() > total_bytes {
            data.get(..total_bytes).unwrap_or(data)
        } else {
            data
        }
    });
    let (&[_, opcode, start0, start1, val0, val1, val2], _) = pkt.split_first_chunk::<7>()?;

    let channel_div: usize = match opcode {
        0x30 => 1,
        0x31 => 3,
        0x32 => 9,
        _ => return None,
    };

    let start_ch = usize::from(u16::from_le_bytes([start0, start1]));
    let mut initial_value: i32 =
        i32::from(val0) | (i32::from(val1) << 8_i32) | (i32::from(val2) << 16_i32);
    if initial_value > 0x7F_FFFF_i32 {
        initial_value = initial_value.saturating_sub(0x0100_0000_i32);
    }

    if start_ch >= NUM_CHANNELS {
        return None;
    }
    let mut values = Vec::new();
    let mut state = SpectrumDecodeState {
        channel_div,
        current_value: initial_value,
        pos: 7,
        values: &mut values,
        x_pos: start_ch,
    };
    state.push_div();

    // Exclude trailing 3-byte checksum before delta decoding, and stop when fewer than 2 bytes
    // remain (`pos < pkt.len() - 4`, matching `Main.java` `while (i11 < bArr.length - 4)`) so a
    // trailing 1-byte pad before the checksum is never misinterpreted as a 24-bit delta header.
    let body_end = pkt.len().saturating_sub(3).max(7);
    let body = pkt.get(..body_end)?;

    while state.pos.saturating_add(1) < body.len() {
        let header = *body.get(state.pos)?;
        state.pos = state.pos.saturating_add(1);

        let (point_type, point_amount) = if header == 0 {
            (4_u8, 1_usize)
        } else {
            let raw_amount = usize::from(header & 0x3F_u8);
            // Bottom 6 bits encode 1..=63, with 0 meaning 64 (`API.md` §4.4.2).
            let amount = if raw_amount == 0 { 64 } else { raw_amount };
            (header >> 6_u8, amount)
        };

        if state
            .decode_delta_block(body, point_type, point_amount)
            .is_none()
        {
            break;
        }
    }

    let end_ch = state.x_pos.min(NUM_CHANNELS);
    if values.is_empty() {
        return None;
    }
    Some(DecodedSpectrumChunk {
        end_ch,
        start_ch,
        values,
    })
}

fn push_linear_points(
    values: &mut Vec<f64>,
    cur_ch: &mut usize,
    raw: u16,
    channel_div: usize,
) -> bool {
    let scaled = (unpack_value(raw) / usize_to_f64(channel_div)).max(0.0_f64);
    for _ in 0..channel_div {
        if *cur_ch >= NUM_CHANNELS {
            return false;
        }
        values.push(scaled);
        *cur_ch = cur_ch.saturating_add(1);
    }
    true
}

fn decode_linear_sync_point_pair(
    pkt: &[u8],
    pos: &mut usize,
    body_end: usize,
    point_size: u8,
    channel_div: usize,
    values: &mut Vec<f64>,
    cur_ch: &mut usize,
) -> bool {
    match point_size {
        0 => {
            let Some(&byte) = pkt.get(*pos) else {
                return false;
            };
            *pos = pos.saturating_add(1);
            push_linear_points(values, cur_ch, u16::from(byte >> 4_u8), channel_div)
                && push_linear_points(values, cur_ch, u16::from(byte & 0x0F_u8), channel_div)
        }
        1 => {
            let Some(&byte) = pkt.get(*pos) else {
                return false;
            };
            *pos = pos.saturating_add(1);
            push_linear_points(values, cur_ch, u16::from(byte), channel_div)
        }
        2 => {
            if pos.saturating_add(2) >= body_end {
                return false;
            }
            let (Some(&b0), Some(&b1), Some(&b2)) = (
                pkt.get(*pos),
                pkt.get(pos.saturating_add(1)),
                pkt.get(pos.saturating_add(2)),
            ) else {
                return false;
            };
            *pos = pos.saturating_add(3);
            let raw1 = (u16::from(b0) << 4_u16) | u16::from(b2 >> 4_u8);
            let raw2 = (u16::from(b1) << 4_u16) | u16::from(b2 & 0x0F_u8);
            push_linear_points(values, cur_ch, raw1, channel_div)
                && push_linear_points(values, cur_ch, raw2, channel_div)
        }
        _ => {
            if pos.saturating_add(1) >= body_end {
                return false;
            }
            let (Some(&hi), Some(&lo)) = (pkt.get(*pos), pkt.get(pos.saturating_add(1))) else {
                return false;
            };
            *pos = pos.saturating_add(2);
            push_linear_points(values, cur_ch, u16::from_be_bytes([hi, lo]), channel_div)
        }
    }
}

/// Decodes a `100..=147` (`0x64..=0x93`) packed linear spectrum sync packet (`Main.java:4200-4366`).
#[must_use]
pub fn decode_linear_sync_spectrum_packet(data: &[u8]) -> Option<DecodedSpectrumChunk> {
    let pkt = strip_optional_delimiter(data).unwrap_or(data);
    if pkt.len() < 6 {
        return None;
    }
    let opcode = *pkt.get(1)?;
    let (channel_div, offset) = match opcode {
        100..=115 => (1_usize, opcode.saturating_sub(100)),
        116..=131 => (3_usize, opcode.saturating_sub(116)),
        132..=147 => (9_usize, opcode.saturating_sub(132)),
        _ => return None,
    };
    let coord_size = offset / 4;
    let point_size = offset % 4;
    let body_end = pkt.len().saturating_sub(3);

    let (start_ch, mut pos) = if coord_size == 1 {
        if body_end < 4 {
            return None;
        }
        (
            usize::from(u16::from_le_bytes([*pkt.get(2)?, *pkt.get(3)?])),
            4_usize,
        )
    } else {
        if body_end < 3 {
            return None;
        }
        (usize::from(*pkt.get(2)?).saturating_mul(9), 3_usize)
    };
    if start_ch >= NUM_CHANNELS {
        return None;
    }

    let mut values = Vec::new();
    let mut cur_ch = start_ch;
    while pos < body_end
        && cur_ch < NUM_CHANNELS
        && decode_linear_sync_point_pair(
            pkt,
            &mut pos,
            body_end,
            point_size,
            channel_div,
            &mut values,
            &mut cur_ch,
        )
    {}

    if values.is_empty() {
        return None;
    }
    Some(DecodedSpectrumChunk {
        end_ch: cur_ch,
        start_ch,
        values,
    })
}

/// Decodes a `148..=171` (`0x94..=0xAB`) live single-channel sparse spectrum update packet (`Main.java:4368-4441`).
#[must_use]
pub fn decode_sparse_channel_spectrum_packet(data: &[u8]) -> Option<Vec<SparseSpectrumEntry>> {
    let pkt = strip_optional_delimiter(data).unwrap_or(data);
    if pkt.len() < 6 {
        return None;
    }
    let opcode = *pkt.get(1)?;
    let (channel_div, offset) = match opcode {
        148..=155 => (1_usize, opcode.saturating_sub(148)),
        156..=163 => (3_usize, opcode.saturating_sub(156)),
        164..=171 => (9_usize, opcode.saturating_sub(164)),
        _ => return None,
    };
    let coord_size = offset / 2;
    let point_size = offset % 2;
    let body_end = pkt.len().saturating_sub(3);

    let mut pos = 2_usize;
    let mut entries = Vec::new();
    while pos < body_end {
        let start_ch = if coord_size == 1 {
            if pos.saturating_add(1) >= body_end {
                break;
            }
            let lo = *pkt.get(pos)?;
            let hi = *pkt.get(pos.saturating_add(1))?;
            pos = pos.saturating_add(2);
            usize::from(u16::from_le_bytes([lo, hi]))
        } else {
            let ch_byte = *pkt.get(pos)?;
            pos = pos.saturating_add(1);
            usize::from(ch_byte).saturating_mul(9)
        };
        if pos >= body_end || start_ch.saturating_add(channel_div) > NUM_CHANNELS {
            break;
        }
        let raw = if point_size == 0 {
            let raw_val = u16::from(*pkt.get(pos)?);
            pos = pos.saturating_add(1);
            raw_val
        } else {
            if pos.saturating_add(1) >= body_end {
                break;
            }
            let lo = *pkt.get(pos)?;
            let hi = *pkt.get(pos.saturating_add(1))?;
            pos = pos.saturating_add(2);
            u16::from_le_bytes([lo, hi])
        };
        let scaled_value = (unpack_value(raw) / usize_to_f64(channel_div)).max(0.0_f64);
        entries.push(SparseSpectrumEntry {
            channel_div,
            scaled_value,
            start_ch,
        });
    }

    if entries.is_empty() {
        None
    } else {
        Some(entries)
    }
}

/// Decodes a `0x02` hardware status packet.
#[must_use]
pub fn decode_status_packet(data: &[u8]) -> Option<DecodedStatus> {
    let frame = strip_optional_delimiter(data).unwrap_or(data);
    let (_, header_rest) = frame.split_at_checked(2)?;
    let (&[t_lo, t_hi, bat_lo, bat_hi, flags], _) = header_rest.split_first_chunk::<5>()?;

    let temp_raw = u16::from_le_bytes([t_lo, t_hi]);
    let temperature = f64::from(temp_raw) / 10.0_f64 - 100.0_f64;
    // RaySID encodes battery in tenths of a percent (`0..=1000` -> `0.0..=100.0%`, little-endian).
    let battery_raw = u16::from_le_bytes([bat_lo, bat_hi]);
    let rounded_pct = (u32::from(battery_raw).saturating_add(5) / 10).min(100);
    let battery = u8::try_from(rounded_pct).unwrap_or(100);
    let charging = (flags & 0x01) != 0;
    let channel_th_avg = if let Some(th_slice) = frame.get(7..11)
        && let Some((&[th0, th1, avg0, avg1], _)) = th_slice.split_first_chunk::<4>()
    {
        let th_raw = i16::from_le_bytes([th0, th1]);
        let th_avg_raw = i16::from_le_bytes([avg0, avg1]);
        if th_raw == 0 && th_avg_raw == 0 {
            None
        } else {
            Some(
                (f64::from(th_avg_raw) / 100.0_f64 + 700.0_f64)
                    .clamp(MIN_CHANNEL_TH_AVG, MAX_CHANNEL_TH_AVG),
            )
        }
    } else {
        None
    };
    let state = frame.get(11).copied().unwrap_or(0);
    let temp_ok = (state & 0x01) != 0;
    let channel_full = (state & 0x02) != 0;
    let uart_errors = if let Some(err_slice) = frame.get(12..14)
        && let Some((&[e0, e1], _)) = err_slice.split_first_chunk::<2>()
    {
        u16::from_le_bytes([e0, e1])
    } else {
        0
    };

    Some(DecodedStatus {
        battery,
        channel_full,
        channel_th_avg,
        charging,
        temp_ok,
        temperature,
        uart_errors,
    })
}

/// Decodes a checksum-verified `0x0A` hardware settings snapshot packet (reply to `TX 1B 01`).
#[must_use]
pub fn decode_settings_packet(data: &[u8]) -> Option<DecodedSettings> {
    let frame = strip_optional_delimiter(data)?;
    if frame.len() < 32 || frame.get(1).copied() != Some(0x0A) || !verify_packet_checksum(frame) {
        return None;
    }
    let current_mode = *frame.get(2)?;
    let ticks_byte = *frame.get(3)?;
    let ticks_scale = frame.get(4)?.clamp(&1, &250);
    let ticks_led = *frame.get(5)? != 0;
    let ticks_buzzer = *frame.get(6)? != 0;
    let tick_sound_wire = u16::from_le_bytes([*frame.get(8)?, *frame.get(9)?]);
    let alarm_bits = *frame.get(10)?;
    let spectrum_detail = SpectrumDetail::from_wire(*frame.get(11)?);
    let ble_mode = BleMode::from_wire(*frame.get(15)?);
    let led_flash_10ms = u16::from_le_bytes([*frame.get(16)?, *frame.get(17)?]).clamp(1, 20);
    let energy_range = EnergyRange::from_wire(*frame.get(18)?).unwrap_or(EnergyRange::Mid);
    let alarm1_cps = u16::from_le_bytes([*frame.get(19)?, *frame.get(20)?]);
    let alarm2_ur_h = u16::from_le_bytes([*frame.get(21)?, *frame.get(22)?]);
    let averaging_level = AveragingLevel::from_wire(*frame.get(23)?);
    let button_single = ButtonFunction::from_wire(*frame.get(24)?);
    let button_double = ButtonFunction::from_wire(*frame.get(25)?);
    let button_triple = ButtonFunction::from_wire(*frame.get(26)?);
    let alarm_ticks = *frame.get(27)?;
    let noise_filter_range = (*frame.get(28)?).clamp(20, 100);

    Some(DecodedSettings {
        alarm1: AlarmConfig {
            enabled: (alarm_bits & 0x01_u8) != 0,
            flags: AlarmFlags::from_bits(
                ((alarm_bits >> 1_u8) & 0x07_u8) | ((alarm_ticks & 0x01_u8) << 3_u8),
            ),
            threshold: alarm1_cps,
        },
        alarm2: AlarmConfig {
            enabled: (alarm_bits & 0x10_u8) != 0,
            flags: AlarmFlags::from_bits(
                ((alarm_bits >> 5_u8) & 0x07_u8) | ((alarm_ticks & 0x02_u8) << 2_u8),
            ),
            threshold: alarm2_ur_h,
        },
        averaging_level,
        ble_mode,
        button_double,
        button_single,
        button_triple,
        current_mode,
        energy_range,
        led_flash_10ms,
        noise_filter_range,
        spectrum_auto_reset: SpectrumAutoReset::from_wire((ticks_byte >> 1_u8) & 0x03_u8),
        spectrum_detail,
        ticks: TickConfig {
            buzzer: ticks_buzzer,
            enabled: (ticks_byte & 0x01) != 0,
            led: ticks_led,
            scale: *ticks_scale,
            sound_type: TickSoundType::from_wire(tick_sound_wire),
        },
    })
}

fn unpack_value(raw: u16) -> f64 {
    // NOTE: RaySID encodes rate values as `(mantissa = raw % 6000) * 10^(raw / 6000)`.
    let mult10 = u32::from(raw / 6000);
    let res = f64::from(raw % 6000);
    res * 10.0_f64.powi(mult10.cast_signed())
}

/// Verifies a `0x17` CPS packet 24-bit `checksum3`.
#[must_use]
pub fn verify_cps_checksum(packet: &[u8]) -> bool {
    let Some(frame) = strip_optional_delimiter(packet) else {
        return false;
    };
    frame.len() >= 8 && frame.get(1).copied() == Some(0x17) && verify_packet_checksum(frame)
}

/// Verifies a 24-bit spectrum packet (`0x30..=0x32`) `checksum3` stored in the last 3 frame bytes.
///
/// Requires at least 10 frame bytes (7-byte spectrum header + 3-byte checksum).
#[must_use]
pub fn verify_spectrum_checksum(packet: &[u8]) -> bool {
    let Some(frame) = strip_optional_delimiter(packet) else {
        return false;
    };
    frame.len() >= 10
        && matches!(frame.get(1).copied(), Some(0x30..=0x32))
        && verify_packet_checksum(frame)
}

fn sanitize_channel_th_avg(channel_th_avg: f64) -> f64 {
    if !channel_th_avg.is_finite() || channel_th_avg <= 0.0_f64 {
        DEFAULT_CHANNEL_TH_AVG
    } else {
        channel_th_avg.clamp(MIN_CHANNEL_TH_AVG, MAX_CHANNEL_TH_AVG)
    }
}

fn interp_kev_table(channel: f64, chs: &[f64], kevs: &[f64]) -> f64 {
    for idx in 1..chs.len() {
        let x1 = chs.get(idx).copied().unwrap_or(0.0_f64);
        if channel <= x1 {
            let x0 = chs.get(idx.saturating_sub(1)).copied().unwrap_or(0.0_f64);
            let y0 = kevs.get(idx.saturating_sub(1)).copied().unwrap_or(0.0_f64);
            let y1 = kevs.get(idx).copied().unwrap_or(y0);
            let denom = (x1 - x0).max(1e-9_f64);
            return y0 + (y1 - y0) * (channel - x0) / denom;
        }
    }
    *kevs.last().unwrap_or(&0.0_f64)
}

/// Evaluates `SpectrumUtils.channel2kevOld` (`SpectrumUtils.java:485-626`) for one `RaySID` channel.
#[must_use]
#[expect(
    clippy::suboptimal_flops,
    reason = "matches upstream SpectrumUtils.java piecewise anchor formulas verbatim"
)]
#[expect(
    clippy::min_ident_chars,
    reason = "uses upstream SpectrumUtils.java math anchor variable names (`f`, `d`)"
)]
pub fn channel_to_kev_piecewise(channel: f64, channel_th_avg: f64, range: EnergyRange) -> f64 {
    const LOW_KEVS: [f64; 15] = [
        8.0_f64, 32.0_f64, 59.5_f64, 93.0_f64, 185.7_f64, 239.0_f64, 295.0_f64, 338.0_f64,
        352.0_f64, 511.0_f64, 583.0_f64, 609.0_f64, 661.7_f64, 911.0_f64, 1000.0_f64,
    ];
    const MID_KEVS: [f64; 12] = [
        15.0_f64, 26.3_f64, 32.0_f64, 59.6_f64, 238.6_f64, 338.3_f64, 583.2_f64, 661.7_f64,
        911.2_f64, 1460.8_f64, 1609.0_f64, 2100.0_f64,
    ];
    const HIGH_KEVS: [f64; 12] = [
        20.0_f64, 32.0_f64, 59.6_f64, 238.6_f64, 338.3_f64, 583.2_f64, 661.7_f64, 930.0_f64,
        1460.8_f64, 1609.0_f64, 2614.5_f64, 3500.0_f64,
    ];
    if !(40.0_f64..=1800.0_f64).contains(&channel) {
        return 0.0_f64;
    }
    let f = sanitize_channel_th_avg(channel_th_avg);
    let d = 847.0_f64 - f;

    match range {
        EnergyRange::Low => {
            let chs = [
                40.0_f64,
                100.0_f64,
                223.0_f64 - 0.21_f64 * d,
                357.0_f64 - 0.53_f64 * d,
                685.0_f64 - 0.927_f64 * d,
                847.0_f64 - 1.0_f64 * d,
                992.0_f64 - 0.995_f64 * d,
                1081.0_f64 - 0.97_f64 * d,
                1120.0_f64 - 0.95_f64 * d,
                1381.0_f64 - 0.6_f64 * d,
                1454.0_f64 - 0.39_f64 * d,
                1474.0_f64 - 0.29_f64 * d,
                1500.0_f64,
                1700.0_f64,
                1800.0_f64,
            ];
            interp_kev_table(channel, &chs, &LOW_KEVS)
        }
        EnergyRange::Mid => {
            let chs = [
                40.0_f64,
                0.1126_f64 * f,
                100.0_f64,
                0.2023_f64 * f,
                0.6318_f64 * f,
                0.8376_f64 * f,
                1.2091_f64 * f,
                1.2749_f64 * f,
                1.5094_f64 * f,
                1.9279_f64 * f,
                2.0007_f64 * f,
                1800.0_f64,
            ];
            interp_kev_table(channel, &chs, &MID_KEVS)
        }
        EnergyRange::High => {
            let chs = [
                40.0_f64,
                100.0_f64,
                0.1556_f64 * f,
                0.378_f64 * f,
                0.4929_f64 * f,
                0.7386_f64 * f,
                0.7995_f64 * f,
                0.9892_f64 * f,
                1.2847_f64 * f,
                1.3399_f64 * f,
                1.6559_f64 * f,
                1800.0_f64,
            ];
            interp_kev_table(channel, &chs, &HIGH_KEVS)
        }
    }
}

/// Computes the 1,800-channel `keV` curve produced by `SpectrumUtils.recalculateEnergyCalibration`
/// (`SpectrumUtils.java:344-470`, natural cubic spline over `0, 150, ..., 1650, 1799`).
#[must_use]
#[expect(
    clippy::suboptimal_flops,
    reason = "matches Apache Commons Math SplineInterpolator tridiagonal formulas cleanly"
)]
#[expect(
    clippy::min_ident_chars,
    reason = "uses standard tridiagonal cubic-spline math variables (`f`, `n`, `h`, `z`, `c`, `b`, `d`, `i`, `j`, `k`)"
)]
pub fn default_channel_energies_kev(range: EnergyRange, channel_th_avg: f64) -> Vec<f64> {
    let f = sanitize_channel_th_avg(channel_th_avg);
    let (start_kev, end_kev) = match range {
        EnergyRange::Low => (8.0_f64, 1000.0_f64),
        EnergyRange::Mid => (15.0_f64, 2100.0_f64),
        EnergyRange::High => (20.0_f64, 3500.0_f64),
    };

    let mut xk = [0.0_f64; 13];
    let mut yk = [0.0_f64; 13];
    xk[0] = 0.0_f64;
    yk[0] = start_kev;
    for k in 1_usize..=11_usize {
        let ch = usize_to_f64(k.saturating_mul(150));
        if let Some(slot) = xk.get_mut(k) {
            *slot = ch;
        }
        if let Some(slot) = yk.get_mut(k) {
            *slot = channel_to_kev_piecewise(ch, f, range);
        }
    }
    xk[12] = usize_to_f64(NUM_CHANNELS.saturating_sub(1));
    yk[12] = end_kev;

    let n = xk.len().saturating_sub(1);
    let mut h = [0.0_f64; 12];
    for i in 0..n {
        let next_x = xk.get(i.saturating_add(1)).copied().unwrap_or(0.0_f64);
        let cur_x = xk.get(i).copied().unwrap_or(0.0_f64);
        if let Some(slot) = h.get_mut(i) {
            *slot = next_x - cur_x;
        }
    }

    let mut mu = [0.0_f64; 12];
    let mut z = [0.0_f64; 13];
    for i in 1..n {
        let prev = i.saturating_sub(1);
        let next = i.saturating_add(1);
        let h_prev = h.get(prev).copied().unwrap_or(1.0_f64);
        let h_cur = h.get(i).copied().unwrap_or(1.0_f64);
        let mu_prev = mu.get(prev).copied().unwrap_or(0.0_f64);
        let g = 2.0_f64
            * (xk.get(next).copied().unwrap_or(0.0_f64) - xk.get(prev).copied().unwrap_or(0.0_f64))
            - h_prev * mu_prev;
        if let Some(slot) = mu.get_mut(i) {
            *slot = h_cur / g;
        }
        let num = 3.0_f64
            * (yk.get(next).copied().unwrap_or(0.0_f64) * h_prev
                - yk.get(i).copied().unwrap_or(0.0_f64)
                    * (xk.get(next).copied().unwrap_or(0.0_f64)
                        - xk.get(prev).copied().unwrap_or(0.0_f64))
                + yk.get(prev).copied().unwrap_or(0.0_f64) * h_cur)
            / (h_prev * h_cur);
        let z_prev = z.get(prev).copied().unwrap_or(0.0_f64);
        if let Some(slot) = z.get_mut(i) {
            *slot = (num - h_prev * z_prev) / g;
        }
    }

    let mut c = [0.0_f64; 13];
    let mut b = [0.0_f64; 12];
    let mut d = [0.0_f64; 12];
    for j in (0..n).rev() {
        let next = j.saturating_add(1);
        let c_next = c.get(next).copied().unwrap_or(0.0_f64);
        let z_cur = z.get(j).copied().unwrap_or(0.0_f64);
        let mu_cur = mu.get(j).copied().unwrap_or(0.0_f64);
        let c_cur = z_cur - mu_cur * c_next;
        if let Some(slot) = c.get_mut(j) {
            *slot = c_cur;
        }
        let h_cur = h.get(j).copied().unwrap_or(1.0_f64);
        let dy = yk.get(next).copied().unwrap_or(0.0_f64) - yk.get(j).copied().unwrap_or(0.0_f64);
        if let Some(slot) = b.get_mut(j) {
            *slot = dy / h_cur - h_cur * (c_next + 2.0_f64 * c_cur) / 3.0_f64;
        }
        if let Some(slot) = d.get_mut(j) {
            *slot = (c_next - c_cur) / (3.0_f64 * h_cur);
        }
    }

    let mut out = Vec::with_capacity(NUM_CHANNELS);
    let mut seg = 0_usize;
    for ch_idx in 0..NUM_CHANNELS {
        let xv = usize_to_f64(ch_idx);
        while seg.saturating_add(1) < n
            && xv >= xk.get(seg.saturating_add(1)).copied().unwrap_or(f64::MAX)
        {
            seg = seg.saturating_add(1);
        }
        let dx = xv - xk.get(seg).copied().unwrap_or(0.0_f64);
        let y_seg = yk.get(seg).copied().unwrap_or(0.0_f64);
        let b_seg = b.get(seg).copied().unwrap_or(0.0_f64);
        let c_seg = c.get(seg).copied().unwrap_or(0.0_f64);
        let d_seg = d.get(seg).copied().unwrap_or(0.0_f64);
        out.push(y_seg + dx * (b_seg + dx * (c_seg + dx * d_seg)));
    }
    out
}

#[expect(
    clippy::min_ident_chars,
    reason = "standard Horner polynomial evaluation parameters (`x`, `c`)"
)]
fn horner_eval(coeffs: &[f64], x: f64) -> f64 {
    coeffs.iter().fold(0.0_f64, |acc, &c| acc.mul_add(x, c))
}

#[expect(
    clippy::min_ident_chars,
    reason = "standard linear-system matrix/vector notation (`a`, `b`, `x`, `k`)"
)]
fn solve_linear_13(
    mut a: [[f64; CALIB_POLY_TERMS]; CALIB_POLY_TERMS],
    mut b: [f64; CALIB_POLY_TERMS],
) -> Option<[f64; CALIB_POLY_TERMS]> {
    for col in 0..CALIB_POLY_TERMS {
        let mut pivot_row = col;
        let mut pivot_abs = a
            .get(col)
            .and_then(|row_slice| row_slice.get(col))
            .copied()
            .unwrap_or(0.0_f64)
            .abs();
        for (row, a_row) in a.iter().enumerate().skip(col.saturating_add(1)) {
            let cand = a_row.get(col).copied().unwrap_or(0.0_f64).abs();
            if cand > pivot_abs {
                pivot_abs = cand;
                pivot_row = row;
            }
        }
        if !pivot_abs.is_finite() || pivot_abs < 1e-15_f64 {
            return None;
        }
        if pivot_row != col {
            a.swap(col, pivot_row);
            b.swap(col, pivot_row);
        }
        let diag = a
            .get(col)
            .and_then(|row_slice| row_slice.get(col))
            .copied()
            .unwrap_or(0.0_f64);
        let pivot_vals = *a.get(col)?;
        let b_col = *b.get(col)?;
        for row in col.saturating_add(1)..CALIB_POLY_TERMS {
            let row_slice = a.get_mut(row)?;
            let factor = row_slice.get(col).copied().unwrap_or(0.0_f64) / diag;
            if let Some(cell) = row_slice.get_mut(col) {
                *cell = 0.0_f64;
            }
            for k in col.saturating_add(1)..CALIB_POLY_TERMS {
                let p_k = pivot_vals.get(k).copied().unwrap_or(0.0_f64);
                if let Some(cell) = row_slice.get_mut(k) {
                    *cell = (-factor).mul_add(p_k, *cell);
                }
            }
            if let Some(b_row) = b.get_mut(row) {
                *b_row = (-factor).mul_add(b_col, *b_row);
            }
        }
    }

    let mut x = [0.0_f64; CALIB_POLY_TERMS];
    for row in (0..CALIB_POLY_TERMS).rev() {
        let mut sum = *b.get(row)?;
        let row_slice = a.get(row)?;
        for col in row.saturating_add(1)..CALIB_POLY_TERMS {
            let a_rc = row_slice.get(col).copied().unwrap_or(0.0_f64);
            let x_c = x.get(col).copied().unwrap_or(0.0_f64);
            sum = (-a_rc).mul_add(x_c, sum);
        }
        let diag = row_slice.get(row).copied().unwrap_or(0.0_f64);
        let val = sum / diag;
        if !val.is_finite() {
            return None;
        }
        if let Some(slot) = x.get_mut(row) {
            *slot = val;
        }
    }
    Some(x)
}

#[expect(
    clippy::min_ident_chars,
    reason = "polynomial least-squares normal-equation notation (`y`, `u`, `p`, `i`, `j`)"
)]
fn build_calibration_normal_equations(
    ys: &[f64],
    scale: f64,
) -> (
    [[f64; CALIB_POLY_TERMS]; CALIB_POLY_TERMS],
    [[f64; CALIB_POLY_TERMS]; CALIB_POLY_TERMS],
    [f64; CALIB_POLY_TERMS],
) {
    let mut vtv = [[0.0_f64; CALIB_POLY_TERMS]; CALIB_POLY_TERMS];
    let mut dtd = [[0.0_f64; CALIB_POLY_TERMS]; CALIB_POLY_TERMS];
    let mut rhs = [0.0_f64; CALIB_POLY_TERMS];

    for (ch_idx, &y) in ys.iter().enumerate() {
        let u = usize_to_f64(ch_idx) / scale;
        let mut upow = [1.0_f64; CALIB_POLY_TERMS];
        for p in 1..CALIB_POLY_TERMS {
            let prev = upow.get(p.saturating_sub(1)).copied().unwrap_or(1.0_f64);
            if let Some(slot) = upow.get_mut(p) {
                *slot = prev * u;
            }
        }
        let mut v_row = [0.0_f64; CALIB_POLY_TERMS];
        let mut d2_row = [0.0_f64; CALIB_POLY_TERMS];
        for col in 0..CALIB_POLY_TERMS {
            let p = CALIB_POLY_DEGREE.saturating_sub(col);
            if let Some(slot) = v_row.get_mut(col) {
                *slot = upow.get(p).copied().unwrap_or(0.0_f64);
            }
            if p >= 2 {
                let p_prev2 = upow.get(p.saturating_sub(2)).copied().unwrap_or(0.0_f64);
                let deriv2 = usize_to_f64(p.saturating_mul(p.saturating_sub(1)));
                if let Some(slot) = d2_row.get_mut(col) {
                    *slot = deriv2 * p_prev2;
                }
            }
        }
        for i in 0..CALIB_POLY_TERMS {
            let v_i = v_row.get(i).copied().unwrap_or(0.0_f64);
            let d_i = d2_row.get(i).copied().unwrap_or(0.0_f64);
            if let Some(slot) = rhs.get_mut(i) {
                *slot = v_i.mul_add(y, *slot);
            }
            for j in i..CALIB_POLY_TERMS {
                let v_j = v_row.get(j).copied().unwrap_or(0.0_f64);
                let d_j = d2_row.get(j).copied().unwrap_or(0.0_f64);
                if let Some(cell) = vtv.get_mut(i).and_then(|row| row.get_mut(j)) {
                    *cell = v_i.mul_add(v_j, *cell);
                }
                if let Some(cell) = dtd.get_mut(i).and_then(|row| row.get_mut(j)) {
                    *cell = d_i.mul_add(d_j, *cell);
                }
            }
        }
    }
    for i in 0..CALIB_POLY_TERMS {
        for j in 0..i {
            let v_ji = vtv
                .get(j)
                .and_then(|row| row.get(i))
                .copied()
                .unwrap_or(0.0_f64);
            let d_ji = dtd
                .get(j)
                .and_then(|row| row.get(i))
                .copied()
                .unwrap_or(0.0_f64);
            if let Some(cell) = vtv.get_mut(i).and_then(|row| row.get_mut(j)) {
                *cell = v_ji;
            }
            if let Some(cell) = dtd.get_mut(i).and_then(|row| row.get_mut(j)) {
                *cell = d_ji;
            }
        }
    }
    (vtv, dtd, rhs)
}

/// Fits a strictly monotonic descending-degree polynomial `[a_d, ..., a_1, a_0]` (`keV` vs channel)
/// to [`default_channel_energies_kev`] for the given [`EnergyRange`] and `channelThAvg`.
#[must_use]
#[expect(
    clippy::min_ident_chars,
    reason = "polynomial exponent/loop index notation (`p`, `c`, `i`, `j`)"
)]
pub fn default_calibration_coefficients(range: EnergyRange, channel_th_avg: f64) -> Vec<f64> {
    let ys = default_channel_energies_kev(range, channel_th_avg);
    let scale = usize_to_f64(NUM_CHANNELS.saturating_sub(1));
    let (vtv, dtd, rhs) = build_calibration_normal_equations(&ys, scale);

    for lam in [
        0.0_f64, 1e-8_f64, 5e-8_f64, 2e-7_f64, 1e-6_f64, 5e-6_f64, 2e-5_f64,
    ] {
        let mut mat = vtv;
        if lam > 0.0_f64 {
            for (i, d_row) in dtd.iter().enumerate() {
                for (j, &d_val) in d_row.iter().enumerate() {
                    if let Some(cell) = mat.get_mut(i).and_then(|row| row.get_mut(j)) {
                        *cell = lam.mul_add(d_val, *cell);
                    }
                }
            }
        }
        let Some(cu) = solve_linear_13(mat, rhs) else {
            continue;
        };
        let mut coeffs = Vec::with_capacity(CALIB_POLY_TERMS);
        for (col, &c_val) in cu.iter().enumerate() {
            let p = i32::try_from(CALIB_POLY_DEGREE.saturating_sub(col)).unwrap_or(0_i32);
            coeffs.push(c_val / scale.powi(p));
        }
        if !coeffs.iter().all(|c| c.is_finite()) {
            continue;
        }
        let mut prev = horner_eval(&coeffs, 0.0_f64);
        let mut strictly_monotonic = prev.is_finite();
        for ch_idx in 1..NUM_CHANNELS {
            let cur = horner_eval(&coeffs, usize_to_f64(ch_idx));
            if !cur.is_finite() || cur <= prev {
                strictly_monotonic = false;
                break;
            }
            prev = cur;
        }
        if strictly_monotonic {
            return coeffs;
        }
    }

    // Guaranteed monotonic linear fallback if ill-conditioned:
    let y0 = ys.first().copied().unwrap_or(0.0_f64);
    let y1 = ys.last().copied().unwrap_or(scale);
    vec![(y1 - y0) / scale, y0]
}
