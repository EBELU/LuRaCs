//! Protocol data structures, configuration enums, and wire/UI conversions for `RaySID`.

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
