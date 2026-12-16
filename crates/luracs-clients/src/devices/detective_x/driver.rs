//! High-level `DeviceDriver` implementation for the ORTEC Detective X.
//!
//! Communicates with the Detective X REST API (`/remote/v1/...`) using `reqwest`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use ndarray::Array1;

use super::protocol::{
    self, CalibrationResponse, DoseCountRateResponse, InstrumentStatusResponse, SpectrumResponse,
    endpoints,
};
use crate::device_wrapper_base::{
    ConnectionType, WrappedRealTimePackage, WrappedSpectrumPackage, WrappedStatusPackage,
};
use crate::driver::{DeviceDriver, DeviceError, DeviceInfo, compute_dead_time_pct};
use crate::gps::GpsData;
use crate::link::{DeviceLink, LinkError, LinkStatus, ReconnectPolicy};
use crate::runner::CancelToken;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
const DETECTIVE_X_CHANNELS: usize = 1 << 14; // 16384 channels

/// `DeviceLink` adapter for `reqwest`-backed network devices supervised by `DeviceRunner`.
pub struct HttpLink {
    name: String,
    base_url: String,
    probe_url: String,
    client: reqwest::Client,
    status: RwLock<LinkStatus>,
    closed: AtomicBool,
    close_token: CancelToken,
    policy: ReconnectPolicy,
}

impl HttpLink {
    /// Constructs an [`HttpLink`] with [`ReconnectPolicy::network_default`] and
    /// the root probe path.
    ///
    /// # Panics
    ///
    /// Panics if constructing the default `reqwest::Client` fails.
    #[must_use]
    pub fn new(base_url: &str) -> Self {
        Self::new_with_probe(base_url, "", ReconnectPolicy::network_default())
            .expect("failed to build default reqwest HTTP client")
    }

    /// Constructs an [`HttpLink`] with an explicit health probe path and
    /// [`ReconnectPolicy`].
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::Link`] if building the underlying
    /// `reqwest::Client` fails.
    pub fn new_with_probe(
        base_url: &str,
        probe_path: &str,
        policy: ReconnectPolicy,
    ) -> Result<Self, DeviceError> {
        // NOTE: Install the rustls crypto provider once before building `reqwest::Client`; ignore if already installed.
        drop(rustls::crypto::aws_lc_rs::default_provider().install_default());
        let trimmed = base_url.trim_end_matches('/').to_string();
        let normalized_probe = if probe_path.is_empty() || probe_path.starts_with('/') {
            probe_path.to_string()
        } else {
            format!("/{probe_path}")
        };
        let probe_url = format!("{trimmed}{normalized_probe}");
        let client = reqwest::Client::builder()
            .timeout(DEFAULT_TIMEOUT)
            .build()
            .map_err(|e| {
                DeviceError::Link(LinkError::Fatal(format!(
                    "failed to build HTTP client: {e}"
                )))
            })?;
        Ok(Self {
            name: format!("NET:{trimmed}"),
            base_url: trimmed,
            probe_url,
            client,
            status: RwLock::new(LinkStatus::Connected),
            closed: AtomicBool::new(false),
            close_token: CancelToken::new(),
            policy,
        })
    }

    /// Base URL configured on this HTTP link.
    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Full health probe URL used during [`DeviceLink::reconnect`].
    #[must_use]
    pub fn probe_url(&self) -> &str {
        &self.probe_url
    }

    /// Underlying `reqwest::Client` shared by HTTP drivers.
    #[must_use]
    pub const fn client(&self) -> &reqwest::Client {
        &self.client
    }

    /// Cancellation token tripped when [`DeviceLink::close`] is called.
    #[must_use]
    pub(crate) const fn close_token(&self) -> &CancelToken {
        &self.close_token
    }

    fn set_status(&self, new_status: LinkStatus) {
        let mut guard = self.status.write().unwrap_or_else(|e| {
            tracing::error!(name = %self.name, "HTTP link status lock poisoned, recovering");
            e.into_inner()
        });
        *guard = new_status;
    }

    fn map_probe_error(url: &str, err: &reqwest::Error) -> LinkError {
        if err.is_timeout() {
            LinkError::Timeout(DEFAULT_TIMEOUT)
        } else if err.is_connect() {
            LinkError::Disconnected(format!("HTTP probe to {url} failed: {err}"))
        } else if let Some(status) = err.status() {
            if matches!(status.as_u16(), 502..=504) {
                LinkError::Transient(format!("HTTP probe to {url} returned {status}"))
            } else {
                LinkError::Fatal(format!("HTTP probe to {url} returned {status}"))
            }
        } else {
            LinkError::Transient(format!("HTTP probe to {url} failed: {err}"))
        }
    }
}

#[async_trait]
impl DeviceLink for HttpLink {
    fn address_name(&self) -> &str {
        &self.name
    }

    fn status(&self) -> LinkStatus {
        self.status
            .read()
            .unwrap_or_else(|e| {
                tracing::error!(name = %self.name, "HTTP link status lock poisoned, recovering");
                e.into_inner()
            })
            .clone()
    }

    fn reconnect_policy(&self) -> &ReconnectPolicy {
        &self.policy
    }

    async fn send(&self, _data: &[u8]) -> Result<(), LinkError> {
        if !self.closed.load(Ordering::Acquire) && self.status() == LinkStatus::Connected {
            Ok(())
        } else {
            Err(LinkError::Disconnected("HTTP link closed".into()))
        }
    }

    async fn recv(&self, _timeout: Duration) -> Result<Vec<u8>, LinkError> {
        if !self.closed.load(Ordering::Acquire) && self.status() == LinkStatus::Connected {
            Ok(Vec::new())
        } else {
            Err(LinkError::Disconnected("HTTP link closed".into()))
        }
    }

    async fn reconnect(&self, cancel: &CancelToken) -> Result<(), LinkError> {
        let start_time = Instant::now();
        let mut attempt = 0;

        loop {
            if self.closed.load(Ordering::Acquire) || self.close_token.is_cancelled() {
                self.set_status(LinkStatus::Disconnected);
                return Err(LinkError::Disconnected("HTTP link closed".into()));
            }
            if cancel.is_cancelled() {
                self.set_status(LinkStatus::Disconnected);
                return Err(LinkError::Disconnected("HTTP reconnect cancelled".into()));
            }

            let elapsed = start_time.elapsed();
            let Some(delay) = self.policy.next_attempt(attempt, elapsed) else {
                self.set_status(LinkStatus::Disconnected);
                return Err(LinkError::Disconnected(format!(
                    "HTTP reconnect exhausted policy limits after {attempt} attempts ({elapsed:?})"
                )));
            };

            self.set_status(LinkStatus::Reconnecting {
                attempt,
                next_retry: delay,
            });
            tracing::debug!(
                url = %self.probe_url,
                attempt,
                delay_ms = delay.as_millis() as u64,
                "Waiting before HTTP reconnect probe"
            );

            tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    self.set_status(LinkStatus::Disconnected);
                    return Err(LinkError::Disconnected("HTTP reconnect cancelled".into()));
                }
                () = self.close_token.cancelled() => {
                    self.set_status(LinkStatus::Disconnected);
                    return Err(LinkError::Disconnected("HTTP link closed".into()));
                }
                () = tokio::time::sleep(delay) => {}
            }

            let probe_res = tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    self.set_status(LinkStatus::Disconnected);
                    return Err(LinkError::Disconnected("HTTP reconnect cancelled".into()));
                }
                () = self.close_token.cancelled() => {
                    self.set_status(LinkStatus::Disconnected);
                    return Err(LinkError::Disconnected("HTTP link closed".into()));
                }
                res = self.client.get(&self.probe_url).send() => res,
            };

            match probe_res.and_then(reqwest::Response::error_for_status) {
                Ok(_) => {
                    if self.closed.load(Ordering::Acquire) || self.close_token.is_cancelled() {
                        self.set_status(LinkStatus::Disconnected);
                        return Err(LinkError::Disconnected("HTTP link closed".into()));
                    }
                    self.set_status(LinkStatus::Connected);
                    tracing::info!(url = %self.probe_url, attempt, "Reconnected HTTP link");
                    return Ok(());
                }
                Err(e) => {
                    let link_err = Self::map_probe_error(&self.probe_url, &e);
                    if link_err.is_recoverable() {
                        tracing::debug!(
                            url = %self.probe_url,
                            attempt,
                            error = %link_err,
                            "HTTP reconnect probe failed with recoverable error"
                        );
                        attempt += 1;
                        continue;
                    }
                    self.set_status(LinkStatus::Failed(link_err.to_string()));
                    return Err(link_err);
                }
            }
        }
    }

    async fn close(&self) -> Result<(), LinkError> {
        self.closed.store(true, Ordering::Release);
        self.close_token.cancel();
        self.set_status(LinkStatus::Disconnected);
        tracing::debug!(name = %self.name, "Closed HTTP link");
        Ok(())
    }
}

/// ORTEC Detective X protocol driver backed by a shared [`HttpLink`].
pub struct DetectiveXDriver {
    link: Arc<HttpLink>,
    device_name: String,
    use_gps: bool,
    calib_coeff: Mutex<Option<Vec<f64>>>,
    latest_gps: Mutex<Option<GpsData>>,
    latest_dead_time: Mutex<f64>,
}

impl DetectiveXDriver {
    /// Constructs a new Detective X driver targeting `base_url` (for example,
    /// `"http://192.168.1.50"`).
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::Link`] if building the underlying [`HttpLink`]
    /// fails.
    pub fn new(
        base_url: impl Into<String>,
        device_name: impl Into<String>,
        use_gps: bool,
    ) -> Result<Self, DeviceError> {
        let base_url = base_url.into();
        let link = Arc::new(HttpLink::new_with_probe(
            &base_url,
            endpoints::INSTRUMENT_STATUS,
            ReconnectPolicy::network_default(),
        )?);
        Ok(Self::with_link(link, device_name, use_gps))
    }

    /// Constructs a new Detective X driver backed by an existing shared
    /// [`HttpLink`].
    #[must_use]
    pub fn with_link(
        link: Arc<HttpLink>,
        device_name: impl Into<String>,
        use_gps: bool,
    ) -> Self {
        Self {
            link,
            device_name: device_name.into(),
            use_gps,
            calib_coeff: Mutex::new(None),
            latest_gps: Mutex::new(None),
            latest_dead_time: Mutex::new(f64::NAN),
        }
    }

    /// Returns the shared [`HttpLink`] owned by this driver for supervision by
    /// [`DeviceRunner`](crate::runner::DeviceRunner).
    #[must_use]
    pub const fn link(&self) -> &Arc<HttpLink> {
        &self.link
    }

    /// Returns the base URL of the instrument REST API.
    #[must_use]
    pub fn base_url(&self) -> &str {
        self.link.base_url()
    }

    /// Queries and caches polynomial energy calibration coefficients, reversed
    /// to descending degree order `[a_n, ..., a1, a0]`.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::Protocol`] if the calibration model is not
    /// `"Polynomial"`, or propagates HTTP/transport errors.
    pub async fn fetch_calibration(&self) -> Result<Vec<f64>, DeviceError> {
        let resp: CalibrationResponse = self.get_json(endpoints::CALIBRATION).await?;
        let model = &resp.calibration_type.equation_model.model;
        if model != "Polynomial" {
            return Err(DeviceError::Protocol(format!(
                "unsupported calibration model: {model:?}"
            )));
        }

        let mut coeffs = resp.calibration_type.equation_model.coefficients;
        // NOTE: Reverse ascending API coefficients [a0, a1, ...] to descending [a_n, ..., a0] for SpectrumManager.
        coeffs.reverse();

        *self
            .calib_coeff
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(coeffs.clone());

        Ok(coeffs)
    }
    fn current_timestamp() -> f64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64()
    }
    fn map_reqwest_err(err: reqwest::Error) -> DeviceError {
        if err.is_timeout() {
            DeviceError::Link(LinkError::Timeout(DEFAULT_TIMEOUT))
        } else if err.is_connect() {
            DeviceError::Link(LinkError::Disconnected(err.to_string()))
        } else if let Some(status) = err.status() {
            if matches!(status.as_u16(), 502..=504) {
                DeviceError::Link(LinkError::Transient(format!("HTTP {status}: {err}")))
            } else {
                DeviceError::Hardware(format!("HTTP {status}: {err}"))
            }
        } else if err.is_decode() {
            DeviceError::Protocol(format!("JSON decode error: {err}"))
        } else {
            DeviceError::Link(LinkError::Transient(err.to_string()))
        }
    }
    async fn get_json<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T, DeviceError> {
        let url = format!("{}{}", self.link.base_url(), path);
        let resp = self
            .link
            .client()
            .get(&url)
            .send()
            .await
            .map_err(Self::map_reqwest_err)?
            .error_for_status()
            .map_err(Self::map_reqwest_err)?;

        resp.json::<T>().await.map_err(Self::map_reqwest_err)
    }
    async fn put(&self, path: &str) -> Result<(), DeviceError> {
        let url = format!("{}{}", self.link.base_url(), path);
        let _resp = self
            .link
            .client()
            .put(&url)
            .send()
            .await
            .map_err(Self::map_reqwest_err)?
            .error_for_status()
            .map_err(Self::map_reqwest_err)?;
        Ok(())
    }
}

#[async_trait]
impl DeviceDriver for DetectiveXDriver {
    fn info(&self) -> DeviceInfo {
        DeviceInfo {
            name: self.device_name.clone(),
            model: "DetectiveX".into(),
            kind: crate::devices::DeviceKind::DetectiveX,
            channels: DETECTIVE_X_CHANNELS,
            connection_type: ConnectionType::Network,
            supported_settings: Vec::new(),
            settings_schema: Vec::new(),
        }
    }

    async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
        let resp: DoseCountRateResponse = self.get_json(endpoints::DOSE_COUNT_RATE).await?;
        let (cps, dr) = protocol::extract_gamma_current(&resp)?;
        let dead_time = *self
            .latest_dead_time
            .lock()
            .unwrap_or_else(PoisonError::into_inner);

        Ok(WrappedRealTimePackage {
            cps,
            dr,
            dead_time,
            timestamp: Self::current_timestamp(),
            ..Default::default()
        })
    }

    async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
        let resp: InstrumentStatusResponse = self.get_json(endpoints::INSTRUMENT_STATUS).await?;
        let status = resp.instrument_status;
        let now = Self::current_timestamp();

        if self.use_gps {
            let coords = &status.coordinates;
            let gps = if let (Some(&lat), Some(&lon)) = (coords.first(), coords.get(1))
                && lat.is_finite()
                && lon.is_finite()
                && (-90.0..=90.0).contains(&lat)
                && (-180.0..=180.0).contains(&lon)
                // NOTE: Detective X reports (0.0, 0.0) when onboard GNSS has no fix.
                && !(lat == 0.0 && lon == 0.0)
            {
                GpsData {
                    source: "DetectiveX".into(),
                    latitude: Some(lat),
                    longitude: Some(lon),
                    valid: true,
                    timestamp: now as u64,
                    ..Default::default()
                }
            } else {
                GpsData {
                    source: "DetectiveX".into(),
                    latitude: Some(0.0),
                    longitude: Some(0.0),
                    valid: false,
                    timestamp: now as u64,
                    ..Default::default()
                }
            };

            *self
                .latest_gps
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(gps);
        }

        let battery_pct = status.battery.round().clamp(0.0, 100.0) as u8;
        // NOTE: Detective X reports HPGe crystal temperature in Kelvin.
        let temp_c = status.crystal_temperature - 273.15;

        Ok(WrappedStatusPackage {
            battery: Some(battery_pct),
            temperature: temp_c,
            connection_type: Some(ConnectionType::Network),
            timestamp: now,
            ..Default::default()
        })
    }

    async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
        let resp: SpectrumResponse = self.get_json(endpoints::SPECTRUM).await?;
        let spec = resp.measurement.spectrum;

        let live_time = protocol::parse_iso_duration(&spec.live_time)?;
        let real_time = protocol::parse_iso_duration(&spec.real_time)?;
        *self
            .latest_dead_time
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = compute_dead_time_pct(live_time, real_time);
        let calib_coeff = self
            .calib_coeff
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();

        Ok(WrappedSpectrumPackage {
            y_axis: Array1::from_vec(spec.channel_data),
            live_time,
            real_time: Some(real_time),
            calib_coeff,
            timestamp: Self::current_timestamp(),
        })
    }

    async fn read_gps(&self) -> Option<GpsData> {
        if !self.use_gps {
            return None;
        }
        self.latest_gps
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    async fn on_reconnect(&self) -> Result<(), DeviceError> {
        *self
            .latest_dead_time
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = f64::NAN;
        let _ = self.read_status().await?;
        drop(self.fetch_calibration().await?);
        self.start_acquisition().await?;
        Ok(())
    }

    async fn start_acquisition(&self) -> Result<(), DeviceError> {
        self.put(endpoints::ACQ_START).await
    }

    async fn stop_acquisition(&self) -> Result<(), DeviceError> {
        self.put(endpoints::ACQ_STOP).await
    }

    async fn reset_spectrum(&self) -> Result<(), DeviceError> {
        self.put(endpoints::ACQ_CLEAR).await?;
        *self
            .latest_dead_time
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = f64::NAN;
        Ok(())
    }
}
