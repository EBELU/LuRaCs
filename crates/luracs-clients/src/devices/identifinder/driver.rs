//! High-level [`DeviceDriver`] implementation for the FLIR `identiFINDER` R400.
//!
//! Uses `reqwest` for `/virtualPha/api/` commands and a background SSE/SignalR
//! stream task on `/virtualPha/signalR` for live spectrum and telemetry updates.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use ndarray::Array1;
use tokio::task::JoinHandle;

use super::protocol::{self, DEFAULT_CHANNELS, SignalRPayload, endpoints};
use crate::device_wrapper_base::{
    ConnectionType, WrappedRealTimePackage, WrappedSpectrumPackage, WrappedStatusPackage,
};
use crate::devices::detective_x::HttpLink;
use crate::driver::{DeviceDriver, DeviceError, DeviceInfo, compute_dead_time_pct};
use crate::link::{LinkError, ReconnectPolicy};

const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);
const SSE_IDLE_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_SSE_LINE_BUF_BYTES: usize = 1024 * 1024; // 1 MiB

/// FLIR `identiFINDER` R400 protocol driver.
pub struct IdentifinderDriver {
    link: Arc<HttpLink>,
    stream_client: reqwest::Client,
    device_name: String,
    sse_idle_timeout: Duration,
    latest_realtime: Arc<Mutex<WrappedRealTimePackage>>,
    latest_status: Arc<Mutex<WrappedStatusPackage>>,
    latest_spectrum: Arc<Mutex<Option<WrappedSpectrumPackage>>>,
    stream_error: Arc<Mutex<Option<LinkError>>>,
    stream_gen: Arc<AtomicU64>,
    stream_task: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for IdentifinderDriver {
    fn drop(&mut self) {
        self.stop_stream();
    }
}

impl IdentifinderDriver {
    /// Constructs a new `identiFINDER` R400 driver targeting `base_url` (for
    /// example, `"http://192.168.154.141"`).
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::Link`] if building the HTTP or stream client fails.
    pub fn new(
        base_url: impl Into<String>,
        device_name: impl Into<String>,
    ) -> Result<Self, DeviceError> {
        let base_url = base_url.into();
        let link = Arc::new(HttpLink::new_with_probe(
            &base_url,
            endpoints::API,
            ReconnectPolicy::network_default(),
        )?);
        Self::with_link(link, device_name)
    }

    /// Constructs a new `identiFINDER` R400 driver backed by an existing shared
    /// [`HttpLink`].
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::Link`] if building the dedicated SSE stream HTTP
    /// client fails.
    pub fn with_link(
        link: Arc<HttpLink>,
        device_name: impl Into<String>,
    ) -> Result<Self, DeviceError> {
        drop(rustls::crypto::aws_lc_rs::default_provider().install_default());
        // NOTE: Omit global `.timeout()` so the long-lived SSE stream is bounded only by per-chunk `sse_idle_timeout`.
        let stream_client = reqwest::Client::builder()
            .connect_timeout(COMMAND_TIMEOUT)
            .build()
            .map_err(|e| {
                DeviceError::Link(LinkError::Fatal(format!(
                    "failed to build stream HTTP client: {e}"
                )))
            })?;

        Ok(Self {
            link,
            stream_client,
            device_name: device_name.into(),
            sse_idle_timeout: SSE_IDLE_TIMEOUT,
            latest_realtime: Arc::new(Mutex::new(WrappedRealTimePackage {
                cps: 0.0,
                dr: 0.0,
                ..Default::default()
            })),
            latest_status: Arc::new(Mutex::new(WrappedStatusPackage {
                connection_type: Some(ConnectionType::Network),
                ..Default::default()
            })),
            latest_spectrum: Arc::new(Mutex::new(None)),
            stream_error: Arc::new(Mutex::new(None)),
            stream_gen: Arc::new(AtomicU64::new(0)),
            stream_task: Mutex::new(None),
        })
    }

    /// Override the SSE chunk idle timeout (primarily for tests).
    #[cfg(test)]
    #[must_use]
    pub const fn with_sse_idle_timeout(mut self, timeout: Duration) -> Self {
        self.sse_idle_timeout = timeout;
        self
    }

    /// Returns the shared [`HttpLink`] owned by this driver for supervision by
    /// [`DeviceRunner`](crate::runner::DeviceRunner).
    #[must_use]
    pub const fn link(&self) -> &Arc<HttpLink> {
        &self.link
    }

    /// Returns the base URL of the instrument HTTP API.
    #[must_use]
    pub fn base_url(&self) -> &str {
        self.link.base_url()
    }

    fn check_stream_health(&self) -> Result<(), DeviceError> {
        let err = self
            .stream_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(err) = err {
            return Err(DeviceError::Link(err));
        }
        Ok(())
    }

    /// Executes a `/virtualPha/api/?action=<action>` HTTP command and returns
    /// the decoded JSON response.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::Protocol`] if the URL or JSON body is invalid,
    /// [`DeviceError::Hardware`] if the instrument returns `"success": false`
    /// or a non-502..=504 HTTP error, or [`DeviceError::Link`] on timeout or
    /// connection failure.
    pub async fn command(&self, action: &str) -> Result<serde_json::Value, DeviceError> {
        let mut url = reqwest::Url::parse(&format!("{}{}", self.link.base_url(), endpoints::API))
            .map_err(|err| DeviceError::Protocol(format!("Invalid API URL: {err}")))?;
        url.query_pairs_mut().append_pair("action", action);

        let resp = self
            .link
            .client()
            .get(url)
            .send()
            .await
            .map_err(Self::map_reqwest_err)?
            .error_for_status()
            .map_err(Self::map_reqwest_err)?;

        let json = resp
            .json::<serde_json::Value>()
            .await
            .map_err(Self::map_reqwest_err)?;

        if json.get("success").and_then(serde_json::Value::as_bool) == Some(false) {
            return Err(DeviceError::Hardware(format!(
                "IdentiFINDER command {action:?} rejected: {json}"
            )));
        }

        Ok(json)
    }

    /// Triggers onboard nuclide identification via the `"Identify"` API action.
    ///
    /// # Errors
    ///
    /// Propagates any [`DeviceError`] returned by [`Self::command`].
    pub async fn identify_spectrum(&self) -> Result<serde_json::Value, DeviceError> {
        self.command("Identify").await
    }

    /// Saves the current spectrum on the instrument via the `"Save"` API action.
    ///
    /// # Errors
    ///
    /// Propagates any [`DeviceError`] returned by [`Self::command`].
    pub async fn save_spectrum(&self) -> Result<serde_json::Value, DeviceError> {
        self.command("Save").await
    }

    /// Starts the background SSE/SignalR stream task if not already running.
    pub fn start_stream(&self) {
        let mut guard = self
            .stream_task
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let has_stream_err = self
            .stream_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some();
        if !has_stream_err
            && let Some(existing) = guard.as_ref()
            && !existing.is_finished()
        {
            return;
        }
        if let Some(existing) = guard.take() {
            existing.abort();
        }

        // INVARIANT: Generation counter prevents an aborted prior stream task from poisoning
        // `stream_error` after `on_reconnect()` starts a fresh stream.
        let my_gen = self.stream_gen.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
        *self
            .stream_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;

        let client = self.stream_client.clone();
        let url = format!("{}{}", self.link.base_url(), endpoints::SIGNALR);
        let idle_timeout = self.sse_idle_timeout;
        let close_token = self.link.close_token().clone();
        let rt_cache = self.latest_realtime.clone();
        let status_cache = self.latest_status.clone();
        let spec_cache = self.latest_spectrum.clone();
        let stream_error = self.stream_error.clone();
        let stream_gen = self.stream_gen.clone();

        let handle = tokio::spawn(async move {
            let record_error = |err: LinkError| {
                let mut err_guard = stream_error.lock().unwrap_or_else(PoisonError::into_inner);
                if stream_gen.load(Ordering::SeqCst) == my_gen {
                    tracing::warn!(url = %url, error = %err, "IdentiFINDER SSE stream terminated");
                    *err_guard = Some(err);
                }
                drop(err_guard);
            };

            let resp = tokio::select! {
                biased;
                () = close_token.cancelled() => return,
                res = client
                    .get(&url)
                    .header("Accept", "text/event-stream")
                    .header("Cache-Control", "no-cache")
                    .header("Connection", "keep-alive")
                    .send() => res,
            };

            let mut resp = match resp {
                Ok(r) => r,
                Err(e) => {
                    record_error(LinkError::Disconnected(format!(
                        "IdentiFINDER SSE connect failed: {e}"
                    )));
                    return;
                }
            };

            if let Err(e) = resp.error_for_status_ref() {
                record_error(LinkError::Disconnected(format!(
                    "IdentiFINDER SSE HTTP error: {e}"
                )));
                return;
            }

            let mut line_buf: Vec<u8> = Vec::new();
            loop {
                let chunk_res = tokio::select! {
                    biased;
                    () = close_token.cancelled() => return,
                    res = tokio::time::timeout(idle_timeout, resp.chunk()) => res,
                };
                match chunk_res {
                    Ok(Ok(Some(chunk))) => {
                        // INVARIANT: Bound the SSE line buffer to 1 MiB so a newline-free stream cannot exhaust memory.
                        if line_buf.len().saturating_add(chunk.len()) > MAX_SSE_LINE_BUF_BYTES {
                            record_error(LinkError::Disconnected(format!(
                                "IdentiFINDER SSE line buffer exceeded {MAX_SSE_LINE_BUF_BYTES} bytes without newline"
                            )));
                            return;
                        }
                        line_buf.extend_from_slice(&chunk);
                        while let Some(newline_pos) = line_buf.iter().position(|&b| b == b'\n') {
                            let raw_line: Vec<u8> = line_buf.drain(..=newline_pos).collect();
                            if let Ok(line) = std::str::from_utf8(&raw_line) {
                                for payload in protocol::parse_stream_line(line) {
                                    apply_payload(&payload, &rt_cache, &status_cache, &spec_cache);
                                }
                            }
                        }
                    }
                    Ok(Ok(None)) => {
                        if !line_buf.is_empty()
                            && let Ok(line) = std::str::from_utf8(&line_buf)
                        {
                            for payload in protocol::parse_stream_line(line) {
                                apply_payload(&payload, &rt_cache, &status_cache, &spec_cache);
                            }
                        }
                        record_error(LinkError::Disconnected(
                            "IdentiFINDER SSE stream ended (EOF)".into(),
                        ));
                        return;
                    }
                    Ok(Err(e)) => {
                        record_error(LinkError::Disconnected(format!(
                            "IdentiFINDER SSE stream read error: {e}"
                        )));
                        return;
                    }
                    Err(_elapsed) => {
                        record_error(LinkError::Disconnected(format!(
                            "IdentiFINDER SSE stream idle timeout after {idle_timeout:?}"
                        )));
                        return;
                    }
                }
            }
        });

        *guard = Some(handle);
        drop(guard);
    }
    /// Stops and aborts the background SSE/SignalR stream task.
    pub fn stop_stream(&self) {
        self.stream_gen.fetch_add(1, Ordering::SeqCst);
        let handle = self
            .stream_task
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(handle) = handle {
            handle.abort();
        }
    }
    fn current_timestamp() -> f64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64()
    }
    fn map_reqwest_err(err: reqwest::Error) -> DeviceError {
        if err.is_timeout() {
            DeviceError::Link(LinkError::Timeout(COMMAND_TIMEOUT))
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
}

fn apply_payload(
    payload: &SignalRPayload,
    rt_cache: &Mutex<WrappedRealTimePackage>,
    status_cache: &Mutex<WrappedStatusPackage>,
    spec_cache: &Mutex<Option<WrappedSpectrumPackage>>,
) {
    let now = IdentifinderDriver::current_timestamp();

    {
        let mut guard = status_cache.lock().unwrap_or_else(PoisonError::into_inner);
        guard.connection_type = Some(ConnectionType::Network);
        guard.timestamp = now;
        drop(guard);
    }

    let misc = payload.misc.as_ref();
    if let Some(m) = misc {
        let live_time = protocol::parse_seconds(m.live_time.as_ref());
        let real_time = protocol::parse_seconds(m.real_time.as_ref());
        let dr = protocol::parse_leading_number(m.dose_rate.as_ref());
        let cps = protocol::parse_leading_number(m.gamma_rate.as_ref());
        let dead_time = compute_dead_time_pct(live_time, real_time);

        *rt_cache.lock().unwrap_or_else(PoisonError::into_inner) = WrappedRealTimePackage {
            cps,
            dr,
            dead_time,
            timestamp: now,
            ..Default::default()
        };
    }

    if let Some(counts) = payload.spectrum.as_ref() {
        let live_time = protocol::parse_seconds(misc.and_then(|m| m.live_time.as_ref()));
        let real_time = protocol::parse_seconds(misc.and_then(|m| m.real_time.as_ref()));
        *spec_cache.lock().unwrap_or_else(PoisonError::into_inner) = Some(WrappedSpectrumPackage {
            y_axis: Array1::from_vec(counts.clone()),
            live_time,
            real_time: Some(real_time),
            calib_coeff: None,
            timestamp: now,
        });
    }
}

#[async_trait]
impl DeviceDriver for IdentifinderDriver {
    fn info(&self) -> DeviceInfo {
        DeviceInfo {
            name: self.device_name.clone(),
            model: "IdentiFINDER R400".into(),
            kind: crate::devices::DeviceKind::Identifinder400,
            channels: DEFAULT_CHANNELS,
            connection_type: ConnectionType::Network,
            supported_settings: Vec::new(),
            settings_schema: Vec::new(),
        }
    }

    async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
        self.check_stream_health()?;
        Ok(self
            .latest_realtime
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone())
    }

    async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
        self.check_stream_health()?;
        Ok(self
            .latest_status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone())
    }

    async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
        self.check_stream_health()?;
        Ok(self
            .latest_spectrum
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .unwrap_or_else(|| WrappedSpectrumPackage {
                y_axis: Array1::zeros(DEFAULT_CHANNELS),
                live_time: 0.0,
                real_time: Some(0.0),
                calib_coeff: None,
                timestamp: Self::current_timestamp(),
            }))
    }

    async fn on_reconnect(&self) -> Result<(), DeviceError> {
        self.stop_stream();
        *self
            .latest_realtime
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = WrappedRealTimePackage::default();
        *self
            .latest_spectrum
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        drop(self.command("Start").await?);
        self.start_stream();
        Ok(())
    }

    async fn start_acquisition(&self) -> Result<(), DeviceError> {
        drop(self.command("Start").await?);
        self.start_stream();
        Ok(())
    }

    async fn stop_acquisition(&self) -> Result<(), DeviceError> {
        // INVARIANT: Always stop the background SSE task even if the HTTP "Stop" command fails.
        let res = self.command("Stop").await;
        self.stop_stream();
        drop(res?);
        Ok(())
    }

    async fn reset_spectrum(&self) -> Result<(), DeviceError> {
        drop(self.command("Clear").await?);
        *self
            .latest_spectrum
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        Ok(())
    }
}
