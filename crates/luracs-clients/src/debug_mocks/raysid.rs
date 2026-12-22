//! Stateful in-memory [`DeviceLink`] responder emulating a `RaySID` BLE detector.

use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::Notify;

use super::synth::{NuclidePreset, NuclideSampler, SamplerConfig};
use crate::devices::raysid::protocol::{
    AlarmConfig, AlarmFlags, AveragingLevel, BleMode, ButtonFunction, DecodedSettings, EnergyRange,
    NUM_CHANNELS, SpectrumAutoReset, SpectrumDetail, TickConfig, TickSoundType, checksum_decode,
};
use crate::link::{DeviceLink, LinkError, LinkStatus, ReconnectPolicy};
use crate::runner::CancelToken;

/// Stateful in-memory `RaySID` BLE link for `--debug` sessions.
#[derive(Debug)]
pub(super) struct MockRaysidLink {
    address: String,
    policy: ReconnectPolicy,
    rx_notify: Notify,
    state: Mutex<RaysidMockState>,
}

#[derive(Debug)]
struct RaysidMockState {
    closed: bool,
    rx_queue: VecDeque<Vec<u8>>,
    sampler: NuclideSampler,
    settings: DecodedSettings,
}

impl MockRaysidLink {
    pub(super) fn new(address: impl Into<String>) -> Self {
        let mut state = RaysidMockState::default();
        push_telemetry_and_spectrum(&mut state);
        state
            .rx_queue
            .push_back(encode_settings_packet(&state.settings));
        Self {
            address: address.into(),
            policy: ReconnectPolicy::ble_default(),
            rx_notify: Notify::new(),
            state: Mutex::new(state),
        }
    }
}

impl Default for RaysidMockState {
    fn default() -> Self {
        let sampler = NuclideSampler::new(SamplerConfig {
            calib: [0.0_f64, 1.11_f64, 0.0_f64],
            channels: NUM_CHANNELS,
            fwhm_at_662_kev: 52.0_f64,
            mean_cps: 150.0_f64,
            nuclide: NuclidePreset::Cs137,
            seed: 0x0A51_D001,
        });
        Self {
            closed: false,
            rx_queue: VecDeque::new(),
            sampler,
            settings: default_debug_settings(),
        }
    }
}

#[async_trait]
impl DeviceLink for MockRaysidLink {
    fn address_name(&self) -> &str {
        &self.address
    }

    async fn close(&self) -> Result<(), LinkError> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .closed = true;
        self.rx_notify.notify_waiters();
        Ok(())
    }

    async fn reconnect(&self, _cancel: &CancelToken) -> Result<(), LinkError> {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.closed = false;
        guard.rx_queue.clear();
        push_telemetry_and_spectrum(&mut guard);
        let pkt = encode_settings_packet(&guard.settings);
        guard.rx_queue.push_back(pkt);
        drop(guard);
        self.rx_notify.notify_waiters();
        Ok(())
    }

    fn reconnect_policy(&self) -> &ReconnectPolicy {
        &self.policy
    }

    async fn recv(&self, timeout: Duration) -> Result<Vec<u8>, LinkError> {
        let deadline = tokio::time::Instant::now()
            .checked_add(timeout)
            .unwrap_or_else(tokio::time::Instant::now);
        loop {
            let notified = self.rx_notify.notified();
            {
                let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                if guard.closed {
                    return Err(LinkError::Disconnected(self.address.clone()));
                }
                if let Some(pkt) = guard.rx_queue.pop_front() {
                    return Ok(pkt);
                }
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return Err(LinkError::Timeout(timeout));
            }
        }
    }

    async fn send(&self, data: &[u8]) -> Result<(), LinkError> {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.closed {
            return Err(LinkError::Disconnected(self.address.clone()));
        }
        let pushed = handle_tx2_command(&mut guard, data);
        drop(guard);
        if pushed {
            self.rx_notify.notify_waiters();
        }
        Ok(())
    }

    fn status(&self) -> LinkStatus {
        if self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .closed
        {
            LinkStatus::Disconnected
        } else {
            LinkStatus::Connected
        }
    }
}

fn append_checksum_and_delim(frame: &mut Vec<u8>) {
    let total_len = frame.len().saturating_add(3);
    let len_byte = if total_len == 256 {
        0_u8
    } else {
        u8::try_from(total_len).unwrap_or(0)
    };
    if let Some(slot) = frame.first_mut() {
        *slot = len_byte;
    }
    let crc = checksum_decode(frame);
    frame.push(u8::try_from(crc & 0xFF).unwrap_or(0));
    frame.push(u8::try_from((crc >> 8_u32) & 0xFF).unwrap_or(0));
    frame.push(u8::try_from((crc >> 16_u32) & 0xFF).unwrap_or(0));
    frame.push(0x55);
}

const fn apply_alarm_opcode(settings: &mut DecodedSettings, op: u8, arg0: u8, arg1: u8) {
    let on = arg0 != 0;
    match op {
        0x17 => settings.alarm1.enabled = on,
        0x13 => settings.alarm1.threshold = u16::from_be_bytes([arg0, arg1]),
        0x05 => settings.alarm1.flags.set_led(on),
        0x06 => settings.alarm1.flags.set_sound(on),
        0x07 => settings.alarm1.flags.set_vibro(on),
        0x3B => settings.alarm1.flags.set_ticks(on),
        0x18 => settings.alarm2.enabled = on,
        0x14 => settings.alarm2.threshold = u16::from_be_bytes([arg0, arg1]),
        0x08 => settings.alarm2.flags.set_led(on),
        0x09 => settings.alarm2.flags.set_sound(on),
        0x0A => settings.alarm2.flags.set_vibro(on),
        0x3C => settings.alarm2.flags.set_ticks(on),
        _ => {}
    }
}

const fn apply_button_mapping(settings: &mut DecodedSettings, which: u8, func_wire: u8) {
    let func = ButtonFunction::from_wire(func_wire);
    match which {
        1 => settings.button_single = func,
        2 => settings.button_double = func,
        3 => settings.button_triple = func,
        _ => {}
    }
}

fn apply_general_opcode(settings: &mut DecodedSettings, op: u8, arg0: u8, arg1: u8) {
    match op {
        0x02 => settings.ticks.led = arg0 != 0,
        0x03 => settings.ticks.buzzer = arg0 != 0,
        0x0F => *settings = default_debug_settings(),
        0x15 => settings.ticks.enabled = arg0 != 0,
        0x16 => settings.ticks.scale = arg0.clamp(1, 250),
        0x19 => {
            settings.ticks.sound_type = TickSoundType::from_wire(u16::from_be_bytes([arg0, arg1]));
        }
        0x1E => {
            if let Some(range) = EnergyRange::from_wire(arg0) {
                settings.energy_range = range;
            }
        }
        0x32 => settings.led_flash_10ms = u16::from_be_bytes([arg0, arg1]).clamp(1, 20),
        0x39 => settings.averaging_level = AveragingLevel::from_wire(arg0),
        0x3A => apply_button_mapping(settings, arg0, arg1),
        0x3F => settings.spectrum_detail = SpectrumDetail::from_wire(arg0),
        0x4B => settings.noise_filter_range = arg0.clamp(20, 100),
        0x5A => settings.spectrum_auto_reset = SpectrumAutoReset::from_wire(arg0),
        0x5C => settings.ble_mode = BleMode::from_wire(arg0),
        _ => {}
    }
}

const fn default_debug_settings() -> DecodedSettings {
    DecodedSettings {
        alarm1: AlarmConfig {
            enabled: true,
            flags: AlarmFlags::from_bits(0b0011),
            threshold: 100,
        },
        alarm2: AlarmConfig {
            enabled: true,
            flags: AlarmFlags::from_bits(0b0111),
            threshold: 200,
        },
        averaging_level: AveragingLevel::HighSens,
        ble_mode: BleMode::Fast,
        button_double: ButtonFunction::ClicksSound,
        button_single: ButtonFunction::RestartSpectrum,
        button_triple: ButtonFunction::None,
        current_mode: 0,
        energy_range: EnergyRange::Mid,
        led_flash_10ms: 5,
        noise_filter_range: 50,
        spectrum_auto_reset: SpectrumAutoReset::from_wire(0),
        spectrum_detail: SpectrumDetail::Full1800,
        ticks: TickConfig {
            buzzer: true,
            enabled: true,
            led: true,
            scale: 10,
            sound_type: TickSoundType::Type1,
        },
    }
}

fn encode_cps_packet(cps: f64, dose_usv_h: f64) -> Vec<u8> {
    let mut pkt = vec![0_u8; 15];
    put_byte(&mut pkt, 1, 0x17);
    // Record 0: CPS (type=0, value in 1/100 cps)
    put_byte(&mut pkt, 2, 0);
    let cps_raw = u16::try_from(f64_to_u32_clamped(cps * 100.0_f64).min(u32::from(u16::MAX)))
        .unwrap_or(u16::MAX);
    put_u16_le(&mut pkt, 3, cps_raw);
    // Record 1: Dose rate (type=1, value in 1/1000 uSv/h)
    put_byte(&mut pkt, 5, 1);
    let dr_raw = u16::try_from(f64_to_u32_clamped(dose_usv_h * 1_000.0_f64).min(u32::from(u16::MAX)))
        .unwrap_or(u16::MAX);
    put_u16_le(&mut pkt, 6, dr_raw);
    append_checksum_and_delim(&mut pkt);
    pkt
}

fn encode_meta_packet(total_counts: u32, live_secs: f64) -> Vec<u8> {
    let uptime_12hz = f64_to_u32_clamped(live_secs * 12.0_f64);
    let mut pkt = vec![0_u8; 17];
    put_byte(&mut pkt, 1, 0x01);
    if let Some(slot) = pkt.get_mut(2..6) {
        slot.copy_from_slice(&total_counts.to_le_bytes());
    }
    if let Some(slot) = pkt.get_mut(6..10) {
        slot.copy_from_slice(&uptime_12hz.to_le_bytes());
    }
    append_checksum_and_delim(&mut pkt);
    pkt
}

fn encode_settings_packet(cfg: &DecodedSettings) -> Vec<u8> {
    let mut pkt = vec![0_u8; 29];
    put_byte(&mut pkt, 1, 0x0A);
    put_byte(&mut pkt, 2, cfg.current_mode);
    put_byte(
        &mut pkt,
        3,
        u8::from(cfg.ticks.enabled) | ((cfg.spectrum_auto_reset as u8) << 1_u8),
    );
    put_byte(&mut pkt, 4, cfg.ticks.scale.clamp(1, 250));
    put_byte(&mut pkt, 5, u8::from(cfg.ticks.led));
    put_byte(&mut pkt, 6, u8::from(cfg.ticks.buzzer));
    put_u16_le(&mut pkt, 8, cfg.ticks.sound_type as u16);
    put_byte(&mut pkt, 10, pack_alarm_bits(cfg));
    put_byte(&mut pkt, 11, cfg.spectrum_detail as u8);
    put_byte(&mut pkt, 15, cfg.ble_mode as u8);
    put_u16_le(&mut pkt, 16, cfg.led_flash_10ms);
    put_byte(&mut pkt, 18, cfg.energy_range as u8);
    put_u16_le(&mut pkt, 19, cfg.alarm1.threshold);
    put_u16_le(&mut pkt, 21, cfg.alarm2.threshold);
    put_byte(&mut pkt, 23, cfg.averaging_level as u8);
    put_byte(&mut pkt, 24, cfg.button_single as u8);
    put_byte(&mut pkt, 25, cfg.button_double as u8);
    put_byte(&mut pkt, 26, cfg.button_triple as u8);
    put_byte(
        &mut pkt,
        27,
        u8::from(cfg.alarm1.flags.ticks()) | (u8::from(cfg.alarm2.flags.ticks()) << 1_u8),
    );
    put_byte(&mut pkt, 28, cfg.noise_filter_range.clamp(20, 100));
    append_checksum_and_delim(&mut pkt);
    pkt
}

fn encode_spectrum_chunk_0x30(start_ch: usize, slice: &[u32]) -> Vec<u8> {
    let start_u16 = u16::try_from(start_ch).unwrap_or(0);
    let first = i32::try_from(slice.first().copied().unwrap_or(0)).unwrap_or(0_i32);
    let first_u24 = first.cast_unsigned() & 0x00FF_FFFF;
    let mut pkt = Vec::with_capacity(14_usize.saturating_add(slice.len().saturating_mul(4)));
    pkt.push(0x00);
    pkt.push(0x30);
    pkt.extend_from_slice(&start_u16.to_le_bytes());
    pkt.push(u8::try_from(first_u24 & 0xFF).unwrap_or(0));
    pkt.push(u8::try_from((first_u24 >> 8_u32) & 0xFF).unwrap_or(0));
    pkt.push(u8::try_from((first_u24 >> 16_u32) & 0xFF).unwrap_or(0));

    let mut prev = first;
    for &cnt in slice.iter().skip(1) {
        let cur = i32::try_from(cnt).unwrap_or(prev);
        let diff = cur.saturating_sub(prev);
        let raw = if diff < 0_i32 {
            diff.saturating_add(0x0100_0000_i32).cast_unsigned() & 0x00FF_FFFF
        } else {
            diff.cast_unsigned() & 0x00FF_FFFF
        };
        // Header 0x00 => point_type = 4 (24-bit signed big-endian delta).
        pkt.push(0x00);
        pkt.push(u8::try_from((raw >> 16_u32) & 0xFF).unwrap_or(0));
        pkt.push(u8::try_from((raw >> 8_u32) & 0xFF).unwrap_or(0));
        pkt.push(u8::try_from(raw & 0xFF).unwrap_or(0));
        prev = cur;
    }
    append_checksum_and_delim(&mut pkt);
    pkt
}

fn encode_status_packet() -> Vec<u8> {
    let mut pkt = vec![0_u8; 14];
    put_byte(&mut pkt, 1, 0x02);
    // 24.5 C -> raw = (24.5 + 100) * 10 = 1245
    put_u16_le(&mut pkt, 2, 1_245);
    // 87.0% battery -> 870 tenths of a percent
    put_u16_le(&mut pkt, 4, 870);
    put_byte(&mut pkt, 11, 0x01); // temp_ok
    append_checksum_and_delim(&mut pkt);
    pkt
}

fn extract_tx2_payload(frame: &[u8]) -> Option<&[u8]> {
    if frame.len() < 9 || frame.first() != Some(&0xFF) || frame.get(2) != Some(&0xEE) {
        return None;
    }
    frame.get(7..frame.len().saturating_sub(1))
}

fn f64_to_u32_clamped(val: f64) -> u32 {
    if !val.is_finite() || val <= 0.0_f64 {
        return 0;
    }
    let clamped = val.floor().min(f64::from(u32::MAX));
    let mut out = 0_u32;
    for bit in (0_u32..32_u32).rev() {
        let candidate = out | (1_u32 << bit);
        if f64::from(candidate) <= clamped {
            out = candidate;
        }
    }
    out
}

fn handle_tx2_command(state: &mut RaysidMockState, frame: &[u8]) -> bool {
    let Some(payload) = extract_tx2_payload(frame) else {
        return false;
    };
    let Some(&op) = payload.first() else {
        return false;
    };
    let arg0 = payload.get(1).copied().unwrap_or(0);
    let arg1 = payload.get(2).copied().unwrap_or(0);

    if op == 0x1B && arg0 == 0x01 {
        let pkt = encode_settings_packet(&state.settings);
        state.rx_queue.push_back(pkt);
        return true;
    }
    if op == 0x12 || op == 0x3E {
        push_telemetry_and_spectrum(state);
        return true;
    }
    if op == 0x10 || op == 0x1E {
        state.sampler.clear();
    }
    apply_general_opcode(&mut state.settings, op, arg0, arg1);
    apply_alarm_opcode(&mut state.settings, op, arg0, arg1);
    false
}

fn pack_alarm_bits(cfg: &DecodedSettings) -> u8 {
    let a1_bits = u8::from(cfg.alarm1.enabled)
        | ((u8::from(cfg.alarm1.flags.led())
            | (u8::from(cfg.alarm1.flags.sound()) << 1_u8)
            | (u8::from(cfg.alarm1.flags.vibro()) << 2_u8))
            << 1_u8);
    let a2_bits = (u8::from(cfg.alarm2.enabled) << 4_u8)
        | ((u8::from(cfg.alarm2.flags.led())
            | (u8::from(cfg.alarm2.flags.sound()) << 1_u8)
            | (u8::from(cfg.alarm2.flags.vibro()) << 2_u8))
            << 5_u8);
    a1_bits | a2_bits
}

fn push_telemetry_and_spectrum(state: &mut RaysidMockState) {
    state.sampler.sample_elapsed();
    let total = state.sampler.total_counts();
    let live = state.sampler.live_time_secs();
    let cps = state.sampler.latest_cps();
    state.rx_queue.push_back(encode_status_packet());
    state.rx_queue.push_back(encode_cps_packet(cps, cps * 0.004_f64));
    state.rx_queue.push_back(encode_meta_packet(total, live));
    let counts = state.sampler.counts();
    let chunk_size = 50_usize;
    let mut start = 0_usize;
    while start < counts.len() {
        let end = start.saturating_add(chunk_size).min(counts.len());
        if let Some(slice) = counts.get(start..end) {
            state
                .rx_queue
                .push_back(encode_spectrum_chunk_0x30(start, slice));
        }
        start = end;
    }
}

fn put_byte(buf: &mut [u8], idx: usize, val: u8) {
    if let Some(slot) = buf.get_mut(idx) {
        *slot = val;
    }
}

fn put_u16_le(buf: &mut [u8], idx: usize, val: u16) {
    if let Some(slot) = buf.get_mut(idx..idx.saturating_add(2)) {
        slot.copy_from_slice(&val.to_le_bytes());
    }
}
