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
            format!("PT{live_s:.1}S"),
            format!("PT{:.1}S", live_s * 1.02_f64),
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
        inner.set_pha_view0(sampler.counts());
        Self { inner, sampler }
    }

    fn refresh_channels(&mut self) {
        self.sampler.sample_elapsed();
        self.inner.set_pha_view0(self.sampler.counts());
    }
}

impl DetectiveUsbTransport for LiveDetectiveUsbTransport {
    fn fs_dialog<'fut>(
        &'fut mut self,
        tx: &'fut [u8],
        expected_rx_len: usize,
    ) -> DetectiveBoxFuture<'fut, Result<Vec<u8>, DetectiveXError>> {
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
        for (ch, &cnt) in sampler.counts().iter().enumerate() {
            if cnt > 0 {
                inner.set_pha_channel(ch, cnt);
            }
        }
        Self { inner, sampler }
    }

    fn refresh_channels(&mut self) {
        self.sampler.sample_elapsed();
        for (ch, &cnt) in self.sampler.counts().iter().enumerate() {
            if cnt > 0 {
                self.inner.set_pha_channel(ch, cnt);
            }
        }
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
        Self { inner, sampler }
    }

    fn refresh_channels(&mut self) {
        self.sampler.sample_elapsed();
        for (ch, &cnt) in self.sampler.counts().iter().enumerate() {
            if cnt > 0 {
                self.inner.set_pha_channel(ch, cnt);
            }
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
