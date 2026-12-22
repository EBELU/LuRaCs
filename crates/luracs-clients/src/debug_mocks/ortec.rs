//! Live-converging transport wrappers around ORTEC `digiBASE` and `Detective-X` mocks.

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use detective_x::transport::{
    BoxFuture as DetectiveBoxFuture, HttpMethod, HttpResponse,
    HttpTransport as DetectiveHttpTransport, UsbTransport as DetectiveUsbTransport,
};
use detective_x::{
    DetectiveUsbVariant, DetectiveXError, MockHttpTransport,
    MockUsbTransport as DetectiveMockUsbTransport, RetryPolicy as DetectiveRetryPolicy,
};
use digibase::transport::{
    BoxFuture as DigiBaseBoxFuture, EthernetTransport as DigiBaseEthernetTransport, UsbFraming,
    UsbPipe, UsbTransport as DigiBaseUsbTransport,
};
use digibase::{
    DigiBaseError, DigiBaseUsbVariant, MockEthernetTransport,
    MockUsbTransport as DigiBaseMockUsbTransport, RetryPolicy as DigiBaseRetryPolicy,
};

use super::synth::{NuclideSampler, SamplerConfig};

/// Delegating [`DetectiveHttpTransport`] that updates the inner mock's spectrum on every poll.
#[derive(Debug)]
pub(super) struct LiveDetectiveHttpTransport {
    inner: MockHttpTransport,
    sampler: Mutex<NuclideSampler>,
}

/// Delegating [`DetectiveUsbTransport`] that updates the inner mock's PHA channels on every poll.
#[derive(Debug)]
pub(super) struct LiveDetectiveUsbTransport {
    inner: DetectiveMockUsbTransport,
    sampler: NuclideSampler,
}

/// Delegating [`DigiBaseEthernetTransport`] that updates the inner mock's spectrum on every poll.
#[derive(Debug)]
pub(super) struct LiveDigiBaseEthernetTransport {
    inner: MockEthernetTransport,
    sampler: NuclideSampler,
}

/// Delegating [`DigiBaseUsbTransport`] that updates the inner mock's PHA channels on every poll.
#[derive(Debug)]
pub(super) struct LiveDigiBaseUsbTransport {
    inner: DigiBaseMockUsbTransport,
    sampler: NuclideSampler,
}

impl LiveDetectiveHttpTransport {
    pub(super) fn new(address: &str, cfg: SamplerConfig) -> Self {
        let inner = MockHttpTransport::new(address);
        let sampler = NuclideSampler::new(cfg);
        let live_s = sampler.live_time_secs();
        inner.set_spectrum(
            sampler.counts_f64(),
            format!("PT{live_s:.1}S"),
            format!("PT{:.1}S", live_s * 1.02_f64),
        );
        Self {
            inner,
            sampler: Mutex::new(sampler),
        }
    }

    fn refresh_spectrum(&self) {
        let mut guard = self.sampler.lock().unwrap_or_else(PoisonError::into_inner);
        guard.sample_elapsed();
        let live_s = guard.live_time_secs();
        let counts = guard.counts_f64();
        drop(guard);
        self.inner.set_spectrum(
            counts,
            format!("PT{live_s:.2}S"),
            format!("PT{:.2}S", live_s * 1.02_f64),
        );
    }
}

impl DetectiveHttpTransport for LiveDetectiveHttpTransport {
    fn base_url(&self) -> &str {
        self.inner.base_url()
    }

    fn request<'fut>(
        &'fut self,
        method: HttpMethod,
        path: &'fut str,
        retry: DetectiveRetryPolicy,
    ) -> DetectiveBoxFuture<'fut, Result<HttpResponse, DetectiveXError>> {
        if path.contains("spectrum") {
            self.refresh_spectrum();
        } else if path.contains("clear") {
            self.sampler
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clear();
        }
        self.inner.request(method, path, retry)
    }
}

impl LiveDetectiveUsbTransport {
    pub(super) fn new(variant: DetectiveUsbVariant, serial: &str, cfg: SamplerConfig) -> Self {
        let mut inner = DetectiveMockUsbTransport::new(variant).with_serial(serial);
        let sampler = NuclideSampler::new(cfg);
        inner.set_running(true);
        inner.set_pha_view0(sampler.counts());
        let mut wrapper = Self { inner, sampler };
        wrapper.sync_timers();
        wrapper
    }

    fn refresh_channels(&mut self) {
        self.sampler.sample_elapsed();
        self.inner.set_pha_view0(self.sampler.counts());
        self.sync_timers();
    }

    fn sync_timers(&mut self) {
        let live_s = self.sampler.live_time_secs();
        let live_ticks = f64_to_u32_clamped(live_s * 50.0_f64).max(1);
        let real_ticks = f64_to_u32_clamped(live_s * 51.0_f64).max(live_ticks);
        self.inner.set_timers_ticks(live_ticks, real_ticks);
    }
}

impl DetectiveUsbTransport for LiveDetectiveUsbTransport {
    fn fs_dialog<'fut>(
        &'fut mut self,
        tx: &'fut [u8],
        expected_rx_len: usize,
    ) -> DetectiveBoxFuture<'fut, Result<Vec<u8>, DetectiveXError>> {
        self.sampler.sample_elapsed();
        self.sync_timers();
        self.inner.fs_dialog(tx, expected_rx_len)
    }

    fn hs_dialog<'fut>(
        &'fut mut self,
        tx: &'fut [u8],
        max_rx_len: usize,
    ) -> DetectiveBoxFuture<'fut, Result<Vec<u8>, DetectiveXError>> {
        self.refresh_channels();
        self.inner.hs_dialog(tx, max_rx_len)
    }

    fn raw_fs_read(
        &mut self,
        max_rx_len: usize,
    ) -> DetectiveBoxFuture<'_, Result<Vec<u8>, DetectiveXError>> {
        self.inner.raw_fs_read(max_rx_len)
    }

    fn raw_fs_write<'fut>(
        &'fut mut self,
        tx: &'fut [u8],
    ) -> DetectiveBoxFuture<'fut, Result<(), DetectiveXError>> {
        self.inner.raw_fs_write(tx)
    }

    fn serial_number(&self) -> Option<&str> {
        self.inner.serial_number()
    }

    fn variant(&self) -> DetectiveUsbVariant {
        self.inner.variant()
    }
}

impl LiveDigiBaseEthernetTransport {
    pub(super) fn new(cfg: SamplerConfig) -> Self {
        let mut inner = MockEthernetTransport::new();
        let sampler = NuclideSampler::new(cfg);
        inner.set_reg_u16(0x3002, 0x0001);
        for (ch, &cnt) in sampler.counts().iter().enumerate() {
            if cnt > 0 {
                inner.set_pha_channel(ch, cnt);
            }
        }
        let mut wrapper = Self { inner, sampler };
        wrapper.sync_timers();
        wrapper
    }

    fn refresh_channels(&mut self) {
        self.sampler.sample_elapsed();
        for (ch, &cnt) in self.sampler.counts().iter().enumerate() {
            if cnt > 0 {
                self.inner.set_pha_channel(ch, cnt);
            }
        }
        self.sync_timers();
    }

    fn sync_timers(&mut self) {
        let live_s = self.sampler.live_time_secs();
        let live_10ms = f64_to_u32_clamped(live_s * 100.0_f64).max(1);
        let real_10ms = f64_to_u32_clamped(live_s * 102.0_f64).max(live_10ms);
        self.inner.set_reg_u32(0x3218, live_10ms);
        self.inner.set_reg_u32(0x321C, real_10ms);
    }
}

impl DigiBaseEthernetTransport for LiveDigiBaseEthernetTransport {
    fn mm_cmd<'fut>(
        &'fut mut self,
        cmd_id: u16,
        payload: &'fut [u8],
        expected_rx_len: usize,
        retry: DigiBaseRetryPolicy,
        timeout_override: Option<Duration>,
    ) -> DigiBaseBoxFuture<'fut, Result<Vec<u8>, DigiBaseError>> {
        if expected_rx_len >= 64 {
            self.refresh_channels();
        } else if cmd_id == 0x0093 {
            self.sampler.sample_elapsed();
            self.sync_timers();
        }
        self.inner
            .mm_cmd(cmd_id, payload, expected_rx_len, retry, timeout_override)
    }

    fn peer_description(&self) -> String {
        self.inner.peer_description()
    }
}

impl LiveDigiBaseUsbTransport {
    pub(super) fn new(variant: DigiBaseUsbVariant, serial: &str, cfg: SamplerConfig) -> Self {
        let mut inner = DigiBaseMockUsbTransport::new(variant).with_serial(serial);
        let sampler = NuclideSampler::new(cfg);
        for (ch, &cnt) in sampler.counts().iter().enumerate() {
            if cnt > 0 {
                inner.set_pha_channel(ch, cnt);
            }
        }
        let mut wrapper = Self { inner, sampler };
        wrapper.sync_timers();
        wrapper
    }

    fn refresh_channels(&mut self) {
        self.sampler.sample_elapsed();
        for (ch, &cnt) in self.sampler.counts().iter().enumerate() {
            if cnt > 0 {
                self.inner.set_pha_channel(ch, cnt);
            }
        }
        self.sync_timers();
    }

    fn sync_timers(&mut self) {
        let live_s = self.sampler.live_time_secs();
        let live_20ms = f64_to_u32_clamped(live_s * 50.0_f64).max(1);
        let real_20ms = f64_to_u32_clamped(live_s * 51.0_f64).max(live_20ms);
        let hw = self.inner.hardware_state_mut();
        if let Some(ctrl) = hw.first_mut() {
            *ctrl |= 0x01;
        }
        if let Some(status) = hw.get_mut(1) {
            *status |= 0x01;
        }
        if let Some(slot) = hw.get_mut(28..32) {
            slot.copy_from_slice(&live_20ms.to_le_bytes());
        }
        if let Some(slot) = hw.get_mut(36..40) {
            slot.copy_from_slice(&real_20ms.to_le_bytes());
        }
    }
}

impl DigiBaseUsbTransport for LiveDigiBaseUsbTransport {
    fn exchange<'fut>(
        &'fut mut self,
        pipe: UsbPipe,
        framing: UsbFraming,
        tx: &'fut [u8],
        max_rx_len: usize,
    ) -> DigiBaseBoxFuture<'fut, Result<Vec<u8>, DigiBaseError>> {
        if max_rx_len >= 64 {
            self.refresh_channels();
        } else {
            self.sampler.sample_elapsed();
            self.sync_timers();
        }
        self.inner.exchange(pipe, framing, tx, max_rx_len)
    }

    fn serial_number(&self) -> Option<&str> {
        self.inner.serial_number()
    }

    fn variant(&self) -> DigiBaseUsbVariant {
        self.inner.variant()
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
