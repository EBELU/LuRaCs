//! Stateful in-memory [`DeviceLink`] responder emulating `RadiaCode` 101/102/103/103G/110 and Zero (`RC-410`).

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;

use super::synth::{NuclidePreset, NuclideSampler, SamplerConfig};
use crate::devices::radiacode::protocol::{Command, VirtualString, Vsfr, ctrl_flags};
use crate::link::{DeviceLink, LinkError, LinkStatus, ReconnectPolicy};
use crate::runner::CancelToken;

/// Hardware model specification for [`MockRadiacodeLink`].
#[derive(Debug, Clone, Copy)]
pub(super) struct RadiacodeMockSpec {
    pub(super) calib: [f32; 3],
    pub(super) dosimeter_only: bool,
    pub(super) fwhm_at_662_kev: f64,
    pub(super) nuclide: NuclidePreset,
    pub(super) seed: u64,
    pub(super) serial: &'static str,
}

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
    sampler: NuclideSampler,
    spec: RadiacodeMockSpec,
    vsfrs: HashMap<u32, u32>,
}

impl MockRadiacodeLink {
    pub(super) fn new(address: impl Into<String>, spec: RadiacodeMockSpec) -> Self {
        Self {
            address: address.into(),
            policy: ReconnectPolicy::ble_default(),
            state: Mutex::new(RadiacodeMockState::from_spec(spec)),
        }
    }
}

impl RadiacodeMockState {
    fn from_spec(spec: RadiacodeMockSpec) -> Self {
        let mut vsfrs = HashMap::new();
        let common: [(Vsfr, u32); 17] = [
            (Vsfr::DeviceLang, 1),
            (Vsfr::DeviceOn, 1),
            (Vsfr::DeviceTime, 0),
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
        for (reg, val) in common {
            vsfrs.insert(reg as u32, val);
        }
        vsfrs.insert(Vsfr::TempDegC as u32, 24.5_f32.to_bits());
        if !spec.dosimeter_only {
            vsfrs.insert(Vsfr::DispBrt as u32, 6);
            vsfrs.insert(Vsfr::DispOffTime as u32, 1);
            vsfrs.insert(Vsfr::DispDir as u32, 0);
        }
        let channels = if spec.dosimeter_only { 0 } else { 1024 };
        let sampler = NuclideSampler::new(SamplerConfig {
            calib: [
                f64::from(spec.calib[0]),
                f64::from(spec.calib[1]),
                f64::from(spec.calib[2]),
            ],
            channels,
            fwhm_at_662_kev: spec.fwhm_at_662_kev,
            mean_cps: 140.0_f64,
            nuclide: spec.nuclide,
            seed: spec.seed,
        });
        Self {
            closed: false,
            rx_queue: VecDeque::new(),
            sampler,
            spec,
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

fn build_data_buf(sampler: &mut NuclideSampler) -> Vec<u8> {
    sampler.sample_elapsed();
    let cps = f64_to_f32_lossy(sampler.latest_cps());
    // RadiaCode RealTimeData dose_rate is in cSv/h (driver multiplies by 1e4 -> uSv/h).
    let dose_csv_h = cps * 0.000_000_4_f32;
    let duration = f64_to_u32_secs(sampler.live_time_secs()).max(1);
    let mut buf = Vec::with_capacity(43);

    // Record 1: RealTimeData (eid=0, gid=0)
    buf.push(1);
    buf.push(0);
    buf.push(0);
    buf.extend_from_slice(&100_i32.to_le_bytes());
    buf.extend_from_slice(&cps.to_le_bytes());
    buf.extend_from_slice(&dose_csv_h.to_le_bytes());
    buf.extend_from_slice(&15_u16.to_le_bytes());
    buf.extend_from_slice(&20_u16.to_le_bytes());
    buf.extend_from_slice(&0_u16.to_le_bytes());
    buf.push(0);

    // Record 2: RareData (eid=0, gid=3): temp=4450 -> 24.5 C, charge=8700 -> 87%
    buf.push(2);
    buf.push(0);
    buf.push(3);
    buf.extend_from_slice(&100_i32.to_le_bytes());
    buf.extend_from_slice(&duration.to_le_bytes());
    buf.extend_from_slice(&(dose_csv_h * 0.1_f32).to_le_bytes());
    buf.extend_from_slice(&4_450_u16.to_le_bytes());
    buf.extend_from_slice(&8_700_u16.to_le_bytes());
    buf.extend_from_slice(&0_u16.to_le_bytes());
    buf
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

fn build_spectrum_v0(sampler: &mut NuclideSampler, calib: [f32; 3]) -> Vec<u8> {
    sampler.sample_elapsed();
    let counts = sampler.counts();
    let secs = f64_to_u32_secs(sampler.live_time_secs()).max(1);
    let mut out = Vec::with_capacity(16_usize.saturating_add(counts.len().saturating_mul(4)));
    out.extend_from_slice(&secs.to_le_bytes());
    out.extend_from_slice(&calib[0].to_le_bytes());
    out.extend_from_slice(&calib[1].to_le_bytes());
    out.extend_from_slice(&calib[2].to_le_bytes());
    for &cnt in counts {
        out.extend_from_slice(&cnt.to_le_bytes());
    }
    out
}

fn f64_to_f32_lossy(val: f64) -> f32 {
    format!("{val:.4}").parse::<f32>().unwrap_or(0.0_f32)
}

fn f64_to_u32_secs(val: f64) -> u32 {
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

fn handle_rd_virt_string(state: &mut RadiacodeMockState, args: &[u8]) -> Vec<u8> {
    let Some((id_bytes, _)) = args.split_first_chunk::<4>() else {
        return 0_u32.to_le_bytes().to_vec();
    };
    let vs_id = u32::from_le_bytes(*id_bytes);
    if vs_id == VirtualString::Configuration as u32 {
        let cfg = format!("SpecFormatVersion=0\nSerial={}\n", state.spec.serial);
        build_ok_vs(cfg.as_bytes())
    } else if vs_id == VirtualString::SerialNumber as u32 {
        let mut bytes = state.spec.serial.as_bytes().to_vec();
        bytes.push(0);
        build_ok_vs(&bytes)
    } else if vs_id == VirtualString::DataBuf as u32 {
        let data_buf = build_data_buf(&mut state.sampler);
        build_ok_vs(&data_buf)
    } else if vs_id == VirtualString::Spectrum as u32 || vs_id == VirtualString::SpecAccum as u32 {
        if state.spec.dosimeter_only {
            // Dosimeter-only RC-410 returns retcode=0 for Spectrum.
            return 0_u32.to_le_bytes().to_vec();
        }
        let spec_bytes = build_spectrum_v0(&mut state.sampler, state.spec.calib);
        build_ok_vs(&spec_bytes)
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
    } else if cmd_id == Command::WrVirtString as u16 {
        if args
            .split_first_chunk::<4>()
            .is_some_and(|(id_b, _)| u32::from_le_bytes(*id_b) == VirtualString::SpecReset as u32)
        {
            state.sampler.clear();
        }
        1_u32.to_le_bytes().to_vec()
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
