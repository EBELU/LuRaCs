//! TX command packet builders and TX2 framing for `RaySID`.

use super::{
    AveragingLevel, BleMode, ButtonFunction, EnergyRange, MAX_TX2_PAYLOAD_LEN, SpectrumAutoReset,
    SpectrumDetail, TickSoundType,
};
use crate::driver::DeviceError;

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

fn crc2(data: &[u8]) -> u8 {
    data.iter().fold(0_u8, |acc, &byte| acc ^ byte)
}
