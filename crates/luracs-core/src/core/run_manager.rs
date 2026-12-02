//! Orchestrates devices, spectrograms, GPS, and Bluetooth scanning.
//!
//! ## Threading model
//!
//! A single `tokio::runtime::Runtime` drives all async work (device poll
//! loops, BLE scans). The `App` owns `RunManager` and calls `poll()` once
//! per frame; `poll()` drains events from the async side, forwards them to
//! spectrograms, and returns the accumulated UI events.
//!
//! ```text
//! tokio::Runtime                        App::update (sync, per frame)
//! ───────────────                       ─────────────────────────────
//! Device poll loop ─┐
//!                   ├─► device_event_tx ──► RunManager::poll()
//! GPS polling ──────┘                              │
//!                                                  ├─► spectrograms
//!                                                  ├─► cps/dr buffers
//!                                                  └─► event_tx ──► App
//! ```
//!
//! ## Not ported
//!
//! - `device.use_gps` toggle when connecting a serial GPS: skipped since
//!   the `DeviceDriver` trait doesn't yet have a per-device flag.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

#[cfg(not(target_os = "android"))]
use btleplug::api::{Central, Manager as _, Peripheral as _, ScanFilter};
#[cfg(not(target_os = "android"))]
use btleplug::platform::Manager as BleManager;
use nusb::MaybeFuture;
use thiserror::Error;
use tokio::sync::{mpsc, watch};

use crate::core::events::{BleDeviceInfo, RunManagerEvent};
use crate::settings::Settings;
use crate::spectrogram::BoundedDeque;
use luracs_clients::{
    ConnectionType, DeviceAddress, DeviceCommand, DeviceError, DeviceEvent, DeviceHandle,
    DeviceInfo, DeviceKind, DeviceRunner, DeviceState, PollConfig, connect_device,
};
use luracs_clients::{Gps, GpsError};

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug, Error)]
pub enum RunManagerError {
    #[error("runtime initialization failed: {0}")]
    Runtime(String),
    #[error("device type {0:?} not registered")]
    UnknownDevice(String),
    #[error("device factory failed: {0}")]
    Factory(#[from] DeviceError),
    #[error("GPS error: {0}")]
    Gps(#[from] GpsError),
    #[error("bluetooth scanning not implemented")]
    BluetoothNotImplemented,
}

pub type Result<T> = std::result::Result<T, RunManagerError>;

// ---------------------------------------------------------------------------
// Public events (replace Qt signals)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct UsbDeviceInfo {
    pub vendor_id: u16,
    pub product_id: u16,
    pub bus: u8,
    pub address: u8,
}

// ---------------------------------------------------------------------------
// Shared state (async + sync)
// ---------------------------------------------------------------------------

struct DeviceEntry {
    info: DeviceInfo,
    handle: DeviceHandle,
    cps_buffer: BoundedDeque<f64>,
    dr_buffer: BoundedDeque<f64>,
}

pub struct RunManagerShared {
    handle: tokio::runtime::Handle,
    device_event_tx: mpsc::UnboundedSender<DeviceEvent>,
    event_tx: mpsc::UnboundedSender<RunManagerEvent>,

    /// Connected detectors (metadata, runner handle, and rolling CPS/DR buffers).
    devices: Mutex<HashMap<String, DeviceEntry>>,
    /// Address keys currently in the middle of `connect_device` to prevent duplicate opens.
    pending_adds: Mutex<HashSet<String>>,

    poll_config: Arc<RwLock<PollConfig>>,
    queue_len: usize,
}

impl RunManagerShared {
    fn emit(&self, ev: RunManagerEvent) {
        drop(self.event_tx.send(ev));
    }
}

// ---------------------------------------------------------------------------
// RunManager
// ---------------------------------------------------------------------------

pub struct RunManager {
    _runtime: tokio::runtime::Runtime,
    shared: Arc<RunManagerShared>,

    // ---- Sync-only state ------------------------------------------------
    device_event_rx: mpsc::UnboundedReceiver<DeviceEvent>,
    event_rx: mpsc::UnboundedReceiver<RunManagerEvent>,
    poll_start_time: Instant,

    has_gps: bool,
    gps: Option<Gps>,
}

impl RunManager {
    /// Construct a [`RunManager`] from application [`Settings`].
    pub fn from_settings(settings: &Settings) -> Result<Self> {
        let poll_config = PollConfig {
            update_loop_delay: settings.scanning.update_loop_delay_s,
            spectrum_update_delay: settings.scanning.spectrum_update_delay_s,
        };
        Self::new(settings.real_time.values_buffer_length, poll_config)
    }

    pub fn new(queue_len: usize, poll_config: PollConfig) -> Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|e| RunManagerError::Runtime(e.to_string()))?;

        let (device_tx, device_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::unbounded_channel();

        let shared = Arc::new(RunManagerShared {
            handle: runtime.handle().clone(),
            device_event_tx: device_tx,
            event_tx,
            devices: Mutex::new(HashMap::new()),
            pending_adds: Mutex::new(HashSet::new()),
            poll_config: Arc::new(RwLock::new(poll_config)),
            queue_len,
        });

        Ok(Self {
            _runtime: runtime,
            shared,
            device_event_rx: device_rx,
            event_rx,
            poll_start_time: Instant::now(),
            has_gps: false,
            gps: None,
        })
    }
    pub const fn shared(&self) -> &Arc<RunManagerShared> {
        &self.shared
    }
    pub fn runtime_handle(&self) -> &tokio::runtime::Handle {
        &self.shared.handle
    }
    /// Add the built-in mock BLE device (used by `--debug`).
    pub fn add_mock_device(&mut self) {
        self.add_device(
            DeviceAddress::Other("None".into()),
            DeviceKind::Mock,
            ConnectionType::Ble,
        );
    }
    /// Add a networked Detective-X device by IP/URL (used by `--network`).
    pub fn add_network_detective_x(&mut self, ip: &str) {
        let addr = DeviceAddress::from_network_str(ip);
        drop(self.add_device(addr, DeviceKind::DetectiveX, ConnectionType::Network));
    }
    pub fn get_device(&self, name: &str) -> Option<DeviceInfo> {
        self.shared
            .devices
            .lock()
            .unwrap()
            .get(name)
            .map(|e| e.info.clone())
    }
    pub fn send_device_command(&self, name: &str, cmd: DeviceCommand) {
        if let Some(entry) = self.shared.devices.lock().unwrap().get(name) {
            drop(entry.handle.try_send_command(cmd));
        }
    }
    pub fn list_devices(&self) -> Vec<String> {
        self.shared
            .devices
            .lock()
            .unwrap()
            .keys()
            .cloned()
            .collect()
    }
    pub fn set_poll_config(&self, cfg: PollConfig) {
        *self.shared.poll_config.write().unwrap() = cfg;
    }
    pub fn poll_config_get(&self) -> PollConfig {
        *self.shared.poll_config.read().unwrap()
    }
    /// Drain device and GPS events, update buffers, and return
    /// accumulated UI events. Call once per frame.
    pub fn poll(&mut self) -> Vec<RunManagerEvent> {
        // 1. GPS
        if let Some(gps) = self.gps.as_mut()
            && gps.poll()
        {
            let data = gps.data().clone();
            drop(self.shared.event_tx.send(RunManagerEvent::GpsUpdated(data)));
        }

        // 2. Device events
        loop {
            let ev = self.device_event_rx.try_recv();
            match ev {
                Ok(ev) => self.handle_device_event(ev),
                Err(_) => break,
            }
        }

        // 3. Drain the outbound queue
        let mut out = Vec::new();
        while let Ok(ev) = self.event_rx.try_recv() {
            out.push(ev);
        }
        out
    }
    /// Execute an [`AppCommand`](crate::core::AppCommand) targeting device orchestration.
    pub fn handle_command(&mut self, cmd: &crate::core::AppCommand) {
        use crate::core::AppCommand;
        match cmd {
            AppCommand::DisconnectDevice {
                name,
                remove_spectrum,
            } => {
                self.remove_device(name.clone(), *remove_spectrum);
            }
            AppCommand::StartAcquisitionAll => self.start_acquisition_all(),
            AppCommand::StopAcquisitionAll => self.stop_acquisition_all(),
            AppCommand::ResetAllSpectra => self.reset_all_spectra(),
            AppCommand::DisconnectAllDevices => self.remove_all_devices(),
            AppCommand::ConnectDevice {
                address,
                kind,
                connection,
            } => {
                drop(self.add_device(address.clone(), kind.clone(), *connection));
            }
            AppCommand::RetryBluetooth { name } => {
                if let Err(e) = self.connect_bluetooth_list(
                    std::slice::from_ref(name),
                    std::time::Duration::from_secs(5),
                ) {
                    tracing::warn!(name, error = %e, "Bluetooth reconnect failed");
                }
            }
            AppCommand::ConnectSerialGps { port, baud_rate } => {
                if let Err(e) = self.connect_serial_gps(port, *baud_rate) {
                    self.shared.emit(RunManagerEvent::GpsError {
                        title: "Serial GPS Error".into(),
                        message: format!("Failed to open {port} at {baud_rate} baud: {e}"),
                    });
                }
            }
            AppCommand::ConnectMockGps => {
                if let Err(e) = self.connect_mock_gps() {
                    self.shared.emit(RunManagerEvent::GpsError {
                        title: "Mock GPS Error".into(),
                        message: format!("Failed to start Mock GPS: {e}"),
                    });
                }
            }
            AppCommand::DisconnectGps => {
                self.set_gps(false);
            }
            _ => {}
        }
    }
    /// Fire-and-forget device addition. Returns the JoinHandle the caller
    /// may ignore.
    pub fn add_device(
        &self,
        address: DeviceAddress,
        kind: DeviceKind,
        conn_type: ConnectionType,
    ) -> tokio::task::JoinHandle<()> {
        let shared = Arc::clone(&self.shared);
        self.shared.handle.spawn(async move {
            add_device_async(shared, address, kind, conn_type).await;
        })
    }
    /// Fire-and-forget device removal.
    pub fn remove_device(&self, name: String, remove_spectrum: bool) {
        let shared = Arc::clone(&self.shared);
        self.shared.handle.spawn(async move {
            remove_device_async(shared, name, remove_spectrum).await;
        });
    }
    pub fn remove_all_devices(&self) {
        for name in self.list_devices() {
            self.remove_device(name, false);
        }
    }
    pub fn reset_all_spectra(&self) {
        let devices = self.shared.devices.lock().unwrap();
        for entry in devices.values() {
            drop(entry.handle.try_send_command(DeviceCommand::ResetSpectrum));
        }
    }
    pub fn start_acquisition_all(&self) {
        let devices = self.shared.devices.lock().unwrap();
        for entry in devices.values() {
            drop(
                entry
                    .handle
                    .try_send_command(DeviceCommand::StartAcquisition),
            );
        }
    }
    pub fn stop_acquisition_all(&self) {
        let devices = self.shared.devices.lock().unwrap();
        for entry in devices.values() {
            drop(
                entry
                    .handle
                    .try_send_command(DeviceCommand::StopAcquisition),
            );
        }
    }
    pub fn connect_serial_gps(&mut self, port: &str, baud_rate: u32) -> Result<()> {
        // (Follow-up: iterate devices and clear any `use_gps` flag when the
        // DeviceWrapper trait gains that method.)
        if let Some(mut gps) = self.gps.take() {
            gps.close();
        }
        let mut gps = Gps::new();
        gps.open(port, baud_rate)?;
        self.gps = Some(gps);
        self.has_gps = true;
        drop(
            self.shared
                .event_tx
                .send(RunManagerEvent::GpsConnection(true)),
        );
        Ok(())
    }
    pub fn connect_mock_gps(&mut self) -> Result<()> {
        self.connect_serial_gps("Mock", 9600)
    }
    pub const fn has_gps(&self) -> bool {
        self.has_gps
    }
    pub fn set_gps(&mut self, state: bool) {
        if self.has_gps
            && let Some(mut gps) = self.gps.take()
        {
            gps.close();
        }
        self.has_gps = state;
        drop(
            self.shared
                .event_tx
                .send(RunManagerEvent::GpsConnection(state)),
        );
    }
    /// Inject a GPS fix obtained from an external platform source (e.g. Android
    /// `LocationManager`), emitting `GpsConnection(true)` on first fix and
    /// `GpsUpdated(data)` into the standard `RunManager` event stream.
    pub fn push_external_gps_fix(&mut self, data: luracs_clients::GpsData) {
        if !self.has_gps {
            self.has_gps = true;
            drop(
                self.shared
                    .event_tx
                    .send(RunManagerEvent::GpsConnection(true)),
            );
        }
        drop(self.shared.event_tx.send(RunManagerEvent::GpsUpdated(data)));
    }
    #[cfg_attr(coverage_nightly, coverage(off))]
    pub fn find_bluetooth(&self, timeout: Duration) -> Result<()> {
        let shared = Arc::clone(&self.shared);
        self.shared.handle.spawn(async move {
            let (_cancel_tx, cancel_rx) = watch::channel(false);
            match scan_ble_peripherals(timeout, cancel_rx).await {
                Ok(devices) => shared.emit(RunManagerEvent::BluetoothFound(devices)),
                Err(err) => shared.emit(RunManagerEvent::BluetoothError(err)),
            }
        });
        Ok(())
    }
    #[cfg_attr(coverage_nightly, coverage(off))]
    pub fn connect_bluetooth_list(&self, targets: &[String], timeout: Duration) -> Result<()> {
        let shared = Arc::clone(&self.shared);
        let targets = targets.to_vec();
        self.shared.handle.spawn(async move {
            let (_cancel_tx, cancel_rx) = watch::channel(false);
            match scan_ble_peripherals(timeout, cancel_rx).await {
                Ok(devices) => {
                    for target in targets {
                        let lower_target = target.to_ascii_lowercase();
                        let matched = devices.iter().find(|d| {
                            d.address.eq_ignore_ascii_case(&target)
                                || d.name
                                    .as_deref()
                                    .is_some_and(|n| n.to_ascii_lowercase().contains(&lower_target))
                        });
                        let Some(dev) = matched else {
                            shared.emit(RunManagerEvent::BluetoothError(format!(
                                "Bluetooth device {target:?} not found"
                            )));
                            continue;
                        };
                        let dev_name = dev.name.as_deref().unwrap_or(&dev.address);
                        let kind = DeviceKind::from_name(dev_name);
                        add_device_async(
                            Arc::clone(&shared),
                            DeviceAddress::Other(dev.address.clone()),
                            kind,
                            ConnectionType::Ble,
                        )
                        .await;
                    }
                }
                Err(err) => shared.emit(RunManagerEvent::BluetoothError(err)),
            }
        });
        Ok(())
    }
    pub fn scan_all_usb(&self) -> Vec<UsbDeviceInfo> {
        #[cfg(not(target_os = "android"))]
        {
            let Ok(devices) = nusb::list_devices().wait() else {
                return Vec::new();
            };
            devices
                .map(|d| UsbDeviceInfo {
                    vendor_id: d.vendor_id(),
                    product_id: d.product_id(),
                    bus: d.busnum(),
                    address: d.device_address(),
                })
                .collect()
        }

        #[cfg(target_os = "android")]
        {
            Vec::new()
        }
    }
    pub fn shutdown(&mut self) {
        drop(self.shared.event_tx.send(RunManagerEvent::ShutdownStarted));

        // Remove all devices gracefully.
        let shared = Arc::clone(&self.shared);
        self._runtime.block_on(async move {
            let device_names: Vec<String> =
                shared.devices.lock().unwrap().keys().cloned().collect();
            let mut tasks = Vec::new();
            for name in device_names {
                let s = Arc::clone(&shared);
                tasks.push(tokio::spawn(async move {
                    remove_device_async(s, name, false).await;
                }));
            }
            for t in tasks {
                drop(t.await);
            }
        });

        if let Some(mut gps) = self.gps.take() {
            gps.close();
        }

        drop(self.shared.event_tx.send(RunManagerEvent::ShutdownFinished));
    }
    pub const fn poll_start_time(&self) -> Instant {
        self.poll_start_time
    }
    fn handle_device_event(&mut self, ev: DeviceEvent) {
        match ev {
            DeviceEvent::RealTimeUpdated { name, data } => {
                // Update CPS/DR buffers
                let (cps_vec, dr_vec) = {
                    let mut devices = self.shared.devices.lock().unwrap();
                    if let Some(entry) = devices.get_mut(&name) {
                        entry.cps_buffer.push(data.cps);
                        entry.dr_buffer.push(data.dr);
                        (entry.cps_buffer.to_vec(), entry.dr_buffer.to_vec())
                    } else {
                        (Vec::new(), Vec::new())
                    }
                };
                drop(
                    self.shared
                        .event_tx
                        .send(RunManagerEvent::RealTimeBuffersUpdated {
                            name: name.clone(),
                            cps: cps_vec,
                            dr: dr_vec,
                        }),
                );

                drop(
                    self.shared
                        .event_tx
                        .send(RunManagerEvent::RealTimeUpdated { name, data }),
                );
            }
            DeviceEvent::StatusUpdated { name, data } => {
                drop(
                    self.shared
                        .event_tx
                        .send(RunManagerEvent::StatusUpdated { name, data }),
                );
            }
            DeviceEvent::SpectrumUpdated { name, data } => {
                drop(
                    self.shared
                        .event_tx
                        .send(RunManagerEvent::SpectrumUpdated { name, data }),
                );
            }
            DeviceEvent::DeviceStateUpdated { name, state } => {
                drop(
                    self.shared
                        .event_tx
                        .send(RunManagerEvent::DeviceStateUpdated { name, state }),
                );
            }
            DeviceEvent::GpsUpdated { name, data } => {
                drop(
                    self.shared
                        .event_tx
                        .send(RunManagerEvent::DeviceGpsUpdated { name, data }),
                );
            }
            DeviceEvent::Reconnected { name } => {
                tracing::info!(device = %name, "device reconnected");
            }
            DeviceEvent::PollBehindSchedule { name, behind_secs } => {
                tracing::warn!(device = %name, behind_secs, "poll loop behind schedule");
            }
            DeviceEvent::PollFailed {
                name,
                state,
                reason,
            } => {
                drop(
                    self.shared
                        .event_tx
                        .send(RunManagerEvent::DeviceStateUpdated {
                            name: name.clone(),
                            state,
                        }),
                );
                drop(self.shared.event_tx.send(RunManagerEvent::DeviceError {
                    name,
                    error: reason,
                }));
            }
            DeviceEvent::TaskPanicked { name, reason } => {
                drop(
                    self.shared
                        .event_tx
                        .send(RunManagerEvent::DeviceStateUpdated {
                            name: name.clone(),
                            state: DeviceState::Error,
                        }),
                );
                drop(self.shared.event_tx.send(RunManagerEvent::DeviceError {
                    name,
                    error: reason,
                }));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Async device helpers
// ---------------------------------------------------------------------------

/// Scan for nearby BLE peripherals using `btleplug` for up to `duration` (or until `cancel`).
#[cfg(not(target_os = "android"))]
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn scan_ble_peripherals(
    duration: Duration,
    mut cancel: watch::Receiver<bool>,
) -> std::result::Result<Vec<BleDeviceInfo>, String> {
    let manager = BleManager::new()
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

    tokio::select! {
        () = tokio::time::sleep(duration) => {}
        _ = cancel.changed(), if !*cancel.borrow() => {
            drop(adapter.stop_scan().await);
            return Ok(Vec::new());
        }
    }

    drop(adapter.stop_scan().await);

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

/// Callback invoked on Android to scan for BLE peripherals via Kotlin `BluetoothLeScanner`.
#[cfg(target_os = "android")]
pub type AndroidBleScanner =
    Arc<dyn Fn(Duration) -> std::result::Result<Vec<BleDeviceInfo>, String> + Send + Sync>;

#[cfg(target_os = "android")]
static ANDROID_BLE_SCANNER: std::sync::OnceLock<AndroidBleScanner> = std::sync::OnceLock::new();

/// Register the Android BLE scanner callback used by `scan_ble_peripherals`.
#[cfg(target_os = "android")]
pub fn register_android_ble_scanner(scanner: AndroidBleScanner) {
    drop(ANDROID_BLE_SCANNER.set(scanner));
}

/// On Android, BLE scanning delegates to the registered Kotlin `BluetoothLeScanner` callback.
#[cfg(target_os = "android")]
pub async fn scan_ble_peripherals(
    duration: Duration,
    _cancel: watch::Receiver<bool>,
) -> std::result::Result<Vec<BleDeviceInfo>, String> {
    let scanner = ANDROID_BLE_SCANNER
        .get()
        .ok_or_else(|| {
            "Android BLE scanner not registered; call register_android_ble_scanner at startup"
                .to_string()
        })?
        .clone();

    tokio::task::spawn_blocking(move || scanner(duration))
        .await
        .map_err(|e| format!("Android BLE scan task failed: {e}"))?
}

async fn add_device_async(
    shared: Arc<RunManagerShared>,
    address: DeviceAddress,
    kind: DeviceKind,
    conn_type: ConnectionType,
) {
    let addr_key = address.display_name();
    {
        let devices = shared.devices.lock().unwrap();
        let mut pending = shared.pending_adds.lock().unwrap();
        if devices.contains_key(&addr_key) || !pending.insert(addr_key.clone()) {
            return;
        }
    }

    let connect_res = connect_device(address, kind, conn_type).await;
    shared.pending_adds.lock().unwrap().remove(&addr_key);

    let connected = match connect_res {
        Ok(c) => c,
        Err(e) => {
            shared.emit(RunManagerEvent::DeviceStateUpdated {
                name: addr_key.clone(),
                state: DeviceState::ConnectionFailed,
            });
            shared.emit(RunManagerEvent::DeviceError {
                name: addr_key,
                error: e.to_string(),
            });
            return;
        }
    };

    let info = connected.driver.info();
    let name = info.name.clone();
    let channels = info.channels;

    let dup_link = {
        let mut devices = shared.devices.lock().unwrap();
        if devices.contains_key(&name) {
            Some(connected.link)
        } else {
            shared.emit(RunManagerEvent::DeviceStateUpdated {
                name: name.clone(),
                state: DeviceState::Connecting,
            });
            shared.emit(RunManagerEvent::DeviceWrapped { name: name.clone() });

            let handle = DeviceRunner::spawn(
                connected.driver,
                connected.link,
                shared.device_event_tx.clone(),
                Arc::clone(&shared.poll_config),
            );

            devices.insert(
                name.clone(),
                DeviceEntry {
                    info,
                    handle,
                    cps_buffer: BoundedDeque::filled_nan(shared.queue_len),
                    dr_buffer: BoundedDeque::filled_nan(shared.queue_len),
                },
            );
            None
        }
    };
    if let Some(link) = dup_link {
        drop(link.close().await);
        return;
    }

    shared.emit(RunManagerEvent::DeviceConnected { name: name.clone() });
    shared.emit(RunManagerEvent::DeviceSpectrumRequested {
        device_name: name.clone(),
        channels,
        connection: name,
    });
}

async fn remove_device_async(shared: Arc<RunManagerShared>, name: String, remove_spectrum: bool) {
    let entry = shared.devices.lock().unwrap().remove(&name);
    let removed = entry.is_some();

    if removed {
        shared.emit(RunManagerEvent::DeviceStateUpdated {
            name: name.clone(),
            state: DeviceState::Stopping,
        });
    }

    if let Some(entry) = entry {
        entry.handle.shutdown().await;
    }

    if removed {
        shared.emit(RunManagerEvent::DeviceStateUpdated {
            name: name.clone(),
            state: DeviceState::Stopped,
        });
    }

    shared.emit(RunManagerEvent::DeviceRemoved { name: name.clone() });

    if remove_spectrum {
        shared.emit(RunManagerEvent::DeviceSpectrumRemovalRequested { name });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use luracs_clients::link::MockLink;
    use luracs_clients::{
        ConnectedDriver, DeviceDriver, WrappedRealTimePackage, WrappedSpectrumPackage,
        WrappedStatusPackage, register_driver,
    };

    struct TestDriver {
        info: DeviceInfo,
    }

    impl TestDriver {
        fn new(addr: DeviceAddress, conn: ConnectionType, model: &str) -> Self {
            let name = match addr {
                DeviceAddress::Other(s) | DeviceAddress::Ble { name: s } => s,
                DeviceAddress::Network { host, .. } => host,
                DeviceAddress::Usb { serial, .. } => serial.unwrap_or_else(|| model.to_string()),
            };
            Self {
                info: DeviceInfo {
                    name,
                    model: model.to_string(),
                    channels: 16,
                    connection_type: conn,
                    supported_settings: Vec::new(),
                },
            }
        }
    }

    #[async_trait::async_trait]
    impl DeviceDriver for TestDriver {
        fn info(&self) -> DeviceInfo {
            self.info.clone()
        }
        async fn read_realtime(&self) -> std::result::Result<WrappedRealTimePackage, DeviceError> {
            Ok(WrappedRealTimePackage {
                cps: 10.0,
                dr: 0.1,
                ..Default::default()
            })
        }
        async fn read_status(&self) -> std::result::Result<WrappedStatusPackage, DeviceError> {
            Ok(WrappedStatusPackage::default())
        }
        async fn read_spectrum(&self) -> std::result::Result<WrappedSpectrumPackage, DeviceError> {
            Ok(WrappedSpectrumPackage {
                y_axis: ndarray::Array1::zeros(self.info.channels),
                live_time: 1.0,
                ..Default::default()
            })
        }
    }

    #[test]
    fn test_run_manager_devices_gps_and_poll() {
        register_driver("RunMgrDummy", |addr, conn| {
            Ok(ConnectedDriver {
                driver: Box::new(TestDriver::new(addr, conn, "RunMgrDummy")),
                link: Box::new(MockLink::usb_mock("MOCK:RunMgrDummy")),
            })
        });

        let mut rm = RunManager::new(16, PollConfig::default()).unwrap();
        let _ = rm.shared();
        let _ = rm.runtime_handle();
        let _ = rm.poll_start_time();

        let cfg = PollConfig {
            update_loop_delay: 0.05,
            spectrum_update_delay: 0.1,
        };
        rm.set_poll_config(cfg);
        assert!((rm.poll_config_get().update_loop_delay - 0.05).abs() < 1e-12);

        // Mock GPS lifecycle
        rm.connect_mock_gps().unwrap();
        assert!(rm.has_gps());
        drop(rm.poll());
        rm.set_gps(false);
        assert!(!rm.has_gps());

        // Add & manage a TestDriver via the internal runtime
        let jh = rm.add_device(
            DeviceAddress::Other("rm_dummy".into()),
            DeviceKind::Custom("RunMgrDummy".into()),
            ConnectionType::Network,
        );
        rm.runtime_handle().block_on(jh).unwrap();
        assert_eq!(rm.list_devices(), vec!["rm_dummy".to_string()]);
        assert!(rm.get_device("rm_dummy").is_some());

        rm.reset_all_spectra();
        rm.start_acquisition_all();
        rm.stop_acquisition_all();

        std::thread::sleep(std::time::Duration::from_millis(80));
        let evs = rm.poll();
        assert!(!evs.is_empty());

        rm.remove_device("rm_dummy".into(), true);
        std::thread::sleep(std::time::Duration::from_millis(30));
        drop(rm.poll());
        rm.remove_all_devices();
        rm.shutdown();
    }

    #[test]
    fn test_run_manager_error_paths_runner_events_and_gps_forwarding() {
        register_driver("RunMgrFactoryErr", |_, _| {
            Err(DeviceError::Protocol("factory boom".into()))
        });

        let mut rm = RunManager::new(8, PollConfig::default()).unwrap();

        // Unknown type and factory error
        let h1 = rm.add_device(
            DeviceAddress::Other("u1".into()),
            DeviceKind::Custom("NoSuchRunMgrDevice".into()),
            ConnectionType::Network,
        );
        let h2 = rm.add_device(
            DeviceAddress::Other("u2".into()),
            DeviceKind::Custom("RunMgrFactoryErr".into()),
            ConnectionType::Network,
        );
        rm.runtime_handle().block_on(async {
            drop(h1.await);
            drop(h2.await);
        });
        let evs = rm.poll();
        assert!(
            evs.iter()
                .any(|e| matches!(e, RunManagerEvent::DeviceError { .. }))
        );
        assert!(evs.iter().any(|e| matches!(
            e,
            RunManagerEvent::DeviceStateUpdated {
                state: DeviceState::ConnectionFailed,
                ..
            }
        )));

        // Reconnect GPS while already connected closes prior GPS
        rm.connect_mock_gps().unwrap();
        rm.connect_mock_gps().unwrap();

        // Inject synthetic DeviceEvents to cover poll() forwarding arms
        let tx = rm.shared().device_event_tx.clone();
        tx.send(DeviceEvent::DeviceStateUpdated {
            name: "u_extra".into(),
            state: DeviceState::Connected,
        })
        .unwrap();
        tx.send(DeviceEvent::Reconnected {
            name: "u_extra".into(),
        })
        .unwrap();
        tx.send(DeviceEvent::PollFailed {
            name: "u_extra".into(),
            state: DeviceState::ConnectionFailed,
            reason: "panic".into(),
        })
        .unwrap();
        let pkg = luracs_clients::WrappedSpectrumPackage {
            y_axis: vec![1.0, 2.0, 3.0, 4.0].into(),
            live_time: 1.0,
            real_time: Some(1.0),
            calib_coeff: None,
            timestamp: 1.0,
        };
        tx.send(DeviceEvent::SpectrumUpdated {
            name: "u_extra".into(),
            data: pkg,
        })
        .unwrap();

        std::thread::sleep(std::time::Duration::from_millis(25));
        let polled = rm.poll();
        assert!(
            polled
                .iter()
                .any(|e| matches!(e, RunManagerEvent::DeviceError { .. }))
        );
        assert!(polled.iter().any(|e| matches!(
            e,
            RunManagerEvent::SpectrumUpdated { name, .. } if name == "u_extra"
        )));

        // remove_device with delete = false
        rm.remove_device("u_extra".into(), false);
        rm.shutdown();
    }
}
