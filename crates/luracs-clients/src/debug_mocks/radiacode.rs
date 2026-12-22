//! Stateful in-memory [`DeviceLink`] responder emulating a `RadiaCode-103G`.

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;

use crate::devices::radiacode::protocol::{Command, VirtualString, Vsfr, ctrl_flags};
use crate::link::{DeviceLink, LinkError, LinkStatus, ReconnectPolicy};
use crate::runner::CancelToken;

/// Stateful in-memory `RadiaCode` link for `--debug` sessions.
#[derive(Debug)]
pub(super) struct MockRadiacodeLink {
    address: String,
    policy: ReconnectPolicy,
    state: Mutex<RadiacodeMockState>,
}

#[derive(Debug)]
struct RadiacodeMockState {
    closed: bool,
    rx_queue: VecDeque<Vec<u8>>,
    started_at: Instant,
    vsfrs: HashMap<u32, u32>,
}

impl MockRadiacodeLink {
    pub(super) fn new(address: impl Into<String>) -> Self {
        Self {
            address: address.into(),
            policy: ReconnectPolicy::ble_default(),
            state: Mutex::new(RadiacodeMockState::default()),
        }
    }
}

impl Default for RadiacodeMockState {
    fn default() -> Self {
        let mut vsfrs = HashMap::new();
        let defaults: [(Vsfr, u32); 20] = [
            (Vsfr::DeviceLang, 1),
            (Vsfr::DeviceOn, 1),
            (Vsfr::DeviceTime, 0),
            (Vsfr::DispBrt, 6),
            (Vsfr::DispOffTime, 1),
            (Vsfr::DispDir, 0),
            (Vsfr::SoundOn, 1),
            (
                Vsfr::SoundCtrl,
                ctrl_flags::BUTTONS | ctrl_flags::CLICKS | ctrl_flags::ALARMS,
            ),
            (Vsfr::VibroOn, 1),
            (Vsfr::VibroCtrl, ctrl_flags::BUTTONS | ctrl_flags::ALARMS),
            (Vsfr::LedsOn, 1),
            (Vsfr::DrLev1UrH, 60),
            (Vsfr::DrLev2UrH, 120),
            (Vsfr::DsLev1Ur, 100),
            (Vsfr::DsLev2Ur, 1_000),
            (Vsfr::DsUnits, 1),
            (Vsfr::UseNsvH, 0),
            (Vsfr::CrLev1Cp10s, 100),
            (Vsfr::CrLev2Cp10s, 500),
            (Vsfr::CrUnits, 0),
        ];
        for (reg, val) in defaults {
            vsfrs.insert(reg as u32, val);
        }
        vsfrs.insert(Vsfr::TempDegC as u32, 24.5_f32.to_bits());
        Self {
            closed: false,
            rx_queue: VecDeque::new(),
            started_at: Instant::now(),
            vsfrs,
        }
    }
}

#[async_trait]
impl DeviceLink for MockRadiacodeLink {
    fn address_name(&self) -> &str {
        &self.address
    }

    async fn close(&self) -> Result<(), LinkError> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .closed = true;
        Ok(())
    }

    async fn reconnect(&self, _cancel: &CancelToken) -> Result<(), LinkError> {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.closed = false;
        guard.rx_queue.clear();
        drop(guard);
        Ok(())
    }

    fn reconnect_policy(&self) -> &ReconnectPolicy {
        &self.policy
    }

    async fn recv(&self, _timeout: Duration) -> Result<Vec<u8>, LinkError> {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.closed {
            return Err(LinkError::Disconnected(self.address.clone()));
        }
        guard
            .rx_queue
            .pop_front()
            .ok_or_else(|| LinkError::Timeout(Duration::from_millis(5)))
    }

    async fn send(&self, data: &[u8]) -> Result<(), LinkError> {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.closed {
            return Err(LinkError::Disconnected(self.address.clone()));
        }
        if let Some(reply) = handle_request(&mut guard, data) {
            guard.rx_queue.push_back(reply);
        }
        drop(guard);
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

fn build_frame(cmd_id: u16, seq_byte: u8, body: &[u8]) -> Vec<u8> {
    let payload_len = u32::try_from(4_usize.saturating_add(body.len())).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(8_usize.saturating_add(body.len()));
    out.extend_from_slice(&payload_len.to_le_bytes());
    out.extend_from_slice(&cmd_id.to_le_bytes());
    out.push(0x00);
    out.push(seq_byte);
    out.extend_from_slice(body);
    out
}

fn build_ok_vs(data: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(8_usize.saturating_add(data.len()));
    body.extend_from_slice(&1_u32.to_le_bytes());
    body.extend_from_slice(&u32::try_from(data.len()).unwrap_or(u32::MAX).to_le_bytes());
    body.extend_from_slice(data);
    body
}

fn build_synthetic_spectrum_v0(elapsed_secs: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + 1024 * 4);
    out.extend_from_slice(&elapsed_secs.max(1).to_le_bytes());
    out.extend_from_slice(&23.4_f32.to_le_bytes());
    out.extend_from_slice(&2.45_f32.to_le_bytes());
    out.extend_from_slice(&0.000_35_f32.to_le_bytes());
    for ch in 0_u32..1024_u32 {
        // Synthetic Cs-137 bump around channel 260 (~662 keV)
        let dist = ch.abs_diff(260);
        let counts = if dist <= 12 {
            12_u32.saturating_sub(dist).saturating_mul(25)
        } else {
            2
        };
        out.extend_from_slice(&counts.to_le_bytes());
    }
    out
}

fn handle_rd_virt_sfr_batch(state: &RadiacodeMockState, args: &[u8]) -> Vec<u8> {
    let Some((count_bytes, rest)) = args.split_first_chunk::<4>() else {
        return 0_u32.to_le_bytes().to_vec();
    };
    let count = usize::try_from(u32::from_le_bytes(*count_bytes)).unwrap_or(0);
    let mut valid_mask = 0_u32;
    let mut values = Vec::with_capacity(count);
    for (idx, chunk) in rest.as_chunks::<4>().0.iter().take(count).enumerate() {
        let id = u32::from_le_bytes(*chunk);
        if let Some(&val) = state.vsfrs.get(&id)
            && let Ok(bit) = u32::try_from(idx)
            && bit < 32
        {
            valid_mask |= 1_u32 << bit;
            values.push(val);
        }
    }
    let mut body = Vec::with_capacity(4_usize.saturating_add(values.len().saturating_mul(4)));
    body.extend_from_slice(&valid_mask.to_le_bytes());
    for val in values {
        body.extend_from_slice(&val.to_le_bytes());
    }
    body
}

fn handle_rd_virt_string(state: &RadiacodeMockState, args: &[u8]) -> Vec<u8> {
    let Some((id_bytes, _)) = args.split_first_chunk::<4>() else {
        return 0_u32.to_le_bytes().to_vec();
    };
    let vs_id = u32::from_le_bytes(*id_bytes);
    if vs_id == VirtualString::Configuration as u32 {
        build_ok_vs(b"SpecFormatVersion=0\n")
    } else if vs_id == VirtualString::SerialNumber as u32 {
        build_ok_vs(b"RC-103G-DEBUG\0")
    } else if vs_id == VirtualString::Spectrum as u32 || vs_id == VirtualString::SpecAccum as u32 {
        let elapsed = u32::try_from(state.started_at.elapsed().as_secs()).unwrap_or(1);
        build_ok_vs(&build_synthetic_spectrum_v0(elapsed))
    } else {
        build_ok_vs(&[])
    }
}

fn handle_request(state: &mut RadiacodeMockState, frame: &[u8]) -> Option<Vec<u8>> {
    let (_, after_len) = frame.split_first_chunk::<4>()?;
    let (hdr, args) = after_len.split_first_chunk::<4>()?;
    let cmd_id = u16::from_le_bytes([hdr[0], hdr[1]]);
    let seq_byte = hdr[3];

    let body = if cmd_id == Command::SetExchange as u16 || cmd_id == Command::SetTime as u16 {
        Vec::new()
    } else if cmd_id == Command::GetStatus as u16 {
        0_u32.to_le_bytes().to_vec()
    } else if cmd_id == Command::RdVirtString as u16 {
        handle_rd_virt_string(state, args)
    } else if cmd_id == Command::RdVirtSfrBatch as u16 {
        handle_rd_virt_sfr_batch(state, args)
    } else if cmd_id == Command::WrVirtSfr as u16 {
        handle_wr_virt_sfr(state, args)
    } else if cmd_id == Command::RdVirtSfr as u16 {
        let val = args
            .split_first_chunk::<4>()
            .and_then(|(id_b, _)| state.vsfrs.get(&u32::from_le_bytes(*id_b)).copied())
            .unwrap_or(0);
        let mut out = Vec::with_capacity(8);
        out.extend_from_slice(&1_u32.to_le_bytes());
        out.extend_from_slice(&val.to_le_bytes());
        out
    } else {
        1_u32.to_le_bytes().to_vec()
    };

    Some(build_frame(cmd_id, seq_byte, &body))
}

fn handle_wr_virt_sfr(state: &mut RadiacodeMockState, args: &[u8]) -> Vec<u8> {
    if let Some((id_bytes, val_bytes)) = args.split_first_chunk::<4>() {
        let id = u32::from_le_bytes(*id_bytes);
        let mut padded = [0_u8; 4];
        let copy_len = val_bytes.len().min(4);
        if let (Some(dst), Some(src)) = (padded.get_mut(..copy_len), val_bytes.get(..copy_len)) {
            dst.copy_from_slice(src);
        }
        let val = u32::from_le_bytes(padded);
        state.vsfrs.insert(id, val);
    }
    1_u32.to_le_bytes().to_vec()
}
