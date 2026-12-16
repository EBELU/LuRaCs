//! Bluetooth Low Energy (BLE) link implemented using native async `btleplug`.
//!
//! Applies composable reconnection policies (`ReconnectPolicy`) with backoff
//! and termination limits.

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

// NOTE: 18 bytes fits safely inside the BLE 4.0 default 23-byte ATT MTU (20-byte payload minus framing headroom).
const DEFAULT_BLE_CHUNK_SIZE: usize = 18;

/// Discovered BLE peripheral summary returned by [`BleBackend::scan`].
#[derive(Debug, Clone)]
pub struct BleDeviceInfo {
    /// Advertised local device name, if present in the advertisement packet.
    pub name: Option<String>,
    /// Platform-specific peripheral address (such as a MAC address or UUID).
    pub address: String,
    /// Received signal strength indicator in `dBm`, if reported by the adapter.
    pub rssi: Option<i16>,
}

/// Handle to an active BLE peripheral connection.
#[async_trait]
pub trait BlePeripheralHandle: Send + Sync {
    /// Writes a single GATT chunk without waiting for an application response.
    ///
    /// # Errors
    ///
    /// Returns [`LinkError`] if the peripheral is disconnected or the GATT
    /// write fails.
    async fn write_without_response(&self, chunk: &[u8]) -> Result<(), LinkError>;

    /// Disconnects the peripheral and stops any background notification tasks.
    async fn disconnect(&self);
}

/// Active BLE connection returned by [`BleBackend::connect`].
pub struct BleConnected {
    /// Connected peripheral handle used for outgoing GATT writes and teardown.
    pub peripheral: Arc<dyn BlePeripheralHandle>,
    /// Receiver channel delivering incoming GATT notification payloads.
    pub notify_rx: mpsc::Receiver<Vec<u8>>,
}

impl std::fmt::Debug for BleConnected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BleConnected").finish_non_exhaustive()
    }
}

/// Platform BLE backend responsible for scanning, connecting, and subscribing
/// to GATT notifications.
#[async_trait]
pub trait BleBackend: Send + Sync {
    /// Scans for `target_name`, connects, and subscribes to `notify_uuid`.
    ///
    /// # Errors
    ///
    /// Returns [`LinkError`] if no adapter is available, the peripheral is not
    /// found, or GATT service/characteristic setup fails.
    async fn connect(
        &self,
        target_name: &str,
        write_uuid: Uuid,
        notify_uuid: Uuid,
    ) -> Result<BleConnected, LinkError>;

    /// Connects while cooperatively observing `cancel`.
    ///
    /// Backends that support cooperative scan cancellation (such as the
    /// `btleplug` desktop backend) override this to stop BLE scanning cleanly
    /// before returning.
    ///
    /// # Errors
    ///
    /// Returns [`LinkError::Disconnected`] if cancelled, or propagates any
    /// connection error from [`Self::connect`].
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

    /// Connects to a peripheral using an optional hardware/MAC `target_address`
    /// alongside `target_name`.
    ///
    /// Backends that support address-based disambiguation override this to
    /// match `target_address` before falling back to `target_name`.
    ///
    /// # Errors
    ///
    /// Returns [`LinkError`] if discovery, connection, or GATT setup fails.
    async fn connect_with_address(
        &self,
        target_name: &str,
        target_address: Option<&str>,
        write_uuid: Uuid,
        notify_uuid: Uuid,
    ) -> Result<BleConnected, LinkError> {
        let target = if target_name.is_empty() {
            target_address.unwrap_or(target_name)
        } else {
            target_name
        };
        self.connect(target, write_uuid, notify_uuid).await
    }

    /// Connects with an optional hardware/MAC address while cooperatively
    /// observing `cancel`.
    ///
    /// # Errors
    ///
    /// Returns [`LinkError::Disconnected`] if cancelled, or another
    /// [`LinkError`] if discovery, connection, or GATT setup fails.
    async fn connect_cancellable_with_address(
        &self,
        target_name: &str,
        target_address: Option<&str>,
        write_uuid: Uuid,
        notify_uuid: Uuid,
        cancel: &CancelToken,
    ) -> Result<BleConnected, LinkError> {
        let target = if target_name.is_empty() {
            target_address.unwrap_or(target_name)
        } else {
            target_name
        };
        self.connect_cancellable(target, write_uuid, notify_uuid, cancel)
            .await
    }

    /// Scans for nearby BLE peripherals for up to `duration`, stopping early if
    /// `cancel` becomes `true`.
    ///
    /// # Errors
    ///
    /// Returns `Err(String)` if BLE scanning is unimplemented or the adapter
    /// fails to start/enumerate peripherals.
    async fn scan(
        &self,
        _duration: Duration,
        _cancel: watch::Receiver<bool>,
    ) -> Result<Vec<BleDeviceInfo>, String> {
        Err("BLE scanning not implemented by this backend".to_string())
    }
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

#[cfg(not(target_os = "android"))]
struct BtleplugPeripheral {
    _adapter: Adapter,
    peripheral: Peripheral,
    write_char: Characteristic,
    notify_task: tokio::task::JoinHandle<()>,
}

#[cfg(not(target_os = "android"))]
impl Drop for BtleplugPeripheral {
    fn drop(&mut self) {
        self.notify_task.abort();
    }
}

#[cfg(not(target_os = "android"))]
#[cfg_attr(coverage_nightly, coverage(off))]
#[async_trait]
impl BlePeripheralHandle for BtleplugPeripheral {
    async fn write_without_response(&self, chunk: &[u8]) -> Result<(), LinkError> {
        self.peripheral
            .write(&self.write_char, chunk, WriteType::WithoutResponse)
            .await
            .map_err(|e| LinkError::Disconnected(format!("BLE write failed: {e}")))
    }

    async fn disconnect(&self) {
        self.notify_task.abort();
        drop(self.peripheral.disconnect().await);
    }
}

#[cfg(not(target_os = "android"))]
struct BtleplugBackend;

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

        let scan_result =
            Self::discover_peripheral(&adapter, target_name, target_address, cancel).await;
        // INVARIANT: Always stop BLE scanning on every exit path so the adapter is not left scanning.
        if let Err(e) = adapter.stop_scan().await {
            tracing::debug!(target = %target_name, error = %e, "BLE stop_scan returned error");
        }
        let peripheral = scan_result?;

        peripheral
            .connect()
            .await
            .map_err(|e| LinkError::Disconnected(format!("BLE connect failed: {e}")))?;

        match Self::setup_characteristics(adapter, &peripheral, write_uuid, notify_uuid).await {
            Ok(connected) => Ok(connected),
            Err(err) => {
                tracing::warn!(
                    target = %target_name,
                    error = %err,
                    "BLE setup failed after connect; disconnecting peripheral"
                );
                drop(peripheral.disconnect().await);
                Err(err)
            }
        }
    }

    async fn discover_peripheral(
        adapter: &Adapter,
        target_name: &str,
        target_address: Option<&str>,
        cancel: Option<&CancelToken>,
    ) -> Result<Peripheral, LinkError> {
        let start_scan = Instant::now();
        let scan_limit = Duration::from_secs(3);

        while start_scan.elapsed() < scan_limit {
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

        let target_desc = target_address
            .filter(|a| !a.is_empty())
            .map_or_else(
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
            .map_err(|e| LinkError::Fatal(format!("BLE service discovery failed: {e}")))?;

        let chars = peripheral.characteristics();
        let write_char = chars
            .iter()
            .find(|c| c.uuid == write_uuid)
            .cloned()
            .ok_or_else(|| {
                LinkError::NotFound(format!("write characteristic {write_uuid} not found"))
            })?;

        let notify_char = chars
            .iter()
            .find(|c| c.uuid == notify_uuid)
            .cloned()
            .ok_or_else(|| {
                LinkError::NotFound(format!("notify characteristic {notify_uuid} not found"))
            })?;

        peripheral
            .subscribe(&notify_char)
            .await
            .map_err(|e| LinkError::Fatal(format!("failed to subscribe to notification: {e}")))?;

        let mut stream = peripheral
            .notifications()
            .await
            .map_err(|e| LinkError::Fatal(format!("failed to get notification stream: {e}")))?;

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

    async fn connect_with_address(
        &self,
        target_name: &str,
        target_address: Option<&str>,
        write_uuid: Uuid,
        notify_uuid: Uuid,
    ) -> Result<BleConnected, LinkError> {
        Self::connect_with_cancel(target_name, target_address, write_uuid, notify_uuid, None).await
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

        let wait_cancel = async {
            if cancel.wait_for(|&v| v).await.is_err() {
                // NOTE: Sender dropped without cancelling; pend so `select!` waits for the scan duration.
                std::future::pending::<()>().await;
            }
        };
        let cancelled = tokio::select! {
            biased;
            () = wait_cancel => true,
            () = tokio::time::sleep(duration) => false,
        };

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

static CUSTOM_BLE_BACKEND: OnceLock<Arc<dyn BleBackend>> = OnceLock::new();

/// Registers a custom platform [`BleBackend`] used by [`BleLink::new`] and
/// [`scan_ble_peripherals`].
pub fn register_ble_backend(backend: Arc<dyn BleBackend>) {
    if CUSTOM_BLE_BACKEND.set(backend).is_ok() {
        tracing::debug!("Registered custom BLE backend");
    }
}

#[cfg(target_os = "android")]
struct RegisteredBleBackend;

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

/// Scans for nearby BLE peripherals for `duration` using the active platform
/// [`BleBackend`], returning early with an empty list if `cancel` is triggered.
///
/// # Errors
///
/// Returns `Err(String)` if the BLE backend fails to initialize or scan.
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
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl BleLink {
    /// Constructs a new BLE link with a composable [`ReconnectPolicy`].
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

    /// Configures an optional BLE peripheral hardware/MAC address for
    /// disambiguation during discovery.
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

    /// Configures the GATT write chunk size in bytes (minimum `1`, default `18`).
    #[must_use]
    pub fn with_chunk_size(mut self, chunk_size: usize) -> Self {
        self.chunk_size = chunk_size.max(1);
        self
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

    fn set_status(&self, new_status: LinkStatus) {
        let mut guard = self.status.write().unwrap_or_else(|e| {
            tracing::error!(device = %self.name, "BLE status lock poisoned, recovering");
            e.into_inner()
        });
        *guard = new_status;
    }

    fn current_close_token(&self) -> CancelToken {
        self.close_token
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Connects immediately to the configured BLE peripheral.
    ///
    /// # Errors
    ///
    /// Returns [`LinkError`] if discovery, connection, or GATT characteristic
    /// setup fails, or if the link was concurrently closed.
    pub async fn connect(&self) -> Result<(), LinkError> {
        self.closed.store(false, Ordering::Release);
        {
            let mut guard = self
                .close_token
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *guard = CancelToken::new();
        }
        self.set_status(LinkStatus::Connecting);
        tracing::info!(device = %self.name, "Connecting BLE link");

        let new_inner = match self.connect_internal(None).await {
            Ok(inner) => inner,
            Err(err) => {
                self.set_status(LinkStatus::Disconnected);
                return Err(err);
            }
        };

        let old = {
            let mut guard = self.inner.lock().await;
            if self.closed.load(Ordering::Acquire) {
                drop(guard);
                new_inner.peripheral.disconnect().await;
                self.set_status(LinkStatus::Disconnected);
                return Err(LinkError::Disconnected("BLE link closed".into()));
            }
            self.set_status(LinkStatus::Connected);
            guard.replace(new_inner)
        };
        // INVARIANT: Disconnect the displaced peripheral after dropping `self.inner` so
        // concurrent I/O or `close()` cannot deadlock waiting on the mutex.
        if let Some(old_inner) = old {
            old_inner.peripheral.disconnect().await;
        }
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
            peripheral: connected.peripheral,
            notify_rx: Arc::new(Mutex::new(connected.notify_rx)),
        })
    }
}

#[async_trait]
impl DeviceLink for BleLink {
    fn address_name(&self) -> &str {
        &self.name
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

    fn reconnect_policy(&self) -> &ReconnectPolicy {
        &self.policy
    }

    async fn send(&self, data: &[u8]) -> Result<(), LinkError> {
        let peripheral = self
            .inner
            .lock()
            .await
            .as_ref()
            .map(|inner| Arc::clone(&inner.peripheral))
            .ok_or_else(|| LinkError::Disconnected("BLE peripheral not connected".into()))?;

        for chunk in data.chunks(self.chunk_size) {
            peripheral.write_without_response(chunk).await?;
        }

        Ok(())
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
        opt_pkt.ok_or_else(|| LinkError::Disconnected("BLE notification stream closed".into()))
    }

    async fn reconnect(&self, cancel: &CancelToken) -> Result<(), LinkError> {
        let close_tok = self.current_close_token();
        let start_time = Instant::now();
        let mut attempt = 0;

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

            // NOTE: Bridge `close_tok` into `attempt_cancel` so `close()` aborts in-flight scans;
            // `AbortOnDrop` ensures the bridge task never leaks if `reconnect()` is dropped.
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
                // NOTE: Treat `NotFound` as retryable during reconnect because a rebooting
                // peripheral may not resume advertising immediately.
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
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex as StdMutex;

    use super::*;

    #[derive(Default)]
    struct MockBlePeripheral {
        chunks: StdMutex<Vec<Vec<u8>>>,
        write_error: StdMutex<Option<LinkError>>,
        disconnected: AtomicBool,
    }

    #[async_trait]
    impl BlePeripheralHandle for MockBlePeripheral {
        async fn write_without_response(&self, chunk: &[u8]) -> Result<(), LinkError> {
            let err = self.write_error.lock().unwrap().clone();
            if let Some(err) = err {
                return Err(err);
            }
            self.chunks.lock().unwrap().push(chunk.to_vec());
            Ok(())
        }

        async fn disconnect(&self) {
            self.disconnected.store(true, Ordering::SeqCst);
        }
    }

    type MockConnectResult = Result<(Arc<MockBlePeripheral>, mpsc::Receiver<Vec<u8>>), LinkError>;

    struct MockBleBackend {
        results: StdMutex<VecDeque<MockConnectResult>>,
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

    struct CancellableScanBackend {
        scan_started: Arc<tokio::sync::Notify>,
        scan_stopped: Arc<AtomicBool>,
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

    fn fast_policy(max_attempts: u32) -> ReconnectPolicy {
        ReconnectPolicy::constant(Duration::from_millis(1)).with_max_attempts(max_attempts)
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
}
