//! [`DeviceDriver`] and [`HttpLink`] implementation for the ORTEC Detective X REST API (`/remote/v1/...`).

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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
const DETECTIVE_X_CHANNELS: usize = 1 << 14;

/// ORTEC Detective X protocol driver backed by a shared [`HttpLink`].
pub struct DetectiveXDriver {
    link: Arc<HttpLink>,
    device_name: String,
    use_gps: bool,
    locked_channels: AtomicUsize,
    calib_coeff: Mutex<Option<Vec<f64>>>,
    latest_gps: Mutex<Option<GpsData>>,
    latest_dead_time: Mutex<f64>,
}

/// [`DeviceLink`] adapter for `reqwest`-backed network instruments supervised by [`DeviceRunner`](crate::runner::DeviceRunner).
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

impl DetectiveXDriver {
    /// Returns the base URL of the instrument REST API.
    #[must_use]
    pub fn base_url(&self) -> &str {
        self.link.base_url()
    }
    fn current_timestamp() -> f64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64()
    }
    /// Queries and caches polynomial energy calibration coefficients in descending degree order.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::Protocol`] if the instrument reports a non-`"Polynomial"` model
    /// or malformed JSON, or [`DeviceError::Link`]/[`DeviceError::Hardware`] on HTTP failure.
    pub async fn fetch_calibration(&self) -> Result<Vec<f64>, DeviceError> {
        let resp: CalibrationResponse = self.get_json(endpoints::CALIBRATION).await?;
        let model = resp.calibration_type.equation_model.model.trim();
        if !model.eq_ignore_ascii_case("polynomial") {
            return Err(DeviceError::Protocol(format!(
                "unsupported calibration model: {model:?}"
            )));
        }

        let mut coeffs = resp.calibration_type.equation_model.coefficients;
        if coeffs.is_empty() || !coeffs.iter().all(|c| c.is_finite()) {
            return Err(DeviceError::Protocol(
                "Detective X calibration coefficients empty or non-finite".into(),
            ));
        }
        // NOTE: Detective X returns ascending `[a0, a1, ..., a_n]`; reverse to descending
        // `[a_n, ..., a1, a0]` expected by LuRaCs spectrum consumers.
        coeffs.reverse();

        *self
            .calib_coeff
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(coeffs.clone());

        Ok(coeffs)
    }
    async fn get_json<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T, DeviceError> {
        if self.link.close_token().is_cancelled() {
            return Err(DeviceError::Link(LinkError::Disconnected(
                "HTTP link closed".into(),
            )));
        }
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

    /// Returns the shared [`HttpLink`] owned by this driver for supervision by [`DeviceRunner`](crate::runner::DeviceRunner).
    #[must_use]
    pub const fn link(&self) -> &Arc<HttpLink> {
        &self.link
    }
    fn map_reqwest_err(err: reqwest::Error) -> DeviceError {
        if err.is_timeout() {
            DeviceError::Link(LinkError::Timeout(DEFAULT_TIMEOUT))
        } else if err.is_connect() {
            DeviceError::Link(LinkError::Disconnected(err.to_string()))
        } else if let Some(status) = err.status() {
            if matches!(status.as_u16(), 429 | 502..=504) {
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

    /// Constructs a new Detective X driver targeting `base_url` (e.g. `"http://192.168.1.50"`).
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::Link`] if constructing the underlying `reqwest::Client` fails.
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
    async fn put(&self, path: &str) -> Result<(), DeviceError> {
        if self.link.close_token().is_cancelled() {
            return Err(DeviceError::Link(LinkError::Disconnected(
                "HTTP link closed".into(),
            )));
        }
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

    /// Constructs a new Detective X driver backed by an existing shared [`HttpLink`].
    #[must_use]
    pub fn with_link(link: Arc<HttpLink>, device_name: impl Into<String>, use_gps: bool) -> Self {
        Self {
            link,
            device_name: device_name.into(),
            use_gps,
            locked_channels: AtomicUsize::new(0),
            calib_coeff: Mutex::new(None),
            latest_gps: Mutex::new(None),
            latest_dead_time: Mutex::new(f64::NAN),
        }
    }
}

#[async_trait]
impl DeviceDriver for DetectiveXDriver {
    fn info(&self) -> DeviceInfo {
        let locked = self.locked_channels.load(Ordering::Relaxed);
        let channels = if locked == 0 {
            DETECTIVE_X_CHANNELS
        } else {
            locked
        };
        DeviceInfo {
            name: self.device_name.clone(),
            model: "DetectiveX".into(),
            kind: crate::devices::DeviceKind::DetectiveX,
            channels,
            connection_type: ConnectionType::Network,
            supported_settings: Vec::new(),
            settings_schema: Vec::new(),
        }
    }

    async fn on_reconnect(&self) -> Result<(), DeviceError> {
        *self
            .latest_dead_time
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = f64::NAN;
        // Verify connectivity, fetch calibration, and start acquisition
        let _ = self.read_status().await?;
        drop(self.fetch_calibration().await?);
        match self.start_acquisition().await {
            Ok(()) => Ok(()),
            Err(DeviceError::Hardware(msg)) if msg.contains("409") || msg.contains("423") => {
                tracing::debug!(
                    device = %self.device_name,
                    error = %msg,
                    "Detective X already acquiring during reconnect"
                );
                Ok(())
            }
            Err(err) => Err(err),
        }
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

    async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
        let resp: SpectrumResponse = self.get_json(endpoints::SPECTRUM).await?;
        let spec = resp.measurement.spectrum;
        let len = spec.channel_data.len();
        if len == 0 || !spec.channel_data.iter().all(|v| v.is_finite() && *v >= 0.0) {
            return Err(DeviceError::Protocol(
                "Detective X spectrum ChannelData empty, non-finite, or negative".into(),
            ));
        }
        match self.locked_channels.compare_exchange(
            0,
            len,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => {}
            Err(prev) if prev == len => {}
            Err(prev) => {
                return Err(DeviceError::Protocol(format!(
                    "Detective X spectrum channel count changed mid-session: expected {prev}, got {len}"
                )));
            }
        }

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
                    latitude: None,
                    longitude: None,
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

        let battery = (status.battery.is_finite() && status.battery >= 0.0)
            .then(|| status.battery.round().clamp(0.0, 100.0) as u8);
        // NOTE: Detective X reports HPGe crystal temperature in Kelvin; convert to Celsius.
        let temp_c = if status.crystal_temperature.is_finite() && status.crystal_temperature > 0.0 {
            status.crystal_temperature - 273.15
        } else {
            f64::NAN
        };

        Ok(WrappedStatusPackage {
            battery,
            temperature: temp_c,
            connection_type: Some(ConnectionType::Network),
            timestamp: now,
            ..Default::default()
        })
    }

    async fn reset_spectrum(&self) -> Result<(), DeviceError> {
        self.put(endpoints::ACQ_CLEAR).await?;
        *self
            .latest_dead_time
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = f64::NAN;
        Ok(())
    }

    async fn start_acquisition(&self) -> Result<(), DeviceError> {
        self.put(endpoints::ACQ_START).await
    }

    async fn stop_acquisition(&self) -> Result<(), DeviceError> {
        self.put(endpoints::ACQ_STOP).await
    }
}

impl HttpLink {
    /// Returns the base URL configured on this HTTP link.
    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Returns the underlying `reqwest::Client` shared by HTTP drivers.
    #[must_use]
    pub const fn client(&self) -> &reqwest::Client {
        &self.client
    }

    /// Cancellation token tripped when [`DeviceLink::close`] is called.
    #[must_use]
    pub(crate) const fn close_token(&self) -> &CancelToken {
        &self.close_token
    }

    fn map_probe_error(url: &str, err: &reqwest::Error) -> LinkError {
        if err.is_timeout() {
            LinkError::Timeout(DEFAULT_TIMEOUT)
        } else if err.is_connect() {
            LinkError::Disconnected(format!("HTTP probe to {url} failed: {err}"))
        } else if let Some(status) = err.status() {
            if matches!(status.as_u16(), 429 | 500..=504) {
                LinkError::Transient(format!("HTTP probe to {url} returned {status}"))
            } else {
                LinkError::Fatal(format!("HTTP probe to {url} returned {status}"))
            }
        } else {
            LinkError::Transient(format!("HTTP probe to {url} failed: {err}"))
        }
    }

    /// Constructs an [`HttpLink`] with [`ReconnectPolicy::network_default`] and the root probe path.
    ///
    /// # Panics
    ///
    /// Panics if building the default `reqwest::Client` fails.
    #[must_use]
    pub fn new(base_url: &str) -> Self {
        Self::new_with_probe(base_url, "", ReconnectPolicy::network_default())
            .expect("failed to build default reqwest HTTP client")
    }

    /// Constructs an [`HttpLink`] with an explicit health probe path and [`ReconnectPolicy`].
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::Link`] if building the `reqwest::Client` fails.
    pub fn new_with_probe(
        base_url: &str,
        probe_path: &str,
        policy: ReconnectPolicy,
    ) -> Result<Self, DeviceError> {
        drop(rustls::crypto::aws_lc_rs::default_provider().install_default());
        let trimmed = base_url.trim_end_matches('/').to_string();
        let normalized_probe = if probe_path.is_empty() || probe_path.starts_with('/') {
            probe_path.to_string()
        } else {
            format!("/{probe_path}")
        };
        let probe_url = format!("{trimmed}{normalized_probe}");
        let client = reqwest::Client::builder()
            .no_proxy()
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

    /// Returns the full health probe URL used during [`DeviceLink::reconnect`].
    #[must_use]
    pub fn probe_url(&self) -> &str {
        &self.probe_url
    }

    fn set_status(&self, new_status: LinkStatus) {
        let mut guard = self.status.write().unwrap_or_else(|e| {
            tracing::error!(name = %self.name, "HTTP link status lock poisoned, recovering");
            e.into_inner()
        });
        *guard = new_status;
    }
}

#[async_trait]
impl DeviceLink for HttpLink {
    fn address_name(&self) -> &str {
        &self.name
    }

    async fn close(&self) -> Result<(), LinkError> {
        self.closed.store(true, Ordering::Release);
        self.close_token.cancel();
        self.set_status(LinkStatus::Disconnected);
        tracing::debug!(name = %self.name, "Closed HTTP link");
        Ok(())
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

    fn reconnect_policy(&self) -> &ReconnectPolicy {
        &self.policy
    }

    async fn recv(&self, _timeout: Duration) -> Result<Vec<u8>, LinkError> {
        if !self.closed.load(Ordering::Acquire) && self.status() == LinkStatus::Connected {
            Ok(Vec::new())
        } else {
            Err(LinkError::Disconnected("HTTP link closed".into()))
        }
    }

    async fn send(&self, _data: &[u8]) -> Result<(), LinkError> {
        if !self.closed.load(Ordering::Acquire) && self.status() == LinkStatus::Connected {
            Ok(())
        } else {
            Err(LinkError::Disconnected("HTTP link closed".into()))
        }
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
}
