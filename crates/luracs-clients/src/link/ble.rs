//! Native async Bluetooth Low Energy (BLE) GATT transport link backed by `btleplug`.
//!
//! Supports pluggable platform backends ([`BleBackend`]), MTU-safe write chunking,
//! and composable [`ReconnectPolicy`] backoff with cooperative cancellation.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
#[cfg(not(target_os = "android"))]
use btleplug::api::{
    Central, Characteristic, Manager as _, Peripheral as _, ScanFilter, WriteType,
};
#[cfg(not(target_os = "android"))]
use btleplug::platform::{Adapter, Manager, Peripheral};
#[cfg(not(target_os = "android"))]
use futures_util::StreamExt;
use tokio::sync::{Mutex, mpsc, watch};
use uuid::Uuid;

use super::{DeviceLink, LinkError, LinkStatus, ReconnectPolicy};
use crate::runner::CancelToken;

static CUSTOM_BLE_BACKEND: OnceLock<Arc<dyn BleBackend>> = OnceLock::new();

// NOTE: Default BLE 4.0 ATT MTU is 23 bytes (20-byte payload after 3-byte ATT header);
// 18 bytes leaves a 2-byte margin for legacy detector GATT stacks (RadiaCode / RaySID).
const DEFAULT_BLE_CHUNK_SIZE: usize = 18;
#[cfg(not(target_os = "android"))]
const BLE_CONNECT_TIMEOUT: Duration = Duration::from_secs(25);
#[cfg(not(target_os = "android"))]
const BLE_SCAN_LIMIT: Duration = Duration::from_secs(6);

struct AbortOnDrop(tokio::task::JoinHandle<()>);

#[cfg(not(target_os = "android"))]
struct StopScanOnDrop(Option<Adapter>);

#[cfg(not(target_os = "android"))]
impl StopScanOnDrop {
    const fn disarm(&mut self) -> Option<Adapter> {
        self.0.take()
    }
}

#[cfg(not(target_os = "android"))]
impl Drop for StopScanOnDrop {
    fn drop(&mut self) {
        if let Some(adapter) = self.0.take()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            handle.spawn(async move {
                drop(adapter.stop_scan().await);
            });
        }
    }
}

/// Platform BLE backend responsible for scanning, connecting, and subscribing to GATT notifications.
#[async_trait]
pub trait BleBackend: Send + Sync {
    /// Discovers and connects to a peripheral matching `target_name` and subscribes to `notify_uuid`.
    ///
    /// # Errors
    ///
    /// Returns [`LinkError`] if scanning, connection, service discovery, or subscription fails.
    async fn connect(
        &self,
        target_name: &str,
        write_uuid: Uuid,
        notify_uuid: Uuid,
    ) -> Result<BleConnected, LinkError>;

    /// Connects while cooperatively observing `cancel`.
    ///
    /// Backends that support cooperative scan cancellation (such as `BtleplugBackend`)
    /// override this to stop BLE scanning cleanly before returning.
    ///
    /// # Errors
    ///
    /// Returns [`LinkError::Disconnected`] if cancelled, or propagates any error from [`Self::connect`].
    async fn connect_cancellable(
        &self,
        target_name: &str,
        write_uuid: Uuid,
        notify_uuid: Uuid,
        cancel: &CancelToken,
    ) -> Result<BleConnected, LinkError> {
        if cancel.is_cancelled() {
            return Err(LinkError::Disconnected("BLE connect cancelled".into()));
        }
        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(LinkError::Disconnected("BLE connect cancelled".into())),
            res = self.connect(target_name, write_uuid, notify_uuid) => res,
        }
    }

    /// Connects using an optional hardware/MAC address while cooperatively observing `cancel`.
    ///
    /// # Errors
    ///
    /// Returns [`LinkError::Disconnected`] if cancelled, or propagates any error from [`Self::connect_cancellable`].
    async fn connect_cancellable_with_address(
        &self,
        target_name: &str,
        target_address: Option<&str>,
        write_uuid: Uuid,
        notify_uuid: Uuid,
        cancel: &CancelToken,
    ) -> Result<BleConnected, LinkError> {
        let target = target_address
            .filter(|a| !a.is_empty())
            .unwrap_or(target_name);
        self.connect_cancellable(target, write_uuid, notify_uuid, cancel)
            .await
    }

    /// Connects to a peripheral using an optional hardware/MAC address alongside `target_name`.
    ///
    /// Backends that support address-based disambiguation override this to prefer
    /// matching `target_address` before falling back to `target_name`.
    ///
    /// # Errors
    ///
    /// Returns [`LinkError`] if discovery, connection, or characteristic setup fails.
    async fn connect_with_address(
        &self,
        target_name: &str,
        target_address: Option<&str>,
        write_uuid: Uuid,
        notify_uuid: Uuid,
    ) -> Result<BleConnected, LinkError> {
        let target = target_address
            .filter(|a| !a.is_empty())
            .unwrap_or(target_name);
        self.connect(target, write_uuid, notify_uuid).await
    }

    /// Scans for nearby BLE peripherals for up to `duration` or until `cancel` becomes `true`.
    ///
    /// # Errors
    ///
    /// Returns an error string if BLE scanning is unsupported or fails on the adapter.
    async fn scan(
        &self,
        _duration: Duration,
        _cancel: watch::Receiver<bool>,
    ) -> Result<Vec<BleDeviceInfo>, String> {
        Err("BLE scanning not implemented by this backend".to_string())
    }
}

/// Active BLE connection returned by [`BleBackend::connect`].
pub struct BleConnected {
    /// Connected peripheral handle for GATT writes and disconnect.
    pub peripheral: Arc<dyn BlePeripheralHandle>,
    /// Channel receiving raw GATT notification payloads.
    pub notify_rx: mpsc::Receiver<Vec<u8>>,
}

/// Discovered BLE peripheral summary returned by [`BleBackend::scan`].
#[derive(Debug, Clone)]
pub struct BleDeviceInfo {
    /// Advertised local name, if present in the advertisement packet.
    pub name: Option<String>,
    /// Platform-specific BLE address (MAC or UUID string).
    pub address: String,
    /// Received signal strength indicator in `dBm`, if reported.
    pub rssi: Option<i16>,
}

/// Native async Bluetooth Low Energy (BLE) transport link.
pub struct BleLink {
    name: String,
    target_name: String,
    target_address: Option<String>,
    write_uuid: Uuid,
    notify_uuid: Uuid,
    policy: ReconnectPolicy,
    chunk_size: usize,
    backend: Arc<dyn BleBackend>,
    status: RwLock<LinkStatus>,
    closed: AtomicBool,
    close_token: std::sync::Mutex<CancelToken>,
    inner: Arc<Mutex<Option<BleLinkInner>>>,
}

struct BleLinkInner {
    peripheral: Arc<dyn BlePeripheralHandle>,
    notify_rx: Arc<Mutex<mpsc::Receiver<Vec<u8>>>>,
    write_lock: Arc<Mutex<()>>,
}

/// Handle to an active BLE peripheral connection.
#[async_trait]
pub trait BlePeripheralHandle: Send + Sync {
    /// Disconnects the peripheral and stops any background notification forwarding task.
    async fn disconnect(&self);

    /// Writes a single MTU-sized chunk to the configured GATT write characteristic without response.
    ///
    /// # Errors
    ///
    /// Returns [`LinkError`] if the GATT write fails or the peripheral is disconnected.
    async fn write_without_response(&self, chunk: &[u8]) -> Result<(), LinkError>;
}

#[cfg(not(target_os = "android"))]
struct BtleplugBackend;

#[cfg(not(target_os = "android"))]
struct BtleplugPeripheral {
    _adapter: Adapter,
    peripheral: Peripheral,
    write_char: Characteristic,
    notify_task: tokio::task::JoinHandle<()>,
}

#[cfg(target_os = "android")]
struct RegisteredBleBackend;

fn default_ble_backend() -> Arc<dyn BleBackend> {
    if let Some(custom) = CUSTOM_BLE_BACKEND.get() {
        return Arc::clone(custom);
    }
    #[cfg(not(target_os = "android"))]
    {
        Arc::new(BtleplugBackend)
    }
    #[cfg(target_os = "android")]
    {
        Arc::new(RegisteredBleBackend)
    }
}

/// Registers a custom platform [`BleBackend`] used by [`BleLink::new`] and [`scan_ble_peripherals`].
pub fn register_ble_backend(backend: Arc<dyn BleBackend>) {
    if CUSTOM_BLE_BACKEND.set(backend).is_ok() {
        tracing::debug!("Registered custom BLE backend");
    }
}

/// Scans for nearby BLE peripherals using the active platform [`BleBackend`].
///
/// # Errors
///
/// Returns an error string if the active BLE backend fails to initialize or scan.
pub async fn scan_ble_peripherals(
    duration: Duration,
    cancel: watch::Receiver<bool>,
) -> Result<Vec<BleDeviceInfo>, String> {
    if *cancel.borrow() {
        return Ok(Vec::new());
    }
    tracing::debug!(
        duration_ms = duration.as_millis() as u64,
        "Starting BLE peripheral scan"
    );
    let res = default_ble_backend().scan(duration, cancel).await;
    match &res {
        Ok(devs) => tracing::debug!(count = devs.len(), "BLE peripheral scan completed"),
        Err(e) => tracing::warn!(error = %e, "BLE peripheral scan failed"),
    }
    res
}

/// Maps a missing GATT characteristic to a recoverable [`LinkError::Disconnected`] when
/// discovery returned zero characteristics (e.g. a mid-connect ATT channel reset in `BlueZ`),
/// or [`LinkError::Fatal`] when services were discovered but the expected UUID is absent.
#[cfg(any(not(target_os = "android"), test))]
#[must_use]
pub(super) fn missing_characteristic_error(
    role: &str,
    expected: Uuid,
    discovered: &[Uuid],
) -> LinkError {
    if discovered.is_empty() {
        tracing::warn!(
            role,
            expected = %expected,
            "BLE peripheral returned zero GATT characteristics (transient service-discovery failure)"
        );
        return LinkError::Disconnected("BLE peripheral returned zero GATT characteristics".into());
    }
    tracing::warn!(
        role,
        expected = %expected,
        discovered_characteristics = ?discovered,
        "BLE peripheral missing expected GATT characteristic"
    );
    LinkError::Fatal(format!("{role} characteristic {expected} not found"))
}

/// Select the best peripheral index from discovered `(local_name, address)` pairs:
/// 1. Case-insensitive `target_address` match (when `Some` and non-empty),
/// 2. Exact `local_name` match (when `target_name` is non-empty),
/// 3. Substring `local_name` match (when `target_name` is non-empty).
#[must_use]
fn select_matching_peripheral_index(
    candidates: &[(Option<&str>, &str)],
    target_name: &str,
    target_address: Option<&str>,
) -> Option<usize> {
    if let Some(addr) = target_address.filter(|a| !a.is_empty())
        && let Some(idx) = candidates
            .iter()
            .position(|(_, cand_addr)| cand_addr.eq_ignore_ascii_case(addr))
    {
        return Some(idx);
    }
    if target_name.is_empty() {
        return None;
    }
    if let Some(idx) = candidates
        .iter()
        .position(|(name, _)| matches!(name, Some(n) if *n == target_name))
    {
        return Some(idx);
    }
    candidates
        .iter()
        .position(|(name, _)| matches!(name, Some(n) if n.contains(target_name)))
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl std::fmt::Debug for BleConnected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BleConnected").finish_non_exhaustive()
    }
}

impl BleLink {
    /// Connects immediately to the configured BLE peripheral.
    ///
    /// # Errors
    ///
    /// Returns [`LinkError`] if the peripheral cannot be discovered, connected, or subscribed,
    /// or if [`DeviceLink::close`] is called concurrently during setup.
    pub async fn connect(&self) -> Result<(), LinkError> {
        self.closed.store(false, Ordering::Release);
        let close_tok = {
            let mut guard = self
                .close_token
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let tok = CancelToken::new();
            *guard = tok.clone();
            tok
        };
        self.set_status(LinkStatus::Connecting);
        tracing::info!(device = %self.name, "Connecting BLE link");

        // INVARIANT: Disconnect any existing OS peripheral handle BEFORE opening a new connection.
        // On BlueZ / CoreBluetooth / WinRT, old and new handles wrap the same OS peripheral object,
        // so disconnecting the old handle after `connect_internal` would kill the new session.
        self.disconnect_existing().await;

        let new_inner = match self.connect_internal(Some(&close_tok)).await {
            Ok(inner) => inner,
            Err(err) => {
                self.set_status(LinkStatus::Disconnected);
                return Err(err);
            }
        };

        let old = {
            let mut guard = self.inner.lock().await;
            if self.closed.load(Ordering::Acquire) || close_tok.is_cancelled() {
                drop(guard);
                new_inner.peripheral.disconnect().await;
                self.set_status(LinkStatus::Disconnected);
                return Err(LinkError::Disconnected("BLE link closed".into()));
            }
            self.set_status(LinkStatus::Connected);
            guard.replace(new_inner)
        };
        if let Some(raced_old) = old {
            raced_old.peripheral.disconnect().await;
        }
        tracing::info!(device = %self.name, "Connected BLE link");
        Ok(())
    }

    async fn disconnect_existing(&self) {
        let old = self.inner.lock().await.take();
        if let Some(old_inner) = old {
            old_inner.peripheral.disconnect().await;
        }
    }

    async fn connect_internal(
        &self,
        cancel: Option<&CancelToken>,
    ) -> Result<BleLinkInner, LinkError> {
        let connected = if let Some(tok) = cancel {
            self.backend
                .connect_cancellable_with_address(
                    &self.target_name,
                    self.target_address.as_deref(),
                    self.write_uuid,
                    self.notify_uuid,
                    tok,
                )
                .await?
        } else {
            self.backend
                .connect_with_address(
                    &self.target_name,
                    self.target_address.as_deref(),
                    self.write_uuid,
                    self.notify_uuid,
                )
                .await?
        };

        Ok(BleLinkInner {
            peripheral: connected.peripheral,
            notify_rx: Arc::new(Mutex::new(connected.notify_rx)),
            write_lock: Arc::new(Mutex::new(())),
        })
    }

    fn current_close_token(&self) -> CancelToken {
        self.close_token
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Constructs a new BLE link with an explicit [`ReconnectPolicy`].
    #[must_use]
    pub fn new(
        target_name: impl Into<String>,
        write_uuid: Uuid,
        notify_uuid: Uuid,
        policy: ReconnectPolicy,
    ) -> Self {
        Self::with_backend(
            target_name,
            write_uuid,
            notify_uuid,
            policy,
            default_ble_backend(),
        )
    }

    fn set_status(&self, new_status: LinkStatus) {
        let mut guard = self.status.write().unwrap_or_else(|e| {
            tracing::error!(device = %self.name, "BLE status lock poisoned, recovering");
            e.into_inner()
        });
        *guard = new_status;
    }

    fn with_backend(
        target_name: impl Into<String>,
        write_uuid: Uuid,
        notify_uuid: Uuid,
        policy: ReconnectPolicy,
        backend: Arc<dyn BleBackend>,
    ) -> Self {
        let name_str = target_name.into();
        Self {
            name: format!("BLE:{name_str}"),
            target_name: name_str,
            target_address: None,
            write_uuid,
            notify_uuid,
            policy,
            chunk_size: DEFAULT_BLE_CHUNK_SIZE,
            backend,
            status: RwLock::new(LinkStatus::Disconnected),
            closed: AtomicBool::new(false),
            close_token: std::sync::Mutex::new(CancelToken::new()),
            inner: Arc::new(Mutex::new(None)),
        }
    }

    /// Configures the GATT write chunk size in bytes (minimum `1`, default `18`).
    #[must_use]
    pub fn with_chunk_size(mut self, chunk_size: usize) -> Self {
        self.chunk_size = chunk_size.max(1);
        self
    }

    /// Constructs a BLE link with [`ReconnectPolicy::ble_default`].
    #[must_use]
    pub fn with_default_policy(
        target_name: impl Into<String>,
        write_uuid: Uuid,
        notify_uuid: Uuid,
    ) -> Self {
        Self::new(
            target_name,
            write_uuid,
            notify_uuid,
            ReconnectPolicy::ble_default(),
        )
    }

    /// Configures an optional BLE peripheral hardware/MAC address for disambiguation.
    #[must_use]
    pub fn with_target_address(mut self, target_address: Option<String>) -> Self {
        let normalized = target_address.filter(|a| !a.is_empty());
        if self.target_name.is_empty()
            && let Some(ref addr) = normalized
        {
            self.name = format!("BLE:{addr}");
        }
        self.target_address = normalized;
        self
    }
}

#[async_trait]
impl DeviceLink for BleLink {
    fn address_name(&self) -> &str {
        &self.name
    }

    async fn close(&self) -> Result<(), LinkError> {
        self.closed.store(true, Ordering::Release);
        self.current_close_token().cancel();
        let inner = self.inner.lock().await.take();

        if let Some(inner) = inner {
            inner.peripheral.disconnect().await;
        }
        self.set_status(LinkStatus::Disconnected);
        tracing::debug!(device = %self.name, "Closed BLE link");
        Ok(())
    }

    async fn reconnect(&self, cancel: &CancelToken) -> Result<(), LinkError> {
        let close_tok = self.current_close_token();
        let start_time = Instant::now();
        let mut attempt = 0;

        // INVARIANT: Tear down the stale peripheral handle BEFORE scanning/reconnecting so
        // (a) GATT-connected peripherals resume BLE advertising, and (b) disconnecting the
        // old OS/BlueZ D-Bus proxy never tears down the newly established connection.
        self.disconnect_existing().await;

        loop {
            if self.closed.load(Ordering::Acquire) || close_tok.is_cancelled() {
                self.set_status(LinkStatus::Disconnected);
                return Err(LinkError::Disconnected("BLE link closed".into()));
            }
            if cancel.is_cancelled() {
                self.set_status(LinkStatus::Disconnected);
                return Err(LinkError::Disconnected("BLE reconnect cancelled".into()));
            }

            let elapsed = start_time.elapsed();
            let Some(delay) = self.policy.next_attempt(attempt, elapsed) else {
                self.set_status(LinkStatus::Disconnected);
                return Err(LinkError::Disconnected(format!(
                    "BLE reconnect exhausted policy limits after {attempt} attempts ({elapsed:?})"
                )));
            };

            self.set_status(LinkStatus::Reconnecting {
                attempt,
                next_retry: delay,
            });
            tracing::debug!(
                device = %self.name,
                attempt,
                delay_ms = delay.as_millis() as u64,
                "Waiting before BLE reconnect attempt"
            );

            tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    self.set_status(LinkStatus::Disconnected);
                    return Err(LinkError::Disconnected("BLE reconnect cancelled".into()));
                }
                () = close_tok.cancelled() => {
                    self.set_status(LinkStatus::Disconnected);
                    return Err(LinkError::Disconnected("BLE link closed".into()));
                }
                () = tokio::time::sleep(delay) => {}
            }

            if self.closed.load(Ordering::Acquire) || close_tok.is_cancelled() {
                self.set_status(LinkStatus::Disconnected);
                return Err(LinkError::Disconnected("BLE link closed".into()));
            }

            // Combine caller cancel and close token so `close()` also aborts in-flight scans.
            // Wrapped in `AbortOnDrop` so dropping/cancelling `reconnect()` never leaks the task.
            let attempt_cancel = cancel.child();
            let attempt_cancel_for_close = attempt_cancel.clone();
            let close_tok_watcher = close_tok.clone();
            let close_bridge = AbortOnDrop(tokio::spawn(async move {
                close_tok_watcher.cancelled().await;
                attempt_cancel_for_close.cancel();
            }));

            let connect_res = self.connect_internal(Some(&attempt_cancel)).await;
            drop(close_bridge);

            match connect_res {
                Ok(new_inner) => {
                    let old = {
                        let mut guard = self.inner.lock().await;
                        if self.closed.load(Ordering::Acquire) || close_tok.is_cancelled() {
                            drop(guard);
                            new_inner.peripheral.disconnect().await;
                            self.set_status(LinkStatus::Disconnected);
                            return Err(LinkError::Disconnected("BLE link closed".into()));
                        }
                        self.set_status(LinkStatus::Connected);
                        guard.replace(new_inner)
                    };
                    if let Some(old_inner) = old {
                        old_inner.peripheral.disconnect().await;
                    }
                    tracing::info!(device = %self.name, attempt, "Reconnected BLE link");
                    return Ok(());
                }
                Err(_) if cancel.is_cancelled() => {
                    self.set_status(LinkStatus::Disconnected);
                    return Err(LinkError::Disconnected("BLE reconnect cancelled".into()));
                }
                Err(_) if self.closed.load(Ordering::Acquire) || close_tok.is_cancelled() => {
                    self.set_status(LinkStatus::Disconnected);
                    return Err(LinkError::Disconnected("BLE link closed".into()));
                }
                Err(e) if e.is_recoverable() || matches!(e, LinkError::NotFound(_)) => {
                    tracing::debug!(
                        device = %self.name,
                        attempt,
                        error = %e,
                        "BLE reconnect attempt failed with retryable error"
                    );
                    attempt += 1;
                    continue;
                }
                Err(fatal) => {
                    tracing::warn!(
                        device = %self.name,
                        attempt,
                        error = %fatal,
                        "BLE reconnect aborted on fatal error"
                    );
                    self.set_status(LinkStatus::Failed(fatal.to_string()));
                    return Err(fatal);
                }
            }
        }
    }

    fn reconnect_policy(&self) -> &ReconnectPolicy {
        &self.policy
    }

    async fn recv(&self, timeout: Duration) -> Result<Vec<u8>, LinkError> {
        let notify_rx = self
            .inner
            .lock()
            .await
            .as_ref()
            .map(|inner| Arc::clone(&inner.notify_rx))
            .ok_or_else(|| LinkError::Disconnected("BLE peripheral not connected".into()))?;

        let mut rx_guard = notify_rx.lock().await;
        let opt_pkt = tokio::time::timeout(timeout, rx_guard.recv()).await;
        drop(rx_guard);

        let opt_pkt = opt_pkt.map_err(|_| LinkError::Timeout(timeout))?;
        opt_pkt.map_or_else(
            || {
                self.set_status(LinkStatus::Disconnected);
                Err(LinkError::Disconnected(
                    "BLE notification stream closed".into(),
                ))
            },
            Ok,
        )
    }

    async fn send(&self, data: &[u8]) -> Result<(), LinkError> {
        let (peripheral, write_lock) = self
            .inner
            .lock()
            .await
            .as_ref()
            .map(|inner| (Arc::clone(&inner.peripheral), Arc::clone(&inner.write_lock)))
            .ok_or_else(|| LinkError::Disconnected("BLE peripheral not connected".into()))?;

        let _write_guard = write_lock.lock().await;
        for chunk in data.chunks(self.chunk_size) {
            if let Err(err) = peripheral.write_without_response(chunk).await {
                if matches!(err, LinkError::Disconnected(_)) {
                    self.set_status(LinkStatus::Disconnected);
                }
                return Err(err);
            }
        }

        Ok(())
    }

    fn status(&self) -> LinkStatus {
        self.status
            .read()
            .unwrap_or_else(|e| {
                tracing::error!(device = %self.name, "BLE status lock poisoned, recovering");
                e.into_inner()
            })
            .clone()
    }
}

#[cfg(not(target_os = "android"))]
#[cfg_attr(coverage_nightly, coverage(off))]
impl BtleplugBackend {
    async fn connect_with_cancel(
        target_name: &str,
        target_address: Option<&str>,
        write_uuid: Uuid,
        notify_uuid: Uuid,
        cancel: Option<&CancelToken>,
    ) -> Result<BleConnected, LinkError> {
        if cancel.is_some_and(CancelToken::is_cancelled) {
            return Err(LinkError::Disconnected("BLE connect cancelled".into()));
        }

        let manager = Manager::new()
            .await
            .map_err(|e| LinkError::Fatal(format!("BLE Manager initialization failed: {e}")))?;

        let adapters = manager
            .adapters()
            .await
            .map_err(|e| LinkError::Fatal(format!("failed to fetch BLE adapters: {e}")))?;

        let adapter = adapters
            .into_iter()
            .next()
            .ok_or_else(|| LinkError::Fatal("no Bluetooth adapters found on system".into()))?;

        adapter
            .start_scan(ScanFilter::default())
            .await
            .map_err(|e| LinkError::Transient(format!("BLE scan start failed: {e}")))?;
        let mut scan_guard = StopScanOnDrop(Some(adapter));
        let adapter_ref = scan_guard
            .0
            .as_ref()
            .expect("invariant: adapter just wrapped");

        let scan_result =
            Self::discover_peripheral(adapter_ref, target_name, target_address, cancel).await;
        let adapter = scan_guard.disarm().expect("invariant: adapter still held");
        // Always stop scanning regardless of success, timeout, error, or cancellation.
        if let Err(e) = adapter.stop_scan().await {
            tracing::debug!(target = %target_name, error = %e, "BLE stop_scan returned error");
        }
        #[cfg(target_os = "linux")]
        let direct_for_uuids =
            super::ble_linux_att::requires_direct_att_for_uuids(write_uuid, notify_uuid);

        #[cfg(target_os = "linux")]
        if matches!(scan_result, Err(LinkError::NotFound(_)))
            && !cancel.is_some_and(CancelToken::is_cancelled)
            && let Some(addr) = target_address.filter(|a| {
                !a.is_empty() && (direct_for_uuids || super::ble_linux_att::prefers_direct_att(a))
            })
        {
            tracing::debug!(
                target = %target_name,
                address = %addr,
                "Connecting directly via Linux L2CAP ATT channel after scan miss"
            );
            return super::ble_linux_att::connect_l2cap_att(
                addr,
                None,
                write_uuid,
                notify_uuid,
                BLE_CONNECT_TIMEOUT,
                cancel,
            )
            .await;
        }
        let peripheral = scan_result?;

        #[cfg(target_os = "linux")]
        let (resolved_addr, resolved_addr_type) =
            peripheral.properties().await.ok().flatten().map_or_else(
                || (target_address.unwrap_or_default().to_string(), None),
                |props| (props.address.to_string(), props.address_type),
            );

        #[cfg(target_os = "linux")]
        if !resolved_addr.is_empty()
            && (direct_for_uuids || super::ble_linux_att::prefers_direct_att(&resolved_addr))
        {
            tracing::info!(
                target = %target_name,
                address = %resolved_addr,
                "Connecting directly via Linux L2CAP ATT channel"
            );
            return super::ble_linux_att::connect_l2cap_att(
                &resolved_addr,
                resolved_addr_type,
                write_uuid,
                notify_uuid,
                BLE_CONNECT_TIMEOUT,
                cancel,
            )
            .await;
        }

        let cancel_wait = async {
            match cancel {
                Some(tok) => tok.cancelled().await,
                None => std::future::pending::<()>().await,
            }
        };
        let connect_and_setup = async {
            tracing::debug!(target = %target_name, "BLE peripheral discovered; connecting GATT");
            peripheral
                .connect()
                .await
                .map_err(|e| LinkError::Disconnected(format!("BLE connect failed: {e}")))?;
            tracing::debug!(target = %target_name, "BLE GATT connected; discovering services");
            Self::setup_characteristics(adapter, &peripheral, write_uuid, notify_uuid).await
        };

        let setup_res = tokio::select! {
            biased;
            () = cancel_wait => {
                drop(peripheral.disconnect().await);
                return Err(LinkError::Disconnected("BLE connect cancelled".into()));
            }
            res = tokio::time::timeout(BLE_CONNECT_TIMEOUT, connect_and_setup) => res,
        };

        let primary_err = match setup_res {
            Ok(Ok(connected)) => return Ok(connected),
            Ok(Err(err)) => {
                tracing::warn!(
                    target = %target_name,
                    error = %err,
                    "BLE setup failed after connect; disconnecting peripheral"
                );
                drop(peripheral.disconnect().await);
                err
            }
            Err(_) => {
                tracing::warn!(
                    target = %target_name,
                    timeout_ms = BLE_CONNECT_TIMEOUT.as_millis() as u64,
                    "BLE connect/setup timed out; disconnecting peripheral"
                );
                drop(peripheral.disconnect().await);
                LinkError::Timeout(BLE_CONNECT_TIMEOUT)
            }
        };

        #[cfg(target_os = "linux")]
        if primary_err.is_recoverable()
            && !cancel.is_some_and(CancelToken::is_cancelled)
            && !resolved_addr.is_empty()
        {
            tracing::info!(
                target = %target_name,
                address = %resolved_addr,
                primary_error = %primary_err,
                "BlueZ GATT setup failed; falling back to direct Linux L2CAP ATT channel"
            );
            let connected = super::ble_linux_att::connect_l2cap_att(
                &resolved_addr,
                resolved_addr_type,
                write_uuid,
                notify_uuid,
                BLE_CONNECT_TIMEOUT,
                cancel,
            )
            .await?;
            super::ble_linux_att::mark_prefers_direct_att(&resolved_addr);
            return Ok(connected);
        }

        Err(primary_err)
    }

    async fn discover_peripheral(
        adapter: &Adapter,
        target_name: &str,
        target_address: Option<&str>,
        cancel: Option<&CancelToken>,
    ) -> Result<Peripheral, LinkError> {
        let start_scan = Instant::now();

        while start_scan.elapsed() < BLE_SCAN_LIMIT {
            if cancel.is_some_and(CancelToken::is_cancelled) {
                return Err(LinkError::Disconnected("BLE scan cancelled".into()));
            }

            let peripherals = adapter
                .peripherals()
                .await
                .map_err(|e| LinkError::Transient(format!("failed to list peripherals: {e}")))?;

            let mut candidates: Vec<(Option<String>, String)> =
                Vec::with_capacity(peripherals.len());
            for p in &peripherals {
                let (name, addr) = p.properties().await.ok().flatten().map_or_else(
                    || (None, String::new()),
                    |props| (props.local_name, props.address.to_string()),
                );
                candidates.push((name, addr));
            }
            let cand_refs: Vec<(Option<&str>, &str)> = candidates
                .iter()
                .map(|(name, addr)| (name.as_deref(), addr.as_str()))
                .collect();
            if let Some(idx) =
                select_matching_peripheral_index(&cand_refs, target_name, target_address)
            {
                return Ok(peripherals.into_iter().nth(idx).expect("valid index"));
            }

            let sleep_fut = tokio::time::sleep(Duration::from_millis(200));
            if let Some(tok) = cancel {
                tokio::select! {
                    biased;
                    () = tok.cancelled() => {
                        return Err(LinkError::Disconnected("BLE scan cancelled".into()));
                    }
                    () = sleep_fut => {}
                }
            } else {
                sleep_fut.await;
            }
        }

        let target_desc = target_address.filter(|a| !a.is_empty()).map_or_else(
            || format!("{target_name:?}"),
            |a| format!("{target_name:?} ({a})"),
        );
        Err(LinkError::NotFound(format!(
            "BLE peripheral {target_desc} not found"
        )))
    }

    async fn setup_characteristics(
        adapter: Adapter,
        peripheral: &Peripheral,
        write_uuid: Uuid,
        notify_uuid: Uuid,
    ) -> Result<BleConnected, LinkError> {
        peripheral
            .discover_services()
            .await
            .map_err(|e| LinkError::Disconnected(format!("BLE service discovery failed: {e}")))?;
        tracing::debug!(
            write_uuid = %write_uuid,
            notify_uuid = %notify_uuid,
            "BLE services discovered; subscribing to notifications"
        );

        let chars = peripheral.characteristics();
        let discovered_uuids = || -> Vec<Uuid> { chars.iter().map(|c| c.uuid).collect() };
        let write_char = chars
            .iter()
            .find(|c| c.uuid == write_uuid)
            .cloned()
            .ok_or_else(|| {
                missing_characteristic_error("write", write_uuid, &discovered_uuids())
            })?;

        let notify_char = chars
            .iter()
            .find(|c| c.uuid == notify_uuid)
            .cloned()
            .ok_or_else(|| {
                missing_characteristic_error("notify", notify_uuid, &discovered_uuids())
            })?;

        peripheral.subscribe(&notify_char).await.map_err(|e| {
            LinkError::Disconnected(format!("failed to subscribe to notification: {e}"))
        })?;
        tracing::debug!(notify_uuid = %notify_uuid, "BLE notification subscription active");

        let mut stream = peripheral.notifications().await.map_err(|e| {
            LinkError::Disconnected(format!("failed to get notification stream: {e}"))
        })?;

        let (tx, rx) = mpsc::channel(128);

        let notify_task = tokio::spawn(async move {
            while let Some(data) = stream.next().await {
                if data.uuid == notify_uuid && tx.send(data.value).await.is_err() {
                    break;
                }
            }
        });

        Ok(BleConnected {
            peripheral: Arc::new(BtleplugPeripheral {
                _adapter: adapter,
                peripheral: peripheral.clone(),
                write_char,
                notify_task,
            }),
            notify_rx: rx,
        })
    }
}

#[cfg(not(target_os = "android"))]
#[cfg_attr(coverage_nightly, coverage(off))]
#[async_trait]
impl BleBackend for BtleplugBackend {
    async fn connect(
        &self,
        target_name: &str,
        write_uuid: Uuid,
        notify_uuid: Uuid,
    ) -> Result<BleConnected, LinkError> {
        Self::connect_with_cancel(target_name, None, write_uuid, notify_uuid, None).await
    }

    async fn connect_cancellable(
        &self,
        target_name: &str,
        write_uuid: Uuid,
        notify_uuid: Uuid,
        cancel: &CancelToken,
    ) -> Result<BleConnected, LinkError> {
        Self::connect_with_cancel(target_name, None, write_uuid, notify_uuid, Some(cancel)).await
    }

    async fn connect_cancellable_with_address(
        &self,
        target_name: &str,
        target_address: Option<&str>,
        write_uuid: Uuid,
        notify_uuid: Uuid,
        cancel: &CancelToken,
    ) -> Result<BleConnected, LinkError> {
        Self::connect_with_cancel(
            target_name,
            target_address,
            write_uuid,
            notify_uuid,
            Some(cancel),
        )
        .await
    }

    async fn connect_with_address(
        &self,
        target_name: &str,
        target_address: Option<&str>,
        write_uuid: Uuid,
        notify_uuid: Uuid,
    ) -> Result<BleConnected, LinkError> {
        Self::connect_with_cancel(target_name, target_address, write_uuid, notify_uuid, None).await
    }

    async fn scan(
        &self,
        duration: Duration,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<Vec<BleDeviceInfo>, String> {
        if *cancel.borrow() {
            return Ok(Vec::new());
        }

        let manager = Manager::new()
            .await
            .map_err(|e| format!("BLE manager init failed: {e}"))?;
        let adapters = manager
            .adapters()
            .await
            .map_err(|e| format!("Failed to list BLE adapters: {e}"))?;
        let adapter = adapters
            .into_iter()
            .next()
            .ok_or_else(|| "No Bluetooth adapter found".to_string())?;

        adapter
            .start_scan(ScanFilter::default())
            .await
            .map_err(|e| format!("BLE scan start failed: {e}"))?;
        let mut scan_guard = StopScanOnDrop(Some(adapter));

        let wait_cancel = async {
            if cancel.wait_for(|&v| v).await.is_err() {
                std::future::pending::<()>().await;
            }
        };
        let cancelled = tokio::select! {
            biased;
            () = wait_cancel => true,
            () = tokio::time::sleep(duration) => false,
        };

        let adapter = scan_guard.disarm().expect("invariant: adapter still held");
        drop(adapter.stop_scan().await);
        if cancelled {
            return Ok(Vec::new());
        }

        let peripherals = adapter
            .peripherals()
            .await
            .map_err(|e| format!("Failed to fetch BLE peripherals: {e}"))?;

        let mut out = Vec::with_capacity(peripherals.len());
        for p in peripherals {
            let Ok(Some(props)) = p.properties().await else {
                continue;
            };
            out.push(BleDeviceInfo {
                name: props.local_name,
                address: props.address.to_string(),
                rssi: props.rssi,
            });
        }

        Ok(out)
    }
}

#[cfg(not(target_os = "android"))]
#[cfg_attr(coverage_nightly, coverage(off))]
#[async_trait]
impl BlePeripheralHandle for BtleplugPeripheral {
    async fn disconnect(&self) {
        self.notify_task.abort();
        drop(self.peripheral.disconnect().await);
    }

    async fn write_without_response(&self, chunk: &[u8]) -> Result<(), LinkError> {
        self.peripheral
            .write(&self.write_char, chunk, WriteType::WithoutResponse)
            .await
            .map_err(|e| LinkError::Disconnected(format!("BLE write failed: {e}")))
    }
}

#[cfg(not(target_os = "android"))]
impl Drop for BtleplugPeripheral {
    fn drop(&mut self) {
        self.notify_task.abort();
    }
}

#[cfg(target_os = "android")]
#[async_trait]
impl BleBackend for RegisteredBleBackend {
    async fn connect(
        &self,
        target_name: &str,
        write_uuid: Uuid,
        notify_uuid: Uuid,
    ) -> Result<BleConnected, LinkError> {
        let backend = CUSTOM_BLE_BACKEND.get().ok_or_else(|| {
            LinkError::Fatal(
                "no BLE backend registered; call register_ble_backend at startup".into(),
            )
        })?;
        backend.connect(target_name, write_uuid, notify_uuid).await
    }

    async fn connect_cancellable(
        &self,
        target_name: &str,
        write_uuid: Uuid,
        notify_uuid: Uuid,
        cancel: &CancelToken,
    ) -> Result<BleConnected, LinkError> {
        let backend = CUSTOM_BLE_BACKEND.get().ok_or_else(|| {
            LinkError::Fatal(
                "no BLE backend registered; call register_ble_backend at startup".into(),
            )
        })?;
        backend
            .connect_cancellable(target_name, write_uuid, notify_uuid, cancel)
            .await
    }

    async fn connect_cancellable_with_address(
        &self,
        target_name: &str,
        target_address: Option<&str>,
        write_uuid: Uuid,
        notify_uuid: Uuid,
        cancel: &CancelToken,
    ) -> Result<BleConnected, LinkError> {
        let backend = CUSTOM_BLE_BACKEND.get().ok_or_else(|| {
            LinkError::Fatal(
                "no BLE backend registered; call register_ble_backend at startup".into(),
            )
        })?;
        backend
            .connect_cancellable_with_address(
                target_name,
                target_address,
                write_uuid,
                notify_uuid,
                cancel,
            )
            .await
    }

    async fn connect_with_address(
        &self,
        target_name: &str,
        target_address: Option<&str>,
        write_uuid: Uuid,
        notify_uuid: Uuid,
    ) -> Result<BleConnected, LinkError> {
        let backend = CUSTOM_BLE_BACKEND.get().ok_or_else(|| {
            LinkError::Fatal(
                "no BLE backend registered; call register_ble_backend at startup".into(),
            )
        })?;
        backend
            .connect_with_address(target_name, target_address, write_uuid, notify_uuid)
            .await
    }

    async fn scan(
        &self,
        duration: Duration,
        cancel: watch::Receiver<bool>,
    ) -> Result<Vec<BleDeviceInfo>, String> {
        let backend = CUSTOM_BLE_BACKEND.get().ok_or_else(|| {
            "no BLE backend registered; call register_ble_backend at startup".to_string()
        })?;
        backend.scan(duration, cancel).await
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex as StdMutex;

    use super::*;

    struct CancellableScanBackend {
        scan_started: Arc<tokio::sync::Notify>,
        scan_stopped: Arc<AtomicBool>,
    }

    struct MockBleBackend {
        results: StdMutex<VecDeque<MockConnectResult>>,
    }

    #[derive(Default)]
    struct MockBlePeripheral {
        chunks: StdMutex<Vec<Vec<u8>>>,
        write_error: StdMutex<Option<LinkError>>,
        disconnected: AtomicBool,
    }

    type MockConnectResult = Result<(Arc<MockBlePeripheral>, mpsc::Receiver<Vec<u8>>), LinkError>;

    #[tokio::test]
    async fn ble_reconnect_retries_not_found_and_stops_scan_on_cancel() {
        // 1. NotFound during reconnect is retried as transient until peripheral advertises;
        //    previous peripheral is disconnected when replaced.
        let old_peripheral = Arc::new(MockBlePeripheral::default());
        let new_peripheral = Arc::new(MockBlePeripheral::default());
        let (_tx1, rx1) = mpsc::channel(4);
        let (_tx2, rx2) = mpsc::channel(4);
        let backend = Arc::new(MockBleBackend {
            results: StdMutex::new(VecDeque::from([
                Ok((Arc::clone(&old_peripheral), rx1)),
                Err(LinkError::NotFound("peripheral not advertising yet".into())),
                Err(LinkError::NotFound("still booting".into())),
                Ok((Arc::clone(&new_peripheral), rx2)),
            ])),
        });
        let link = BleLink::with_backend(
            "RadiaCode-103",
            Uuid::nil(),
            Uuid::nil(),
            fast_policy(5),
            backend,
        );
        link.connect().await.unwrap();
        assert!(!old_peripheral.disconnected.load(Ordering::SeqCst));

        link.reconnect(&CancelToken::new())
            .await
            .expect("NotFound should be retried during reconnect");
        assert_eq!(link.status(), LinkStatus::Connected);
        assert!(
            old_peripheral.disconnected.load(Ordering::SeqCst),
            "old peripheral should be disconnected when replaced"
        );

        // 2. Cancelling mid-scan stops the scan cooperatively and exits promptly.
        let scan_started = Arc::new(tokio::sync::Notify::new());
        let scan_stopped = Arc::new(AtomicBool::new(false));
        let cancel_backend = Arc::new(CancellableScanBackend {
            scan_started: Arc::clone(&scan_started),
            scan_stopped: Arc::clone(&scan_stopped),
        });
        let scan_link = BleLink::with_backend(
            "RadiaCode-103",
            Uuid::nil(),
            Uuid::nil(),
            ReconnectPolicy::constant(Duration::ZERO).with_max_attempts(3),
            cancel_backend,
        );
        let cancel = CancelToken::new();
        let cancel_clone = cancel.clone();
        let started_waiter = Arc::clone(&scan_started);
        tokio::spawn(async move {
            started_waiter.notified().await;
            cancel_clone.cancel();
        });
        let res = tokio::time::timeout(Duration::from_millis(250), scan_link.reconnect(&cancel))
            .await
            .expect("reconnect should abort promptly on cancel during scan");
        assert!(matches!(res, Err(LinkError::Disconnected(_))));
        assert!(
            scan_stopped.load(Ordering::SeqCst),
            "backend scan cleanup must run on cancel"
        );
        assert_eq!(scan_link.status(), LinkStatus::Disconnected);

        // 3. Reconnect after close() returns Disconnected immediately.
        scan_link.close().await.unwrap();
        let closed_res = scan_link.reconnect(&CancelToken::new()).await;
        assert!(matches!(closed_res, Err(LinkError::Disconnected(_))));
    }

    fn fast_policy(max_attempts: u32) -> ReconnectPolicy {
        ReconnectPolicy::constant(Duration::from_millis(1)).with_max_attempts(max_attempts)
    }

    #[tokio::test]
    async fn test_ble_link_chunking_recv_retry_and_close() {
        let peripheral = Arc::new(MockBlePeripheral::default());
        let (tx, rx) = mpsc::channel(8);

        let backend = Arc::new(MockBleBackend {
            results: StdMutex::new(VecDeque::from([
                Err(LinkError::Transient("scan busy".into())),
                Ok((Arc::clone(&peripheral), rx)),
            ])),
        });

        let link = BleLink::with_backend(
            "RadiaCode-102",
            Uuid::nil(),
            Uuid::nil(),
            fast_policy(3),
            backend,
        );

        assert_eq!(link.address_name(), "BLE:RadiaCode-102");
        assert_eq!(link.status(), LinkStatus::Disconnected);
        assert_eq!(link.reconnect_policy(), &fast_policy(3));

        // Disconnected send/recv fail
        assert!(matches!(
            link.send(b"abc").await,
            Err(LinkError::Disconnected(_))
        ));
        assert!(matches!(
            link.recv(Duration::from_millis(10)).await,
            Err(LinkError::Disconnected(_))
        ));

        // Reconnect retries transient failure and succeeds
        link.reconnect(&CancelToken::new()).await.unwrap();
        assert_eq!(link.status(), LinkStatus::Connected);

        // Send >18 bytes -> splits into 18-byte BLE GATT chunks
        let payload: Vec<u8> = (0..40).collect();
        link.send(&payload).await.unwrap();
        let chunks = peripheral.chunks.lock().unwrap().clone();
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].len(), 18);
        assert_eq!(chunks[1].len(), 18);
        assert_eq!(chunks[2].len(), 4);

        // Recv notification, timeout, and closed stream
        tx.send(vec![9, 8, 7]).await.unwrap();
        assert_eq!(
            link.recv(Duration::from_millis(50)).await.unwrap(),
            vec![9, 8, 7]
        );
        assert!(matches!(
            link.recv(Duration::from_millis(10)).await,
            Err(LinkError::Timeout(_))
        ));
        drop(tx);
        assert!(matches!(
            link.recv(Duration::from_millis(50)).await,
            Err(LinkError::Disconnected(_))
        ));

        // Write error propagates
        *peripheral.write_error.lock().unwrap() = Some(LinkError::Disconnected("gatt drop".into()));
        assert!(matches!(
            link.send(b"x").await,
            Err(LinkError::Disconnected(_))
        ));

        // Close disconnects peripheral
        link.close().await.unwrap();
        assert!(peripheral.disconnected.load(Ordering::SeqCst));
        assert_eq!(link.status(), LinkStatus::Disconnected);
    }

    #[tokio::test]
    async fn test_ble_link_forwards_target_address_on_connect_and_reconnect() {
        struct RecordingBackend {
            seen: StdMutex<Vec<(String, Option<String>)>>,
        }

        #[async_trait]
        impl BleBackend for RecordingBackend {
            async fn connect(
                &self,
                _target_name: &str,
                _write_uuid: Uuid,
                _notify_uuid: Uuid,
            ) -> Result<BleConnected, LinkError> {
                Err(LinkError::NotFound("unused".into()))
            }

            async fn connect_with_address(
                &self,
                target_name: &str,
                target_address: Option<&str>,
                _write_uuid: Uuid,
                _notify_uuid: Uuid,
            ) -> Result<BleConnected, LinkError> {
                self.seen
                    .lock()
                    .unwrap()
                    .push((target_name.to_string(), target_address.map(str::to_string)));
                let (_tx, rx) = mpsc::channel(4);
                Ok(BleConnected {
                    peripheral: Arc::new(MockBlePeripheral::default()),
                    notify_rx: rx,
                })
            }

            async fn connect_cancellable_with_address(
                &self,
                target_name: &str,
                target_address: Option<&str>,
                write_uuid: Uuid,
                notify_uuid: Uuid,
                _cancel: &CancelToken,
            ) -> Result<BleConnected, LinkError> {
                self.connect_with_address(target_name, target_address, write_uuid, notify_uuid)
                    .await
            }
        }

        let backend = Arc::new(RecordingBackend {
            seen: StdMutex::new(Vec::new()),
        });
        let backend_concrete = Arc::clone(&backend);
        let link = BleLink::with_backend(
            "",
            Uuid::nil(),
            Uuid::nil(),
            fast_policy(2),
            backend_concrete,
        )
        .with_target_address(Some("AA:BB:CC:DD:EE:FF".into()));

        assert_eq!(link.address_name(), "BLE:AA:BB:CC:DD:EE:FF");
        link.connect().await.unwrap();
        link.reconnect(&CancelToken::new()).await.unwrap();

        let seen = backend.seen.lock().unwrap().clone();
        assert_eq!(
            seen,
            vec![
                (String::new(), Some("AA:BB:CC:DD:EE:FF".to_string())),
                (String::new(), Some("AA:BB:CC:DD:EE:FF".to_string())),
            ]
        );
    }

    #[tokio::test]
    async fn test_ble_link_reconnect_fatal_and_exhaustion() {
        // 1. Fatal error stops immediately and records Failed status
        let peripheral = Arc::new(MockBlePeripheral::default());
        let (_tx, rx) = mpsc::channel(4);
        let backend = Arc::new(MockBleBackend {
            results: StdMutex::new(VecDeque::from([
                Ok((Arc::clone(&peripheral), rx)),
                Err(LinkError::Fatal("no permissions".into())),
            ])),
        });

        let link =
            BleLink::with_backend("RaySID", Uuid::nil(), Uuid::nil(), fast_policy(3), backend);
        link.reconnect(&CancelToken::new()).await.unwrap();
        let fatal = link
            .reconnect(&CancelToken::new())
            .await
            .expect_err("expected Fatal");
        assert!(matches!(fatal, LinkError::Fatal(_)));
        assert!(matches!(link.status(), LinkStatus::Failed(_)));

        // 2. Policy exhaustion returns Disconnected
        let exhausted_backend = Arc::new(MockBleBackend {
            results: StdMutex::new(VecDeque::from([
                Err(LinkError::Transient("t1".into())),
                Err(LinkError::Transient("t2".into())),
            ])),
        });
        let exhausted_link = BleLink::with_backend(
            "RaySID",
            Uuid::nil(),
            Uuid::nil(),
            fast_policy(1),
            exhausted_backend,
        );
        let err = exhausted_link
            .reconnect(&CancelToken::new())
            .await
            .expect_err("expected Disconnected");
        assert!(matches!(err, LinkError::Disconnected(_)));
    }

    #[test]
    fn test_select_matching_peripheral_prefers_address_then_exact_name() {
        let candidates = [
            (Some("RadiaCode-102-extra"), "11:22:33:44:55:66"),
            (Some("RadiaCode-102"), "AA:BB:CC:DD:EE:01"),
            (Some("RadiaCode-102"), "AA:BB:CC:DD:EE:02"),
            (Some("Other"), "DE:AD:BE:EF:00:01"),
        ];
        // Address match takes priority over duplicate local_name (case-insensitive).
        assert_eq!(
            select_matching_peripheral_index(
                &candidates,
                "RadiaCode-102",
                Some("aa:bb:cc:dd:ee:02")
            ),
            Some(2)
        );
        // MAC-only targeting (empty target_name) matches by address and does not spuriously
        // match another peripheral when the requested address is absent.
        assert_eq!(
            select_matching_peripheral_index(&candidates, "", Some("DE:AD:BE:EF:00:01")),
            Some(3)
        );
        assert_eq!(
            select_matching_peripheral_index(&candidates, "", Some("FF:FF:FF:FF:FF:FF")),
            None
        );
        // Without address, exact local_name beats substring match.
        assert_eq!(
            select_matching_peripheral_index(&candidates, "RadiaCode-102", None),
            Some(1)
        );
        // Falls back to substring match when no exact match exists.
        assert_eq!(
            select_matching_peripheral_index(&candidates, "RadiaCode", None),
            Some(0)
        );
        assert_eq!(
            select_matching_peripheral_index(&candidates, "Missing", None),
            None
        );
    }

    #[tokio::test]
    async fn ble_reconnect_disconnects_previous_session_before_opening_new_one() {
        struct SharedOsDeviceBackend {
            os_connected: Arc<AtomicBool>,
            was_disconnected_before_connect: Arc<StdMutex<Vec<bool>>>,
        }

        struct SharedOsPeripheral {
            os_connected: Arc<AtomicBool>,
        }

        #[async_trait]
        impl BlePeripheralHandle for SharedOsPeripheral {
            async fn disconnect(&self) {
                self.os_connected.store(false, Ordering::SeqCst);
            }

            async fn write_without_response(&self, _chunk: &[u8]) -> Result<(), LinkError> {
                if !self.os_connected.load(Ordering::SeqCst) {
                    return Err(LinkError::Disconnected(
                        "BlueZ GattCharacteristic1 disconnected".into(),
                    ));
                }
                Ok(())
            }
        }

        #[async_trait]
        impl BleBackend for SharedOsDeviceBackend {
            async fn connect(
                &self,
                _target_name: &str,
                _write_uuid: Uuid,
                _notify_uuid: Uuid,
            ) -> Result<BleConnected, LinkError> {
                let was_disc = !self.os_connected.load(Ordering::SeqCst);
                self.was_disconnected_before_connect
                    .lock()
                    .unwrap()
                    .push(was_disc);
                self.os_connected.store(true, Ordering::SeqCst);
                let (_tx, rx) = mpsc::channel(4);
                Ok(BleConnected {
                    peripheral: Arc::new(SharedOsPeripheral {
                        os_connected: Arc::clone(&self.os_connected),
                    }),
                    notify_rx: rx,
                })
            }
        }

        let os_connected = Arc::new(AtomicBool::new(false));
        let history = Arc::new(StdMutex::new(Vec::new()));
        let backend = Arc::new(SharedOsDeviceBackend {
            os_connected: Arc::clone(&os_connected),
            was_disconnected_before_connect: Arc::clone(&history),
        });
        let link = BleLink::with_backend(
            "RadiaCode Zero#RC-410-000400",
            Uuid::nil(),
            Uuid::nil(),
            fast_policy(3),
            backend,
        );

        link.connect().await.unwrap();
        assert!(os_connected.load(Ordering::SeqCst));
        link.send(b"hello").await.unwrap();

        // Reconnect must tear down old handle BEFORE opening new handle on the same OS device,
        // so old.disconnect() never kills the newly connected BlueZ session.
        link.reconnect(&CancelToken::new()).await.unwrap();
        assert!(
            os_connected.load(Ordering::SeqCst),
            "OS BLE session must remain connected after reconnect()"
        );
        link.send(b"set_exchange")
            .await
            .expect("write immediately after reconnect must succeed");

        // Re-calling connect() must also disconnect first.
        link.connect().await.unwrap();
        assert!(os_connected.load(Ordering::SeqCst));
        assert_eq!(*history.lock().unwrap(), vec![true, true, true]);
    }

    #[tokio::test]
    async fn ble_send_serializes_multichunk_frames_and_updates_status_on_disconnect() {
        struct YieldingPeripheral {
            chunks: Arc<StdMutex<Vec<Vec<u8>>>>,
            fail_writes: AtomicBool,
        }

        #[async_trait]
        impl BlePeripheralHandle for YieldingPeripheral {
            async fn disconnect(&self) {}

            async fn write_without_response(&self, chunk: &[u8]) -> Result<(), LinkError> {
                if self.fail_writes.load(Ordering::SeqCst) {
                    return Err(LinkError::Disconnected("gatt write dropped".into()));
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
                self.chunks.lock().unwrap().push(chunk.to_vec());
                Ok(())
            }
        }

        struct SinglePeripheralBackend(
            Arc<YieldingPeripheral>,
            StdMutex<Option<mpsc::Receiver<Vec<u8>>>>,
        );

        #[async_trait]
        impl BleBackend for SinglePeripheralBackend {
            async fn connect(
                &self,
                _target_name: &str,
                _write_uuid: Uuid,
                _notify_uuid: Uuid,
            ) -> Result<BleConnected, LinkError> {
                let cloned = Arc::clone(&self.0);
                let peripheral: Arc<dyn BlePeripheralHandle> = cloned;
                Ok(BleConnected {
                    peripheral,
                    notify_rx: self.1.lock().unwrap().take().unwrap(),
                })
            }
        }

        let chunks = Arc::new(StdMutex::new(Vec::new()));
        let periph = Arc::new(YieldingPeripheral {
            chunks: Arc::clone(&chunks),
            fail_writes: AtomicBool::new(false),
        });
        let (tx, rx) = mpsc::channel(4);
        let link = Arc::new(
            BleLink::with_backend(
                "RaySID",
                Uuid::nil(),
                Uuid::nil(),
                fast_policy(2),
                Arc::new(SinglePeripheralBackend(
                    Arc::clone(&periph),
                    StdMutex::new(Some(rx)),
                )),
            )
            .with_chunk_size(4),
        );
        link.connect().await.unwrap();

        let l1 = Arc::clone(&link);
        let l2 = Arc::clone(&link);
        let (r1, r2) = tokio::join!(l1.send(&[1; 12]), l2.send(&[2; 12]));
        r1.unwrap();
        r2.unwrap();

        let recorded = chunks.lock().unwrap().clone();
        assert_eq!(recorded.len(), 6);
        let first_val = recorded[0][0];
        let second_val = if first_val == 1 { 2 } else { 1 };
        assert!(
            recorded[0..3]
                .iter()
                .all(|c| c.iter().all(|&b| b == first_val))
                && recorded[3..6]
                    .iter()
                    .all(|c| c.iter().all(|&b| b == second_val)),
            "multi-chunk GATT frames interleaved: {recorded:?}"
        );

        // Notification stream closure transitions status to Disconnected.
        drop(tx);
        assert!(matches!(
            link.recv(Duration::from_millis(20)).await,
            Err(LinkError::Disconnected(_))
        ));
        assert_eq!(link.status(), LinkStatus::Disconnected);
    }

    #[tokio::test]
    async fn ble_connect_observes_close_and_default_address_trait_prefers_address() {
        // 1. Default BleBackend::connect_with_address forwards non-empty target_address to connect().
        struct DefaultTraitBackend {
            seen_targets: StdMutex<Vec<String>>,
        }

        #[async_trait]
        impl BleBackend for DefaultTraitBackend {
            async fn connect(
                &self,
                target_name: &str,
                _write_uuid: Uuid,
                _notify_uuid: Uuid,
            ) -> Result<BleConnected, LinkError> {
                self.seen_targets
                    .lock()
                    .unwrap()
                    .push(target_name.to_string());
                let (_tx, rx) = mpsc::channel(2);
                Ok(BleConnected {
                    peripheral: Arc::new(MockBlePeripheral::default()),
                    notify_rx: rx,
                })
            }
        }

        let default_backend = Arc::new(DefaultTraitBackend {
            seen_targets: StdMutex::new(Vec::new()),
        });
        let cloned_backend = Arc::clone(&default_backend);
        let backend_dyn: Arc<dyn BleBackend> = cloned_backend;
        let link = BleLink::with_backend(
            "RadiaCode-103",
            Uuid::nil(),
            Uuid::nil(),
            fast_policy(1),
            backend_dyn,
        )
        .with_target_address(Some("52:43:19:A0:01:90".into()));
        link.connect().await.unwrap();
        assert_eq!(
            *default_backend.seen_targets.lock().unwrap(),
            vec!["52:43:19:A0:01:90".to_string()]
        );

        // 2. Calling close() during an in-flight connect() cancels the scan promptly.
        let scan_started = Arc::new(tokio::sync::Notify::new());
        let scan_stopped = Arc::new(AtomicBool::new(false));
        let cancel_backend = Arc::new(CancellableScanBackend {
            scan_started: Arc::clone(&scan_started),
            scan_stopped: Arc::clone(&scan_stopped),
        });
        let closing_link = Arc::new(BleLink::with_backend(
            "RadiaCode-103",
            Uuid::nil(),
            Uuid::nil(),
            fast_policy(1),
            cancel_backend,
        ));
        let link_for_close = Arc::clone(&closing_link);
        tokio::spawn(async move {
            scan_started.notified().await;
            link_for_close.close().await.unwrap();
        });
        let res = tokio::time::timeout(Duration::from_millis(250), closing_link.connect())
            .await
            .expect("connect() must observe close() cancellation");
        assert!(matches!(res, Err(LinkError::Disconnected(_))));
        assert!(scan_stopped.load(Ordering::SeqCst));
    }

    #[async_trait]
    impl BleBackend for CancellableScanBackend {
        async fn connect(
            &self,
            _target_name: &str,
            _write_uuid: Uuid,
            _notify_uuid: Uuid,
        ) -> Result<BleConnected, LinkError> {
            Err(LinkError::NotFound("unused".into()))
        }

        async fn connect_cancellable(
            &self,
            _target_name: &str,
            _write_uuid: Uuid,
            _notify_uuid: Uuid,
            cancel: &CancelToken,
        ) -> Result<BleConnected, LinkError> {
            self.scan_started.notify_one();
            cancel.cancelled().await;
            self.scan_stopped.store(true, Ordering::SeqCst);
            Err(LinkError::Disconnected("BLE scan cancelled".into()))
        }
    }

    #[async_trait]
    impl BleBackend for MockBleBackend {
        async fn connect(
            &self,
            _target_name: &str,
            _write_uuid: Uuid,
            _notify_uuid: Uuid,
        ) -> Result<BleConnected, LinkError> {
            let next = self
                .results
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| Err(LinkError::NotFound("no mock peripheral".into())));
            next.map(|(peripheral, notify_rx)| BleConnected {
                peripheral,
                notify_rx,
            })
        }
    }

    #[async_trait]
    impl BlePeripheralHandle for MockBlePeripheral {
        async fn disconnect(&self) {
            self.disconnected.store(true, Ordering::SeqCst);
        }

        async fn write_without_response(&self, chunk: &[u8]) -> Result<(), LinkError> {
            let err = self.write_error.lock().unwrap().clone();
            if let Some(err) = err {
                return Err(err);
            }
            self.chunks.lock().unwrap().push(chunk.to_vec());
            Ok(())
        }
    }

    #[test]
    fn test_missing_characteristic_error_empty_is_recoverable_nonempty_is_fatal() {
        let expected = Uuid::from_u128(0x4953_5343_8841_43f4_a8d4_ecbe_3472_9bb3);
        let empty_err = missing_characteristic_error("write", expected, &[]);
        assert!(matches!(empty_err, LinkError::Disconnected(_)));
        assert!(empty_err.is_recoverable());

        let other = Uuid::from_u128(0x0000_2a00_0000_1000_8000_0080_5f9b_34fb);
        let fatal_err = missing_characteristic_error("write", expected, &[other]);
        assert!(matches!(fatal_err, LinkError::Fatal(_)));
        assert!(!fatal_err.is_recoverable());
    }
}
