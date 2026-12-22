//! Low-level `RaySID` BLE Transparent UART packet encoders, decoders, and checksums.

use uuid::{Uuid, uuid};

use crate::driver::DeviceError;

/// Maximum payload bytes in a TX2 packet (total framed length = `payload + 8 <= 255`).
pub const MAX_TX2_PAYLOAD_LEN: usize = 247;
/// Number of MCA channels in a `RaySID` spectrum (`1800`).
pub const NUM_CHANNELS: usize = 1800;
/// Optional trailing frame delimiter byte emitted after `checksum3` by modern `RaySID` firmware.
pub const PACKET_DELIMITER: u8 = 0x55;
/// BLE GATT notify characteristic UUID (`RX` from peripheral).
pub const RX_UUID: Uuid = uuid!("49535343-1e4d-4bd9-ba61-23c647249616");
/// BLE Microchip Transparent UART service UUID.
pub const SERVICE_UUID: Uuid = uuid!("49535343-fe7d-4ae5-8fa9-9fafd205e455");
/// BLE GATT write characteristic UUID (`TX` to peripheral).
pub const TX_UUID: Uuid = uuid!("49535343-8841-43f4-a8d4-ecbe34729bb3");

/// Minimum count-rate floor (`counts/s`) surfaced when `RaySID` asserts its radiation overload flag.
pub const OVERLOAD_MIN_CPS: f64 = 1_000_000.0;
/// Minimum ambient dose-rate floor (`µSv/h`) surfaced when `RaySID` asserts its radiation overload flag.
pub const OVERLOAD_MIN_DOSE_USV_H: f64 = 100_000.0;
/// Maximum plausible single-acquisition uptime (`1` year in seconds); rejects uninitialized or corrupted tick words.
pub const MAX_PLAUSIBLE_UPTIME_SECS: f64 = 31_536_000.0;
/// Nominal `RaySID` reference stabilization threshold (`Source.java:76`, `SpectrumUtils.java:362`).
pub const DEFAULT_CHANNEL_TH_AVG: f64 = 847.0;
/// Lower clamp bound for `channelThAvg` preserving strictly ordered calibration knots across all ranges.
pub const MIN_CHANNEL_TH_AVG: f64 = 660.0;
/// Upper clamp bound for `channelThAvg` preserving strictly ordered calibration knots across all ranges.
pub const MAX_CHANNEL_TH_AVG: f64 = 880.0;

/// Decoded count-rate and dose-rate telemetry from a `0x17` packet.
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedCps {
    /// Gamma count rate in `counts/s`.
    pub cps: f64,
    /// Ambient dose rate in `uSv/h`.
    pub dose_rate: f64,
    /// Whether the hardware radiation overload / saturation flag (`data[len - 4] > 1`) is active.
    pub overloaded: bool,
}

/// Decoded spectrum metadata from a `0x01` packet.
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedMeta {
    /// Total accumulated gamma counts.
    pub counts: u32,
    /// Acquisition uptime in seconds (`12 Hz` hardware ticks).
    pub uptime_secs: f64,
    /// Cumulative deposited energy register value.
    pub energy: u32,
    /// Counts above the upper energy threshold.
    pub high_energy_counts: u32,
}

/// Decoded range of spectrum channels from a `0x30`..=`0x32` or `0x64`..=`0x93` packet.
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedSpectrumChunk {
    /// First channel index (inclusive) covered by `values`.
    pub start_ch: usize,
    /// Ending channel index (exclusive) after decoding all deltas.
    pub end_ch: usize,
    /// Expanded per-channel count values.
    pub values: Vec<f64>,
}

/// Decoded single-channel (or `div`-grouped) live count update from a `0x94`..=`0xAB` (`148..=171`) packet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SparseSpectrumEntry {
    /// First channel index updated (`0..NUM_CHANNELS`).
    pub start_ch: usize,
    /// Channel grouping width (`1`, `3`, or `9`).
    pub channel_div: usize,
    /// Unpacked per-channel count value (`unpack_value(raw) / channel_div`).
    pub scaled_value: f64,
}

/// Decoded hardware status from a `0x02` packet.
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedStatus {
    /// Battery charge percentage (`0..=100`).
    pub battery: u8,
    /// Internal temperature in degrees Celsius (`°C`).
    pub temperature: f64,
    /// Whether the battery is currently charging.
    pub charging: bool,
    /// Whether crystal temperature is within nominal operating bounds.
    pub temp_ok: bool,
    /// Whether at least one MCA channel counter has saturated.
    pub channel_full: bool,
    /// Cumulative internal UART framing error counter.
    pub uart_errors: u16,
    /// Temperature-compensated reference channel threshold (`700.0 + i16_le(frame[9..11]) / 100.0`, `Main.java:4485`).
    pub channel_th_avg: Option<f64>,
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

/// Decoded hardware settings snapshot from a `0x0A` packet (reply to `TX 1B 01`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedSettings {
    /// Active firmware operating mode (`3` = normal spectrum mode).
    pub current_mode: u8,
    /// Master count ticks enable flag (`TX 0x15`).
    pub ticks_enabled: bool,
    /// Spectrum auto-reset mode (`TX 0x5A`).
    pub spectrum_auto_reset: SpectrumAutoReset,
    /// Count tick divider: 1 tick per `N` counts (`1..=250`, `TX 0x16`).
    pub ticks_scale: u8,
    /// Flash LED on count ticks (`TX 0x02`).
    pub ticks_led: bool,
    /// Sound buzzer on count ticks (`TX 0x03`).
    pub ticks_buzzer: bool,
    /// Buzzer sound click preset (`TX 0x19`).
    pub tick_sound_type: TickSoundType,
    /// Alarm 1 (CPS) enabled (`TX 0x17`).
    pub alarm1_enabled: bool,
    /// Alarm 1 Red LED indicator (`TX 0x05`).
    pub alarm1_led: bool,
    /// Alarm 1 buzzer sound indicator (`TX 0x06`).
    pub alarm1_sound: bool,
    /// Alarm 1 vibration indicator (`TX 0x07`).
    pub alarm1_vibro: bool,
    /// Alarm 1 Geiger clicks indicator (`TX 0x3B`).
    pub alarm1_ticks: bool,
    /// Alarm 1 threshold in CPS (`0` = Dynamic background-tracking, `TX 0x13`).
    pub alarm1_cps: u16,
    /// Alarm 2 (Dose rate) enabled (`TX 0x18`).
    pub alarm2_enabled: bool,
    /// Alarm 2 Red LED indicator (`TX 0x08`).
    pub alarm2_led: bool,
    /// Alarm 2 buzzer sound indicator (`TX 0x09`).
    pub alarm2_sound: bool,
    /// Alarm 2 vibration indicator (`TX 0x0A`).
    pub alarm2_vibro: bool,
    /// Alarm 2 Geiger clicks indicator (`TX 0x3C`).
    pub alarm2_ticks: bool,
    /// Alarm 2 threshold in `µR/h` (`0.01 µSv/h`; `0` = Dynamic, `TX 0x14`).
    pub alarm2_ur_h: u16,
    /// Spectrum transfer detalization (`TX 0x3F`).
    pub spectrum_detail: SpectrumDetail,
    /// BLE connection / advertising interval mode (`TX 0x5C`).
    pub ble_mode: BleMode,
    /// Count tick LED flash duration in `10 ms` UI units (`1..=20`, `TX 0x32`).
    pub led_flash_10ms: u16,
    /// Analog opamp gain / energy range (`TX 0x1E`).
    pub energy_range: EnergyRange,
    /// CPS/dose smoothing ("Sensitivity / Accuracy", `TX 0x39`).
    pub averaging_level: AveragingLevel,
    /// Single-press button function (`TX 0x3A 01`).
    pub button_single: ButtonFunction,
    /// Double-press button function (`TX 0x3A 02`).
    pub button_double: ButtonFunction,
    /// Triple-press button function (`TX 0x3A 03`).
    pub button_triple: ButtonFunction,
    /// Noise filter range (`20..=100`, default `30`, `TX 0x4B`).
    pub noise_filter_range: u8,
}

impl Default for DecodedSettings {
    fn default() -> Self {
        Self {
            current_mode: 3,
            ticks_enabled: true,
            spectrum_auto_reset: SpectrumAutoReset::Off,
            ticks_scale: 20,
            ticks_led: true,
            ticks_buzzer: true,
            tick_sound_type: TickSoundType::Type3,
            alarm1_enabled: true,
            alarm1_led: false,
            alarm1_sound: false,
            alarm1_vibro: true,
            alarm1_ticks: false,
            alarm1_cps: 50,
            alarm2_enabled: true,
            alarm2_led: true,
            alarm2_sound: true,
            alarm2_vibro: true,
            alarm2_ticks: true,
            alarm2_ur_h: 50,
            spectrum_detail: SpectrumDetail::Auto,
            ble_mode: BleMode::Medium,
            led_flash_10ms: 2,
            energy_range: EnergyRange::Mid,
            averaging_level: AveragingLevel::Medium,
            button_single: ButtonFunction::None,
            button_double: ButtonFunction::None,
            button_triple: ButtonFunction::None,
            noise_filter_range: 30,
        }
    }
}

/// Accumulates 1,800-channel spectrum chunks and metadata from `RaySID`.
#[derive(Debug, Clone)]
pub struct SpectrumAccumulator {
    /// Full 1,800-channel spectrum buffer.
    pub spectrum: Vec<f64>,
    /// Total accumulated counts from the latest metadata packet.
    pub counts: u32,
    /// Accumulated acquisition uptime in seconds (`s`).
    pub uptime_secs: f64,
    /// Cumulative deposited energy register value.
    pub energy: u32,
    /// Counts above the upper energy threshold.
    pub high_energy_counts: u32,
}

struct SpectrumDecodeState<'a> {
    pos: usize,
    x: usize,
    current_value: i32,
    channel_div: usize,
    values: &'a mut Vec<f64>,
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
    let inner_len = data.len() + 5;
    let mut inner = Vec::with_capacity(inner_len);
    inner.push(0xEE);
    inner.extend_from_slice(&crc1.to_be_bytes());
    inner.extend_from_slice(data);

    let c2 = crc2(&inner);
    let total_len = inner_len + 3;

    let mut pkt = Vec::with_capacity(total_len);
    pkt.push(0xFF);
    pkt.push(c2);
    pkt.extend_from_slice(&inner);
    pkt.push(total_len as u8);
    Ok(pkt)
}

fn calculate_array_crc(data: &[u8]) -> u32 {
    let mut crc = 0u32;
    for chunk in data.chunks(4) {
        let mut word = 0u32;
        for (i, &b) in chunk.iter().enumerate() {
            word |= u32::from(b) << (i * 8);
        }
        crc = crc.wrapping_add(word);
    }
    crc
}

/// Computes the 24-bit XOR checksum over 3-byte big-endian words used by `RaySID` RX frames.
#[must_use]
pub fn checksum_decode(data: &[u8]) -> u32 {
    let mut out = 0u32;
    for chunk in data.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map_or(0, u32::from);
        let b2 = chunk.get(2).copied().map_or(0, u32::from);
        out ^= (b0 << 16) | (b1 << 8) | b2;
    }
    out & 0x00FF_FFFF
}

fn crc2(data: &[u8]) -> u8 {
    data.iter().fold(0u8, |acc, &b| acc ^ b)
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
    if packet.len() < 4 {
        return None;
    }
    let expected_len = if packet[0] == 0 {
        256
    } else {
        usize::from(packet[0])
    };
    if expected_len < 4 {
        return None;
    }
    if packet.len() == expected_len {
        Some(packet)
    } else if packet.len() == expected_len + 1 && packet[expected_len] == PACKET_DELIMITER {
        Some(&packet[..expected_len])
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
    let payload = &frame[..frame.len() - 3];
    let chk = &frame[frame.len() - 3..];
    let calc = checksum_decode(payload);
    let expected = u32::from(chk[0]) | (u32::from(chk[1]) << 8) | (u32::from(chk[2]) << 16);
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
    let overloaded = frame.len() >= 18 && frame[overload_idx] > 1;

    let mut cps = None;
    let mut dose = None;
    let sets = if frame.len() > 20 { 12 } else { 2 };
    let entries_end = if frame.len() >= 18 {
        overload_idx
    } else {
        frame.len()
    };

    for k in 0..sets {
        let base = k * 3 + 2;
        if base + 2 >= entries_end {
            break;
        }
        let dtype = frame[base];
        let raw_u16 = u16::from_le_bytes([frame[base + 1], frame[base + 2]]);
        let value = unpack_value(raw_u16) / 600.0;
        if dtype == 0 {
            cps = Some(value);
        } else if dtype == 1 {
            dose = Some(value * 10.0 / 1000.0);
        }
    }

    if overloaded {
        let sat_cps = cps.unwrap_or(0.0).max(OVERLOAD_MIN_CPS);
        let sat_dose = dose.unwrap_or(0.0).max(OVERLOAD_MIN_DOSE_USV_H);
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
    if frame.len() < 17 {
        return None;
    }
    let counts = u32::from_le_bytes([frame[2], frame[3], frame[4], frame[5]]);
    let uptime_raw = u32::from_le_bytes([frame[6], frame[7], frame[8], frame[9]]);
    // NOTE: RaySID firmware increments the uptime counter at 12 Hz.
    let uptime_secs = f64::from(uptime_raw) / 12.0;
    if !uptime_secs.is_finite() || !(0.0..=MAX_PLAUSIBLE_UPTIME_SECS).contains(&uptime_secs) {
        return None;
    }
    let energy = u32::from_le_bytes([frame[10], frame[11], frame[12], frame[13]]);
    let high_energy_counts =
        u32::from(frame[14]) | (u32::from(frame[15]) << 8) | (u32::from(frame[16]) << 16);

    Some(DecodedMeta {
        counts,
        uptime_secs,
        energy,
        high_energy_counts,
    })
}

/// Decodes a `0x30`, `0x31`, or `0x32` delta-compressed spectrum chunk packet.
pub fn decode_spectrum_packet(data: &[u8]) -> Option<DecodedSpectrumChunk> {
    if data.len() < 7 {
        return None;
    }
    let pkt = strip_optional_delimiter(data).unwrap_or_else(|| {
        let total_bytes = if data[0] == 0 {
            256
        } else {
            usize::from(data[0])
        };
        if total_bytes >= 7 && data.len() > total_bytes {
            &data[..total_bytes]
        } else {
            data
        }
    });
    if pkt.len() < 7 {
        return None;
    }

    let channel_div: usize = match pkt[1] {
        0x30 => 1,
        0x31 => 3,
        0x32 => 9,
        _ => return None,
    };

    let start_ch = usize::from(u16::from_le_bytes([pkt[2], pkt[3]]));
    let mut initial_value: i32 =
        i32::from(pkt[4]) | (i32::from(pkt[5]) << 8) | (i32::from(pkt[6]) << 16);
    if initial_value > 0x7F_FFFF {
        initial_value -= 0x100_0000;
    }

    let mut values = Vec::new();
    let mut state = SpectrumDecodeState {
        pos: 7,
        x: start_ch,
        current_value: initial_value,
        channel_div,
        values: &mut values,
    };

    if start_ch >= NUM_CHANNELS {
        return None;
    }
    state.push_div();

    // Exclude trailing 3-byte checksum before delta decoding, and stop when fewer than 2 bytes
    // remain (`pos < pkt.len() - 4`, matching `Main.java` `while (i11 < bArr.length - 4)`) so a
    // trailing 1-byte pad before the checksum is never misinterpreted as a 24-bit delta header.
    let body_end = pkt.len().saturating_sub(3).max(7);
    let body = &pkt[..body_end];

    while state.pos + 1 < body.len() {
        let header = body[state.pos];
        state.pos += 1;

        let (point_type, point_amount) = if header == 0 {
            (4u8, 1usize)
        } else {
            let raw_amount = usize::from(header & 0x3F);
            // Bottom 6 bits encode 1..=63, with 0 meaning 64 (`API.md` §4.4.2).
            let amount = if raw_amount == 0 { 64 } else { raw_amount };
            (header >> 6, amount)
        };

        if state
            .decode_delta_block(body, point_type, point_amount)
            .is_none()
        {
            break;
        }
    }

    let end_ch = state.x.min(NUM_CHANNELS);
    if values.is_empty() {
        return None;
    }
    Some(DecodedSpectrumChunk {
        start_ch,
        end_ch,
        values,
    })
}

/// Decodes a `100..=147` (`0x64..=0x93`) packed linear spectrum sync packet (`Main.java:4200-4366`).
#[must_use]
pub fn decode_linear_sync_spectrum_packet(data: &[u8]) -> Option<DecodedSpectrumChunk> {
    let pkt = strip_optional_delimiter(data).unwrap_or(data);
    if pkt.len() < 6 {
        return None;
    }
    let (channel_div, offset) = match pkt[1] {
        100..=115 => (1usize, pkt[1] - 100),
        116..=131 => (3usize, pkt[1] - 116),
        132..=147 => (9usize, pkt[1] - 132),
        _ => return None,
    };
    let coord_size = offset / 4;
    let point_size = offset % 4;
    let body_end = pkt.len().saturating_sub(3);

    let (start_ch, mut pos) = if coord_size == 1 {
        if body_end < 4 {
            return None;
        }
        (usize::from(u16::from_le_bytes([pkt[2], pkt[3]])), 4usize)
    } else {
        if body_end < 3 {
            return None;
        }
        (usize::from(pkt[2]) * 9, 3usize)
    };
    if start_ch >= NUM_CHANNELS {
        return None;
    }

    let mut values = Vec::new();
    let mut ch = start_ch;
    let push_point = |values: &mut Vec<f64>, ch: &mut usize, raw: u16| -> bool {
        let scaled = (unpack_value(raw) / (channel_div as f64)).max(0.0);
        for _ in 0..channel_div {
            if *ch >= NUM_CHANNELS {
                return false;
            }
            values.push(scaled);
            *ch += 1;
        }
        true
    };

    while pos < body_end && ch < NUM_CHANNELS {
        match point_size {
            0 => {
                let b = pkt[pos];
                pos += 1;
                if !push_point(&mut values, &mut ch, u16::from(b >> 4)) {
                    break;
                }
                if !push_point(&mut values, &mut ch, u16::from(b & 0x0F)) {
                    break;
                }
            }
            1 => {
                let b = pkt[pos];
                pos += 1;
                if !push_point(&mut values, &mut ch, u16::from(b)) {
                    break;
                }
            }
            2 => {
                if pos + 2 >= body_end {
                    break;
                }
                let b0 = pkt[pos];
                let b1 = pkt[pos + 1];
                let b2 = pkt[pos + 2];
                pos += 3;
                let raw1 = (u16::from(b0) << 4) | u16::from(b2 >> 4);
                let raw2 = (u16::from(b1) << 4) | u16::from(b2 & 0x0F);
                if !push_point(&mut values, &mut ch, raw1) {
                    break;
                }
                if !push_point(&mut values, &mut ch, raw2) {
                    break;
                }
            }
            3 => {
                if pos + 1 >= body_end {
                    break;
                }
                let raw = u16::from_be_bytes([pkt[pos], pkt[pos + 1]]);
                pos += 2;
                if !push_point(&mut values, &mut ch, raw) {
                    break;
                }
            }
            _ => unreachable!("point_size is offset % 4"),
        }
    }

    if values.is_empty() {
        return None;
    }
    Some(DecodedSpectrumChunk {
        start_ch,
        end_ch: ch,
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
    let (channel_div, offset) = match pkt[1] {
        148..=155 => (1usize, pkt[1] - 148),
        156..=163 => (3usize, pkt[1] - 156),
        164..=171 => (9usize, pkt[1] - 164),
        _ => return None,
    };
    let coord_size = offset / 2;
    let point_size = offset % 2;
    let body_end = pkt.len().saturating_sub(3);

    let mut pos = 2usize;
    let mut entries = Vec::new();
    while pos < body_end {
        let start_ch = if coord_size == 1 {
            if pos + 1 >= body_end {
                break;
            }
            let c = usize::from(u16::from_le_bytes([pkt[pos], pkt[pos + 1]]));
            pos += 2;
            c
        } else {
            let c = usize::from(pkt[pos]) * 9;
            pos += 1;
            c
        };
        if pos >= body_end || start_ch + channel_div > NUM_CHANNELS {
            break;
        }
        let raw = if point_size == 0 {
            let r = u16::from(pkt[pos]);
            pos += 1;
            r
        } else {
            if pos + 1 >= body_end {
                break;
            }
            let r = u16::from_le_bytes([pkt[pos], pkt[pos + 1]]);
            pos += 2;
            r
        };
        let scaled_value = (unpack_value(raw) / (channel_div as f64)).max(0.0);
        entries.push(SparseSpectrumEntry {
            start_ch,
            channel_div,
            scaled_value,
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
    if frame.len() < 7 {
        return None;
    }
    let temp_raw = u16::from_le_bytes([frame[2], frame[3]]);
    let temperature = f64::from(temp_raw) / 10.0 - 100.0;
    // RaySID encodes battery in tenths of a percent (`0..=1000` -> `0.0..=100.0%`, little-endian).
    let battery_raw = u16::from_le_bytes([frame[4], frame[5]]);
    let battery = ((f64::from(battery_raw) / 10.0).round() as u16).min(100) as u8;
    let charging = (frame[6] & 0x01) != 0;
    let channel_th_avg = if frame.len() >= 11 {
        let th_raw = i16::from_le_bytes([frame[7], frame[8]]);
        let th_avg_raw = i16::from_le_bytes([frame[9], frame[10]]);
        if th_raw == 0 && th_avg_raw == 0 {
            None
        } else {
            Some(
                (f64::from(th_avg_raw) / 100.0 + 700.0)
                    .clamp(MIN_CHANNEL_TH_AVG, MAX_CHANNEL_TH_AVG),
            )
        }
    } else {
        None
    };
    let state = frame.get(11).copied().unwrap_or(0);
    let temp_ok = (state & 0x01) != 0;
    let channel_full = (state & 0x02) != 0;
    let uart_errors = if frame.len() >= 14 {
        u16::from_le_bytes([frame[12], frame[13]])
    } else {
        0
    };

    Some(DecodedStatus {
        battery,
        temperature,
        charging,
        temp_ok,
        channel_full,
        uart_errors,
        channel_th_avg,
    })
}

/// Decodes a checksum-verified `0x0A` hardware settings snapshot packet (reply to `TX 1B 01`).
#[must_use]
pub fn decode_settings_packet(data: &[u8]) -> Option<DecodedSettings> {
    let frame = strip_optional_delimiter(data)?;
    if frame.len() < 32 || frame[1] != 0x0A || !verify_packet_checksum(frame) {
        return None;
    }
    let ticks_byte = frame[3];
    let alarm_bits = frame[10];
    let alarm_ticks = frame[27];
    let tick_sound_wire = u16::from_le_bytes([frame[8], frame[9]]);
    Some(DecodedSettings {
        current_mode: frame[2],
        ticks_enabled: (ticks_byte & 0x01) != 0,
        spectrum_auto_reset: SpectrumAutoReset::from_wire((ticks_byte >> 1) & 0x03),
        ticks_scale: frame[4].clamp(1, 250),
        ticks_led: frame[5] != 0,
        ticks_buzzer: frame[6] != 0,
        tick_sound_type: TickSoundType::from_wire(tick_sound_wire),
        alarm1_enabled: (alarm_bits & 0x01) != 0,
        alarm1_led: (alarm_bits & 0x02) != 0,
        alarm1_sound: (alarm_bits & 0x04) != 0,
        alarm1_vibro: (alarm_bits & 0x08) != 0,
        alarm2_enabled: (alarm_bits & 0x10) != 0,
        alarm2_led: (alarm_bits & 0x20) != 0,
        alarm2_sound: (alarm_bits & 0x40) != 0,
        alarm2_vibro: (alarm_bits & 0x80) != 0,
        spectrum_detail: SpectrumDetail::from_wire(frame[11]),
        ble_mode: BleMode::from_wire(frame[15]),
        led_flash_10ms: u16::from_le_bytes([frame[16], frame[17]]).clamp(1, 20),
        energy_range: EnergyRange::from_wire(frame[18]).unwrap_or(EnergyRange::Mid),
        alarm1_cps: u16::from_le_bytes([frame[19], frame[20]]),
        alarm2_ur_h: u16::from_le_bytes([frame[21], frame[22]]),
        averaging_level: AveragingLevel::from_wire(frame[23]),
        button_single: ButtonFunction::from_wire(frame[24]),
        button_double: ButtonFunction::from_wire(frame[25]),
        button_triple: ButtonFunction::from_wire(frame[26]),
        alarm1_ticks: (alarm_ticks & 0x01) != 0,
        alarm2_ticks: (alarm_ticks & 0x02) != 0,
        noise_filter_range: frame[28].clamp(20, 100),
    })
}

fn unpack_value(v: u16) -> f64 {
    // NOTE: RaySID encodes rate values as `(mantissa = v % 6000) * 10^(v / 6000)`.
    let mult10 = u32::from(v / 6000);
    let res = f64::from(v % 6000);
    res * 10.0_f64.powi(mult10 as i32)
}

/// Verifies a `0x17` CPS packet 24-bit `checksum3`.
#[must_use]
pub fn verify_cps_checksum(packet: &[u8]) -> bool {
    let Some(frame) = strip_optional_delimiter(packet) else {
        return false;
    };
    frame.len() >= 8 && frame[1] == 0x17 && verify_packet_checksum(frame)
}

/// Verifies a 24-bit spectrum packet (`0x30..=0x32`) `checksum3` stored in the last 3 frame bytes.
///
/// Requires at least 10 frame bytes (7-byte spectrum header + 3-byte checksum).
#[must_use]
pub fn verify_spectrum_checksum(packet: &[u8]) -> bool {
    let Some(frame) = strip_optional_delimiter(packet) else {
        return false;
    };
    frame.len() >= 10 && matches!(frame[1], 0x30..=0x32) && verify_packet_checksum(frame)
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
    pub fn from_setting_str(s: &str) -> Option<Self> {
        match s {
            "Low (25-1000 keV)" | "Low" => Some(Self::Low),
            "Mid (30-2000 keV)" | "Mid" => Some(Self::Mid),
            "High (45-3500 keV)" | "High (40-3500 keV)" | "High" => Some(Self::High),
            _ => None,
        }
    }

    /// Decodes the wire `opamp` byte (`8`=Low, `4`=Mid, `2`=High).
    #[must_use]
    pub const fn from_wire(v: u8) -> Option<Self> {
        match v {
            8 => Some(Self::Low),
            4 => Some(Self::Mid),
            2 => Some(Self::High),
            _ => None,
        }
    }
}

impl AveragingLevel {
    /// Decodes the wire `averagingLevel` byte.
    #[must_use]
    pub const fn from_wire(v: u8) -> Self {
        match v {
            1 => Self::HighSens,
            16 => Self::LowSens,
            64 => Self::VeryHighAcc,
            _ => Self::Medium,
        }
    }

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
    pub fn from_setting_str(s: &str) -> Option<Self> {
        match s {
            "High Sensitivity / Low Accuracy" => Some(Self::HighSens),
            "Medium" => Some(Self::Medium),
            "Low Sensitivity / High Accuracy" => Some(Self::LowSens),
            "Very High Accuracy (Deep Smoothing)" => Some(Self::VeryHighAcc),
            _ => None,
        }
    }
}

impl SpectrumDetail {
    /// Decodes the wire `spectrumDetalization` byte.
    #[must_use]
    pub const fn from_wire(v: u8) -> Self {
        match v {
            1 => Self::Full1800,
            3 => Self::Medium600,
            9 => Self::Coarse200,
            _ => Self::Auto,
        }
    }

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
    pub fn from_setting_str(s: &str) -> Option<Self> {
        match s {
            "Auto" => Some(Self::Auto),
            "1800 ch (Full)" => Some(Self::Full1800),
            "600 ch (Medium)" => Some(Self::Medium600),
            "200 ch (Coarse)" => Some(Self::Coarse200),
            _ => None,
        }
    }
}

impl SpectrumAutoReset {
    /// Decodes the wire 2-bit `spectrumAutoReset` value.
    #[must_use]
    pub const fn from_wire(v: u8) -> Self {
        match v {
            1 => Self::On,
            2 => Self::OnWithBeep,
            _ => Self::Off,
        }
    }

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
    pub fn from_setting_str(s: &str) -> Option<Self> {
        match s {
            "Off" => Some(Self::Off),
            "On" => Some(Self::On),
            "On + Beep" => Some(Self::OnWithBeep),
            _ => None,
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

    /// Decodes the 16-bit wire `tick_length` preset (`1..=5`, `11..=15`).
    #[must_use]
    pub const fn from_wire(v: u16) -> Self {
        match v {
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
    pub fn from_setting_str(s: &str) -> Option<Self> {
        match s {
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
}

impl BleMode {
    /// Decodes the wire `advertisingInterval` byte (`1..=3`).
    #[must_use]
    pub const fn from_wire(v: u8) -> Self {
        match v {
            1 => Self::Fast,
            3 => Self::BatterySaving,
            _ => Self::Medium,
        }
    }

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
    pub fn from_setting_str(s: &str) -> Option<Self> {
        match s {
            "Fast / Long Range (50 ms)" => Some(Self::Fast),
            "Medium (150 ms)" => Some(Self::Medium),
            "Battery Saving (450 ms)" => Some(Self::BatterySaving),
            _ => None,
        }
    }
}

impl ButtonFunction {
    /// Decodes the wire button function byte (`0..=4`).
    #[must_use]
    pub const fn from_wire(v: u8) -> Self {
        match v {
            1 => Self::ClicksSound,
            2 => Self::AlarmsToggle,
            3 => Self::RestartSpectrum,
            4 => Self::RebootBt,
            _ => Self::None,
        }
    }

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
    pub fn from_setting_str(s: &str) -> Option<Self> {
        match s {
            "None" => Some(Self::None),
            "Clicks Sound On/Off" => Some(Self::ClicksSound),
            "Alarms On/Off" => Some(Self::AlarmsToggle),
            "Restart Spectrum" => Some(Self::RestartSpectrum),
            "Reboot Bluetooth" => Some(Self::RebootBt),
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
        self.spectrum[chunk.start_ch..chunk.start_ch + len].copy_from_slice(&chunk.values[..len]);
    }

    /// Applies sparse live channel updates (`148..=171` packets) into `self.spectrum`.
    pub fn insert_sparse(&mut self, entries: &[SparseSpectrumEntry]) {
        for entry in entries {
            if entry.channel_div > 0
                && let Some(end) = entry.start_ch.checked_add(entry.channel_div)
                && end <= self.spectrum.len()
            {
                self.spectrum[entry.start_ch..end].fill(entry.scaled_value);
            }
        }
    }

    /// Creates a zero-initialized 1,800-channel accumulator.
    #[must_use]
    pub fn new() -> Self {
        Self {
            spectrum: vec![0.0; NUM_CHANNELS],
            counts: 0,
            uptime_secs: 0.0,
            energy: 0,
            high_energy_counts: 0,
        }
    }

    /// Zeros all channel counts and metadata counters.
    pub fn reset(&mut self) {
        self.spectrum.fill(0.0);
        self.counts = 0;
        self.uptime_secs = 0.0;
        self.energy = 0;
        self.high_energy_counts = 0;
    }

    /// Updates total counts, uptime, and energy metadata from a decoded `0x01` packet,
    /// clearing stale spectrum bins when a device-initiated spectrum restart is detected.
    pub fn update_meta(&mut self, meta: &DecodedMeta) {
        if u64::from(meta.counts) * 2 < u64::from(self.counts) {
            self.spectrum.fill(0.0);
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

impl SpectrumDecodeState<'_> {
    fn decode_12bit_deltas(&mut self, pkt: &[u8], point_amount: usize) -> Option<()> {
        let mut count = 0;
        while count < point_amount {
            if self.pos + 1 >= pkt.len() {
                return None;
            }
            let mut diff1 = (i32::from(pkt[self.pos]) << 4) | (i32::from(pkt[self.pos + 1]) >> 4);
            if diff1 >= 0x800 {
                diff1 -= 0x1000;
            }
            self.push_delta(diff1)?;
            count += 1;
            self.pos += 2;

            if count < point_amount {
                let byte = *pkt.get(self.pos)?;
                let mut diff2 = ((i32::from(pkt[self.pos - 1]) & 0x0F) << 8) | i32::from(byte);
                if diff2 >= 0x800 {
                    diff2 -= 0x1000;
                }
                self.push_delta(diff2)?;
                count += 1;
                self.pos += 1;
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
                    self.push_delta(i32::from(byte as i8))?;
                    self.pos += 1;
                }
                Some(())
            }
            2 => self.decode_12bit_deltas(pkt, point_amount),
            3 => {
                for _ in 0..point_amount {
                    if self.pos + 1 >= pkt.len() {
                        return None;
                    }
                    let diff = i32::from(i16::from_le_bytes([pkt[self.pos], pkt[self.pos + 1]]));
                    self.push_delta(diff)?;
                    self.pos += 2;
                }
                Some(())
            }
            4 => {
                if self.pos + 2 >= pkt.len() {
                    return None;
                }
                let mut diff = i32::from(pkt[self.pos + 2])
                    | (i32::from(pkt[self.pos + 1]) << 8)
                    | (i32::from(pkt[self.pos]) << 16);
                if diff > 0x7F_FFFF {
                    diff -= 0x100_0000;
                }
                self.push_delta(diff)?;
                self.pos += 3;
                Some(())
            }
            _ => None,
        }
    }

    fn decode_nibble_deltas(&mut self, pkt: &[u8], point_amount: usize) -> Option<()> {
        let mut count = 0;
        while count < point_amount {
            let byte = *pkt.get(self.pos)?;
            let hi_nibble = i32::from(byte >> 4);
            let diff1 = if hi_nibble > 7 {
                hi_nibble - 16
            } else {
                hi_nibble
            };
            self.push_delta(diff1)?;
            count += 1;

            if count < point_amount {
                let lo_nibble = i32::from(byte & 0x0F);
                let diff2 = if lo_nibble > 7 {
                    lo_nibble - 16
                } else {
                    lo_nibble
                };
                self.push_delta(diff2)?;
                count += 1;
            }
            self.pos += 1;
        }
        Some(())
    }

    fn push_delta(&mut self, diff: i32) -> Option<()> {
        self.current_value = self.current_value.checked_add(diff)?;
        if self.push_div() { Some(()) } else { None }
    }

    fn push_div(&mut self) -> bool {
        let scaled = (f64::from(self.current_value) / (self.channel_div as f64)).max(0.0);
        for _ in 0..self.channel_div {
            if self.x < NUM_CHANNELS {
                self.values.push(scaled);
            }
            self.x += 1;
        }
        true
    }
}

const CALIB_POLY_DEGREE: usize = 12;
const CALIB_POLY_TERMS: usize = CALIB_POLY_DEGREE + 1;

fn sanitize_channel_th_avg(channel_th_avg: f64) -> f64 {
    if !channel_th_avg.is_finite() || channel_th_avg <= 0.0 {
        DEFAULT_CHANNEL_TH_AVG
    } else {
        channel_th_avg.clamp(MIN_CHANNEL_TH_AVG, MAX_CHANNEL_TH_AVG)
    }
}

/// Evaluates `SpectrumUtils.channel2kevOld` (`SpectrumUtils.java:485-626`) for one `RaySID` channel.
#[must_use]
#[expect(
    clippy::suboptimal_flops,
    reason = "matches upstream SpectrumUtils.java piecewise anchor formulas verbatim"
)]
pub fn channel_to_kev_piecewise(channel: f64, channel_th_avg: f64, range: EnergyRange) -> f64 {
    if !(40.0..=1800.0).contains(&channel) {
        return 0.0;
    }
    let f = sanitize_channel_th_avg(channel_th_avg);
    let d = 847.0 - f;

    let interp_table = |chs: &[f64], kevs: &[f64]| -> f64 {
        for idx in 1..chs.len() {
            let x1 = chs[idx];
            if channel <= x1 {
                let x0 = chs[idx - 1];
                let y0 = kevs[idx - 1];
                let denom = (x1 - x0).max(1e-9);
                return y0 + (kevs[idx] - y0) * (channel - x0) / denom;
            }
        }
        *kevs.last().unwrap_or(&0.0)
    };

    match range {
        EnergyRange::Low => {
            let chs = [
                40.0,
                100.0,
                223.0 - 0.21 * d,
                357.0 - 0.53 * d,
                685.0 - 0.927 * d,
                847.0 - 1.0 * d,
                992.0 - 0.995 * d,
                1081.0 - 0.97 * d,
                1120.0 - 0.95 * d,
                1381.0 - 0.6 * d,
                1454.0 - 0.39 * d,
                1474.0 - 0.29 * d,
                1500.0,
                1700.0,
                1800.0,
            ];
            let kevs = [
                8.0, 32.0, 59.5, 93.0, 185.7, 239.0, 295.0, 338.0, 352.0, 511.0, 583.0, 609.0,
                661.7, 911.0, 1000.0,
            ];
            interp_table(&chs, &kevs)
        }
        EnergyRange::Mid => {
            let chs = [
                40.0,
                0.1126 * f,
                100.0,
                0.2023 * f,
                0.6318 * f,
                0.8376 * f,
                1.2091 * f,
                1.2749 * f,
                1.5094 * f,
                1.9279 * f,
                2.0007 * f,
                1800.0,
            ];
            let kevs = [
                15.0, 26.3, 32.0, 59.6, 238.6, 338.3, 583.2, 661.7, 911.2, 1460.8, 1609.0, 2100.0,
            ];
            interp_table(&chs, &kevs)
        }
        EnergyRange::High => {
            let chs = [
                40.0,
                100.0,
                0.1556 * f,
                0.378 * f,
                0.4929 * f,
                0.7386 * f,
                0.7995 * f,
                0.9892 * f,
                1.2847 * f,
                1.3399 * f,
                1.6559 * f,
                1800.0,
            ];
            let kevs = [
                20.0, 32.0, 59.6, 238.6, 338.3, 583.2, 661.7, 930.0, 1460.8, 1609.0, 2614.5, 3500.0,
            ];
            interp_table(&chs, &kevs)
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
pub fn default_channel_energies_kev(range: EnergyRange, channel_th_avg: f64) -> Vec<f64> {
    let f = sanitize_channel_th_avg(channel_th_avg);
    let (start_kev, end_kev) = match range {
        EnergyRange::Low => (8.0, 1000.0),
        EnergyRange::Mid => (15.0, 2100.0),
        EnergyRange::High => (20.0, 3500.0),
    };

    let mut xk = [0.0_f64; 13];
    let mut yk = [0.0_f64; 13];
    xk[0] = 0.0;
    yk[0] = start_kev;
    for k in 1..=11 {
        let ch = (k * 150) as f64;
        xk[k] = ch;
        yk[k] = channel_to_kev_piecewise(ch, f, range);
    }
    xk[12] = (NUM_CHANNELS - 1) as f64;
    yk[12] = end_kev;

    let n = xk.len() - 1;
    let mut h = [0.0_f64; 12];
    for i in 0..n {
        h[i] = xk[i + 1] - xk[i];
    }

    let mut mu = [0.0_f64; 12];
    let mut z = [0.0_f64; 13];
    for i in 1..n {
        let g = 2.0 * (xk[i + 1] - xk[i - 1]) - h[i - 1] * mu[i - 1];
        mu[i] = h[i] / g;
        let num = 3.0 * (yk[i + 1] * h[i - 1] - yk[i] * (xk[i + 1] - xk[i - 1]) + yk[i - 1] * h[i])
            / (h[i - 1] * h[i]);
        z[i] = (num - h[i - 1] * z[i - 1]) / g;
    }

    let mut c = [0.0_f64; 13];
    let mut b = [0.0_f64; 12];
    let mut d = [0.0_f64; 12];
    for j in (0..n).rev() {
        c[j] = z[j] - mu[j] * c[j + 1];
        b[j] = (yk[j + 1] - yk[j]) / h[j] - h[j] * (c[j + 1] + 2.0 * c[j]) / 3.0;
        d[j] = (c[j + 1] - c[j]) / (3.0 * h[j]);
    }

    let mut out = Vec::with_capacity(NUM_CHANNELS);
    let mut seg = 0usize;
    for ch_idx in 0..NUM_CHANNELS {
        let xv = ch_idx as f64;
        while seg + 1 < n && xv >= xk[seg + 1] {
            seg += 1;
        }
        let dx = xv - xk[seg];
        out.push(yk[seg] + dx * (b[seg] + dx * (c[seg] + dx * d[seg])));
    }
    out
}

fn horner_eval(coeffs: &[f64], x: f64) -> f64 {
    coeffs.iter().fold(0.0, |acc, &c| acc.mul_add(x, c))
}

fn solve_linear_13(
    mut a: [[f64; CALIB_POLY_TERMS]; CALIB_POLY_TERMS],
    mut b: [f64; CALIB_POLY_TERMS],
) -> Option<[f64; CALIB_POLY_TERMS]> {
    for col in 0..CALIB_POLY_TERMS {
        let mut pivot_row = col;
        let mut pivot_abs = a[col][col].abs();
        for (row, a_row) in a.iter().enumerate().skip(col + 1) {
            let cand = a_row[col].abs();
            if cand > pivot_abs {
                pivot_abs = cand;
                pivot_row = row;
            }
        }
        if !pivot_abs.is_finite() || pivot_abs < 1e-15 {
            return None;
        }
        if pivot_row != col {
            a.swap(col, pivot_row);
            b.swap(col, pivot_row);
        }
        let diag = a[col][col];
        for row in (col + 1)..CALIB_POLY_TERMS {
            let factor = a[row][col] / diag;
            a[row][col] = 0.0;
            for k in (col + 1)..CALIB_POLY_TERMS {
                a[row][k] = (-factor).mul_add(a[col][k], a[row][k]);
            }
            b[row] = (-factor).mul_add(b[col], b[row]);
        }
    }

    let mut x = [0.0_f64; CALIB_POLY_TERMS];
    for row in (0..CALIB_POLY_TERMS).rev() {
        let mut sum = b[row];
        for col in (row + 1)..CALIB_POLY_TERMS {
            sum = (-a[row][col]).mul_add(x[col], sum);
        }
        let val = sum / a[row][row];
        if !val.is_finite() {
            return None;
        }
        x[row] = val;
    }
    Some(x)
}

/// Fits a strictly monotonic descending-degree polynomial `[a_d, ..., a_1, a_0]` (`keV` vs channel)
/// to [`default_channel_energies_kev`] for the given [`EnergyRange`] and `channelThAvg`.
#[must_use]
pub fn default_calibration_coefficients(range: EnergyRange, channel_th_avg: f64) -> Vec<f64> {
    let ys = default_channel_energies_kev(range, channel_th_avg);
    let scale = (NUM_CHANNELS - 1) as f64;

    let mut vtv = [[0.0_f64; CALIB_POLY_TERMS]; CALIB_POLY_TERMS];
    let mut dtd = [[0.0_f64; CALIB_POLY_TERMS]; CALIB_POLY_TERMS];
    let mut rhs = [0.0_f64; CALIB_POLY_TERMS];

    for (ch_idx, &y) in ys.iter().enumerate() {
        let u = (ch_idx as f64) / scale;
        let mut upow = [1.0_f64; CALIB_POLY_TERMS];
        for p in 1..CALIB_POLY_TERMS {
            upow[p] = upow[p - 1] * u;
        }
        let mut v_row = [0.0_f64; CALIB_POLY_TERMS];
        let mut d2_row = [0.0_f64; CALIB_POLY_TERMS];
        for col in 0..CALIB_POLY_TERMS {
            let p = CALIB_POLY_DEGREE - col;
            v_row[col] = upow[p];
            if p >= 2 {
                d2_row[col] = ((p * (p - 1)) as f64) * upow[p - 2];
            }
        }
        for i in 0..CALIB_POLY_TERMS {
            rhs[i] = v_row[i].mul_add(y, rhs[i]);
            for j in i..CALIB_POLY_TERMS {
                vtv[i][j] = v_row[i].mul_add(v_row[j], vtv[i][j]);
                dtd[i][j] = d2_row[i].mul_add(d2_row[j], dtd[i][j]);
            }
        }
    }
    for i in 0..CALIB_POLY_TERMS {
        for j in 0..i {
            vtv[i][j] = vtv[j][i];
            dtd[i][j] = dtd[j][i];
        }
    }

    for lam in [0.0_f64, 1e-8, 5e-8, 2e-7, 1e-6, 5e-6, 2e-5] {
        let mut mat = vtv;
        if lam > 0.0 {
            for i in 0..CALIB_POLY_TERMS {
                for j in 0..CALIB_POLY_TERMS {
                    mat[i][j] = lam.mul_add(dtd[i][j], mat[i][j]);
                }
            }
        }
        let Some(cu) = solve_linear_13(mat, rhs) else {
            continue;
        };
        let mut coeffs = Vec::with_capacity(CALIB_POLY_TERMS);
        for (col, &c_val) in cu.iter().enumerate() {
            let p = (CALIB_POLY_DEGREE - col) as i32;
            coeffs.push(c_val / scale.powi(p));
        }
        if !coeffs.iter().all(|c| c.is_finite()) {
            continue;
        }
        let mut prev = horner_eval(&coeffs, 0.0);
        let mut strictly_monotonic = prev.is_finite();
        for ch_idx in 1..NUM_CHANNELS {
            let cur = horner_eval(&coeffs, ch_idx as f64);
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
    let y0 = ys.first().copied().unwrap_or(0.0);
    let y1 = ys.last().copied().unwrap_or(scale);
    vec![(y1 - y0) / scale, y0]
}
