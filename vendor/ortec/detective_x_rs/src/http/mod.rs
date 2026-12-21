//! Async HTTP/JSON client ([`DetectiveXHttp`]), borrowed domain handles, and
//! `/remote/v1/...` protocol codecs for network-connected ORTEC `Detective-X` spectrometers.

pub mod controls;
pub mod protocol;

use std::fmt;

use tokio::sync::Mutex;
use tracing::warn;

use crate::error::{DetectiveXError, Result};
#[cfg(feature = "http")]
use crate::transport::{HttpConfig, ReqwestHttpTransport};
use crate::transport::{HttpMethod, HttpTransport};
use crate::types::{Calibration, CrystalTelemetry, DeviceInfo, DoseCountRate, RetryPolicy};

pub use controls::{HttpAcquisitionControl, HttpCalibrationControl, HttpTelemetryControl};
pub use protocol::{
    CalibrationResponse, CalibrationTypeDto, CountDoseEntryDto, DEFAULT_HTTP_PORT,
    DoseCountRateMeasurementDto, DoseCountRateResponse, EquationModelDto, HttpInstrumentStatus,
    HttpSpectrum, InstrumentStatusDto, InstrumentStatusResponse, SpectrumDto,
    SpectrumMeasurementDto, SpectrumResponse, UnitValueDto, compute_dead_time_pct, endpoints,
    extract_dose_count_rate, map_http_status, normalize_base_url, parse_calibration,
    parse_dose_count_rate, parse_gps, parse_gps_coords, parse_instrument_status,
    parse_iso_duration, parse_spectrum, scale_dose_rate_to_micro_sv_per_hour,
};

pub(crate) struct HttpInner<T: HttpTransport> {
    pub(crate) cached_calibration: Option<Calibration>,
    pub(crate) latest_dead_time_pct: Option<f64>,
    pub(crate) locked_channels: Option<usize>,
    pub(crate) transport: T,
}

/// Async HTTP/JSON client for network-connected ORTEC `Detective-X` instruments exposing
/// the `/remote/v1/...` REST API.
///
/// Wraps any [`HttpTransport`] inside a [`tokio::sync::Mutex`], making `DetectiveXHttp<T>`
/// strictly `Send + Sync` so it can be shared across async tasks via `Arc`.
///
/// Connecting via [`Self::connect`] or [`Self::connect_transport`] is **strictly
/// non-destructive**: it probes `GET /remote/v1/instrumentStatus` and performs a best-effort
/// `GET /remote/v1/calibration` without ever starting, stopping, or clearing acquisition.
pub struct DetectiveXHttp<T: HttpTransport = Box<dyn HttpTransport>> {
    base_url: String,
    pub(crate) inner: Mutex<HttpInner<T>>,
}

impl<T: HttpTransport> fmt::Debug for DetectiveXHttp<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DetectiveXHttp")
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "http")]
impl DetectiveXHttp<ReqwestHttpTransport> {
    /// Connects non-destructively to a network `Detective-X` instrument over HTTP/HTTPS.
    ///
    /// Normalizes `address` via [`normalize_base_url`], probes `GET /remote/v1/instrumentStatus`
    /// to verify reachability, and attempts a best-effort `GET /remote/v1/calibration`
    /// (tolerating HTTP `404` or protocol errors on uncalibrated units while propagating
    /// network, timeout, and server failures).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] for an empty address, or
    /// [`DetectiveXError::Http`], [`DetectiveXError::Timeout`], or [`DetectiveXError::Protocol`]
    /// if the health probe fails.
    pub async fn connect<Addr: AsRef<str>>(address: Addr, config: HttpConfig) -> Result<Self> {
        let transport = ReqwestHttpTransport::new(address.as_ref(), config)?;
        Self::connect_transport(transport).await
    }
}

impl<T: HttpTransport> DetectiveXHttp<T> {
    /// Returns a borrowed acquisition and spectrum readout handle.
    #[must_use]
    pub const fn acquisition(&self) -> HttpAcquisitionControl<'_, T> {
        HttpAcquisitionControl::new(self)
    }

    /// Returns the normalized HTTP/HTTPS base URL (for example, `"http://192.168.1.50"`).
    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Returns the most recently cached energy calibration without issuing network traffic.
    pub async fn cached_calibration(&self) -> Option<Calibration> {
        self.inner.lock().await.cached_calibration.clone()
    }

    /// Synthesizes [`DeviceInfo`] for this HTTP `Detective-X` client without extra network traffic.
    ///
    /// Because `/remote/v1/` exposes no serial-number or firmware-version endpoint, `serial` and
    /// `firmware_version` are `None` and `endpoint` contains the normalized base URL.
    #[must_use]
    pub fn cached_device_info(&self) -> DeviceInfo {
        DeviceInfo {
            model: "Detective-X".to_owned(),
            serial: None,
            firmware_version: None,
            endpoint: (!self.base_url.is_empty()).then(|| self.base_url.clone()),
        }
    }

    /// Returns a borrowed energy calibration handle.
    #[must_use]
    pub const fn calibration(&self) -> HttpCalibrationControl<'_, T> {
        HttpCalibrationControl::new(self)
    }

    /// Clears the accumulated spectrum and timers (`PUT /remote/v1/remote/acq/clear`).
    ///
    /// Also resets [`Self::latest_dead_time_pct`] and unlocks [`Self::locked_channels`] so
    /// conversion-gain reconfigurations between acquisitions succeed cleanly.
    ///
    /// # Errors
    /// Returns transport or non-2xx HTTP errors.
    pub async fn clear(&self) -> Result<()> {
        let mut inner = self.inner.lock().await;
        let resp = inner
            .transport
            .request(
                HttpMethod::Put,
                endpoints::ACQ_CLEAR,
                RetryPolicy::NonIdempotent,
            )
            .await?;
        map_http_status(&resp)?;
        inner.latest_dead_time_pct = None;
        inner.locked_channels = None;
        drop(inner);
        Ok(())
    }

    /// Connects non-destructively using a caller-supplied [`HttpTransport`].
    ///
    /// 1. Probes `GET /remote/v1/instrumentStatus` to verify connectivity and schema validity.
    /// 2. Attempts `GET /remote/v1/calibration`:
    ///    - Caches the polynomial calibration on success.
    ///    - Tolerates HTTP `404` or [`DetectiveXError::Protocol`] (uncalibrated unit), logging a
    ///      warning and continuing with `cached_calibration() == None`.
    ///    - Propagates transport, timeout, and non-404 HTTP errors.
    ///
    /// Never starts, stops, or clears acquisition.
    ///
    /// # Errors
    /// Returns [`DetectiveXError::Http`], [`DetectiveXError::Timeout`],
    /// [`DetectiveXError::Protocol`], or I/O errors if the health probe fails or calibration
    /// encounters a transport/server error.
    pub async fn connect_transport(transport: T) -> Result<Self> {
        let client = Self::from_transport(transport);
        let _ = client.instrument_status().await?;

        match client.fetch_calibration().await {
            Ok(_) => {}
            Err(DetectiveXError::Http {
                status: Some(404),
                message,
                ..
            }) => {
                warn!(
                    base_url = %client.base_url,
                    detail = %message,
                    "Detective-X calibration endpoint returned 404; continuing without cached calibration"
                );
            }
            Err(DetectiveXError::Protocol(reason)) => {
                warn!(
                    base_url = %client.base_url,
                    detail = %reason,
                    "Detective-X unit reported invalid or uncalibrated polynomial; continuing without cached calibration"
                );
            }
            Err(err) => return Err(err),
        }

        Ok(client)
    }

    /// Queries `GET /remote/v1/instrumentStatus` and converts the result into [`CrystalTelemetry`].
    ///
    /// # Errors
    /// Returns transport, HTTP, or protocol errors.
    pub async fn crystal_telemetry(&self) -> Result<CrystalTelemetry> {
        Ok(self.instrument_status().await?.to_crystal_telemetry())
    }

    /// Queries `GET /remote/v1/instrumentStatus` and returns the HPGe crystal temperature in °C.
    ///
    /// # Errors
    /// Returns transport, HTTP, or protocol errors.
    pub async fn crystal_temperature_c(&self) -> Result<Option<f64>> {
        Ok(self.instrument_status().await?.crystal_temp_c)
    }

    /// Returns [`DeviceInfo`] for this HTTP `Detective-X` client (async parity with USB client).
    ///
    /// # Errors
    /// Infallible for HTTP clients; returns `Ok(DeviceInfo)` without performing network I/O.
    pub async fn device_info(&self) -> Result<DeviceInfo> {
        std::future::ready(Ok(self.cached_device_info())).await
    }

    /// Fetches energy calibration from `GET /remote/v1/calibration` and updates the client cache.
    ///
    /// # Errors
    /// Returns transport, HTTP (including `404` on uncalibrated units), or protocol errors.
    pub async fn fetch_calibration(&self) -> Result<Calibration> {
        let mut inner = self.inner.lock().await;
        let resp = inner
            .transport
            .request(
                HttpMethod::Get,
                endpoints::CALIBRATION,
                RetryPolicy::Idempotent,
            )
            .await?;
        map_http_status(&resp)?;
        let cal = parse_calibration(&resp.body)?;
        inner.cached_calibration = Some(cal.clone());
        drop(inner);
        Ok(cal)
    }

    /// Wraps an existing [`HttpTransport`] without performing any network I/O.
    #[must_use]
    pub fn from_transport(transport: T) -> Self {
        let base_url = transport.base_url().to_owned();
        Self {
            base_url,
            inner: Mutex::new(HttpInner {
                cached_calibration: None,
                latest_dead_time_pct: None,
                locked_channels: None,
                transport,
            }),
        }
    }

    /// Queries `GET /remote/v1/instrumentStatus` for battery, crystal temperature, and GPS.
    ///
    /// # Errors
    /// Returns transport, HTTP, or protocol errors.
    pub async fn instrument_status(&self) -> Result<HttpInstrumentStatus> {
        let resp = {
            let inner = self.inner.lock().await;
            inner
                .transport
                .request(
                    HttpMethod::Get,
                    endpoints::INSTRUMENT_STATUS,
                    RetryPolicy::Idempotent,
                )
                .await?
        };
        map_http_status(&resp)?;
        parse_instrument_status(&resp.body)
    }

    /// Boxes the underlying transport into `DetectiveXHttp<Box<dyn HttpTransport>>`, preserving
    /// cached calibration, channel-count lock state, and dead-time telemetry.
    #[must_use]
    pub fn into_boxed(self) -> DetectiveXHttp<Box<dyn HttpTransport>>
    where
        T: 'static,
    {
        let inner = self.inner.into_inner();
        DetectiveXHttp {
            base_url: self.base_url,
            inner: Mutex::new(HttpInner {
                cached_calibration: inner.cached_calibration,
                latest_dead_time_pct: inner.latest_dead_time_pct,
                locked_channels: inner.locked_channels,
                transport: Box::new(inner.transport),
            }),
        }
    }

    /// Consumes the client and returns the underlying [`HttpTransport`].
    #[must_use]
    pub fn into_inner(self) -> T {
        self.inner.into_inner().transport
    }

    /// Returns the most recently computed dead-time percentage (`0.0..=100.0`), if available.
    pub async fn latest_dead_time_pct(&self) -> Option<f64> {
        self.inner.lock().await.latest_dead_time_pct
    }

    /// Returns the currently locked spectrum channel count, or `None` if unlocked.
    pub async fn locked_channels(&self) -> Option<usize> {
        self.inner.lock().await.locked_channels
    }

    /// Performs a non-destructive health probe (`GET /remote/v1/instrumentStatus`).
    ///
    /// # Errors
    /// Returns transport, HTTP, or protocol validation errors if the instrument is unreachable
    /// or returns malformed telemetry.
    pub async fn probe_health(&self) -> Result<HttpInstrumentStatus> {
        self.instrument_status().await
    }

    /// Reads instantaneous Gamma and optional Neutron dose/count rates
    /// (`GET /remote/v1/measurement/doseCountRate`).
    ///
    /// # Errors
    /// Returns transport, HTTP, or protocol errors.
    pub async fn read_dose_count_rate(&self) -> Result<DoseCountRate> {
        let resp = {
            let inner = self.inner.lock().await;
            inner
                .transport
                .request(
                    HttpMethod::Get,
                    endpoints::DOSE_COUNT_RATE,
                    RetryPolicy::Idempotent,
                )
                .await?
        };
        map_http_status(&resp)?;
        parse_dose_count_rate(&resp.body)
    }

    /// Reads the current accumulated spectrum (`GET /remote/v1/measurement/spectrum`).
    ///
    /// The first valid non-empty read locks the expected channel count (typically `16,384`).
    /// Any subsequent read whose length differs returns [`DetectiveXError::Protocol`] until
    /// [`Self::clear`] or [`Self::unlock_channel_count`] resets the lock.
    ///
    /// # Errors
    /// Returns transport, HTTP, or protocol validation errors (including unexpected mid-session
    /// channel-count changes).
    pub async fn read_spectrum(&self) -> Result<HttpSpectrum> {
        let mut inner = self.inner.lock().await;
        let resp = inner
            .transport
            .request(
                HttpMethod::Get,
                endpoints::SPECTRUM,
                RetryPolicy::Idempotent,
            )
            .await?;
        map_http_status(&resp)?;
        let parsed = parse_spectrum(&resp.body, inner.cached_calibration.clone())?;
        let count = parsed.raw_channel_data.len();

        if let Some(expected) = inner.locked_channels {
            if count != expected {
                return Err(DetectiveXError::Protocol(format!(
                    "spectrum channel count changed mid-session: expected {expected}, got {count}"
                )));
            }
        } else if count > 0 {
            inner.locked_channels = Some(count);
        }

        inner.latest_dead_time_pct = parsed.dead_time_pct;
        drop(inner);
        Ok(parsed)
    }

    /// Starts spectrum acquisition (`PUT /remote/v1/remote/acq/start`).
    ///
    /// Uses [`RetryPolicy::NonIdempotent`] so the mutation is never automatically retried.
    ///
    /// # Errors
    /// Returns [`DetectiveXError::AlreadyAcquiring`] on HTTP `409 Conflict` or `423 Locked`, or
    /// transport/HTTP errors on failure.
    pub async fn start(&self) -> Result<()> {
        let resp = {
            let inner = self.inner.lock().await;
            inner
                .transport
                .request(
                    HttpMethod::Put,
                    endpoints::ACQ_START,
                    RetryPolicy::NonIdempotent,
                )
                .await?
        };
        map_http_status(&resp)
    }

    /// Starts spectrum acquisition if idle, returning `Ok(true)` if newly started or
    /// `Ok(false)` if the instrument is already acquiring (`409`/`423`).
    ///
    /// # Errors
    /// Propagates any transport or non-`409`/`423` HTTP error.
    pub async fn start_or_continue(&self) -> Result<bool> {
        match self.start().await {
            Ok(()) => Ok(true),
            Err(DetectiveXError::AlreadyAcquiring) => Ok(false),
            Err(err) => Err(err),
        }
    }

    /// Stops spectrum acquisition (`PUT /remote/v1/remote/acq/stop`).
    ///
    /// Uses [`RetryPolicy::NonIdempotent`].
    ///
    /// # Errors
    /// Returns transport or non-2xx HTTP errors.
    pub async fn stop(&self) -> Result<()> {
        let resp = {
            let inner = self.inner.lock().await;
            inner
                .transport
                .request(
                    HttpMethod::Put,
                    endpoints::ACQ_STOP,
                    RetryPolicy::NonIdempotent,
                )
                .await?
        };
        map_http_status(&resp)
    }

    /// Returns a borrowed telemetry handle (`instrumentStatus`, crystal temperature, GPS, dose).
    #[must_use]
    pub const fn telemetry(&self) -> HttpTelemetryControl<'_, T> {
        HttpTelemetryControl::new(self)
    }

    /// Explicitly unlocks the session spectrum channel count so the next [`Self::read_spectrum`]
    /// call locks onto the new channel count.
    pub async fn unlock_channel_count(&self) {
        self.inner.lock().await.locked_channels = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::{HttpResponse, MockHttpDoseChannel, MockHttpTransport};
    use crate::types::GpsFix;

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn detective_x_http_is_send_and_sync() {
        assert_send_sync::<DetectiveXHttp<MockHttpTransport>>();
        assert_send_sync::<DetectiveXHttp<Box<dyn HttpTransport>>>();
        #[cfg(feature = "http")]
        assert_send_sync::<DetectiveXHttp<ReqwestHttpTransport>>();
    }

    #[tokio::test]
    async fn connect_transport_is_non_destructive_and_caches_calibration() {
        let mock = MockHttpTransport::new("192.168.1.50/");
        mock.set_acquiring(true);
        let client = DetectiveXHttp::connect_transport(mock).await.unwrap();
        assert_eq!(client.base_url(), "http://192.168.1.50");

        let info = client.device_info().await.unwrap();
        assert_eq!(info.model, "Detective-X");
        assert_eq!(info.serial, None);
        assert_eq!(info.firmware_version, None);
        assert_eq!(info.endpoint.as_deref(), Some("http://192.168.1.50"));

        let cal = client.cached_calibration().await.unwrap();
        assert_eq!(cal.model, "Polynomial");
        assert_eq!(cal.coefficients, vec![0.12_f64, 0.1831_f64, 1.2e-7_f64]);

        let inner_mock = client.into_inner();
        assert!(
            inner_mock.is_acquiring(),
            "connect must never stop acquisition"
        );
        let reqs = inner_mock.requests();
        assert_eq!(reqs.len(), 2);
        let mut req_iter = reqs.iter();
        let req0 = req_iter.next().unwrap();
        let req1 = req_iter.next().unwrap();
        assert_eq!(req0.method, HttpMethod::Get);
        assert_eq!(req0.path, endpoints::INSTRUMENT_STATUS);
        assert_eq!(req0.retry, RetryPolicy::Idempotent);
        assert_eq!(req1.method, HttpMethod::Get);
        assert_eq!(req1.path, endpoints::CALIBRATION);
        assert_eq!(req1.retry, RetryPolicy::Idempotent);
    }

    #[tokio::test]
    async fn connect_transport_tolerates_404_and_uncalibrated_unit_but_propagates_5xx() {
        // Case 1: 404 calibration
        let mock_404 = MockHttpTransport::new("10.0.0.1");
        mock_404.set_calibration_coefficients(None);
        let client = DetectiveXHttp::connect_transport(mock_404).await.unwrap();
        assert_eq!(client.cached_calibration().await, None);

        // Case 2: uncalibrated unit returning empty coefficients (Protocol error)
        let mock_empty = MockHttpTransport::new("10.0.0.2");
        mock_empty.set_calibration_coefficients(Some(Vec::new()));
        let empty_client = DetectiveXHttp::connect_transport(mock_empty).await.unwrap();
        assert_eq!(empty_client.cached_calibration().await, None);

        // Case 3: server 503 on calibration still fails connect_transport
        let mock_503 = MockHttpTransport::new("10.0.0.3");
        mock_503.inject_next_response(HttpResponse {
            status: 200,
            body: br#"{"InstrumentStatus":{"Battery":90.0,"CrystalTemperature":85.15}}"#.to_vec(),
        });
        mock_503.inject_transient_503();
        let err = DetectiveXHttp::connect_transport(mock_503)
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            DetectiveXError::Http {
                status: Some(503),
                retryable: true,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn start_maps_409_and_423_to_already_acquiring_and_start_or_continue_handles_both() {
        for status in [409_u16, 423_u16] {
            let mock = MockHttpTransport::new("10.0.0.10");
            mock.set_already_acquiring_status(status);
            let client = DetectiveXHttp::from_transport(mock);

            assert!(client.start_or_continue().await.unwrap());
            assert!(matches!(
                client.start().await,
                Err(DetectiveXError::AlreadyAcquiring)
            ));
            assert!(!client.start_or_continue().await.unwrap());

            client.stop().await.unwrap();
            client.start().await.unwrap();

            let inner_mock = client.into_inner();
            for req in inner_mock.requests() {
                assert_eq!(req.method, HttpMethod::Put);
                assert_eq!(req.retry, RetryPolicy::NonIdempotent);
            }
        }

        // Non-AlreadyAcquiring errors (e.g. HTTP 500 / 503) must propagate from start_or_continue().
        let mock = MockHttpTransport::new("10.0.0.10");
        mock.inject_transient_503();
        let client = DetectiveXHttp::from_transport(mock);
        let err = client.start_or_continue().await.unwrap_err();
        assert!(matches!(
            err,
            DetectiveXError::Http {
                status: Some(503),
                retryable: true,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn spectrum_channel_count_auto_locks_rejects_drift_and_unlocks_on_clear_or_manual_unlock()
    {
        let mock = MockHttpTransport::new("10.0.0.20");
        mock.set_spectrum(vec![1.0_f64, 2.0_f64, 3.0_f64, 4.0_f64], "PT9S", "PT10S");
        let client = DetectiveXHttp::connect_transport(mock).await.unwrap();
        assert_eq!(client.locked_channels().await, None);

        // First read locks to 4 channels.
        let spec1 = client.read_spectrum().await.unwrap();
        assert_eq!(spec1.len(), 4);
        assert_eq!(client.locked_channels().await, Some(4));
        assert!((client.latest_dead_time_pct().await.unwrap() - 10.0).abs() < 1e-9_f64);
        assert!(spec1.calibration.is_some());

        // Inject a 6-channel spectrum while locked -> Protocol error!
        {
            let inner = client.inner.lock().await;
            inner.transport.set_spectrum(
                vec![1.0_f64, 2.0_f64, 3.0_f64, 4.0_f64, 5.0_f64, 6.0_f64],
                "PT10S",
                "PT10S",
            );
        }
        assert!(matches!(
            client.read_spectrum().await,
            Err(DetectiveXError::Protocol(_))
        ));
        assert_eq!(client.locked_channels().await, Some(4));

        // Manual unlock allows locking onto 6 channels.
        client.unlock_channel_count().await;
        assert_eq!(client.locked_channels().await, None);
        let spec2 = client.read_spectrum().await.unwrap();
        assert_eq!(spec2.len(), 6);
        assert_eq!(client.locked_channels().await, Some(6));

        // clear() unlocks automatically and clears latest_dead_time_pct.
        client.clear().await.unwrap();
        assert_eq!(client.locked_channels().await, None);
        assert_eq!(client.latest_dead_time_pct().await, None);

        {
            let inner = client.inner.lock().await;
            inner
                .transport
                .set_spectrum(vec![10.0_f64, 20.0_f64], "PT5S", "PT5S");
        }
        let spec3 = client.read_spectrum().await.unwrap();
        assert_eq!(spec3.len(), 2);
        assert_eq!(client.locked_channels().await, Some(2));
    }

    #[tokio::test]
    async fn into_boxed_preserves_state_and_handles_mojibake_dose_and_gps() {
        let mock = MockHttpTransport::new("10.0.0.30");
        mock.set_gps(Some(GpsFix {
            latitude: 0.0,
            longitude: -0.1,
        }));
        mock.set_dose_count_rate(
            MockHttpDoseChannel {
                detector_type: "Gamma".to_owned(),
                remark: "Current".to_owned(),
                dose_unit: "ÂµSv/h".to_owned(),
                dose_value: 0.42,
                count_unit: "cps".to_owned(),
                count_value: 120.0,
            },
            None,
        );
        let client = DetectiveXHttp::connect_transport(mock).await.unwrap();
        let initial_spec = client.read_spectrum().await.unwrap();
        assert_eq!(initial_spec.len(), 8);
        let boxed = client.into_boxed();
        assert_eq!(boxed.base_url(), "http://10.0.0.30");
        assert!(boxed.cached_calibration().await.is_some());
        assert_eq!(boxed.locked_channels().await, Some(8));

        let status = boxed.probe_health().await.unwrap();
        assert_eq!(
            status.gps,
            Some(GpsFix {
                latitude: 0.0,
                longitude: -0.1,
            })
        );
        let rates = boxed.read_dose_count_rate().await.unwrap();
        assert!((rates.gamma.dose_rate_usv_h - 0.42).abs() < 1e-12_f64);
        assert_eq!(rates.neutron, None);
    }

    #[cfg(feature = "http")]
    fn loopback_route_response(
        method: &str,
        path: &str,
        server_acquiring: &std::sync::atomic::AtomicBool,
    ) -> (&'static str, &'static str) {
        use std::sync::atomic::Ordering;

        match (method, path) {
            ("GET", endpoints::INSTRUMENT_STATUS) => (
                "200 OK",
                r#"{"InstrumentStatus":{"Battery":94.2,"CrystalTemperature":85.15,"Coordinates":[51.5,0.0]}}"#,
            ),
            ("GET", endpoints::CALIBRATION) => (
                "200 OK",
                r#"{"CalibrationType":{"EquationModel":{"Model":"Polynomial","Coefficients":[0.5,0.25]}}}"#,
            ),
            ("PUT", endpoints::ACQ_START) => {
                if server_acquiring.swap(true, Ordering::SeqCst) {
                    ("409 Conflict", "Already acquiring")
                } else {
                    ("200 OK", "")
                }
            }
            ("GET", endpoints::SPECTRUM) => (
                "200 OK",
                r#"{"Measurement":{"Spectrum":{"ChannelData":[1.0,5.0,12.0,3.0],"LiveTime":"PT9,5S","RealTime":"PT10.0S"}}}"#,
            ),
            ("GET", endpoints::DOSE_COUNT_RATE) => (
                "200 OK",
                "{\"Measurement\":{\"CountDoseData\":[{\"DetectorType\":\"Gamma\",\"Remark\":\"Current\",\"DoseRate\":[{\"unit\":\"\u{00c2}\u{00b5}Sv/h\",\"value\":0.33}],\"CountRate\":{\"unit\":\"cps\",\"value\":75.0}}]}}",
            ),
            ("PUT", endpoints::ACQ_STOP) => {
                server_acquiring.store(false, Ordering::SeqCst);
                ("200 OK", "")
            }
            ("PUT", endpoints::ACQ_CLEAR) => ("200 OK", ""),
            _ => ("404 Not Found", "not found"),
        }
    }

    #[cfg(feature = "http")]
    async fn serve_loopback_requests(listener: tokio::net::TcpListener, request_count: usize) {
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let server_acquiring = Arc::new(AtomicBool::new(false));
        for _ in 0..request_count {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0_u8; 1024];
            loop {
                let read_bytes = sock.read(&mut chunk).await.unwrap();
                if read_bytes == 0 {
                    break;
                }
                if let Some(slice) = chunk.get(..read_bytes) {
                    buf.extend_from_slice(slice);
                }
                if buf.windows(4).any(|win| win == b"\r\n\r\n") {
                    break;
                }
            }
            let req = String::from_utf8_lossy(&buf);
            let first_line = req.lines().next().unwrap_or("");
            let mut parts = first_line.split_whitespace();
            let method = parts.next().unwrap_or("");
            let path = parts.next().unwrap_or("");

            let (status_line, body) = loopback_route_response(method, path, &server_acquiring);
            let raw = format!(
                "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(raw.as_bytes()).await.unwrap();
            let _shutdown = sock.shutdown().await;
        }
    }

    #[cfg(feature = "http")]
    #[tokio::test]
    async fn live_loopback_http_server_exercises_connect_and_full_rest_workflow() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(serve_loopback_requests(listener, 8));

        let client = DetectiveXHttp::connect(addr.to_string(), HttpConfig::default())
            .await
            .unwrap();
        assert_eq!(client.base_url(), format!("http://{addr}"));
        assert_eq!(
            client.cached_calibration().await.unwrap().coefficients,
            vec![0.5_f64, 0.25_f64]
        );

        // Request 3: start -> Ok(true), Request 4: start_or_continue -> Ok(false) (409)
        assert!(client.start_or_continue().await.unwrap());
        assert!(!client.start_or_continue().await.unwrap());

        // Request 5: spectrum
        let spec = client.read_spectrum().await.unwrap();
        assert_eq!(spec.spectrum.counts, vec![1, 5, 12, 3]);
        assert!((spec.dead_time_pct.unwrap() - 5.0).abs() < 1e-9_f64);
        assert_eq!(client.locked_channels().await, Some(4));

        // Request 6: doseCountRate
        let rates = client.read_dose_count_rate().await.unwrap();
        assert!((rates.gamma.dose_rate_usv_h - 0.33).abs() < 1e-12_f64);
        assert!((rates.gamma.count_rate_cps - 75.0).abs() < 1e-12_f64);
        assert_eq!(rates.neutron, None);

        // Request 7 & 8: stop & clear
        client.stop().await.unwrap();
        client.clear().await.unwrap();
        assert_eq!(client.locked_channels().await, None);

        server.await.unwrap();
    }
}
