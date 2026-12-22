//! RX frame verification, checksum helpers, and telemetry/settings packet decoders for `RaySID`.

use super::{
    AlarmConfig, AlarmFlags, AveragingLevel, BleMode, ButtonFunction, DecodedCps, DecodedMeta,
    DecodedSettings, DecodedStatus, EnergyRange, MAX_CHANNEL_TH_AVG, MAX_PLAUSIBLE_UPTIME_SECS,
    MIN_CHANNEL_TH_AVG, OVERLOAD_MIN_CPS, OVERLOAD_MIN_DOSE_USV_H, PACKET_DELIMITER,
    SpectrumAutoReset, SpectrumDetail, TickConfig, TickSoundType,
};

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

pub(super) fn strip_optional_delimiter(packet: &[u8]) -> Option<&[u8]> {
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

pub(super) fn unpack_value(raw: u16) -> f64 {
    // NOTE: RaySID encodes rate values as `(mantissa = raw % 6000) * 10^(raw / 6000)`.
    let mult10 = u32::from(raw / 6000);
    let res = f64::from(raw % 6000);
    res * 10.0_f64.powi(mult10.cast_signed())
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
