//! Stateful in-memory [`DeviceLink`] responder emulating a `RaySID` BLE detector.

use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::Notify;

use crate::devices::raysid::protocol::{
    AlarmConfig, AlarmFlags, AveragingLevel, BleMode, ButtonFunction, DecodedSettings, EnergyRange,
    SpectrumAutoReset, SpectrumDetail, TickConfig, TickSoundType,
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
    settings: DecodedSettings,
}

impl MockRaysidLink {
    pub(super) fn new(address: impl Into<String>) -> Self {
        let mut state = RaysidMockState::default();
        state.rx_queue.push_back(encode_status_packet());
        state.rx_queue.push_back(encode_settings_packet(&state.settings));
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
        Self {
            closed: false,
            rx_queue: VecDeque::new(),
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
        guard.rx_queue.push_back(encode_status_packet());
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
    let mut sum = 0_u32;
    for &byte in frame.iter() {
        sum = sum.wrapping_add(u32::from(byte));
    }
    let crc = sum.wrapping_mul(1_234_567) & 0x00FF_FFFF;
    frame.push(u8::try_from(crc & 0xFF).unwrap_or(0));
    frame.push(u8::try_from((crc >> 8_u32) & 0xFF).unwrap_or(0));
    frame.push(u8::try_from((crc >> 16_u32) & 0xFF).unwrap_or(0));
    frame.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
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

fn apply_general_opcode(settings: &mut DecodedSettings, op: u8, arg0: u8, arg1: u8) {
    match op {
        0x02 => settings.ticks.led = arg0 != 0,
        0x03 => settings.ticks.buzzer = arg0 != 0,
        0x0F => *settings = default_debug_settings(),
        0x15 => settings.ticks.enabled = arg0 != 0,
        0x16 => settings.ticks.scale = arg0.clamp(1, 250),
        0x19 => settings.ticks.sound_type = TickSoundType::from_wire(u16::from_be_bytes([arg0, arg1])),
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

const fn apply_button_mapping(settings: &mut DecodedSettings, which: u8, func_wire: u8) {
    let func = ButtonFunction::from_wire(func_wire);
    match which {
        1 => settings.button_single = func,
        2 => settings.button_double = func,
        3 => settings.button_triple = func,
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

fn encode_status_packet() -> Vec<u8> {
    let mut pkt = vec![0_u8; 14];
    if let Some(slot) = pkt.get_mut(1) {
        *slot = 0x02;
    }
    // 24.5 C -> raw = (24.5 + 100) * 10 = 1245
    if let Some(slot) = pkt.get_mut(2..4) {
        slot.copy_from_slice(&1_245_u16.to_le_bytes());
    }
    // 87.0% battery -> 870 tenths of a percent
    if let Some(slot) = pkt.get_mut(4..6) {
        slot.copy_from_slice(&870_u16.to_le_bytes());
    }
    if let Some(slot) = pkt.get_mut(11) {
        *slot = 0x01; // temp_ok
    }
    pkt.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
    pkt
}

fn extract_tx2_payload(frame: &[u8]) -> Option<&[u8]> {
    // TX2 framing: [0xFF][crc2][0xEE][crc1: 4 bytes][data...][total_len: 1 byte]
    if frame.len() < 9 || frame.first() != Some(&0xFF) || frame.get(2) != Some(&0xEE) {
        return None;
    }
    frame.get(7..frame.len().saturating_sub(1))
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
    if op == 0x12 {
        state.rx_queue.push_back(encode_status_packet());
        return true;
    }
    apply_general_opcode(&mut state.settings, op, arg0, arg1);
    apply_alarm_opcode(&mut state.settings, op, arg0, arg1);
    false
}
