//! [`DeviceDriver`] implementation for the FLIR `identiFINDER` R400.
//!
//! Sends `/virtualPha/api/` commands via [`HttpLink`] and consumes live telemetry
//! and spectra from a background `/virtualPha/signalR` SSE stream task.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use ndarray::Array1;
use tokio::task::JoinHandle;

use super::protocol::{self, DEFAULT_CHANNELS, SignalRPayload, endpoints};
use crate::device_wrapper_base::{
    ConnectionType, WrappedRealTimePackage, WrappedSpectrumPackage, WrappedStatusPackage,
};
use crate::driver::{DeviceDriver, DeviceError, DeviceInfo, compute_dead_time_pct};
use crate::link::http::HttpLink;
use crate::link::{LinkError, ReconnectPolicy};

const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);
// NOTE: Cap the incomplete SSE line buffer at 1 MiB to guard against unbounded growth
// if the instrument sends malformed chunks without a newline terminator.
const MAX_SSE_LINE_BUF_BYTES: usize = 1024 * 1024;
const SSE_IDLE_TIMEOUT: Duration = Duration::from_secs(15);

/// FLIR `identiFINDER` R400 protocol driver backed by [`HttpLink`] and a `SignalR` SSE stream.
#[derive(Debug)]
pub struct IdentifinderDriver {
    device_name: String,
    latest_realtime: Arc<Mutex<WrappedRealTimePackage>>,
    latest_spectrum: Arc<Mutex<Option<WrappedSpectrumPackage>>>,
    latest_status: Arc<Mutex<WrappedStatusPackage>>,
    latest_times: Arc<Mutex<(f64, f64)>>,
    link: Arc<HttpLink>,
    locked_channels: Arc<AtomicUsize>,
    sse_idle_timeout: Duration,
    stream_client: reqwest::Client,
    stream_error: Arc<Mutex<Option<LinkError>>>,
    stream_gen: Arc<AtomicU64>,
    stream_task: Mutex<Option<JoinHandle<()>>>,
}

#[derive(Debug)]
struct SseStreamContext {
    client: reqwest::Client,
    close_token: crate::runner::CancelToken,
    idle_timeout: Duration,
    locked_channels: Arc<AtomicUsize>,
    my_gen: u64,
    rt_cache: Arc<Mutex<WrappedRealTimePackage>>,
    spec_cache: Arc<Mutex<Option<WrappedSpectrumPackage>>>,
    status_cache: Arc<Mutex<WrappedStatusPackage>>,
    stream_error: Arc<Mutex<Option<LinkError>>>,
    stream_gen: Arc<AtomicU64>,
    times_cache: Arc<Mutex<(f64, f64)>>,
    url: String,
}

impl IdentifinderDriver {
    /// Returns the base URL of the instrument HTTP interface.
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

    /// Executes a `/virtualPha/api/?action=<action>` command and returns its JSON response.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::Protocol`] if the URL or JSON payload is invalid,
    /// [`DeviceError::Hardware`] if the instrument returns `"success": false` or a non-5xx HTTP error,
    /// or [`DeviceError::Link`] on network/timeout errors.
    pub async fn command(&self, action: &str) -> Result<serde_json::Value, DeviceError> {
        if self.link.close_token().is_cancelled() {
            return Err(DeviceError::Link(LinkError::Disconnected(
                "HTTP link closed".into(),
            )));
        }
        let mut url = reqwest::Url::parse(&format!("{}{}", self.link.base_url(), endpoints::API))
            .map_err(|err| DeviceError::Protocol(format!("Invalid API URL: {err}")))?;
        url.query_pairs_mut().append_pair("action", action);

        let resp = self
            .link
            .client()
            .get(url)
            .send()
            .await
            .map_err(|err| Self::map_reqwest_err(&err))?
            .error_for_status()
            .map_err(|err| Self::map_reqwest_err(&err))?;

        let json = resp
            .json::<serde_json::Value>()
            .await
            .map_err(|err| Self::map_reqwest_err(&err))?;

        if json.get("success").and_then(serde_json::Value::as_bool) == Some(false) {
            return Err(DeviceError::Hardware(format!(
                "IdentiFINDER command {action:?} rejected: {json}"
            )));
        }

        Ok(json)
    }

    fn current_timestamp() -> f64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64()
    }

    /// Triggers onboard nuclide identification via `action=Identify`.
    ///
    /// # Errors
    ///
    /// Propagates any error returned by [`Self::command`].
    pub async fn identify_spectrum(&self) -> Result<serde_json::Value, DeviceError> {
        self.command("Identify").await
    }

    /// Returns the shared [`HttpLink`] owned by this driver for supervision by [`DeviceRunner`](crate::runner::DeviceRunner).
    #[must_use]
    pub const fn link(&self) -> &Arc<HttpLink> {
        &self.link
    }

    fn map_reqwest_err(err: &reqwest::Error) -> DeviceError {
        if err.is_timeout() {
            DeviceError::Link(LinkError::Timeout(COMMAND_TIMEOUT))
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

    /// Constructs a new `identiFINDER` R400 driver targeting `base_url` (e.g. `"http://192.168.154.141"`).
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::Link`] if constructing either HTTP client fails.
    pub fn new<S1: Into<String>, S2: Into<String>>(
        base_url: S1,
        device_name: S2,
    ) -> Result<Self, DeviceError> {
        let base_url = base_url.into();
        let link = Arc::new(HttpLink::new_with_probe(
            &base_url,
            endpoints::API,
            ReconnectPolicy::network_default(),
        )?);
        Self::with_link(link, device_name)
    }

    /// Saves the current spectrum on the instrument via `action=Save`.
    ///
    /// # Errors
    ///
    /// Propagates any error returned by [`Self::command`].
    pub async fn save_spectrum(&self) -> Result<serde_json::Value, DeviceError> {
        self.command("Save").await
    }

    /// Starts the background SSE/SignalR stream task if not already running cleanly.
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

        // INVARIANT: Bump `stream_gen` on every restart/stop so a previously aborted SSE task
        // finishing concurrently cannot overwrite `stream_error` for the newer generation.
        let my_gen = self
            .stream_gen
            .fetch_add(1, Ordering::SeqCst)
            .wrapping_add(1);
        *self
            .stream_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;

        let ctx = SseStreamContext {
            client: self.stream_client.clone(),
            close_token: self.link.close_token().clone(),
            idle_timeout: self.sse_idle_timeout,
            locked_channels: Arc::clone(&self.locked_channels),
            my_gen,
            rt_cache: Arc::clone(&self.latest_realtime),
            spec_cache: Arc::clone(&self.latest_spectrum),
            status_cache: Arc::clone(&self.latest_status),
            stream_error: Arc::clone(&self.stream_error),
            stream_gen: Arc::clone(&self.stream_gen),
            times_cache: Arc::clone(&self.latest_times),
            url: format!("{}{}", self.link.base_url(), endpoints::SIGNALR),
        };

        let handle = tokio::spawn(run_sse_stream(ctx));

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

    /// Constructs a new `identiFINDER` R400 driver backed by an existing shared [`HttpLink`].
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::Link`] if building the long-lived SSE `reqwest::Client` fails.
    pub fn with_link<S: Into<String>>(
        link: Arc<HttpLink>,
        device_name: S,
    ) -> Result<Self, DeviceError> {
        drop(rustls::crypto::aws_lc_rs::default_provider().install_default());
        let stream_client = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(COMMAND_TIMEOUT)
            .build()
            .map_err(|err| {
                DeviceError::Link(LinkError::Fatal(format!(
                    "failed to build stream HTTP client: {err}"
                )))
            })?;

        Ok(Self {
            device_name: device_name.into(),
            latest_realtime: Arc::new(Mutex::new(WrappedRealTimePackage {
                cps: 0.0,
                dr: 0.0,
                ..Default::default()
            })),
            latest_spectrum: Arc::new(Mutex::new(None)),
            latest_status: Arc::new(Mutex::new(WrappedStatusPackage {
                connection_type: Some(ConnectionType::Network),
                ..Default::default()
            })),
            latest_times: Arc::new(Mutex::new((0.0, 0.0))),
            link,
            locked_channels: Arc::new(AtomicUsize::new(0)),
            sse_idle_timeout: SSE_IDLE_TIMEOUT,
            stream_client,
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
}

#[async_trait]
impl DeviceDriver for IdentifinderDriver {
    fn info(&self) -> DeviceInfo {
        let locked = self.locked_channels.load(Ordering::Relaxed);
        let channels = if locked == 0 {
            DEFAULT_CHANNELS
        } else {
            locked
        };
        DeviceInfo {
            name: self.device_name.clone(),
            model: "IdentiFINDER R400".into(),
            kind: crate::devices::DeviceKind::Identifinder400,
            channels,
            connection_type: ConnectionType::Network,
            supported_settings: Vec::new(),
            settings_schema: Vec::new(),
        }
    }

    async fn on_reconnect(&self) -> Result<(), DeviceError> {
        self.stop_stream();
        *self
            .latest_times
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = (0.0_f64, 0.0_f64);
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

    async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
        self.check_stream_health()?;
        Ok(*self
            .latest_realtime
            .lock()
            .unwrap_or_else(PoisonError::into_inner))
    }

    async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
        self.check_stream_health()?;
        let fallback_channels = {
            let locked = self.locked_channels.load(Ordering::Relaxed);
            if locked == 0 {
                DEFAULT_CHANNELS
            } else {
                locked
            }
        };
        Ok(self
            .latest_spectrum
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .unwrap_or_else(|| WrappedSpectrumPackage {
                y_axis: Array1::zeros(fallback_channels),
                live_time: 0.0,
                real_time: Some(0.0_f64),
                calib_coeff: None,
                timestamp: Self::current_timestamp(),
            }))
    }

    async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
        self.check_stream_health()?;
        Ok(*self
            .latest_status
            .lock()
            .unwrap_or_else(PoisonError::into_inner))
    }

    async fn reset_spectrum(&self) -> Result<(), DeviceError> {
        drop(self.command("Clear").await?);
        *self
            .latest_times
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = (0.0_f64, 0.0_f64);
        *self
            .latest_spectrum
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        Ok(())
    }

    async fn start_acquisition(&self) -> Result<(), DeviceError> {
        drop(self.command("Start").await?);
        self.start_stream();
        Ok(())
    }

    async fn stop_acquisition(&self) -> Result<(), DeviceError> {
        let res = self.command("Stop").await;
        self.stop_stream();
        drop(res?);
        Ok(())
    }
}

impl Drop for IdentifinderDriver {
    fn drop(&mut self) {
        self.stop_stream();
    }
}

fn apply_payload(
    payload: &SignalRPayload,
    locked_channels: &AtomicUsize,
    times_cache: &Mutex<(f64, f64)>,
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
    if let Some(misc_dto) = misc {
        let mut times_guard = times_cache.lock().unwrap_or_else(PoisonError::into_inner);
        let has_time_update = misc_dto.live_time.is_some() || misc_dto.real_time.is_some();
        if misc_dto.live_time.is_some() {
            times_guard.0 = protocol::parse_seconds(misc_dto.live_time.as_ref());
        }
        if misc_dto.real_time.is_some() {
            times_guard.1 = protocol::parse_seconds(misc_dto.real_time.as_ref());
        }
        let (live_time, real_time) = *times_guard;
        drop(times_guard);

        let mut rt_guard = rt_cache.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(cps) = protocol::parse_count_rate_cps(misc_dto.gamma_rate.as_ref()) {
            rt_guard.cps = cps;
        }
        if let Some(dr) = protocol::parse_dose_rate_usv_h(misc_dto.dose_rate.as_ref()) {
            rt_guard.dr = dr;
        }
        if has_time_update {
            rt_guard.dead_time = compute_dead_time_pct(live_time, real_time);
        }
        rt_guard.timestamp = now;
        drop(rt_guard);
    }

    if let Some(counts) = payload.spectrum.as_ref()
        && !counts.is_empty()
        && counts.iter().all(|cnt| cnt.is_finite() && *cnt >= 0.0_f64)
    {
        let len = counts.len();
        let channel_ok =
            match locked_channels.compare_exchange(0, len, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => true,
                Err(prev) => prev == len,
            };
        if channel_ok {
            let (live_time, real_time) =
                *times_cache.lock().unwrap_or_else(PoisonError::into_inner);
            *spec_cache.lock().unwrap_or_else(PoisonError::into_inner) =
                Some(WrappedSpectrumPackage {
                    y_axis: Array1::from_vec(counts.clone()),
                    live_time,
                    real_time: Some(real_time),
                    calib_coeff: None,
                    timestamp: now,
                });
        }
    }
}

fn apply_sse_line(raw_line: &[u8], ctx: &SseStreamContext) {
    let line = decode_sse_line_lossy_latin1(raw_line);
    for payload in protocol::parse_stream_line(&line) {
        apply_payload(
            &payload,
            &ctx.locked_channels,
            &ctx.times_cache,
            &ctx.rt_cache,
            &ctx.status_cache,
            &ctx.spec_cache,
        );
    }
}

fn decode_sse_line_lossy_latin1(raw_line: &[u8]) -> std::borrow::Cow<'_, str> {
    // Embedded SignalR firmware may emit raw ISO-8859-1 `0xB5` (`µ`) inside JSON strings.
    std::str::from_utf8(raw_line).map_or_else(
        |_| std::borrow::Cow::Owned(raw_line.iter().map(|&byte| char::from(byte)).collect()),
        std::borrow::Cow::Borrowed,
    )
}

fn record_stream_error(ctx: &SseStreamContext, err: LinkError) {
    let mut err_guard = ctx
        .stream_error
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if ctx.stream_gen.load(Ordering::SeqCst) == ctx.my_gen {
        tracing::warn!(url = %ctx.url, error = %err, "IdentiFINDER SSE stream terminated");
        *err_guard = Some(err);
    }
    drop(err_guard);
}

async fn run_sse_stream(ctx: SseStreamContext) {
    let resp = tokio::select! {
        biased;
        () = ctx.close_token.cancelled() => return,
        res = ctx.client
            .get(&ctx.url)
            .header("Accept", "text/event-stream")
            .header("Cache-Control", "no-cache")
            .header("Connection", "keep-alive")
            .send() => res,
    };

    let mut resp = match resp {
        Ok(response) => response,
        Err(err) => {
            record_stream_error(
                &ctx,
                LinkError::Disconnected(format!("IdentiFINDER SSE connect failed: {err}")),
            );
            return;
        }
    };

    if let Err(err) = resp.error_for_status_ref() {
        record_stream_error(
            &ctx,
            LinkError::Disconnected(format!("IdentiFINDER SSE HTTP error: {err}")),
        );
        return;
    }

    let mut line_buf: Vec<u8> = Vec::new();
    loop {
        let chunk_res = tokio::select! {
            biased;
            () = ctx.close_token.cancelled() => return,
            res = tokio::time::timeout(ctx.idle_timeout, resp.chunk()) => res,
        };
        match chunk_res {
            Ok(Ok(Some(chunk))) => {
                if line_buf.len().saturating_add(chunk.len()) > MAX_SSE_LINE_BUF_BYTES {
                    record_stream_error(
                        &ctx,
                        LinkError::Disconnected(format!(
                            "IdentiFINDER SSE line buffer exceeded {MAX_SSE_LINE_BUF_BYTES} bytes without newline"
                        )),
                    );
                    return;
                }
                line_buf.extend_from_slice(&chunk);
                while let Some(newline_pos) = line_buf.iter().position(|&byte| byte == b'\n') {
                    let raw_line: Vec<u8> = line_buf.drain(..=newline_pos).collect();
                    apply_sse_line(&raw_line, &ctx);
                }
            }
            Ok(Ok(None)) => {
                if !line_buf.is_empty() {
                    apply_sse_line(&line_buf, &ctx);
                }
                record_stream_error(
                    &ctx,
                    LinkError::Disconnected("IdentiFINDER SSE stream ended (EOF)".into()),
                );
                return;
            }
            Ok(Err(err)) => {
                record_stream_error(
                    &ctx,
                    LinkError::Disconnected(format!("IdentiFINDER SSE stream read error: {err}")),
                );
                return;
            }
            Err(_elapsed) => {
                record_stream_error(
                    &ctx,
                    LinkError::Disconnected(format!(
                        "IdentiFINDER SSE stream idle timeout after {:?}",
                        ctx.idle_timeout
                    )),
                );
                return;
            }
        }
    }
}
