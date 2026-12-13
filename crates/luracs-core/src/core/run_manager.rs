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

use thiserror::Error;
use tokio::sync::{mpsc, watch};

pub use luracs_clients::link::ble::scan_ble_peripherals;
pub use luracs_clients::scan_usb_devices;

use crate::core::events::RunManagerEvent;
use crate::settings::Settings;
use crate::spectrogram::BoundedDeque;
use luracs_clients::{
    ConnectOptions, ConnectionType, DeviceAddress, DeviceCommand, DeviceError, DeviceEvent,
    DeviceHandle, DeviceInfo, DeviceKind, DeviceRunner, DeviceState, PollConfig,
    connect_device_with_options,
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
// Shared state (async + sync)
// ---------------------------------------------------------------------------

struct DeviceEntry {
    info: DeviceInfo,
    handle: DeviceHandle,
    cps_buffer: BoundedDeque<f64>,
    dr_buffer: BoundedDeque<f64>,
    latest_status: Option<luracs_clients::WrappedStatusPackage>,
    latest_state: Option<DeviceState>,
    settings_values: HashMap<String, luracs_clients::SettingValue>,
    settings_version: u64,
    last_setting_feedback: Option<(String, std::result::Result<(), String>)>,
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

    fn lock_devices(&self) -> std::sync::MutexGuard<'_, HashMap<String, DeviceEntry>> {
        self.devices
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn lock_pending_adds(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        self.pending_adds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn read_poll_config(&self) -> std::sync::RwLockReadGuard<'_, PollConfig> {
        self.poll_config
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write_poll_config(&self) -> std::sync::RwLockWriteGuard<'_, PollConfig> {
        self.poll_config
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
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
        self.shared.lock_devices().get(name).map(|e| e.info.clone())
    }
    pub fn device_status(&self, name: &str) -> Option<luracs_clients::WrappedStatusPackage> {
        self.shared
            .lock_devices()
            .get(name)
            .and_then(|e| e.latest_status.clone())
    }
    pub fn device_state(&self, name: &str) -> Option<DeviceState> {
        self.shared
            .lock_devices()
            .get(name)
            .and_then(|e| e.latest_state)
    }
    pub fn device_settings(
        &self,
        name: &str,
    ) -> Option<(u64, HashMap<String, luracs_clients::SettingValue>)> {
        self.shared
            .lock_devices()
            .get(name)
            .map(|e| (e.settings_version, e.settings_values.clone()))
    }
    pub fn device_setting_feedback(
        &self,
        name: &str,
    ) -> Option<(String, std::result::Result<(), String>)> {
        self.shared
            .lock_devices()
            .get(name)
            .and_then(|e| e.last_setting_feedback.clone())
    }
    pub fn send_device_command(&self, name: &str, cmd: DeviceCommand) {
        let send_err = {
            let devices = self.shared.lock_devices();
            match devices.get(name) {
                Some(entry) => entry
                    .handle
                    .try_send_command(cmd)
                    .err()
                    .map(|e| format!("Failed to send device command: {e}")),
                None => {
                    tracing::warn!(
                        device = %name,
                        ?cmd,
                        "Cannot send command: device not connected"
                    );
                    Some(format!("Device {name:?} is not connected"))
                }
            }
        };
        if let Some(error) = send_err {
            tracing::warn!(device = %name, %error, "Device command delivery failed");
            self.shared.emit(RunManagerEvent::DeviceError {
                name: name.to_string(),
                error,
            });
        }
    }
    pub fn list_devices(&self) -> Vec<String> {
        self.shared.lock_devices().keys().cloned().collect()
    }
    pub fn set_poll_config(&self, cfg: PollConfig) {
        *self.shared.write_poll_config() = cfg;
    }
    pub fn poll_config_get(&self) -> PollConfig {
        *self.shared.read_poll_config()
    }
    /// Drain device and GPS events, update buffers, and return
    /// accumulated UI events. Call once per frame.
    pub fn poll(&mut self) -> Vec<RunManagerEvent> {
        // 1. GPS
        let mut gps_fatal_err: Option<String> = None;
        if let Some(gps) = self.gps.as_mut() {
            match gps.poll_checked() {
                Ok(Some(data)) => {
                    drop(self.shared.event_tx.send(RunManagerEvent::GpsUpdated(data)));
                }
                Ok(None) => {}
                Err(err) => {
                    gps_fatal_err = Some(err);
                }
            }
        }
        if let Some(err) = gps_fatal_err {
            tracing::error!(error = %err, "Serial GPS disconnected with fatal I/O error");
            if let Some(mut gps) = self.gps.take() {
                gps.close();
            }
            self.has_gps = false;
            self.shared.emit(RunManagerEvent::GpsConnection(false));
            self.shared.emit(RunManagerEvent::GpsError {
                title: "Serial GPS Disconnected".into(),
                message: err,
            });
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
                use_gps,
            } => {
                drop(self.add_device_with_options(
                    address.clone(),
                    kind.clone(),
                    *connection,
                    ConnectOptions { use_gps: *use_gps },
                ));
            }
            AppCommand::AddMockDevice => self.add_mock_device(),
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
                    tracing::error!(port = %port, baud_rate = *baud_rate, error = %e, "Failed to connect serial GPS");
                    self.shared.emit(RunManagerEvent::GpsError {
                        title: "Serial GPS Error".into(),
                        message: format!("Failed to open {port} at {baud_rate} baud: {e}"),
                    });
                }
            }
            AppCommand::ConnectMockGps => {
                if let Err(e) = self.connect_mock_gps() {
                    tracing::error!(error = %e, "Failed to start mock GPS");
                    self.shared.emit(RunManagerEvent::GpsError {
                        title: "Mock GPS Error".into(),
                        message: format!("Failed to start Mock GPS: {e}"),
                    });
                }
            }
            AppCommand::DisconnectGps => {
                self.disconnect_gps();
            }
            AppCommand::PushExternalGpsData(data) => {
                self.push_external_gps_data(data.clone());
            }
            _ => {}
        }
    }
    /// Fire-and-forget device addition with default [`ConnectOptions`].
    /// Returns the JoinHandle the caller may ignore.
    pub fn add_device(
        &self,
        address: DeviceAddress,
        kind: DeviceKind,
        conn_type: ConnectionType,
    ) -> tokio::task::JoinHandle<()> {
        self.add_device_with_options(address, kind, conn_type, ConnectOptions::default())
    }
    /// Fire-and-forget device addition with explicit [`ConnectOptions`].
    pub fn add_device_with_options(
        &self,
        address: DeviceAddress,
        kind: DeviceKind,
        conn_type: ConnectionType,
        options: ConnectOptions,
    ) -> tokio::task::JoinHandle<()> {
        let shared = Arc::clone(&self.shared);
        self.shared.handle.spawn(async move {
            add_device_async(shared, address, kind, conn_type, options).await;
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
        let devices = self.shared.lock_devices();
        for entry in devices.values() {
            drop(entry.handle.try_send_command(DeviceCommand::ResetSpectrum));
        }
    }
    pub fn start_acquisition_all(&self) {
        let devices = self.shared.lock_devices();
        for entry in devices.values() {
            drop(
                entry
                    .handle
                    .try_send_command(DeviceCommand::StartAcquisition),
            );
        }
    }
    pub fn stop_acquisition_all(&self) {
        let devices = self.shared.lock_devices();
        for entry in devices.values() {
            drop(
                entry
                    .handle
                    .try_send_command(DeviceCommand::StopAcquisition),
            );
        }
    }
    pub fn connect_serial_gps(&mut self, port: &str, baud_rate: u32) -> Result<()> {
        let mut new_gps = Gps::new();
        new_gps.open(port, baud_rate)?;
        if let Some(mut old_gps) = self.gps.replace(new_gps) {
            old_gps.close();
        }
        self.has_gps = true;
        tracing::info!(port = %port, baud_rate, "Connected GPS");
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
    pub fn disconnect_gps(&mut self) {
        if let Some(mut gps) = self.gps.take() {
            gps.close();
        }
        self.has_gps = false;
        drop(
            self.shared
                .event_tx
                .send(RunManagerEvent::GpsConnection(false)),
        );
    }
    /// Inject a GPS fix obtained from an external platform source (e.g. Android
    /// `LocationManager`), emitting `GpsConnection(true)` on first fix and
    /// `GpsUpdated(data)` into the standard `RunManager` event stream.
    pub fn push_external_gps_data(&mut self, data: luracs_clients::GpsData) {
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
                            DeviceAddress::Ble {
                                name: dev_name.to_string(),
                                address: Some(dev.address.clone()),
                            },
                            kind,
                            ConnectionType::Ble,
                            ConnectOptions::default(),
                        )
                        .await;
                    }
                }
                Err(err) => shared.emit(RunManagerEvent::BluetoothError(err)),
            }
        });
        Ok(())
    }
    /// Scan connected USB devices on a blocking worker thread and emit
    /// [`RunManagerEvent::UsbFound`].
    pub fn find_usb(&mut self) {
        let shared = Arc::clone(&self.shared);
        self.shared.handle.spawn(async move {
            match tokio::task::spawn_blocking(luracs_clients::scan_usb_devices).await {
                Ok(devices) => shared.emit(RunManagerEvent::UsbFound(devices)),
                Err(err) => {
                    tracing::warn!(error = %err, "USB scan task failed");
                    shared.emit(RunManagerEvent::UsbFound(Vec::new()));
                }
            }
        });
    }
    pub fn shutdown(&mut self) {
        drop(self.shared.event_tx.send(RunManagerEvent::ShutdownStarted));

        // Remove all devices gracefully.
        let shared = Arc::clone(&self.shared);
        self._runtime.block_on(async move {
            let device_names: Vec<String> = shared.lock_devices().keys().cloned().collect();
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
    fn handle_device_event(&self, ev: DeviceEvent) {
        match ev {
            DeviceEvent::RealTimeUpdated { name, data } => {
                // Update CPS/DR buffers
                let (cps_vec, dr_vec) = {
                    let mut devices = self.shared.lock_devices();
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
                if let Some(entry) = self.shared.lock_devices().get_mut(&name) {
                    if let Some(st) = data.device_state {
                        entry.latest_state = Some(st);
                    }
                    entry.latest_status = Some(data.clone());
                }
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
                if let Some(entry) = self.shared.lock_devices().get_mut(&name) {
                    entry.latest_state = Some(state);
                }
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
                tracing::error!(device = %name, ?state, reason = %reason, "Device poll failed");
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
            DeviceEvent::SettingsSnapshot { name, values } => {
                if let Some(entry) = self.shared.lock_devices().get_mut(&name) {
                    entry.settings_values = values;
                    entry.settings_version = entry.settings_version.wrapping_add(1);
                }
            }
            DeviceEvent::SettingApplyResult { name, id, result } => {
                if let Some(entry) = self.shared.lock_devices().get_mut(&name) {
                    entry.last_setting_feedback = Some((id, result));
                }
            }
            DeviceEvent::CommandFailed {
                device,
                command,
                message,
            } => {
                tracing::warn!(
                    device = %device,
                    command = %command,
                    "Device command failed: {message}"
                );
                drop(self.shared.event_tx.send(RunManagerEvent::DeviceError {
                    name: device,
                    error: format!("{command}: {message}"),
                }));
            }
            DeviceEvent::TaskPanicked { name, reason } => {
                tracing::error!(device = %name, reason = %reason, "Device runner task panicked");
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
// Async device connection & polling
// ---------------------------------------------------------------------------

async fn add_device_async(
    shared: Arc<RunManagerShared>,
    address: DeviceAddress,
    kind: DeviceKind,
    conn_type: ConnectionType,
    options: ConnectOptions,
) {
    let addr_key = address.display_name();
    {
        let devices = shared.lock_devices();
        let mut pending = shared.lock_pending_adds();
        if devices.contains_key(&addr_key) || !pending.insert(addr_key.clone()) {
            return;
        }
    }

    let connect_res = connect_device_with_options(kind, conn_type, address, options).await;
    shared.lock_pending_adds().remove(&addr_key);

    let connected = match connect_res {
        Ok(c) => c,
        Err(e) => {
            tracing::error!(address = %addr_key, ?conn_type, error = %e, "Device connection failed");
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
        let mut devices = shared.lock_devices();
        if devices.contains_key(&name) {
            tracing::warn!(device = %name, "Duplicate device connection ignored");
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
                    latest_status: None,
                    latest_state: Some(DeviceState::Connecting),
                    settings_values: HashMap::new(),
                    settings_version: 0,
                    last_setting_feedback: None,
                },
            );
            None
        }
    };
    if let Some(link) = dup_link {
        drop(link.close().await);
        return;
    }

    tracing::info!(device = %name, channels, ?conn_type, "Device connected");
    shared.emit(RunManagerEvent::DeviceConnected { name: name.clone() });
    shared.emit(RunManagerEvent::DeviceSpectrumRequested {
        device_name: name.clone(),
        channels,
        connection: name,
    });
}

async fn remove_device_async(shared: Arc<RunManagerShared>, name: String, remove_spectrum: bool) {
    let entry = shared.lock_devices().remove(&name);
    let removed = entry.is_some();

    if removed {
        tracing::info!(device = %name, remove_spectrum, "Disconnecting device");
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
                DeviceAddress::Other(s) | DeviceAddress::Ble { name: s, .. } => s,
                DeviceAddress::Network { host, .. } => host,
                DeviceAddress::Usb { serial, .. } => serial.unwrap_or_else(|| model.to_string()),
            };
            Self {
                info: DeviceInfo {
                    name,
                    model: model.to_string(),
                    kind: DeviceKind::Mock,
                    channels: 16,
                    connection_type: conn,
                    supported_settings: Vec::new(),
                    settings_schema: Vec::new(),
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
        rm.disconnect_gps();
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

    #[test]
    fn gps_reconnect_failure_preserves_existing_gps_and_has_gps() {
        let mut rm = RunManager::new(8, PollConfig::default()).unwrap();
        rm.connect_mock_gps().unwrap();
        assert!(rm.has_gps());
        drop(rm.poll());

        // Attempting to open a non-existent serial port must fail WITHOUT
        // closing the active GPS or clearing `has_gps`.
        let err = rm.connect_serial_gps("/dev/nonexistent_tty_luracs_task7_xyz", 9600);
        assert!(err.is_err());
        assert!(rm.has_gps());
        assert!(
            rm.gps.as_ref().is_some_and(Gps::is_open),
            "existing GPS handle must remain open when replacement open fails"
        );

        rm.disconnect_gps();
        assert!(!rm.has_gps());
        let evs = rm.poll();
        assert!(
            evs.iter()
                .any(|e| matches!(e, RunManagerEvent::GpsConnection(false))),
            "disconnect_gps must emit GpsConnection(false)"
        );

        rm.shutdown();
    }

    #[test]
    fn find_usb_emits_usb_found_event() {
        let mut rm = RunManager::new(8, PollConfig::default()).unwrap();
        rm.find_usb();

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut saw_usb_found = false;
        while Instant::now() < deadline {
            if rm
                .poll()
                .iter()
                .any(|e| matches!(e, RunManagerEvent::UsbFound(_)))
            {
                saw_usb_found = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(saw_usb_found, "find_usb must emit RunManagerEvent::UsbFound");

        rm.shutdown();
    }
}
