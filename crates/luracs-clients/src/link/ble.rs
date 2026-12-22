//! Native async Bluetooth Low Energy (BLE) GATT transport link backed by `btleplug`.
//!
//! Supports pluggable platform backends ([`BleBackend`]), MTU-safe write chunking,
//! and composable [`ReconnectPolicy`] backoff with cooperative cancellation.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
#[cfg(not(target_os = "android"))]
use btleplug::api::{
    Central as _, Characteristic, Manager as _, Peripheral as _, ScanFilter, WriteType,
};
#[cfg(not(target_os = "android"))]
use btleplug::platform::{Adapter, Manager, Peripheral};
#[cfg(not(target_os = "android"))]
use futures_util::StreamExt as _;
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
            .filter(|addr| !addr.is_empty())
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
            .filter(|addr| !addr.is_empty())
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
        Err("BLE scanning not implemented by this backend".to_owned())
    }
}

/// Active BLE connection returned by [`BleBackend::connect`].
pub struct BleConnected {
    /// Channel receiving raw GATT notification payloads.
    pub notify_rx: mpsc::Receiver<Vec<u8>>,
    /// Connected peripheral handle for GATT writes and disconnect.
    pub peripheral: Arc<dyn BlePeripheralHandle>,
}

/// Discovered BLE peripheral summary returned by [`BleBackend::scan`].
#[derive(Debug, Clone)]
pub struct BleDeviceInfo {
    /// Platform-specific BLE address (MAC or UUID string).
    pub address: String,
    /// Advertised local name, if present in the advertisement packet.
    pub name: Option<String>,
    /// Received signal strength indicator in `dBm`, if reported.
    pub rssi: Option<i16>,
}

/// Native async Bluetooth Low Energy (BLE) transport link.
pub struct BleLink {
    backend: Arc<dyn BleBackend>,
    chunk_size: usize,
    close_token: std::sync::Mutex<CancelToken>,
    closed: AtomicBool,
    inner: Arc<Mutex<Option<BleLinkInner>>>,
    name: String,
    notify_uuid: Uuid,
    policy: ReconnectPolicy,
    status: RwLock<LinkStatus>,
    target_address: Option<String>,
    target_name: String,
    write_uuid: Uuid,
}

struct BleLinkInner {
    notify_rx: Arc<Mutex<mpsc::Receiver<Vec<u8>>>>,
    peripheral: Arc<dyn BlePeripheralHandle>,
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
    notify_task: tokio::task::JoinHandle<()>,
    peripheral: Peripheral,
    write_char: Characteristic,
}

#[cfg(target_os = "android")]
struct RegisteredBleBackend;

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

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

impl fmt::Debug for BleConnected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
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

        self.install_connected_inner(new_inner, &close_tok).await?;
        tracing::info!(device = %self.name, "Connected BLE link");
        Ok(())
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
            notify_rx: Arc::new(Mutex::new(connected.notify_rx)),
            peripheral: connected.peripheral,
            write_lock: Arc::new(Mutex::new(())),
        })
    }

    fn current_close_token(&self) -> CancelToken {
        self.close_token
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    async fn disconnect_existing(&self) {
        let old = self.inner.lock().await.take();
        if let Some(old_inner) = old {
            old_inner.peripheral.disconnect().await;
        }
    }

    async fn install_connected_inner(
        &self,
        new_inner: BleLinkInner,
        close_tok: &CancelToken,
    ) -> Result<(), LinkError> {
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
        Ok(())
    }

    /// Constructs a new BLE link with an explicit [`ReconnectPolicy`].
    #[must_use]
    pub fn new<S: Into<String>>(
        target_name: S,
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
        let mut guard = self.status.write().unwrap_or_else(|err| {
            tracing::error!(device = %self.name, "BLE status lock poisoned, recovering");
            err.into_inner()
        });
        *guard = new_status;
    }

    async fn wait_reconnect_delay(
        &self,
        attempt: u32,
        elapsed: Duration,
        cancel: &CancelToken,
        close_tok: &CancelToken,
    ) -> Result<(), LinkError> {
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
            delay_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
            "Waiting before BLE reconnect attempt"
        );

        tokio::select! {
            biased;
            () = cancel.cancelled() => {
                self.set_status(LinkStatus::Disconnected);
                Err(LinkError::Disconnected("BLE reconnect cancelled".into()))
            }
            () = close_tok.cancelled() => {
                self.set_status(LinkStatus::Disconnected);
                Err(LinkError::Disconnected("BLE link closed".into()))
            }
            () = tokio::time::sleep(delay) => Ok(()),
        }
    }

    fn with_backend<S: Into<String>>(
        target_name: S,
        write_uuid: Uuid,
        notify_uuid: Uuid,
        policy: ReconnectPolicy,
        backend: Arc<dyn BleBackend>,
    ) -> Self {
        let name_str = target_name.into();
        Self {
            backend,
            chunk_size: DEFAULT_BLE_CHUNK_SIZE,
            close_token: std::sync::Mutex::new(CancelToken::new()),
            closed: AtomicBool::new(false),
            inner: Arc::new(Mutex::new(None)),
            name: format!("BLE:{name_str}"),
            notify_uuid,
            policy,
            status: RwLock::new(LinkStatus::Disconnected),
            target_address: None,
            target_name: name_str,
            write_uuid,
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
    pub fn with_default_policy<S: Into<String>>(
        target_name: S,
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
        let normalized = target_address.filter(|addr| !addr.is_empty());
        if self.target_name.is_empty()
            && let Some(addr) = normalized.as_ref()
        {
            self.name = format!("BLE:{addr}");
        }
        self.target_address = normalized;
        self
    }
}

impl fmt::Debug for BleLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BleLink")
            .field("name", &self.name)
            .field("target_name", &self.target_name)
            .field("target_address", &self.target_address)
            .field("status", &self.status())
            .field("policy", &self.policy)
            .finish_non_exhaustive()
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

            self.wait_reconnect_delay(attempt, start_time.elapsed(), cancel, &close_tok)
                .await?;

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
                    self.install_connected_inner(new_inner, &close_tok).await?;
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
                Err(err) if err.is_recoverable() || matches!(err, LinkError::NotFound(_)) => {
                    tracing::debug!(
                        device = %self.name,
                        attempt,
                        error = %err,
                        "BLE reconnect attempt failed with retryable error"
                    );
                    attempt = attempt.saturating_add(1);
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

        let opt_pkt = opt_pkt.map_err(|_elapsed| LinkError::Timeout(timeout))?;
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
            .unwrap_or_else(|err| {
                tracing::error!(device = %self.name, "BLE status lock poisoned, recovering");
                err.into_inner()
            })
            .clone()
    }
}

#[cfg(not(target_os = "android"))]
#[cfg_attr(coverage_nightly, coverage(off))]
impl BtleplugBackend {
    async fn acquire_adapter() -> Result<Adapter, LinkError> {
        let manager = Manager::new()
            .await
            .map_err(|err| LinkError::Fatal(format!("BLE Manager initialization failed: {err}")))?;

        let adapters = manager
            .adapters()
            .await
            .map_err(|err| LinkError::Fatal(format!("failed to fetch BLE adapters: {err}")))?;

        adapters
            .into_iter()
            .next()
            .ok_or_else(|| LinkError::Fatal("no Bluetooth adapters found on system".into()))
    }

    async fn connect_and_discover_gatt(
        adapter: Adapter,
        peripheral: &Peripheral,
        target_name: &str,
        write_uuid: Uuid,
        notify_uuid: Uuid,
    ) -> Result<BleConnected, LinkError> {
        tracing::debug!(target = %target_name, "BLE peripheral discovered; connecting GATT");
        peripheral
            .connect()
            .await
            .map_err(|err| LinkError::Disconnected(format!("BLE connect failed: {err}")))?;
        tracing::debug!(target = %target_name, "BLE GATT connected; discovering services");
        Self::setup_characteristics(adapter, peripheral, write_uuid, notify_uuid).await
    }

    async fn connect_discovered_peripheral(
        adapter: Adapter,
        peripheral: &Peripheral,
        target_name: &str,
        target_address: Option<&str>,
        write_uuid: Uuid,
        notify_uuid: Uuid,
        cancel: Option<&CancelToken>,
    ) -> Result<BleConnected, LinkError> {
        #[cfg(target_os = "linux")]
        let (resolved_addr, resolved_addr_type) =
            peripheral.properties().await.ok().flatten().map_or_else(
                || (target_address.unwrap_or_default().to_owned(), None),
                |props| (props.address.to_string(), props.address_type),
            );
        #[cfg(not(target_os = "linux"))]
        let _ = target_address;

        #[cfg(target_os = "linux")]
        if !resolved_addr.is_empty()
            && (super::ble_linux_att::requires_direct_att_for_uuids(write_uuid, notify_uuid)
                || super::ble_linux_att::prefers_direct_att(&resolved_addr))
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

        let primary_err = match Self::run_gatt_setup(
            adapter,
            peripheral,
            target_name,
            write_uuid,
            notify_uuid,
            cancel,
        )
        .await
        {
            Ok(connected) => return Ok(connected),
            Err(err) => err,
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

        let initial_adapter = Self::acquire_adapter().await?;
        initial_adapter
            .start_scan(ScanFilter::default())
            .await
            .map_err(|err| LinkError::Transient(format!("BLE scan start failed: {err}")))?;
        let mut scan_guard = StopScanOnDrop(Some(initial_adapter));
        let Some(adapter_ref) = scan_guard.0.as_ref() else {
            return Err(LinkError::Fatal("BLE adapter missing during scan".into()));
        };

        let scan_result =
            Self::discover_peripheral(adapter_ref, target_name, target_address, cancel).await;
        let Some(adapter) = scan_guard.disarm() else {
            return Err(LinkError::Fatal("BLE adapter missing after scan".into()));
        };
        // Always stop scanning regardless of success, timeout, error, or cancellation.
        if let Err(err) = adapter.stop_scan().await {
            tracing::debug!(target = %target_name, error = %err, "BLE stop_scan returned error");
        }

        #[cfg(target_os = "linux")]
        if let Some(connected) = Self::try_direct_att_after_scan_miss(
            &scan_result,
            target_name,
            target_address,
            write_uuid,
            notify_uuid,
            cancel,
        )
        .await?
        {
            return Ok(connected);
        }
        let peripheral = scan_result?;

        Self::connect_discovered_peripheral(
            adapter,
            &peripheral,
            target_name,
            target_address,
            write_uuid,
            notify_uuid,
            cancel,
        )
        .await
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

            let peripherals = adapter.peripherals().await.map_err(|err| {
                LinkError::Transient(format!("failed to list peripherals: {err}"))
            })?;

            let mut candidates: Vec<(Option<String>, String)> =
                Vec::with_capacity(peripherals.len());
            for periph in &peripherals {
                let (name, addr) = periph.properties().await.ok().flatten().map_or_else(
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
                && let Some(selected) = peripherals.into_iter().nth(idx)
            {
                return Ok(selected);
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

        let target_desc = target_address.filter(|addr| !addr.is_empty()).map_or_else(
            || format!("{target_name:?}"),
            |addr| format!("{target_name:?} ({addr})"),
        );
        Err(LinkError::NotFound(format!(
            "BLE peripheral {target_desc} not found"
        )))
    }

    async fn finalize_gatt_setup(
        peripheral: &Peripheral,
        target_name: &str,
        setup_res: Result<Result<BleConnected, LinkError>, tokio::time::error::Elapsed>,
    ) -> Result<BleConnected, LinkError> {
        match setup_res {
            Ok(Ok(connected)) => Ok(connected),
            Ok(Err(err)) => {
                tracing::warn!(
                    target = %target_name,
                    error = %err,
                    "BLE setup failed after connect; disconnecting peripheral"
                );
                drop(peripheral.disconnect().await);
                Err(err)
            }
            Err(_) => {
                tracing::warn!(
                    target = %target_name,
                    timeout_ms = u64::try_from(BLE_CONNECT_TIMEOUT.as_millis()).unwrap_or(u64::MAX),
                    "BLE connect/setup timed out; disconnecting peripheral"
                );
                drop(peripheral.disconnect().await);
                Err(LinkError::Timeout(BLE_CONNECT_TIMEOUT))
            }
        }
    }

    async fn run_gatt_setup(
        adapter: Adapter,
        peripheral: &Peripheral,
        target_name: &str,
        write_uuid: Uuid,
        notify_uuid: Uuid,
        cancel: Option<&CancelToken>,
    ) -> Result<BleConnected, LinkError> {
        let cancel_wait = async {
            match cancel {
                Some(tok) => tok.cancelled().await,
                None => std::future::pending::<()>().await,
            }
        };
        let connect_and_setup = Self::connect_and_discover_gatt(
            adapter,
            peripheral,
            target_name,
            write_uuid,
            notify_uuid,
        );

        let setup_res = tokio::select! {
            biased;
            () = cancel_wait => {
                drop(peripheral.disconnect().await);
                return Err(LinkError::Disconnected("BLE connect cancelled".into()));
            }
            res = tokio::time::timeout(BLE_CONNECT_TIMEOUT, connect_and_setup) => res,
        };

        Self::finalize_gatt_setup(peripheral, target_name, setup_res).await
    }

    async fn setup_characteristics(
        adapter: Adapter,
        peripheral: &Peripheral,
        write_uuid: Uuid,
        notify_uuid: Uuid,
    ) -> Result<BleConnected, LinkError> {
        peripheral.discover_services().await.map_err(|err| {
            LinkError::Disconnected(format!("BLE service discovery failed: {err}"))
        })?;
        tracing::debug!(
            write_uuid = %write_uuid,
            notify_uuid = %notify_uuid,
            "BLE services discovered; subscribing to notifications"
        );

        let chars = peripheral.characteristics();
        let discovered_uuids = || -> Vec<Uuid> { chars.iter().map(|ch| ch.uuid).collect() };
        let write_char = chars
            .iter()
            .find(|ch| ch.uuid == write_uuid)
            .cloned()
            .ok_or_else(|| {
                missing_characteristic_error("write", write_uuid, &discovered_uuids())
            })?;

        let notify_char = chars
            .iter()
            .find(|ch| ch.uuid == notify_uuid)
            .cloned()
            .ok_or_else(|| {
                missing_characteristic_error("notify", notify_uuid, &discovered_uuids())
            })?;

        peripheral.subscribe(&notify_char).await.map_err(|err| {
            LinkError::Disconnected(format!("failed to subscribe to notification: {err}"))
        })?;
        tracing::debug!(notify_uuid = %notify_uuid, "BLE notification subscription active");

        let mut stream = peripheral.notifications().await.map_err(|err| {
            LinkError::Disconnected(format!("failed to get notification stream: {err}"))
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
            notify_rx: rx,
            peripheral: Arc::new(BtleplugPeripheral {
                _adapter: adapter,
                notify_task,
                peripheral: peripheral.clone(),
                write_char,
            }),
        })
    }

    #[cfg(target_os = "linux")]
    async fn try_direct_att_after_scan_miss(
        scan_result: &Result<Peripheral, LinkError>,
        target_name: &str,
        target_address: Option<&str>,
        write_uuid: Uuid,
        notify_uuid: Uuid,
        cancel: Option<&CancelToken>,
    ) -> Result<Option<BleConnected>, LinkError> {
        let direct_for_uuids =
            super::ble_linux_att::requires_direct_att_for_uuids(write_uuid, notify_uuid);
        if matches!(scan_result, Err(LinkError::NotFound(_)))
            && !cancel.is_some_and(CancelToken::is_cancelled)
            && let Some(addr) = target_address.filter(|addr| {
                !addr.is_empty()
                    && (direct_for_uuids || super::ble_linux_att::prefers_direct_att(addr))
            })
        {
            tracing::debug!(
                target = %target_name,
                address = %addr,
                "Connecting directly via Linux L2CAP ATT channel after scan miss"
            );
            let connected = super::ble_linux_att::connect_l2cap_att(
                addr,
                None,
                write_uuid,
                notify_uuid,
                BLE_CONNECT_TIMEOUT,
                cancel,
            )
            .await?;
            return Ok(Some(connected));
        }
        Ok(None)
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
            .map_err(|err| format!("BLE manager init failed: {err}"))?;
        let adapters = manager
            .adapters()
            .await
            .map_err(|err| format!("Failed to list BLE adapters: {err}"))?;
        let initial_adapter = adapters
            .into_iter()
            .next()
            .ok_or_else(|| "No Bluetooth adapter found".to_owned())?;

        initial_adapter
            .start_scan(ScanFilter::default())
            .await
            .map_err(|err| format!("BLE scan start failed: {err}"))?;
        let mut scan_guard = StopScanOnDrop(Some(initial_adapter));

        let wait_cancel = async {
            if cancel.wait_for(|&val| val).await.is_err() {
                std::future::pending::<()>().await;
            }
        };
        let cancelled = tokio::select! {
            biased;
            () = wait_cancel => true,
            () = tokio::time::sleep(duration) => false,
        };

        let Some(adapter) = scan_guard.disarm() else {
            return Err("BLE adapter missing after scan".to_owned());
        };
        drop(adapter.stop_scan().await);
        if cancelled {
            return Ok(Vec::new());
        }

        let peripherals = adapter
            .peripherals()
            .await
            .map_err(|err| format!("Failed to fetch BLE peripherals: {err}"))?;

        let mut out = Vec::with_capacity(peripherals.len());
        for periph in peripherals {
            let Ok(Some(props)) = periph.properties().await else {
                continue;
            };
            out.push(BleDeviceInfo {
                address: props.address.to_string(),
                name: props.local_name,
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
            .map_err(|err| LinkError::Disconnected(format!("BLE write failed: {err}")))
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
            "no BLE backend registered; call register_ble_backend at startup".to_owned()
        })?;
        backend.scan(duration, cancel).await
    }
}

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

fn log_scan_outcome(res: &Result<Vec<BleDeviceInfo>, String>) {
    match res {
        Ok(devs) => tracing::debug!(count = devs.len(), "BLE peripheral scan completed"),
        Err(err) => tracing::warn!(error = %err, "BLE peripheral scan failed"),
    }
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
        duration_ms = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX),
        "Starting BLE peripheral scan"
    );
    let res = default_ble_backend().scan(duration, cancel).await;
    log_scan_outcome(&res);
    res
}

/// Select the best peripheral index from discovered `(local_name, address)` pairs:
/// 1. Case-insensitive `target_address` match (when `Some` and non-empty),
/// 2. Exact `local_name` match (when `target_name` is non-empty),
/// 3. Substring `local_name` match (when `target_name` is non-empty).
#[cfg(any(not(target_os = "android"), test))]
#[must_use]
fn select_matching_peripheral_index(
    candidates: &[(Option<&str>, &str)],
    target_name: &str,
    target_address: Option<&str>,
) -> Option<usize> {
    if let Some(addr) = target_address.filter(|addr| !addr.is_empty())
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
        .position(|(name, _)| matches!(name, Some(local) if *local == target_name))
    {
        return Some(idx);
    }
    candidates
        .iter()
        .position(|(name, _)| matches!(name, Some(local) if local.contains(target_name)))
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
        disconnected: AtomicBool,
        write_error: StdMutex<Option<LinkError>>,
    }

    type MockConnectResult = Result<(Arc<MockBlePeripheral>, mpsc::Receiver<Vec<u8>>), LinkError>;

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
                notify_rx,
                peripheral,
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
                    .push(target_name.to_owned());
                let (_tx, rx) = mpsc::channel(2);
                Ok(BleConnected {
                    notify_rx: rx,
                    peripheral: Arc::new(MockBlePeripheral::default()),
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
        assert!(format!("{link:?}").contains("BleLink"));
        link.connect().await.unwrap();
        assert_eq!(
            *default_backend.seen_targets.lock().unwrap(),
            vec!["52:43:19:A0:01:90".to_owned()]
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

    #[tokio::test]
    async fn ble_device_info_and_pre_cancelled_scan() {
        let info = BleDeviceInfo {
            address: "AA:BB:CC:DD:EE:FF".to_owned(),
            name: Some("RadiaCode-103".to_owned()),
            rssi: Some(-60),
        };
        assert_eq!(info.address, "AA:BB:CC:DD:EE:FF");
        assert_eq!(info.name.as_deref(), Some("RadiaCode-103"));
        assert_eq!(info.rssi, Some(-60));

        let register_fn: fn(Arc<dyn BleBackend>) = register_ble_backend;
        assert!(size_of_val(&register_fn) > 0);

        let (_tx, rx) = watch::channel(true);
        let found = scan_ble_peripherals(Duration::from_millis(10), rx)
            .await
            .unwrap();
        assert!(found.is_empty());
    }

    #[tokio::test]
    async fn ble_link_chunking_recv_retry_and_close() {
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
        assert_eq!(
            chunks.iter().map(Vec::len).collect::<Vec<_>>(),
            vec![18, 18, 4]
        );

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
    async fn ble_link_forwards_target_address_on_connect_and_reconnect() {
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
                    .push((target_name.to_owned(), target_address.map(str::to_owned)));
                let (_tx, rx) = mpsc::channel(4);
                Ok(BleConnected {
                    notify_rx: rx,
                    peripheral: Arc::new(MockBlePeripheral::default()),
                })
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
                (String::new(), Some("AA:BB:CC:DD:EE:FF".to_owned())),
                (String::new(), Some("AA:BB:CC:DD:EE:FF".to_owned())),
            ]
        );
    }

    #[tokio::test]
    async fn ble_link_reconnect_fatal_and_exhaustion() {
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
                    notify_rx: rx,
                    peripheral: Arc::new(SharedOsPeripheral {
                        os_connected: Arc::clone(&self.os_connected),
                    }),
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
                    notify_rx: self.1.lock().unwrap().take().unwrap(),
                    peripheral,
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
        let first_val = recorded.first().and_then(|chunk| chunk.first()).copied();
        let second_val = if first_val == Some(1) { 2 } else { 1 };
        let (first_half, second_half) = recorded.split_at(3);
        assert!(
            first_half
                .iter()
                .all(|chunk| chunk.iter().all(|&byte| Some(byte) == first_val))
                && second_half
                    .iter()
                    .all(|chunk| chunk.iter().all(|&byte| byte == second_val)),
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

    fn fast_policy(max_attempts: u32) -> ReconnectPolicy {
        ReconnectPolicy::constant(Duration::from_millis(1)).with_max_attempts(max_attempts)
    }

    #[test]
    fn missing_characteristic_error_empty_is_recoverable_nonempty_is_fatal() {
        let expected = Uuid::from_u128(0x4953_5343_8841_43f4_a8d4_ecbe_3472_9bb3);
        let empty_err = missing_characteristic_error("write", expected, &[]);
        assert!(matches!(empty_err, LinkError::Disconnected(_)));
        assert!(empty_err.is_recoverable());

        let other = Uuid::from_u128(0x0000_2a00_0000_1000_8000_0080_5f9b_34fb);
        let fatal_err = missing_characteristic_error("write", expected, &[other]);
        assert!(matches!(fatal_err, LinkError::Fatal(_)));
        assert!(!fatal_err.is_recoverable());
    }

    #[test]
    fn select_matching_peripheral_prefers_address_then_exact_name() {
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
}
