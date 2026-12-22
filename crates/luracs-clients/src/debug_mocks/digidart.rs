//! Stateful in-memory [`digidart::Transport`] responder emulating ORTEC `digiDART`,
//! `digiDART-LF`, and RS-232 serial `digiDART`.

use std::pin::Pin;

use digidart::error::DigiDartError;
use digidart::protocol::opcodes;
use digidart::transport::{RawResponse, RetryPolicy, Transport};
use digidart::{DigiDartModel, TransportKind};

use super::synth::{NuclidePreset, NuclideSampler, SamplerConfig};

/// Stateful in-memory `digiDART` transport for `--debug` sessions.
#[derive(Debug)]
pub(super) struct MockDigiDartTransport {
    blr_auto: u32,
    coarse_gain: u32,
    conversion_gain: u32,
    fine_gain: u32,
    flattop_raw: u32,
    gate_mode: u32,
    hv_enabled: u32,
    hv_polarity_positive: u32,
    hv_shutdown: u32,
    hv_target: u32,
    lld: u32,
    model: DigiDartModel,
    negative_polarity: u32,
    pur_enabled: u32,
    pz_value: u32,
    risetime_raw: u32,
    running: u32,
    sampler: NuclideSampler,
    transport_kind: TransportKind,
    uld: u32,
    zdt_enabled: u32,
}

impl MockDigiDartTransport {
    fn apply_write_opcode(&mut self, opcode: u16, payload: &[u8]) {
        let arg = read_be_u32(payload);
        match opcode {
            opcodes::START => self.running = 1,
            opcodes::STOP => self.running = 0,
            opcodes::CLEAR | opcodes::CLEAR_ALL => self.sampler.clear(),
            opcodes::ENABLE_HV => self.hv_enabled = 1,
            opcodes::DISABLE_HV => self.hv_enabled = 0,
            opcodes::SET_HV => self.hv_target = arg,
            opcodes::SET_HV_POLARITY => self.hv_polarity_positive = u32::from(arg != 0),
            opcodes::SET_SHUTDOWN => self.hv_shutdown = arg,
            opcodes::SET_GAIN_COARSE => self.coarse_gain = arg,
            opcodes::SET_GAIN_FINE => self.fine_gain = arg,
            opcodes::SET_GAIN_CONVERSION => self.conversion_gain = arg.clamp(512, 0x4000),
            opcodes::SET_GAIN_POSITIVE => self.negative_polarity = 0,
            opcodes::SET_GAIN_NEGATIVE => self.negative_polarity = 1,
            opcodes::SET_LLDISCRIMINATOR => self.lld = arg,
            opcodes::SET_ULDISCRIMINATOR => self.uld = arg,
            opcodes::SET_GATE_OFF => self.gate_mode = 0,
            opcodes::SET_GATE_COINCIDENT => self.gate_mode = 1,
            opcodes::SET_GATE_ANTICOINCIDENT => self.gate_mode = 2,
            opcodes::SET_GATE_INHIBIT_USB | opcodes::SET_GATE_INHIBIT_SERIAL => self.gate_mode = 3,
            opcodes::ENABLE_PUR => self.pur_enabled = 1,
            opcodes::DISABLE_PUR => self.pur_enabled = 0,
            opcodes::ENABLE_BLRESTORE_AUTOMATIC => self.blr_auto = 1,
            opcodes::DISABLE_BLRESTORE_AUTOMATIC => self.blr_auto = 0,
            opcodes::SET_PZADJUST => self.pz_value = arg,
            opcodes::SET_SHAPING_RISETIME => self.risetime_raw = arg,
            opcodes::SET_SHAPING_FLATTOP => self.flattop_raw = arg,
            _ => {}
        }
    }

    fn handle_query(&self, opcode: u16, expected_len: usize) -> Vec<u8> {
        let hv_flags = self.hv_enabled << 2_u32;
        match opcode {
            opcodes::SHOW_GAIN_CONVERSION => u32_be(self.conversion_gain),
            opcodes::SHOW_NAI => u32_be(1),
            opcodes::SHOW_CGAIN_SPECIAL | opcodes::SHOW_MONITOR_MAXIMUM => u32_be(0),
            opcodes::SHOW_VERSION => padded_str("digiDART-DEBUG-1.0", expected_len),
            opcodes::SHOW_STATUS => {
                let live_s = self.sampler.live_time_secs();
                let live_ticks = f64_to_u32_clamped(live_s * 50.0_f64).max(1);
                let real_ticks = f64_to_u32_clamped(live_s * 51.0_f64).max(live_ticks);
                u32x4_be(live_ticks, real_ticks, self.running, hv_flags)
            }
            opcodes::SHOW_CRM => 180_i32.to_be_bytes().to_vec(),
            opcodes::SHOW_HV_ACTUAL | opcodes::SHOW_HV_TARGET => {
                let volts = if self.hv_enabled != 0 {
                    self.hv_target
                } else {
                    0
                };
                u32x2_be(volts, hv_flags)
            }
            opcodes::SHOW_HV_POLARITY => u32_be(self.hv_polarity_positive),
            opcodes::SHOW_SHUTDOWN => u32_be(self.hv_shutdown),
            opcodes::SHOW_GAIN_COARSE => u32_be(self.coarse_gain),
            opcodes::SHOW_GAIN_FINE => u32_be(self.fine_gain),
            opcodes::SHOW_GAIN_POLARITY => u32_be(self.negative_polarity),
            opcodes::SHOW_LLDISCRIMINATOR => u32_be(self.lld),
            opcodes::SHOW_ULDISCRIMINATOR => u32_be(self.uld),
            opcodes::SHOW_GATE => {
                let text = match self.gate_mode {
                    1 => "Coincidence",
                    2 => "Anticoincidence",
                    3 => "Inhibit",
                    _ => "Off",
                };
                padded_str(text, expected_len)
            }
            opcodes::SHOW_PUR => u32_be(self.pur_enabled),
            opcodes::SHOW_BLRESTORE_AUTOMATIC => u32_be(self.blr_auto),
            opcodes::SHOW_PZADJUST => u32_be(self.pz_value),
            opcodes::SHOW_SHAPING_RISETIME => u32_be(self.risetime_raw),
            opcodes::SHOW_SHAPING_FLATTOP => u32_be(self.flattop_raw),
            opcodes::SHOW_ZDT => u32_be(self.zdt_enabled),
            opcodes::SHOW_DETECTOR_TEMPERATURE => 23.5_f32.to_be_bytes().to_vec(),
            _ => vec![0_u8; expected_len],
        }
    }

    pub(super) fn new(
        transport_kind: TransportKind,
        model: DigiDartModel,
        nuclide: NuclidePreset,
        seed: u64,
    ) -> Self {
        let conversion_gain = match model {
            DigiDartModel::DigiDart => 4_096,
            DigiDartModel::DigiDartLf => 2_048,
        };
        let channels = usize::try_from(conversion_gain).unwrap_or(2_048);
        let a1 = 2_048.0_f64 / f64::from(conversion_gain);
        let sampler = NuclideSampler::new(SamplerConfig {
            calib: [0.0_f64, a1, 0.0_f64],
            channels,
            fwhm_at_662_kev: 38.0_f64,
            mean_cps: 180.0_f64,
            nuclide,
            seed,
        });
        Self {
            blr_auto: 1,
            coarse_gain: 4,
            conversion_gain,
            fine_gain: 150_000,
            flattop_raw: 10,
            gate_mode: 0,
            hv_enabled: 1,
            hv_polarity_positive: 1,
            hv_shutdown: 0,
            hv_target: 850,
            lld: 20,
            model,
            negative_polarity: 0,
            pur_enabled: 1,
            pz_value: 200,
            risetime_raw: 16,
            running: 1,
            sampler,
            transport_kind,
            uld: conversion_gain.saturating_sub(1),
            zdt_enabled: 0,
        }
    }
}

impl Transport for MockDigiDartTransport {
    fn exchange(
        &mut self,
        opcode: u16,
        payload: &[u8],
        expected_rx_payload_len: usize,
        _retry: RetryPolicy,
    ) -> Pin<Box<dyn Future<Output = Result<RawResponse, DigiDartError>> + Send + '_>> {
        self.apply_write_opcode(opcode, payload);
        if self.running != 0 {
            self.sampler.sample_elapsed();
        }
        let resp_payload = if expected_rx_payload_len == 0 {
            Vec::new()
        } else {
            self.handle_query(opcode, expected_rx_payload_len)
        };
        Box::pin(async move {
            Ok(RawResponse {
                macro_code: 0,
                micro_code: 0,
                payload: resp_payload,
            })
        })
    }

    fn kind(&self) -> TransportKind {
        self.transport_kind
    }

    fn model(&self) -> DigiDartModel {
        self.model
    }

    fn read_channels(
        &mut self,
        start_channel: u32,
        count: u32,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u32>, DigiDartError>> + Send + '_>> {
        if self.running != 0 {
            self.sampler.sample_elapsed();
        }
        let start = usize::try_from(start_channel).unwrap_or(0);
        let len = usize::try_from(count).unwrap_or(0);
        let counts = self.sampler.counts();
        let mut out = vec![0_u32; len];
        let avail = counts.len().saturating_sub(start).min(len);
        if let (Some(dst), Some(src)) = (
            out.get_mut(..avail),
            counts.get(start..start.saturating_add(avail)),
        ) {
            dst.copy_from_slice(src);
        }
        Box::pin(async move { Ok(out) })
    }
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

fn padded_str(text: &str, len: usize) -> Vec<u8> {
    let mut buf = vec![0_u8; len];
    let bytes = text.as_bytes();
    let copy_len = bytes.len().min(len);
    if let (Some(dst), Some(src)) = (buf.get_mut(..copy_len), bytes.get(..copy_len)) {
        dst.copy_from_slice(src);
    }
    buf
}

fn read_be_u32(payload: &[u8]) -> u32 {
    payload
        .split_first_chunk::<4>()
        .map_or(0, |(bytes, _)| u32::from_be_bytes(*bytes))
}

fn u32_be(val: u32) -> Vec<u8> {
    val.to_be_bytes().to_vec()
}

fn u32x2_be(first: u32, second: u32) -> Vec<u8> {
    [first.to_be_bytes(), second.to_be_bytes()].concat()
}

fn u32x4_be(w0: u32, w1: u32, w2: u32, w3: u32) -> Vec<u8> {
    [
        w0.to_be_bytes(),
        w1.to_be_bytes(),
        w2.to_be_bytes(),
        w3.to_be_bytes(),
    ]
    .concat()
}
