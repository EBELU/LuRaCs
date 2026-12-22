//! Shared lifecycle, timestamp, FPGA bitstream resolution, and error-mapping helpers
//! for ORTEC drivers backed by the vendored `digibase`, `digidart`, and `detective_x` crates.

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use tokio::sync::Mutex as AsyncMutex;

use crate::driver::DeviceError;
use crate::link::{DeviceLink, LinkError, LinkStatus, ReconnectPolicy};
use crate::runner::CancelToken;

/// Environment variable overriding the search directory for `digiBase.rbf` / `digiBaseRH.rbf`.
pub(crate) const ORTEC_RBF_DIR_ENV: &str = "LURACS_ORTEC_RBF_DIR";

/// Default timeout duration reported when an underlying transport error does not carry one.
const DEFAULT_OP_TIMEOUT: Duration = Duration::from_secs(5);

/// Boxed, pinned, `Send` future returned by [`OrtecLifecycleLink`] lifecycle hooks.
type LifecycleFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// Async close hook invoked at most once when [`OrtecLifecycleLink::close`] runs.
type CloseHook = Box<dyn FnOnce() -> LifecycleFuture<Result<(), LinkError>> + Send + Sync>;

/// Async reconnect hook invoked on each retry attempt inside [`OrtecLifecycleLink::reconnect`].
type ReconnectHook =
    Arc<dyn Fn(CancelToken) -> LifecycleFuture<Result<(), LinkError>> + Send + Sync>;

/// Lifecycle-only [`DeviceLink`] adapter for ORTEC drivers whose physical I/O is owned directly
/// by a vendored `digibase` / `digidart` / `detective_x` client.
///
/// Coordinates [`LinkStatus`], [`ReconnectPolicy`], idempotent teardown hooks, and optional
/// policy-driven reconnection loops with [`DeviceRunner`](crate::runner::DeviceRunner).
pub struct OrtecLifecycleLink {
    close_token: CancelToken,
    closed: AtomicBool,
    name: String,
    on_close: AsyncMutex<Option<CloseHook>>,
    on_reconnect: Option<ReconnectHook>,
    policy: ReconnectPolicy,
    status: RwLock<LinkStatus>,
}

impl fmt::Debug for OrtecLifecycleLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OrtecLifecycleLink")
            .field("name", &self.name)
            .field("status", &self.status())
            .field("policy", &self.policy)
            .field("closed", &self.is_closed())
            .field("has_reconnect_hook", &self.on_reconnect.is_some())
            .finish_non_exhaustive()
    }
}

impl OrtecLifecycleLink {
    /// Returns the cancellation token tripped when [`DeviceLink::close`] is called.
    #[must_use]
    pub const fn close_token(&self) -> &CancelToken {
        &self.close_token
    }

    fn disconnected_if_closed_or_cancelled(
        &self,
        cancel: &CancelToken,
    ) -> Option<Result<(), LinkError>> {
        if self.is_closed() {
            self.set_status(LinkStatus::Disconnected);
            return Some(Err(LinkError::Disconnected(format!(
                "{} link closed",
                self.name
            ))));
        }
        if cancel.is_cancelled() {
            self.set_status(LinkStatus::Disconnected);
            return Some(Err(LinkError::Disconnected(format!(
                "{} reconnect cancelled",
                self.name
            ))));
        }
        None
    }

    /// Returns `true` once [`DeviceLink::close`] has been invoked.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire) || self.close_token.is_cancelled()
    }

    /// Marks the link as [`LinkStatus::Disconnected`].
    pub fn mark_disconnected(&self) {
        self.set_status(LinkStatus::Disconnected);
    }

    /// Marks the link as [`LinkStatus::Failed`] with a diagnostic message.
    pub fn mark_failed<S: Into<String>>(&self, reason: S) {
        self.set_status(LinkStatus::Failed(reason.into()));
    }

    /// Creates a new connected [`OrtecLifecycleLink`] with the given descriptor and policy.
    #[must_use]
    pub fn new<S: Into<String>>(name: S, policy: ReconnectPolicy) -> Self {
        Self {
            close_token: CancelToken::new(),
            closed: AtomicBool::new(false),
            name: name.into(),
            on_close: AsyncMutex::new(None),
            on_reconnect: None,
            policy,
            status: RwLock::new(LinkStatus::Connected),
        }
    }

    async fn run_reconnect_attempt(
        &self,
        hook: &ReconnectHook,
        cancel: &CancelToken,
        attempt: u32,
        delay: Duration,
    ) -> Result<(), LinkError> {
        self.set_status(LinkStatus::Reconnecting {
            attempt,
            next_retry: delay,
        });
        tracing::debug!(
            name = %self.name,
            attempt,
            delay_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
            "Waiting before ORTEC reconnect attempt"
        );

        tokio::select! {
            biased;
            () = cancel.cancelled() => {
                self.set_status(LinkStatus::Disconnected);
                return Err(LinkError::Disconnected(format!(
                    "{} reconnect cancelled",
                    self.name
                )));
            }
            () = self.close_token.cancelled() => {
                self.set_status(LinkStatus::Disconnected);
                return Err(LinkError::Disconnected(format!("{} link closed", self.name)));
            }
            () = tokio::time::sleep(delay) => {}
        }

        tokio::select! {
            biased;
            () = cancel.cancelled() => {
                self.set_status(LinkStatus::Disconnected);
                Err(LinkError::Disconnected(format!(
                    "{} reconnect cancelled",
                    self.name
                )))
            }
            () = self.close_token.cancelled() => {
                self.set_status(LinkStatus::Disconnected);
                Err(LinkError::Disconnected(format!("{} link closed", self.name)))
            }
            res = hook(cancel.clone()) => res,
        }
    }

    /// Updates the reported [`LinkStatus`].
    pub fn set_status(&self, new_status: LinkStatus) {
        let mut guard = self.status.write().unwrap_or_else(|err| {
            tracing::error!(name = %self.name, "ORTEC lifecycle status lock poisoned, recovering");
            err.into_inner()
        });
        *guard = new_status;
    }

    /// Registers an asynchronous teardown hook run once when [`DeviceLink::close`] is invoked.
    #[must_use]
    pub fn with_async_on_close<F, Fut>(mut self, hook: F) -> Self
    where
        F: FnOnce() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), LinkError>> + Send + 'static,
    {
        self.on_close = AsyncMutex::new(Some(Box::new(move || Box::pin(hook()))));
        self
    }

    /// Registers a synchronous teardown callback run once when [`DeviceLink::close`] is invoked.
    #[must_use]
    pub fn with_on_close<F: FnOnce() + Send + Sync + 'static>(self, hook: F) -> Self {
        self.with_async_on_close(move || {
            hook();
            std::future::ready(Ok(()))
        })
    }

    /// Registers an asynchronous reconnection attempt hook executed by [`DeviceLink::reconnect`]
    /// according to the configured [`ReconnectPolicy`].
    #[must_use]
    pub fn with_reconnect<F, Fut>(mut self, hook: F) -> Self
    where
        F: Fn(CancelToken) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), LinkError>> + Send + 'static,
    {
        self.on_reconnect = Some(Arc::new(move |cancel| Box::pin(hook(cancel))));
        self
    }
}

#[async_trait]
impl DeviceLink for OrtecLifecycleLink {
    fn address_name(&self) -> &str {
        &self.name
    }

    async fn close(&self) -> Result<(), LinkError> {
        self.closed.store(true, Ordering::Release);
        self.close_token.cancel();
        self.set_status(LinkStatus::Disconnected);
        let hook = self.on_close.lock().await.take();
        if let Some(hook) = hook {
            hook().await?;
        }
        tracing::debug!(name = %self.name, "Closed ORTEC lifecycle link");
        Ok(())
    }

    async fn reconnect(&self, cancel: &CancelToken) -> Result<(), LinkError> {
        if let Some(early) = self.disconnected_if_closed_or_cancelled(cancel) {
            return early;
        }

        if !self.policy.is_reconnectable() {
            tracing::debug!(
                name = %self.name,
                "Rejecting reconnect on non-reconnectable ORTEC link"
            );
            return Err(LinkError::Fatal(format!(
                "{} does not support auto-reconnection",
                self.name
            )));
        }

        let Some(hook) = self.on_reconnect.as_ref().map(Arc::clone) else {
            return Err(LinkError::Fatal(format!(
                "{} has no reconnect handler configured",
                self.name
            )));
        };

        let start_time = Instant::now();
        let mut attempt = 0_u32;

        loop {
            if let Some(early) = self.disconnected_if_closed_or_cancelled(cancel) {
                return early;
            }

            let elapsed = start_time.elapsed();
            let Some(delay) = self.policy.next_attempt(attempt, elapsed) else {
                self.set_status(LinkStatus::Disconnected);
                return Err(LinkError::Disconnected(format!(
                    "{} reconnect exhausted policy limits after {attempt} attempts ({elapsed:?})",
                    self.name
                )));
            };

            match self
                .run_reconnect_attempt(&hook, cancel, attempt, delay)
                .await
            {
                Ok(()) => {
                    if let Some(early) = self.disconnected_if_closed_or_cancelled(cancel) {
                        return early;
                    }
                    self.set_status(LinkStatus::Connected);
                    tracing::info!(name = %self.name, attempt, "Reconnected ORTEC link");
                    return Ok(());
                }
                Err(err) => {
                    if let Some(early) = self.disconnected_if_closed_or_cancelled(cancel) {
                        return early;
                    }
                    if err.is_recoverable() {
                        tracing::debug!(
                            name = %self.name,
                            attempt,
                            error = %err,
                            "ORTEC reconnect attempt failed with recoverable error"
                        );
                        attempt = attempt.saturating_add(1);
                        continue;
                    }
                    self.set_status(LinkStatus::Failed(err.to_string()));
                    return Err(err);
                }
            }
        }
    }

    fn reconnect_policy(&self) -> &ReconnectPolicy {
        &self.policy
    }

    async fn recv(&self, _timeout: Duration) -> Result<Vec<u8>, LinkError> {
        Err(LinkError::Fatal(
            "OrtecLifecycleLink manages lifecycle only; I/O is owned by the ORTEC driver".into(),
        ))
    }

    async fn send(&self, _data: &[u8]) -> Result<(), LinkError> {
        Err(LinkError::Fatal(
            "OrtecLifecycleLink manages lifecycle only; I/O is owned by the ORTEC driver".into(),
        ))
    }

    fn status(&self) -> LinkStatus {
        self.status
            .read()
            .unwrap_or_else(|err| {
                tracing::error!(name = %self.name, "ORTEC lifecycle status lock poisoned, recovering");
                err.into_inner()
            })
            .clone()
    }
}

/// Returns the current Unix epoch timestamp in seconds (`0.0` if the clock precedes `UNIX_EPOCH`).
#[must_use]
pub(crate) fn unix_timestamp_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

/// Returns the current Unix epoch timestamp in whole seconds (`0` if the clock precedes `UNIX_EPOCH`).
#[must_use]
pub(crate) fn unix_timestamp_u64() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Converts an `i64` to `f64` without lossy `as` casts by splitting into 32-bit chunks.
#[must_use]
pub(crate) fn i64_to_f64(value: i64) -> f64 {
    const TWO_POW_32: i64 = 0x1_0000_0000;
    let high = i32::try_from(value.div_euclid(TWO_POW_32)).unwrap_or(0_i32);
    let low = u32::try_from(value.rem_euclid(TWO_POW_32)).unwrap_or(0_u32);
    f64::mul_add(f64::from(high), 4_294_967_296.0_f64, f64::from(low))
}

/// Rounds a finite non-negative `f64` to `u32`, returning `None` if negative, non-finite, or out of range.
#[must_use]
pub(crate) fn rounded_f64_to_u32(value: f64) -> Option<u32> {
    if !value.is_finite() || value < 0.0_f64 {
        return None;
    }
    let rounded = value.round();
    if rounded == 0.0_f64 {
        return Some(0);
    }
    format!("{rounded:.0}").parse::<u32>().ok()
}

/// Rounds a finite non-negative `f64` to `u16`, returning `None` if negative, non-finite, or out of range.
#[must_use]
pub(crate) fn rounded_f64_to_u16(value: f64) -> Option<u16> {
    rounded_f64_to_u32(value).and_then(|val| u16::try_from(val).ok())
}

/// Rounds a finite `f64` to `i16`, returning `None` if non-finite or out of range.
#[must_use]
pub(crate) fn rounded_f64_to_i16(value: f64) -> Option<i16> {
    if !value.is_finite() {
        return None;
    }
    let rounded = value.round();
    if rounded == 0.0_f64 {
        return Some(0);
    }
    if rounded < 0.0_f64 {
        let magnitude = rounded_f64_to_u32(-rounded).and_then(|val| i32::try_from(val).ok())?;
        magnitude
            .checked_neg()
            .and_then(|val| i16::try_from(val).ok())
    } else {
        rounded_f64_to_u32(rounded).and_then(|val| i16::try_from(val).ok())
    }
}

/// Filters out Android USB device node paths (e.g. `"/dev/bus/usb/001/002"`) and empty strings
/// so only genuine hardware USB serial numbers are passed to transport constructors and device names.
#[must_use]
pub(crate) fn usb_hardware_serial(serial: Option<&str>) -> Option<&str> {
    serial.filter(|serial_str| !serial_str.is_empty() && !serial_str.starts_with("/dev/"))
}

/// Resolves the directory containing ORTEC `digiBase.rbf` / `digiBaseRH.rbf` FPGA bitstreams.
///
/// Resolution order:
/// 1. `explicit`, if provided and referencing an existing directory.
/// 2. The [`ORTEC_RBF_DIR_ENV`] (`LURACS_ORTEC_RBF_DIR`) environment variable, if set,
///    non-empty, and referencing an existing directory.
/// 3. `None` otherwise.
#[must_use]
pub(crate) fn resolve_digibase_rbf_dir(explicit: Option<&Path>) -> Option<PathBuf> {
    resolve_digibase_rbf_dir_with_env(explicit, std::env::var_os(ORTEC_RBF_DIR_ENV))
}

fn resolve_digibase_rbf_dir_with_env(
    explicit: Option<&Path>,
    env_val: Option<OsString>,
) -> Option<PathBuf> {
    if let Some(dir) = explicit
        && !dir.as_os_str().is_empty()
        && dir.is_dir()
    {
        return Some(dir.to_path_buf());
    }

    if let Some(raw) = env_val
        && !raw.is_empty()
    {
        let candidate = PathBuf::from(raw);
        if candidate.is_dir() {
            return Some(candidate);
        }
    }

    None
}

fn map_io_error(err: &std::io::Error) -> DeviceError {
    use std::io::ErrorKind;

    let kind = err.kind();
    if kind == ErrorKind::TimedOut {
        DeviceError::Link(LinkError::Timeout(DEFAULT_OP_TIMEOUT))
    } else if kind == ErrorKind::PermissionDenied {
        DeviceError::Link(LinkError::PermissionDenied(err.to_string()))
    } else if kind == ErrorKind::NotFound {
        DeviceError::Link(LinkError::NotFound(err.to_string()))
    } else if matches!(kind, ErrorKind::Interrupted | ErrorKind::WouldBlock) {
        DeviceError::Link(LinkError::Transient(err.to_string()))
    } else if matches!(
        kind,
        ErrorKind::UnexpectedEof
            | ErrorKind::BrokenPipe
            | ErrorKind::ConnectionReset
            | ErrorKind::ConnectionAborted
            | ErrorKind::ConnectionRefused
            | ErrorKind::NotConnected
    ) {
        DeviceError::Link(LinkError::Disconnected(err.to_string()))
    } else {
        DeviceError::Link(LinkError::Transient(err.to_string()))
    }
}

fn map_transport_message(msg: String) -> DeviceError {
    let lower = msg.to_ascii_lowercase();
    if lower.contains("permission") || lower.contains("access denied") || lower.contains("eacces") {
        DeviceError::Link(LinkError::PermissionDenied(msg))
    } else if lower.contains("not found")
        || lower.contains("no such device")
        || lower.contains("enodev")
    {
        DeviceError::Link(LinkError::NotFound(msg))
    } else if lower.contains("busy") || lower.contains("already claimed") || lower.contains("ebusy")
    {
        DeviceError::Link(LinkError::Transient(msg))
    } else {
        DeviceError::Link(LinkError::Disconnected(msg))
    }
}

fn format_http_error(status: Option<u16>, message: &str) -> String {
    status.map_or_else(
        || format!("HTTP error: {message}"),
        |code| format!("HTTP {code}: {message}"),
    )
}

/// Maps a [`digibase::DigiBaseError`] into a [`DeviceError`] preserving [`DeviceRunner`](crate::runner::DeviceRunner)
/// retry, disconnect, protocol, and hardware semantics.
#[must_use]
pub(crate) fn map_digibase_error(err: digibase::DigiBaseError) -> DeviceError {
    match err {
        digibase::DigiBaseError::Timeout(duration) => {
            DeviceError::Link(LinkError::Timeout(duration))
        }
        digibase::DigiBaseError::Io(io_err) => map_io_error(&io_err),
        digibase::DigiBaseError::Usb(msg) => map_transport_message(msg),
        digibase::DigiBaseError::DeviceNotFound(msg) => DeviceError::Link(LinkError::NotFound(msg)),
        digibase::DigiBaseError::FpgaNotConfigured => DeviceError::Hardware(format!(
            "digiBASE FPGA is not configured; place digiBase.rbf or digiBaseRH.rbf in the \
             configured bitstream directory or set the {ORTEC_RBF_DIR_ENV} environment variable"
        )),
        digibase::DigiBaseError::FpgaLoadFailed(msg) => {
            DeviceError::Hardware(format!("digiBASE FPGA bitstream load failed: {msg}"))
        }
        digibase::DigiBaseError::Protocol(msg) => DeviceError::Protocol(msg),
        digibase::DigiBaseError::InvalidParameter { name, reason } => {
            DeviceError::Protocol(format!("invalid parameter `{name}`: {reason}"))
        }
        digibase::DigiBaseError::DeviceBusy => {
            DeviceError::Hardware("digiBASE is busy acquiring".to_owned())
        }
        digibase::DigiBaseError::UnsupportedFeature { feature, .. } => {
            DeviceError::NotSupported(feature)
        }
        digibase::DigiBaseError::CommandRejected {
            macro_code,
            micro_code,
        } => DeviceError::Hardware(format!(
            "digiBASE rejected command (macro={macro_code}, micro={micro_code})"
        )),
    }
}

/// Maps a [`digidart::DigiDartError`] into a [`DeviceError`] preserving [`DeviceRunner`](crate::runner::DeviceRunner)
/// retry, disconnect, protocol, and hardware semantics.
#[must_use]
pub(crate) fn map_digidart_error(err: digidart::DigiDartError) -> DeviceError {
    match err {
        digidart::DigiDartError::Timeout => {
            DeviceError::Link(LinkError::Timeout(DEFAULT_OP_TIMEOUT))
        }
        digidart::DigiDartError::Cancelled => DeviceError::Link(LinkError::Disconnected(
            "digiDART operation cancelled".into(),
        )),
        digidart::DigiDartError::Transport(msg) => map_transport_message(msg),
        digidart::DigiDartError::Desync(msg) => {
            DeviceError::Protocol(format!("digiDART protocol desynchronized: {msg}"))
        }
        digidart::DigiDartError::Protocol(msg) => DeviceError::Protocol(msg),
        digidart::DigiDartError::InvalidParameter(msg) => {
            DeviceError::Protocol(format!("invalid parameter: {msg}"))
        }
        digidart::DigiDartError::DeviceNotFound => {
            DeviceError::Link(LinkError::NotFound("digiDART device not found".into()))
        }
        digidart::DigiDartError::Firmware(fw) => DeviceError::Hardware(fw.to_string()),
        digidart::DigiDartError::UnsupportedModel(msg) => {
            tracing::debug!(detail = %msg, "digiDART unsupported model or capability");
            DeviceError::NotSupported("digiDART model or capability not supported")
        }
    }
}

/// Maps a [`detective_x::DetectiveXError`] into a [`DeviceError`] preserving [`DeviceRunner`](crate::runner::DeviceRunner)
/// retry, disconnect, protocol, and hardware semantics.
#[must_use]
pub(crate) fn map_detective_x_error(err: detective_x::DetectiveXError) -> DeviceError {
    match err {
        detective_x::DetectiveXError::Timeout(duration) => {
            DeviceError::Link(LinkError::Timeout(duration))
        }
        detective_x::DetectiveXError::Io(io_err) => map_io_error(&io_err),
        detective_x::DetectiveXError::Usb(msg) => map_transport_message(msg),
        detective_x::DetectiveXError::Http {
            status,
            message,
            retryable: true,
        } => DeviceError::Link(LinkError::Transient(format_http_error(status, &message))),
        detective_x::DetectiveXError::Http {
            status,
            message,
            retryable: false,
        } => DeviceError::Hardware(format_http_error(status, &message)),
        detective_x::DetectiveXError::DeviceNotFound(msg) => {
            DeviceError::Link(LinkError::NotFound(msg))
        }
        detective_x::DetectiveXError::Protocol(msg) => DeviceError::Protocol(msg),
        detective_x::DetectiveXError::InvalidParameter { name, reason } => {
            DeviceError::Protocol(format!("invalid parameter `{name}`: {reason}"))
        }
        detective_x::DetectiveXError::DeviceBusy => {
            DeviceError::Hardware("Detective-X is busy acquiring".to_owned())
        }
        detective_x::DetectiveXError::AlreadyAcquiring => {
            DeviceError::Hardware("Detective-X acquisition is already running".to_owned())
        }
        detective_x::DetectiveXError::UnsupportedFeature { feature, .. } => {
            DeviceError::NotSupported(feature)
        }
        detective_x::DetectiveXError::CommandRejected {
            macro_code,
            micro_code,
        } => DeviceError::Hardware(format!(
            "Detective-X rejected command (macro={macro_code}, micro={micro_code})"
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::sync::atomic::AtomicU32;

    use super::*;

    #[tokio::test]
    async fn ortec_lifecycle_link_status_close_and_io_guards() {
        let closed_count = Arc::new(AtomicU32::new(0));
        let closed_clone = Arc::clone(&closed_count);

        let link = OrtecLifecycleLink::new("USB:0a2d:000f:SN123", ReconnectPolicy::never())
            .with_on_close(move || {
                closed_clone.fetch_add(1, Ordering::SeqCst);
            });

        assert_eq!(link.address_name(), "USB:0a2d:000f:SN123");
        assert_eq!(link.status(), LinkStatus::Connected);
        assert_eq!(link.reconnect_policy(), &ReconnectPolicy::never());
        assert!(!link.is_closed());
        assert!(format!("{link:?}").contains("OrtecLifecycleLink"));

        // send/recv are deliberately fatal lifecycle-only guards.
        assert!(matches!(link.send(b"ping").await, Err(LinkError::Fatal(_))));
        assert!(matches!(
            link.recv(Duration::from_millis(10)).await,
            Err(LinkError::Fatal(_))
        ));

        // Non-reconnectable link rejects reconnect with Fatal.
        assert!(matches!(
            link.reconnect(&CancelToken::new()).await,
            Err(LinkError::Fatal(_))
        ));

        link.mark_failed("cable fault");
        assert_eq!(link.status(), LinkStatus::Failed("cable fault".to_owned()));
        link.mark_disconnected();
        assert_eq!(link.status(), LinkStatus::Disconnected);

        // close() invokes the hook exactly once and cancels close_token.
        link.close().await.unwrap();
        assert!(link.is_closed());
        assert!(link.close_token().is_cancelled());
        assert_eq!(link.status(), LinkStatus::Disconnected);
        assert_eq!(closed_count.load(Ordering::SeqCst), 1);

        // Idempotent second close does not re-run hook.
        link.close().await.unwrap();
        assert_eq!(closed_count.load(Ordering::SeqCst), 1);

        // Closed link returns Disconnected on reconnect.
        assert!(matches!(
            link.reconnect(&CancelToken::new()).await,
            Err(LinkError::Disconnected(_))
        ));
    }

    #[tokio::test]
    async fn ortec_lifecycle_link_reconnect_retries_recoverable_and_stops_on_fatal_or_cancel() {
        let attempts = Arc::new(AtomicU32::new(0));
        let attempts_clone = Arc::clone(&attempts);
        let policy = ReconnectPolicy::constant(Duration::from_millis(1)).with_max_attempts(5);

        let link = OrtecLifecycleLink::new("NET:192.168.1.50", policy).with_reconnect(move |_| {
            let count = attempts_clone.fetch_add(1, Ordering::SeqCst);
            async move {
                if count < 2 {
                    Err(LinkError::Transient(format!("attempt {count} transient")))
                } else {
                    Ok(())
                }
            }
        });

        link.mark_disconnected();
        link.reconnect(&CancelToken::new())
            .await
            .expect("should succeed on third attempt");
        assert_eq!(attempts.load(Ordering::SeqCst), 3);
        assert_eq!(link.status(), LinkStatus::Connected);

        // Fatal error stops retrying immediately and marks Failed.
        let fatal_attempts = Arc::new(AtomicU32::new(0));
        let fatal_clone = Arc::clone(&fatal_attempts);
        let fatal_link = OrtecLifecycleLink::new(
            "NET:fatal",
            ReconnectPolicy::constant(Duration::from_millis(1)).with_max_attempts(5),
        )
        .with_reconnect(move |_| {
            fatal_clone.fetch_add(1, Ordering::SeqCst);
            std::future::ready(Err(LinkError::Fatal("auth rejected".into())))
        });
        let err = fatal_link.reconnect(&CancelToken::new()).await.unwrap_err();
        assert!(matches!(err, LinkError::Fatal(_)));
        assert_eq!(fatal_attempts.load(Ordering::SeqCst), 1);
        assert!(matches!(fatal_link.status(), LinkStatus::Failed(_)));

        // Exhausting policy limits returns Disconnected.
        let exhausted_link = OrtecLifecycleLink::new(
            "NET:exhaust",
            ReconnectPolicy::constant(Duration::from_millis(1)).with_max_attempts(2),
        )
        .with_reconnect(|_| std::future::ready(Err(LinkError::Disconnected("offline".into()))));
        let exhausted_err = exhausted_link
            .reconnect(&CancelToken::new())
            .await
            .unwrap_err();
        assert!(matches!(exhausted_err, LinkError::Disconnected(_)));
        assert_eq!(exhausted_link.status(), LinkStatus::Disconnected);

        // Cancellation interrupts backoff sleep promptly.
        let cancel_link = OrtecLifecycleLink::new(
            "NET:cancel",
            ReconnectPolicy::constant(Duration::from_secs(30)).with_max_attempts(3),
        )
        .with_reconnect(|_| std::future::ready(Ok(())));
        let cancel = CancelToken::new();
        let cancel_clone = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            cancel_clone.cancel();
        });
        let res = tokio::time::timeout(Duration::from_millis(250), cancel_link.reconnect(&cancel))
            .await
            .expect("reconnect should wake immediately on cancel");
        assert!(matches!(res, Err(LinkError::Disconnected(_))));
        assert_eq!(cancel_link.status(), LinkStatus::Disconnected);
    }

    #[test]
    fn unix_timestamp_secs_is_positive_and_finite() {
        let ts = unix_timestamp_secs();
        assert!(ts.is_finite());
        assert!(ts > 1_000_000_000.0_f64);
    }

    #[test]
    fn usb_hardware_serial_filters_android_dev_paths_and_empty_strings() {
        assert_eq!(usb_hardware_serial(None), None);
        assert_eq!(usb_hardware_serial(Some("")), None);
        assert_eq!(usb_hardware_serial(Some("/dev/bus/usb/001/002")), None);
        assert_eq!(usb_hardware_serial(Some("/dev/usb0")), None);
        assert_eq!(usb_hardware_serial(Some("SN-12345")), Some("SN-12345"));
    }

    #[test]
    fn resolve_digibase_rbf_dir_prefers_explicit_then_env_then_none() {
        let unique = format!(
            "luracs_rbf_test_{}_{}",
            std::process::id(),
            unix_timestamp_secs().to_bits()
        );
        let base = std::env::temp_dir().join(unique);
        let dir_explicit = base.join("explicit");
        let dir_env = base.join("env");
        let missing = base.join("does_not_exist");
        let file_path = base.join("not_a_dir.rbf");

        std::fs::create_dir_all(&dir_explicit).unwrap();
        std::fs::create_dir_all(&dir_env).unwrap();
        std::fs::write(&file_path, b"rbf").unwrap();

        // 1. Explicit existing directory wins over env.
        assert_eq!(
            resolve_digibase_rbf_dir_with_env(
                Some(&dir_explicit),
                Some(dir_env.as_os_str().to_os_string()),
            ),
            Some(dir_explicit.clone())
        );

        // Public wrapper also returns explicit existing directory.
        assert_eq!(
            resolve_digibase_rbf_dir(Some(&dir_explicit)),
            Some(dir_explicit.clone())
        );

        // 2. Missing explicit falls back to existing env directory.
        assert_eq!(
            resolve_digibase_rbf_dir_with_env(
                Some(&missing),
                Some(dir_env.as_os_str().to_os_string()),
            ),
            Some(dir_env.clone())
        );

        // 3. Regular file (not a directory) is rejected and falls back to env.
        assert_eq!(
            resolve_digibase_rbf_dir_with_env(
                Some(&file_path),
                Some(dir_env.as_os_str().to_os_string()),
            ),
            Some(dir_env)
        );

        // 4. Empty or missing env and missing explicit yield None.
        assert_eq!(
            resolve_digibase_rbf_dir_with_env(Some(&missing), Some(OsString::new())),
            None
        );
        assert_eq!(
            resolve_digibase_rbf_dir_with_env(None, Some(missing.as_os_str().to_os_string())),
            None
        );
        assert_eq!(resolve_digibase_rbf_dir_with_env(None, None), None);

        drop(std::fs::remove_dir_all(&base));
    }

    #[test]
    fn map_digibase_error_preserves_io_link_classifications() {
        assert!(matches!(
            map_digibase_error(digibase::DigiBaseError::Timeout(Duration::from_secs(2))),
            DeviceError::Link(LinkError::Timeout(duration)) if duration == Duration::from_secs(2)
        ));
        assert!(matches!(
            map_digibase_error(digibase::DigiBaseError::Io(io::Error::new(
                io::ErrorKind::TimedOut,
                "timed out"
            ))),
            DeviceError::Link(LinkError::Timeout(_))
        ));
        assert!(matches!(
            map_digibase_error(digibase::DigiBaseError::Io(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "broken"
            ))),
            DeviceError::Link(LinkError::Disconnected(_))
        ));
        assert!(matches!(
            map_digibase_error(digibase::DigiBaseError::Io(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "eof"
            ))),
            DeviceError::Link(LinkError::Disconnected(_))
        ));
    }

    #[test]
    fn map_digibase_error_preserves_usb_link_classifications() {
        assert!(matches!(
            map_digibase_error(digibase::DigiBaseError::Usb(
                "USB device disconnected".into()
            )),
            DeviceError::Link(LinkError::Disconnected(_))
        ));
        assert!(matches!(
            map_digibase_error(digibase::DigiBaseError::Usb("permission denied".into())),
            DeviceError::Link(LinkError::PermissionDenied(_))
        ));
        assert!(matches!(
            map_digibase_error(digibase::DigiBaseError::Usb("device busy".into())),
            DeviceError::Link(LinkError::Transient(_))
        ));
        assert!(matches!(
            map_digibase_error(digibase::DigiBaseError::DeviceNotFound("SN-1".into())),
            DeviceError::Link(LinkError::NotFound(_))
        ));
    }

    #[test]
    fn map_digibase_error_preserves_protocol_and_fpga_classifications() {
        assert!(matches!(
            map_digibase_error(digibase::DigiBaseError::Protocol("bad crc".into())),
            DeviceError::Protocol(_)
        ));
        assert!(matches!(
            map_digibase_error(digibase::DigiBaseError::invalid_parameter(
                "hv",
                "out of range"
            )),
            DeviceError::Protocol(_)
        ));

        let fpga_err = map_digibase_error(digibase::DigiBaseError::FpgaNotConfigured);
        assert!(
            matches!(fpga_err, DeviceError::Hardware(_)),
            "expected Hardware error for FpgaNotConfigured, got {fpga_err:?}"
        );
        if let DeviceError::Hardware(msg) = fpga_err {
            assert!(msg.contains("digiBase.rbf"));
            assert!(msg.contains("digiBaseRH.rbf"));
            assert!(msg.contains(ORTEC_RBF_DIR_ENV));
        }

        assert!(matches!(
            map_digibase_error(digibase::DigiBaseError::FpgaLoadFailed("bad ack".into())),
            DeviceError::Hardware(_)
        ));
    }

    #[test]
    fn map_digibase_error_preserves_hardware_and_unsupported_classifications() {
        assert!(matches!(
            map_digibase_error(digibase::DigiBaseError::DeviceBusy),
            DeviceError::Hardware(_)
        ));
        assert!(matches!(
            map_digibase_error(digibase::DigiBaseError::CommandRejected {
                macro_code: 131,
                micro_code: 135
            }),
            DeviceError::Hardware(_)
        ));
        assert!(matches!(
            map_digibase_error(digibase::DigiBaseError::UnsupportedFeature {
                model: "digiBASE",
                feature: "SEU telemetry"
            }),
            DeviceError::NotSupported("SEU telemetry")
        ));
    }

    #[test]
    fn map_digidart_error_preserves_link_classifications() {
        assert!(matches!(
            map_digidart_error(digidart::DigiDartError::Timeout),
            DeviceError::Link(LinkError::Timeout(_))
        ));
        assert!(matches!(
            map_digidart_error(digidart::DigiDartError::Cancelled),
            DeviceError::Link(LinkError::Disconnected(_))
        ));
        assert!(matches!(
            map_digidart_error(digidart::DigiDartError::Transport(
                "USB device disconnected".into()
            )),
            DeviceError::Link(LinkError::Disconnected(_))
        ));
        assert!(matches!(
            map_digidart_error(digidart::DigiDartError::Transport(
                "permission denied".into()
            )),
            DeviceError::Link(LinkError::PermissionDenied(_))
        ));
        assert!(matches!(
            map_digidart_error(digidart::DigiDartError::DeviceNotFound),
            DeviceError::Link(LinkError::NotFound(_))
        ));
    }

    #[test]
    fn map_digidart_error_preserves_protocol_and_hardware_classifications() {
        assert!(matches!(
            map_digidart_error(digidart::DigiDartError::Desync("stale frame".into())),
            DeviceError::Protocol(_)
        ));
        assert!(matches!(
            map_digidart_error(digidart::DigiDartError::Protocol("bad header".into())),
            DeviceError::Protocol(_)
        ));
        assert!(matches!(
            map_digidart_error(digidart::DigiDartError::InvalidParameter("hv < 0".into())),
            DeviceError::Protocol(_)
        ));
        assert!(matches!(
            map_digidart_error(digidart::DigiDartError::Firmware(
                digidart::FirmwareError::new(131, 135)
            )),
            DeviceError::Hardware(_)
        ));
        assert!(matches!(
            map_digidart_error(digidart::DigiDartError::UnsupportedModel(
                "digiDART-LF".into()
            )),
            DeviceError::NotSupported(_)
        ));
    }

    #[test]
    fn map_detective_x_error_preserves_link_classifications() {
        assert!(matches!(
            map_detective_x_error(detective_x::DetectiveXError::Timeout(Duration::from_secs(5))),
            DeviceError::Link(LinkError::Timeout(duration)) if duration == Duration::from_secs(5)
        ));
        assert!(matches!(
            map_detective_x_error(detective_x::DetectiveXError::Io(io::Error::new(
                io::ErrorKind::ConnectionReset,
                "reset"
            ))),
            DeviceError::Link(LinkError::Disconnected(_))
        ));
        assert!(matches!(
            map_detective_x_error(detective_x::DetectiveXError::Usb(
                "USB device disconnected".into()
            )),
            DeviceError::Link(LinkError::Disconnected(_))
        ));
        assert!(matches!(
            map_detective_x_error(detective_x::DetectiveXError::Http {
                status: Some(503),
                message: "unavailable".into(),
                retryable: true,
            }),
            DeviceError::Link(LinkError::Transient(_))
        ));
        assert!(matches!(
            map_detective_x_error(detective_x::DetectiveXError::Http {
                status: None,
                message: "connection refused".into(),
                retryable: true,
            }),
            DeviceError::Link(LinkError::Transient(_))
        ));
        assert!(matches!(
            map_detective_x_error(detective_x::DetectiveXError::DeviceNotFound("DX-1".into())),
            DeviceError::Link(LinkError::NotFound(_))
        ));
    }

    #[test]
    fn map_detective_x_error_preserves_protocol_and_hardware_classifications() {
        assert!(matches!(
            map_detective_x_error(detective_x::DetectiveXError::Http {
                status: Some(400),
                message: "bad request".into(),
                retryable: false,
            }),
            DeviceError::Hardware(_)
        ));
        assert!(matches!(
            map_detective_x_error(detective_x::DetectiveXError::Protocol("bad json".into())),
            DeviceError::Protocol(_)
        ));
        assert!(matches!(
            map_detective_x_error(detective_x::DetectiveXError::invalid_parameter(
                "gain", "bad"
            )),
            DeviceError::Protocol(_)
        ));
        assert!(matches!(
            map_detective_x_error(detective_x::DetectiveXError::DeviceBusy),
            DeviceError::Hardware(_)
        ));
        assert!(matches!(
            map_detective_x_error(detective_x::DetectiveXError::AlreadyAcquiring),
            DeviceError::Hardware(_)
        ));
        assert!(matches!(
            map_detective_x_error(detective_x::DetectiveXError::CommandRejected {
                macro_code: 129,
                micro_code: 1
            }),
            DeviceError::Hardware(_)
        ));
        assert!(matches!(
            map_detective_x_error(detective_x::DetectiveXError::UnsupportedFeature {
                model: "Detective",
                feature: "List Mode"
            }),
            DeviceError::NotSupported("List Mode")
        ));
    }
}
