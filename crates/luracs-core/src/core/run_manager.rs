//! Async device, GPS, and Bluetooth/USB discovery orchestration on a dedicated Tokio runtime.
//!
//! [`RunManager`] owns a multi-threaded `tokio::runtime::Runtime` driving device
//! polling loops and scans; the frontend calls [`RunManager::poll`] once per frame
//! to drain coalesced [`RunManagerEvent`]s and update rolling rate buffers.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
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
    CancelToken, ConnectOptions, ConnectionType, DeviceAddress, DeviceCommand, DeviceEvent,
    DeviceHandle, DeviceInfo, DeviceKind, DeviceRunner, DeviceState, PollConfig,
    connect_device_with_options,
};
use luracs_clients::{Gps, GpsError};

/// Maximum time to wait for a device runner to exit gracefully before aborting it.
const DEVICE_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

struct BleScanGuard {
    shared: Arc<RunManagerShared>,
    id: u64,
}

struct DeviceEntry {
    info: DeviceInfo,
    address: DeviceAddress,
    addr_key: String,
    handle: DeviceHandle,
    cancel: CancelToken,
    cps_buffer: BoundedDeque<f64>,
    dr_buffer: BoundedDeque<f64>,
    latest_status: Option<luracs_clients::WrappedStatusPackage>,
    latest_state: Option<DeviceState>,
    settings_values: HashMap<String, luracs_clients::SettingValue>,
    settings_version: u64,
    last_setting_feedback: Option<(String, std::result::Result<(), String>)>,
    setting_feedback_version: u64,
}

struct PendingAddGuard {
    shared: Arc<RunManagerShared>,
    addr_key: Option<String>,
}

/// Convenience result alias for [`RunManager`] operations.
pub type Result<T> = std::result::Result<T, RunManagerError>;

/// Orchestrates connected detector runners, GPS polling, and BLE/USB discovery scans.
pub struct RunManager {
    shared: Arc<RunManagerShared>,

    device_event_rx: mpsc::UnboundedReceiver<DeviceEvent>,
    event_rx: mpsc::UnboundedReceiver<RunManagerEvent>,
    poll_start_time: Instant,

    has_gps: bool,
    gps: Option<Gps>,
    gps_port: Option<String>,
    ortec_rbf_dir: Option<PathBuf>,

    // Dropped last so async handles (such as GPS `SerialStream`) deregister before runtime shutdown.
    _runtime: tokio::runtime::Runtime,
}

/// Error returned when initializing [`RunManager`] or opening a GPS transport.
#[derive(Debug, Error)]
pub enum RunManagerError {
    /// Failed to construct the internal multi-threaded Tokio runtime.
    #[error("runtime initialization failed: {0}")]
    Runtime(String),
    /// Serial or mock GPS transport error.
    #[error("GPS error: {0}")]
    Gps(#[from] GpsError),
}

/// Thread-safe state shared between [`RunManager`] and its spawned async tasks.
pub struct RunManagerShared {
    handle: tokio::runtime::Handle,
    device_event_tx: mpsc::UnboundedSender<DeviceEvent>,
    event_tx: mpsc::UnboundedSender<RunManagerEvent>,
    cancel: CancelToken,

    // INVARIANT: Lock ordering is strictly `devices` -> `pending_adds`. Never acquire
    // `devices` while holding `pending_adds`.
    devices: Mutex<HashMap<String, DeviceEntry>>,
    pending_adds: Mutex<HashSet<String>>,
    ble_scan_cancels: Mutex<HashMap<u64, watch::Sender<bool>>>,
    next_scan_id: AtomicU64,

    poll_config: Arc<RwLock<PollConfig>>,
    queue_len: usize,
}

#[expect(
    clippy::significant_drop_tightening,
    reason = "devices and pending_adds must stay locked together to prevent TOCTOU races and preserve lock ordering"
)]
async fn add_device_async(
    shared: Arc<RunManagerShared>,
    address: DeviceAddress,
    kind: DeviceKind,
    conn_type: ConnectionType,
    options: ConnectOptions,
) {
    if shared.cancel.is_cancelled() {
        return;
    }

    let addr_key = address.display_name();
    let zombie_entry = {
        let mut devices = shared.lock_devices();
        let mut pending = shared.lock_pending_adds();
        if pending.contains(&addr_key) {
            return;
        }
        let existing_key = devices
            .iter()
            .find(|(k, e)| k.as_str() == addr_key || e.addr_key == addr_key)
            .map(|(k, _)| k.clone());
        if let Some(key) = existing_key {
            if devices.get(&key).is_some_and(|e| e.handle.is_finished()) {
                let old = devices.remove(&key);
                pending.insert(addr_key.clone());
                old
            } else {
                return;
            }
        } else {
            pending.insert(addr_key.clone());
            None
        }
    };
    let mut pending_guard = PendingAddGuard::new(Arc::clone(&shared), addr_key.clone());

    if let Some(old) = zombie_entry {
        let _ = shutdown_device_entry(old).await;
    }

    let connect_res = tokio::select! {
        biased;
        () = shared.cancel.cancelled() => return,
        res = connect_device_with_options(kind, conn_type, address.clone(), options) => res,
    };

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

    let (dup_link, displaced_zombie) = {
        let mut devices = shared.lock_devices();
        if shared.cancel.is_cancelled() {
            (Some(connected.link), None)
        } else if devices.get(&name).is_some_and(|e| !e.handle.is_finished()) {
            tracing::warn!(device = %name, "Duplicate device connection ignored");
            (Some(connected.link), None)
        } else {
            let displaced = devices.remove(&name);

            tracing::info!(device = %name, channels, ?conn_type, "Device connected");
            shared.emit(RunManagerEvent::DeviceWrapped { name: name.clone() });
            shared.emit(RunManagerEvent::DeviceConnected { name: name.clone() });
            if channels > 0 {
                shared.emit(RunManagerEvent::DeviceSpectrumRequested {
                    device_name: name.clone(),
                    channels,
                    connection: name.clone(),
                });
            }

            let device_cancel = shared.cancel.child();
            let handle = DeviceRunner::spawn_with_cancel(
                connected.driver,
                connected.link,
                Arc::clone(&shared.poll_config),
                shared.device_event_tx.clone(),
                device_cancel.clone(),
            );

            devices.insert(
                name,
                DeviceEntry {
                    info,
                    address,
                    addr_key: addr_key.clone(),
                    handle,
                    cancel: device_cancel,
                    cps_buffer: BoundedDeque::filled_nan(shared.queue_len),
                    dr_buffer: BoundedDeque::filled_nan(shared.queue_len),
                    latest_status: None,
                    latest_state: Some(DeviceState::Connected),
                    settings_values: HashMap::new(),
                    settings_version: 0,
                    last_setting_feedback: None,
                    setting_feedback_version: 0,
                },
            );
            shared.lock_pending_adds().remove(&addr_key);
            pending_guard.disarm();
            (None, displaced)
        }
    };

    if let Some(old) = displaced_zombie {
        let _ = shutdown_device_entry(old).await;
    }
    if let Some(link) = dup_link {
        drop(link.close().await);
    }
}

const fn is_terminal_device_state(state: DeviceState) -> bool {
    matches!(
        state,
        DeviceState::Stopped
            | DeviceState::Error
            | DeviceState::ConnectionFailed
            | DeviceState::ConnectionLost
    )
}

async fn remove_device_async(shared: Arc<RunManagerShared>, name: String, remove_spectrum: bool) {
    let entry = shared.lock_devices().remove(&name);
    let Some(entry) = entry else {
        return;
    };

    let has_spectrum = entry.info.channels > 0;
    tracing::info!(device = %name, remove_spectrum, "Disconnecting device");
    shared.emit(RunManagerEvent::DeviceStateUpdated {
        name: name.clone(),
        state: DeviceState::Stopping,
    });

    let aborted = shutdown_device_entry(entry).await;
    if aborted {
        shared.emit(RunManagerEvent::DeviceStateUpdated {
            name: name.clone(),
            state: DeviceState::Stopped,
        });
    }

    shared.emit(RunManagerEvent::DeviceRemoved { name: name.clone() });

    if remove_spectrum && has_spectrum {
        shared.emit(RunManagerEvent::DeviceSpectrumRemovalRequested { name });
    }
}

// INVARIANT: Bounded shutdown — waits at most `DEVICE_SHUTDOWN_TIMEOUT` for graceful
// runner exit before aborting the task so shutdown never hangs on wedged hardware I/O.
async fn shutdown_device_entry(entry: DeviceEntry) -> bool {
    entry.cancel.cancel();
    drop(entry.handle.try_send_command(DeviceCommand::Shutdown));

    let deadline = tokio::time::Instant::now() + DEVICE_SHUTDOWN_TIMEOUT;
    while !entry.handle.is_finished() {
        if tokio::time::Instant::now() >= deadline {
            tracing::warn!(
                device = %entry.handle.name(),
                timeout = ?DEVICE_SHUTDOWN_TIMEOUT,
                "Device runner did not exit within shutdown timeout; aborting"
            );
            entry.handle.abort();
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    entry.handle.shutdown().await;
    false
}

impl Drop for BleScanGuard {
    fn drop(&mut self) {
        self.shared.lock_ble_scan_cancels().remove(&self.id);
    }
}

impl PendingAddGuard {
    fn disarm(&mut self) {
        self.addr_key = None;
    }

    const fn new(shared: Arc<RunManagerShared>, addr_key: String) -> Self {
        Self {
            shared,
            addr_key: Some(addr_key),
        }
    }
}

impl Drop for PendingAddGuard {
    fn drop(&mut self) {
        if let Some(key) = self.addr_key.take() {
            self.shared.lock_pending_adds().remove(&key);
        }
    }
}

impl RunManager {
    /// Spawns an asynchronous device connection using default [`ConnectOptions`].
    pub fn add_device(
        &mut self,
        address: DeviceAddress,
        kind: DeviceKind,
        conn_type: ConnectionType,
    ) -> tokio::task::JoinHandle<()> {
        self.add_device_with_options(address, kind, conn_type, ConnectOptions::default())
    }
    /// Spawns an asynchronous device connection with explicit [`ConnectOptions`].
    pub fn add_device_with_options(
        &mut self,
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
    /// Spawns the built-in simulated mock BLE detector.
    pub fn add_mock_device(&mut self) {
        self.add_device(
            DeviceAddress::Other("None".into()),
            DeviceKind::Mock,
            ConnectionType::Ble,
        );
    }
    /// Spawns a networked Detective-X detector connection for `ip`.
    pub fn add_network_detective_x(&mut self, ip: &str) {
        let addr = DeviceAddress::from_network_str(ip);
        drop(self.add_device(addr, DeviceKind::DetectiveX, ConnectionType::Network));
    }
    /// Scans for BLE peripherals up to `timeout` and connects any devices matching `targets`.
    ///
    /// # Errors
    ///
    /// Currently infallible (`Ok(())` is returned immediately after spawning the async scan);
    /// scan or connection failures are emitted via [`RunManagerEvent::BluetoothError`].
    #[cfg_attr(coverage_nightly, coverage(off))]
    pub fn connect_bluetooth_list(&mut self, targets: &[String], timeout: Duration) -> Result<()> {
        let shared = Arc::clone(&self.shared);
        let targets = targets.to_vec();
        self.shared.handle.spawn(async move {
            if shared.cancel.is_cancelled() {
                return;
            }
            let (_guard, cancel_rx) = shared.register_ble_scan();
            match scan_ble_peripherals(timeout, cancel_rx).await {
                Ok(devices) => {
                    for target in targets {
                        if shared.cancel.is_cancelled() {
                            break;
                        }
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
                                address: (!dev.address.is_empty()).then(|| dev.address.clone()),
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
    /// Connects the built-in simulated mock GPS source.
    ///
    /// # Errors
    ///
    /// Returns [`RunManagerError::Gps`] if initializing the mock GPS transport fails.
    pub fn connect_mock_gps(&mut self) -> Result<()> {
        self.connect_serial_gps("Mock", 9600)
    }
    /// Opens a serial NMEA GPS connection on `port` at `baud_rate` and emits [`RunManagerEvent::GpsConnection`].
    ///
    /// # Errors
    ///
    /// Returns [`RunManagerError::Gps`] if opening `port` fails.
    pub fn connect_serial_gps(&mut self, port: &str, baud_rate: u32) -> Result<()> {
        let is_same_port = self.gps.is_some() && self.gps_port.as_deref() == Some(port);
        if is_same_port {
            if let Some(mut old_gps) = self.gps.take() {
                old_gps.close();
            }
            self.gps_port = None;
        }

        let mut new_gps = Gps::new();
        if let Err(err) = new_gps.open_with_handle(&self.shared.handle, port, baud_rate) {
            if is_same_port {
                self.has_gps = false;
                self.shared.emit(RunManagerEvent::GpsConnection(false));
            }
            return Err(err.into());
        }

        if let Some(mut old_gps) = self.gps.replace(new_gps) {
            old_gps.close();
        }
        self.gps_port = Some(port.to_string());
        self.has_gps = true;
        tracing::info!(port = %port, baud_rate, "Connected GPS");
        drop(
            self.shared
                .event_tx
                .send(RunManagerEvent::GpsConnection(true)),
        );
        Ok(())
    }
    /// Returns the most recent `(setting_id, result)` feedback for device `name`, if any.
    pub fn device_setting_feedback(
        &self,
        name: &str,
    ) -> Option<(String, std::result::Result<(), String>)> {
        self.shared
            .lock_devices()
            .get(name)
            .and_then(|e| e.last_setting_feedback.clone())
    }
    /// Returns the monotonically versioned `(feedback_version, setting_id, result)` feedback for device `name`, if any.
    pub fn device_setting_feedback_versioned(
        &self,
        name: &str,
    ) -> Option<(u64, String, std::result::Result<(), String>)> {
        self.shared.lock_devices().get(name).and_then(|e| {
            e.last_setting_feedback
                .as_ref()
                .map(|(id, res)| (e.setting_feedback_version, id.clone(), res.clone()))
        })
    }
    /// Returns the cached `(settings_version, values)` snapshot for device `name`, if connected.
    pub fn device_settings(
        &self,
        name: &str,
    ) -> Option<(u64, HashMap<String, luracs_clients::SettingValue>)> {
        self.shared
            .lock_devices()
            .get(name)
            .map(|e| (e.settings_version, e.settings_values.clone()))
    }
    /// Returns the most recently observed [`DeviceState`] for device `name`, if connected.
    pub fn device_state(&self, name: &str) -> Option<DeviceState> {
        self.shared
            .lock_devices()
            .get(name)
            .and_then(|e| e.latest_state)
    }
    /// Returns the most recently observed status telemetry packet for device `name`, if connected.
    pub fn device_status(&self, name: &str) -> Option<luracs_clients::WrappedStatusPackage> {
        self.shared
            .lock_devices()
            .get(name)
            .and_then(|e| e.latest_status.clone())
    }
    /// Closes any active standalone GPS transport and emits `GpsConnection(false)`.
    pub fn disconnect_gps(&mut self) {
        if let Some(mut gps) = self.gps.take() {
            gps.close();
        }
        self.gps_port = None;
        self.has_gps = false;
        drop(
            self.shared
                .event_tx
                .send(RunManagerEvent::GpsConnection(false)),
        );
    }
    /// Starts an asynchronous BLE discovery scan for `timeout`, emitting [`RunManagerEvent::BluetoothFound`]
    /// or [`RunManagerEvent::BluetoothError`] on completion.
    ///
    /// # Errors
    ///
    /// Currently infallible (`Ok(())` is returned after spawning the scan task).
    #[cfg_attr(coverage_nightly, coverage(off))]
    pub fn find_bluetooth(&mut self, timeout: Duration) -> Result<()> {
        let shared = Arc::clone(&self.shared);
        self.shared.handle.spawn(async move {
            if shared.cancel.is_cancelled() {
                return;
            }
            let (_guard, cancel_rx) = shared.register_ble_scan();
            match scan_ble_peripherals(timeout, cancel_rx).await {
                Ok(devices) => shared.emit(RunManagerEvent::BluetoothFound(devices)),
                Err(err) => shared.emit(RunManagerEvent::BluetoothError(err)),
            }
        });
        Ok(())
    }
    /// Scans connected USB devices on a blocking worker thread and emits [`RunManagerEvent::UsbFound`].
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

    /// Constructs a [`RunManager`] using polling and buffer settings from `settings`.
    ///
    /// # Errors
    ///
    /// Returns [`RunManagerError::Runtime`] if building the Tokio runtime fails.
    pub fn from_settings(settings: &Settings) -> Result<Self> {
        let poll_config = PollConfig {
            update_loop_delay: settings.scanning.update_loop_delay_s,
            spectrum_update_delay: settings.scanning.spectrum_update_delay_s,
        };
        let mut rm = Self::new(settings.real_time.values_buffer_length, poll_config)?;
        rm.ortec_rbf_dir = settings
            .scanning
            .ortec_rbf_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        Ok(rm)
    }
    /// Returns the configured ORTEC `digiBASE` `.rbf` FPGA firmware directory, if any.
    #[must_use]
    pub fn ortec_rbf_dir(&self) -> Option<&Path> {
        self.ortec_rbf_dir.as_deref()
    }
    /// Sets the optional ORTEC `digiBASE` `.rbf` FPGA firmware directory used for USB connects.
    pub fn set_ortec_rbf_dir(&mut self, dir: Option<PathBuf>) {
        self.ortec_rbf_dir = dir;
    }
    /// Returns a cloned [`DeviceInfo`] for the connected device `name`, if present.
    pub fn get_device(&self, name: &str) -> Option<DeviceInfo> {
        self.shared.lock_devices().get(name).map(|e| e.info.clone())
    }
    /// Executes an [`AppCommand`](crate::core::AppCommand) targeting device or GPS orchestration.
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
                let fpga_dir = self.ortec_rbf_dir.clone();
                drop(self.add_device_with_options(
                    address.clone(),
                    kind.clone(),
                    *connection,
                    ConnectOptions {
                        use_gps: *use_gps,
                        fpga_dir,
                    },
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
    fn handle_device_event(&self, ev: DeviceEvent) {
        match ev {
            DeviceEvent::RealTimeUpdated { name, data } => {
                // Drop non-terminal events for removed devices (avoiding empty buffers).
                let Some((cps_vec, dr_vec)) = ({
                    let mut devices = self.shared.lock_devices();
                    devices.get_mut(&name).map(|entry| {
                        entry.cps_buffer.push(data.cps);
                        entry.dr_buffer.push(data.dr);
                        (entry.cps_buffer.to_vec(), entry.dr_buffer.to_vec())
                    })
                }) else {
                    return;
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
                let present = {
                    let mut devices = self.shared.lock_devices();
                    if let Some(entry) = devices.get_mut(&name) {
                        if let Some(st) = data.device_state {
                            entry.latest_state = Some(st);
                        }
                        entry.latest_status = Some(data.clone());
                        true
                    } else {
                        false
                    }
                };
                if !present {
                    return;
                }
                drop(
                    self.shared
                        .event_tx
                        .send(RunManagerEvent::StatusUpdated { name, data }),
                );
            }
            DeviceEvent::SpectrumUpdated { name, data } => {
                if !self.shared.lock_devices().contains_key(&name) {
                    return;
                }
                drop(
                    self.shared
                        .event_tx
                        .send(RunManagerEvent::SpectrumUpdated { name, data }),
                );
            }
            DeviceEvent::DeviceStateUpdated { name, state } => {
                let present = {
                    let mut devices = self.shared.lock_devices();
                    if let Some(entry) = devices.get_mut(&name) {
                        entry.latest_state = Some(state);
                        true
                    } else {
                        false
                    }
                };
                if !present && !is_terminal_device_state(state) {
                    return;
                }
                drop(
                    self.shared
                        .event_tx
                        .send(RunManagerEvent::DeviceStateUpdated { name, state }),
                );
            }
            DeviceEvent::GpsUpdated { name, data } => {
                if !self.shared.lock_devices().contains_key(&name) {
                    return;
                }
                drop(
                    self.shared
                        .event_tx
                        .send(RunManagerEvent::DeviceGpsUpdated { name, data }),
                );
            }
            DeviceEvent::Reconnected { name } => {
                if self.shared.lock_devices().contains_key(&name) {
                    tracing::info!(device = %name, "device reconnected");
                }
            }
            DeviceEvent::PollBehindSchedule { name, behind_secs } => {
                if self.shared.lock_devices().contains_key(&name) {
                    tracing::warn!(device = %name, behind_secs, "poll loop behind schedule");
                }
            }
            DeviceEvent::PollFailed {
                name,
                state,
                reason,
            } => {
                tracing::error!(device = %name, ?state, reason = %reason, "Device poll failed");
                if let Some(entry) = self.shared.lock_devices().get_mut(&name) {
                    entry.latest_state = Some(state);
                }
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
            DeviceEvent::DeviceInfoUpdated { name, info } => {
                let channel_change = {
                    let mut devices = self.shared.lock_devices();
                    if let Some(entry) = devices.get_mut(&name) {
                        let prev_channels = entry.info.channels;
                        let next_channels = info.channels;
                        entry.info = info;
                        (prev_channels != next_channels).then_some((prev_channels, next_channels))
                    } else {
                        None
                    }
                };
                if let Some((prev_channels, next_channels)) = channel_change {
                    if prev_channels > 0 {
                        self.shared
                            .emit(RunManagerEvent::DeviceSpectrumRemovalRequested {
                                name: name.clone(),
                            });
                    }
                    if next_channels > 0 {
                        self.shared
                            .emit(RunManagerEvent::DeviceSpectrumRequested {
                                device_name: name.clone(),
                                channels: next_channels,
                                connection: name,
                            });
                    }
                }
            }
            DeviceEvent::SettingsSnapshot { name, values } => {
                let present = {
                    let mut devices = self.shared.lock_devices();
                    if let Some(entry) = devices.get_mut(&name) {
                        entry.settings_values.clone_from(&values);
                        entry.settings_version = entry.settings_version.wrapping_add(1);
                        true
                    } else {
                        false
                    }
                };
                if present {
                    self.shared
                        .emit(RunManagerEvent::DeviceSettingsUpdated { name, values });
                }
            }
            DeviceEvent::SettingApplyResult { name, id, result } => {
                let present = {
                    let mut devices = self.shared.lock_devices();
                    if let Some(entry) = devices.get_mut(&name) {
                        entry.last_setting_feedback = Some((id.clone(), result.clone()));
                        entry.setting_feedback_version =
                            entry.setting_feedback_version.wrapping_add(1);
                        true
                    } else {
                        false
                    }
                };
                if present {
                    self.shared
                        .emit(RunManagerEvent::DeviceSettingApplied { name, id, result });
                }
            }
            DeviceEvent::CommandFailed {
                name,
                command,
                message,
            } => {
                tracing::warn!(
                    device = %name,
                    command = %command,
                    "Device command failed: {message}"
                );
                drop(self.shared.event_tx.send(RunManagerEvent::DeviceError {
                    name,
                    error: format!("{command}: {message}"),
                }));
            }
            DeviceEvent::TaskPanicked { name, reason } => {
                tracing::error!(device = %name, reason = %reason, "Device runner task panicked");
                if let Some(entry) = self.shared.lock_devices().get_mut(&name) {
                    entry.latest_state = Some(DeviceState::Error);
                }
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
    /// Returns `true` if a standalone or external GPS source is currently active.
    pub const fn has_gps(&self) -> bool {
        self.has_gps
    }
    /// Returns `(name, address)` for every currently active (non-finished) connected device.
    pub fn connected_device_addresses(&self) -> Vec<(String, DeviceAddress)> {
        self.shared
            .lock_devices()
            .iter()
            .filter(|(_, e)| !e.handle.is_finished())
            .map(|(name, e)| (name.clone(), e.address.clone()))
            .collect()
    }
    /// Returns the keys of all currently connected devices.
    pub fn list_devices(&self) -> Vec<String> {
        self.shared.lock_devices().keys().cloned().collect()
    }

    /// Creates a [`RunManager`] with a 2-thread Tokio runtime, rolling rate buffer depth `queue_len`,
    /// and initial `poll_config`.
    ///
    /// # Errors
    ///
    /// Returns [`RunManagerError::Runtime`] if building the Tokio runtime fails.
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
            cancel: CancelToken::new(),
            devices: Mutex::new(HashMap::new()),
            pending_adds: Mutex::new(HashSet::new()),
            ble_scan_cancels: Mutex::new(HashMap::new()),
            next_scan_id: AtomicU64::new(0),
            poll_config: Arc::new(RwLock::new(poll_config)),
            queue_len,
        });

        Ok(Self {
            shared,
            device_event_rx: device_rx,
            event_rx,
            poll_start_time: Instant::now(),
            has_gps: false,
            gps: None,
            gps_port: None,
            ortec_rbf_dir: None,
            _runtime: runtime,
        })
    }
    /// Drains GPS and device events, updates rolling rate buffers, and returns
    /// accumulated [`RunManagerEvent`]s for the current frame.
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
            self.gps_port = None;
            self.has_gps = false;
            self.shared.emit(RunManagerEvent::GpsConnection(false));
            self.shared.emit(RunManagerEvent::GpsError {
                title: "Serial GPS Disconnected".into(),
                message: err,
            });
        }

        // NOTE: Coalesce queued `SpectrumUpdated` and `StatusUpdated` packets per device so
        // UI/ROI work processes only the newest snapshot after a frame stall.
        let mut raw_events = Vec::new();
        while let Ok(ev) = self.device_event_rx.try_recv() {
            raw_events.push(ev);
        }
        let mut last_spectrum_idx: HashMap<String, usize> = HashMap::new();
        let mut last_status_idx: HashMap<String, usize> = HashMap::new();
        for (idx, ev) in raw_events.iter().enumerate() {
            match ev {
                DeviceEvent::SpectrumUpdated { name, .. } => {
                    last_spectrum_idx.insert(name.clone(), idx);
                }
                DeviceEvent::StatusUpdated { name, .. } => {
                    last_status_idx.insert(name.clone(), idx);
                }
                _ => {}
            }
        }
        for (idx, ev) in raw_events.into_iter().enumerate() {
            match &ev {
                DeviceEvent::SpectrumUpdated { name, .. }
                    if last_spectrum_idx.get(name) != Some(&idx) =>
                {
                    continue;
                }
                DeviceEvent::StatusUpdated { name, .. }
                    if last_status_idx.get(name) != Some(&idx) =>
                {
                    continue;
                }
                _ => {}
            }
            self.handle_device_event(ev);
        }

        // 3. Drain the outbound queue
        let mut out = Vec::new();
        while let Ok(ev) = self.event_rx.try_recv() {
            out.push(ev);
        }
        out
    }
    /// Returns a copy of the current [`PollConfig`] shared with active device runners.
    pub fn poll_config_get(&self) -> PollConfig {
        *self.shared.read_poll_config()
    }
    /// Returns the monotonic [`Instant`] when this [`RunManager`] was constructed.
    pub const fn poll_start_time(&self) -> Instant {
        self.poll_start_time
    }
    /// Injects a GPS fix from an external platform source (e.g. Android `LocationManager`),
    /// emitting `GpsConnection(true)` on the first fix followed by `GpsUpdated(data)`.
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
    /// Spawns asynchronous removal for every currently connected device without removing spectra.
    pub fn remove_all_devices(&mut self) {
        for name in self.list_devices() {
            self.remove_device(name, false);
        }
    }
    /// Spawns asynchronous removal for device `name`, optionally requesting spectrum removal.
    pub fn remove_device(&mut self, name: String, remove_spectrum: bool) {
        let shared = Arc::clone(&self.shared);
        self.shared.handle.spawn(async move {
            remove_device_async(shared, name, remove_spectrum).await;
        });
    }
    /// Sends [`DeviceCommand::ResetSpectrum`] to all currently connected devices.
    pub fn reset_all_spectra(&mut self) {
        self.send_command_to_all(|| DeviceCommand::ResetSpectrum, "ResetSpectrum");
    }
    /// Returns a handle to the internal Tokio runtime.
    pub fn runtime_handle(&self) -> &tokio::runtime::Handle {
        &self.shared.handle
    }
    #[expect(
        clippy::needless_pass_by_ref_mut,
        reason = "matches &mut self convention of RunManager command dispatchers"
    )]
    fn send_command_to_all(&mut self, cmd_fn: impl Fn() -> DeviceCommand, label: &str) {
        let failures: Vec<(String, String)> = {
            let devices = self.shared.lock_devices();
            devices
                .iter()
                .filter_map(|(name, entry)| {
                    entry
                        .handle
                        .try_send_command(cmd_fn())
                        .err()
                        .map(|e| (name.clone(), format!("Failed to send {label}: {e}")))
                })
                .collect()
        };
        for (name, error) in failures {
            tracing::warn!(device = %name, %error, "Bulk device command delivery failed");
            self.shared
                .emit(RunManagerEvent::DeviceError { name, error });
        }
    }
    /// Delivers `cmd` to the connected device `name`, emitting [`RunManagerEvent::DeviceError`] on failure.
    pub fn send_device_command(&mut self, name: &str, cmd: DeviceCommand) {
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
    /// Updates the shared [`PollConfig`] observed by all active device polling loops.
    pub fn set_poll_config(&mut self, cfg: PollConfig) {
        *self.shared.write_poll_config() = cfg;
    }
    /// Returns a reference to the shared [`RunManagerShared`] handle.
    pub const fn shared(&self) -> &Arc<RunManagerShared> {
        &self.shared
    }
    /// Cancels all scans and device tasks, awaits bounded device shutdown, and closes GPS.
    pub fn shutdown(&mut self) {
        drop(self.shared.event_tx.send(RunManagerEvent::ShutdownStarted));

        // Cancel root token and all tracked BLE scans immediately.
        self.shared.cancel.cancel();
        {
            let mut scans = self.shared.lock_ble_scan_cancels();
            for (_, tx) in scans.drain() {
                let _ = tx.send(true);
            }
        }

        // Remove all devices gracefully with bounded timeout + abort fallback.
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
        self.gps_port = None;

        drop(self.shared.event_tx.send(RunManagerEvent::ShutdownFinished));
    }
    /// Sends [`DeviceCommand::StartAcquisition`] to all currently connected devices.
    pub fn start_acquisition_all(&mut self) {
        self.send_command_to_all(|| DeviceCommand::StartAcquisition, "StartAcquisition");
    }
    /// Sends [`DeviceCommand::StopAcquisition`] to all currently connected devices.
    pub fn stop_acquisition_all(&mut self) {
        self.send_command_to_all(|| DeviceCommand::StopAcquisition, "StopAcquisition");
    }
}

impl RunManagerShared {
    fn emit(&self, ev: RunManagerEvent) {
        drop(self.event_tx.send(ev));
    }

    fn lock_ble_scan_cancels(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<u64, watch::Sender<bool>>> {
        self.ble_scan_cancels.lock().unwrap_or_else(|poisoned| {
            tracing::error!("RunManager ble_scan_cancels lock poisoned; recovering");
            poisoned.into_inner()
        })
    }

    fn lock_devices(&self) -> std::sync::MutexGuard<'_, HashMap<String, DeviceEntry>> {
        self.devices.lock().unwrap_or_else(|poisoned| {
            tracing::error!("RunManager devices lock poisoned; recovering");
            poisoned.into_inner()
        })
    }

    fn lock_pending_adds(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        self.pending_adds.lock().unwrap_or_else(|poisoned| {
            tracing::error!("RunManager pending_adds lock poisoned; recovering");
            poisoned.into_inner()
        })
    }

    fn read_poll_config(&self) -> std::sync::RwLockReadGuard<'_, PollConfig> {
        self.poll_config.read().unwrap_or_else(|poisoned| {
            tracing::error!("RunManager poll_config read lock poisoned; recovering");
            poisoned.into_inner()
        })
    }

    fn register_ble_scan(self: &Arc<Self>) -> (BleScanGuard, watch::Receiver<bool>) {
        let id = self.next_scan_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = watch::channel(false);
        {
            let mut cancels = self.lock_ble_scan_cancels();
            if self.cancel.is_cancelled() {
                let _ = tx.send(true);
            } else {
                cancels.insert(id, tx);
            }
        }
        (
            BleScanGuard {
                shared: Arc::clone(self),
                id,
            },
            rx,
        )
    }

    fn write_poll_config(&self) -> std::sync::RwLockWriteGuard<'_, PollConfig> {
        self.poll_config.write().unwrap_or_else(|poisoned| {
            tracing::error!("RunManager poll_config write lock poisoned; recovering");
            poisoned.into_inner()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use luracs_clients::link::MockLink;
    use luracs_clients::{
        ConnectedDriver, DeviceDriver, DeviceError, WrappedRealTimePackage, WrappedSpectrumPackage,
        WrappedStatusPackage, register_driver,
    };

    struct TestDriver {
        info: DeviceInfo,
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
        assert!(
            saw_usb_found,
            "find_usb must emit RunManagerEvent::UsbFound"
        );

        rm.shutdown();
    }

    #[test]
    fn gps_reconnect_failure_preserves_existing_gps_and_has_gps() {
        let mut rm = RunManager::new(8, PollConfig::default()).unwrap();
        rm.connect_mock_gps().unwrap();
        assert!(rm.has_gps());
        drop(rm.poll());

        // Attempting to open a different non-existent serial port must fail WITHOUT
        // closing the active GPS or clearing `has_gps`.
        let err = rm.connect_serial_gps("/dev/nonexistent_tty_luracs_task7_xyz", 9600);
        assert!(err.is_err());
        assert!(rm.has_gps());
        assert!(
            rm.gps.as_ref().is_some_and(Gps::is_open),
            "existing GPS handle must remain open when replacement open fails"
        );

        // Reconnecting the SAME port closes the existing handle first; if reopening fails,
        // `has_gps` must be cleared and `GpsConnection(false)` emitted.
        rm.gps_port = Some("/dev/nonexistent_same_port_luracs".into());
        let same_err = rm.connect_serial_gps("/dev/nonexistent_same_port_luracs", 9600);
        assert!(same_err.is_err());
        assert!(!rm.has_gps());
        assert!(rm.gps.is_none());
        assert!(rm.gps_port.is_none());
        let evs = rm.poll();
        assert!(
            evs.iter()
                .any(|e| matches!(e, RunManagerEvent::GpsConnection(false))),
            "same-port reopen failure must emit GpsConnection(false)"
        );

        // Reconnect mock GPS and verify explicit disconnect still emits GpsConnection(false).
        rm.connect_mock_gps().unwrap();
        assert!(rm.has_gps());
        drop(rm.poll());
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
    fn run_manager_coalesces_backlog_spectra_and_drops_post_removal_events() {
        register_driver("RunMgrCoalesceDriver", |addr, conn| {
            Ok(ConnectedDriver {
                driver: Box::new(TestDriver::new(addr, conn, "RunMgrCoalesceDriver")),
                link: Box::new(MockLink::usb_mock("MOCK:Coalesce")),
            })
        });

        let mut rm = RunManager::new(
            8,
            PollConfig {
                update_loop_delay: 10.0,
                spectrum_update_delay: 10.0,
            },
        )
        .unwrap();

        let jh = rm.add_device(
            DeviceAddress::Other("coalesce_dev".into()),
            DeviceKind::Custom("RunMgrCoalesceDriver".into()),
            ConnectionType::Network,
        );
        rm.runtime_handle().block_on(jh).unwrap();
        std::thread::sleep(Duration::from_millis(40));
        drop(rm.poll());

        let tx = rm.shared().device_event_tx.clone();
        for i in 1..=5 {
            tx.send(DeviceEvent::SpectrumUpdated {
                name: "coalesce_dev".into(),
                data: WrappedSpectrumPackage {
                    y_axis: ndarray::Array1::from_vec(vec![i as f64; 4]),
                    live_time: i as f64,
                    ..Default::default()
                },
            })
            .unwrap();
        }
        for t in [10.0, 20.0, 30.0, 40.0] {
            tx.send(DeviceEvent::StatusUpdated {
                name: "coalesce_dev".into(),
                data: WrappedStatusPackage {
                    temperature: t,
                    ..Default::default()
                },
            })
            .unwrap();
        }

        let evs = rm.poll();
        let spectra: Vec<f64> = evs
            .iter()
            .filter_map(|e| match e {
                RunManagerEvent::SpectrumUpdated { name, data } if name == "coalesce_dev" => {
                    Some(data.live_time)
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            spectra,
            vec![5.0],
            "backlog SpectrumUpdated events must coalesce to the latest frame"
        );

        let statuses: Vec<f64> = evs
            .iter()
            .filter_map(|e| match e {
                RunManagerEvent::StatusUpdated { name, data } if name == "coalesce_dev" => {
                    Some(data.temperature)
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            statuses,
            vec![40.0],
            "backlog StatusUpdated events must coalesce to the latest frame"
        );

        // Removing an unknown device must NOT emit DeviceRemoved.
        rm.remove_device("never_existed".into(), true);
        std::thread::sleep(Duration::from_millis(40));
        let evs = rm.poll();
        assert!(
            !evs.iter().any(
                |e| matches!(e, RunManagerEvent::DeviceRemoved { name } if name == "never_existed")
            ),
            "removing a non-existent device must not emit DeviceRemoved"
        );

        // Remove the real device, then inject stale non-terminal events for it.
        rm.remove_device("coalesce_dev".into(), false);
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if rm.list_devices().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(40));
        drop(rm.poll());

        tx.send(DeviceEvent::RealTimeUpdated {
            name: "coalesce_dev".into(),
            data: WrappedRealTimePackage {
                cps: 99.0,
                dr: 1.0,
                ..Default::default()
            },
        })
        .unwrap();
        tx.send(DeviceEvent::SpectrumUpdated {
            name: "coalesce_dev".into(),
            data: WrappedSpectrumPackage {
                y_axis: ndarray::Array1::from_vec(vec![9.0; 4]),
                live_time: 9.0,
                ..Default::default()
            },
        })
        .unwrap();

        let post_evs = rm.poll();
        assert!(
            !post_evs.iter().any(|e| matches!(
                e,
                RunManagerEvent::RealTimeUpdated { name, .. }
                    | RunManagerEvent::RealTimeBuffersUpdated { name, .. }
                    | RunManagerEvent::SpectrumUpdated { name, .. }
                if name == "coalesce_dev"
            )),
            "non-terminal events for removed devices must be dropped"
        );

        rm.shutdown();
    }

    #[test]
    fn run_manager_emits_connected_and_spectrum_requested_before_frames() {
        register_driver("RunMgrOrderDriver", |addr, conn| {
            Ok(ConnectedDriver {
                driver: Box::new(TestDriver::new(addr, conn, "RunMgrOrderDriver")),
                link: Box::new(MockLink::usb_mock("MOCK:Order")),
            })
        });

        let mut rm = RunManager::new(
            8,
            PollConfig {
                update_loop_delay: 0.05,
                spectrum_update_delay: 0.05,
            },
        )
        .unwrap();

        let jh = rm.add_device(
            DeviceAddress::Other("order_dev".into()),
            DeviceKind::Custom("RunMgrOrderDriver".into()),
            ConnectionType::Network,
        );
        rm.runtime_handle().block_on(jh).unwrap();
        std::thread::sleep(Duration::from_millis(80));
        let evs = rm.poll();

        let connected_idx = evs
            .iter()
            .position(
                |e| matches!(e, RunManagerEvent::DeviceConnected { name } if name == "order_dev"),
            )
            .expect("must emit DeviceConnected");
        let spec_req_idx = evs
            .iter()
            .position(|e| matches!(e, RunManagerEvent::DeviceSpectrumRequested { device_name, .. } if device_name == "order_dev"))
            .expect("must emit DeviceSpectrumRequested");
        let first_frame_idx = evs
            .iter()
            .position(|e| {
                matches!(
                    e,
                    RunManagerEvent::RealTimeUpdated { name, .. }
                        | RunManagerEvent::StatusUpdated { name, .. }
                        | RunManagerEvent::SpectrumUpdated { name, .. }
                    if name == "order_dev"
                )
            })
            .expect("must emit at least one data frame");

        assert!(
            connected_idx < first_frame_idx,
            "DeviceConnected ({connected_idx}) must precede first data frame ({first_frame_idx})"
        );
        assert!(
            spec_req_idx < first_frame_idx,
            "DeviceSpectrumRequested ({spec_req_idx}) must precede first data frame ({first_frame_idx})"
        );

        let connecting_count = evs
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    RunManagerEvent::DeviceStateUpdated {
                        name,
                        state: DeviceState::Connecting
                    } if name == "order_dev"
                )
            })
            .count();
        assert_eq!(
            connecting_count, 0,
            "Healthy device must not flicker back to Connecting after DeviceConnected"
        );
        assert_eq!(
            rm.device_state("order_dev"),
            Some(DeviceState::Connected),
            "Device state must be Connected immediately after add_device"
        );

        rm.shutdown();
    }

    #[test]
    fn run_manager_replaces_finished_zombie_device_and_dedups_by_addr_key() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct ZombieOrLiveDriver {
            info: DeviceInfo,
            fail_immediately: bool,
        }

        #[async_trait::async_trait]
        impl DeviceDriver for ZombieOrLiveDriver {
            fn info(&self) -> DeviceInfo {
                self.info.clone()
            }
            async fn read_realtime(
                &self,
            ) -> std::result::Result<WrappedRealTimePackage, DeviceError> {
                if self.fail_immediately {
                    Err(DeviceError::NotSupported("fatal zombie test"))
                } else {
                    Ok(WrappedRealTimePackage {
                        cps: 42.0,
                        dr: 0.42,
                        ..Default::default()
                    })
                }
            }
            async fn read_status(&self) -> std::result::Result<WrappedStatusPackage, DeviceError> {
                Ok(WrappedStatusPackage::default())
            }
            async fn read_spectrum(
                &self,
            ) -> std::result::Result<WrappedSpectrumPackage, DeviceError> {
                Ok(WrappedSpectrumPackage {
                    y_axis: ndarray::Array1::zeros(self.info.channels),
                    live_time: 1.0,
                    ..Default::default()
                })
            }
        }

        static CONNECT_CALLS: AtomicUsize = AtomicUsize::new(0);
        register_driver("RunMgrZombieDedup", |_addr, conn| {
            let n = CONNECT_CALLS.fetch_add(1, Ordering::SeqCst);
            Ok(ConnectedDriver {
                driver: Box::new(ZombieOrLiveDriver {
                    info: DeviceInfo {
                        name: "FriendlyZombieDevice".into(),
                        model: "RunMgrZombieDedup".into(),
                        kind: DeviceKind::Mock,
                        channels: 8,
                        connection_type: conn,
                        supported_settings: Vec::new(),
                        settings_schema: Vec::new(),
                    },
                    fail_immediately: n == 0,
                }),
                link: Box::new(MockLink::usb_mock("MOCK:Zombie")),
            })
        });

        let mut rm = RunManager::new(
            8,
            PollConfig {
                update_loop_delay: 0.05,
                spectrum_update_delay: 0.05,
            },
        )
        .unwrap();

        // 1. Connect first instance whose runner exits fatally -> zombie entry.
        let h1 = rm.add_device(
            DeviceAddress::Other("raw-addr-zombie-1".into()),
            DeviceKind::Custom("RunMgrZombieDedup".into()),
            ConnectionType::Network,
        );
        rm.runtime_handle().block_on(h1).unwrap();
        assert_eq!(CONNECT_CALLS.load(Ordering::SeqCst), 1);

        // Wait for the runner to finish and poll its terminal state.
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut saw_error_state = false;
        while Instant::now() < deadline {
            drop(rm.poll());
            if matches!(
                rm.device_state("FriendlyZombieDevice"),
                Some(DeviceState::Error | DeviceState::ConnectionFailed)
            ) {
                saw_error_state = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            saw_error_state,
            "entry.latest_state must update on PollFailed/fatal exit"
        );

        // Wait until the finished handle is actually marked finished.
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            let finished = rm
                .shared()
                .lock_devices()
                .get("FriendlyZombieDevice")
                .is_some_and(|e| e.handle.is_finished());
            if finished {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        // 2. Reconnect with the same addr_key -> must replace the finished zombie.
        let h2 = rm.add_device(
            DeviceAddress::Other("raw-addr-zombie-1".into()),
            DeviceKind::Custom("RunMgrZombieDedup".into()),
            ConnectionType::Network,
        );
        rm.runtime_handle().block_on(h2).unwrap();
        assert_eq!(
            CONNECT_CALLS.load(Ordering::SeqCst),
            2,
            "reconnecting over a finished zombie device must succeed"
        );
        // Verify the replacement device is actually alive and emitting frames.
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut saw_live_rt = false;
        while Instant::now() < deadline {
            if rm.poll().iter().any(|e| {
                matches!(
                    e,
                    RunManagerEvent::RealTimeUpdated { name, data }
                        if name == "FriendlyZombieDevice" && (data.cps - 42.0).abs() < 1e-9
                )
            }) {
                saw_live_rt = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(
            saw_live_rt,
            "replacement device must actively emit RealTimeUpdated after replacing zombie"
        );

        // 3. Reconnecting again while live with the same addr_key must dedup BEFORE factory.
        let h3 = rm.add_device(
            DeviceAddress::Other("raw-addr-zombie-1".into()),
            DeviceKind::Custom("RunMgrZombieDedup".into()),
            ConnectionType::Network,
        );
        rm.runtime_handle().block_on(h3).unwrap();
        assert_eq!(
            CONNECT_CALLS.load(Ordering::SeqCst),
            2,
            "duplicate add with same addr_key must be deduplicated before connect_device"
        );

        rm.shutdown();
    }

    #[test]
    fn run_manager_shutdown_cancels_in_flight_tasks_with_bounded_timeout() {
        use luracs_clients::link::{DeviceLink, LinkError, LinkStatus, ReconnectPolicy};

        struct HangingCloseLink;

        #[async_trait::async_trait]
        impl DeviceLink for HangingCloseLink {
            async fn send(&self, _data: &[u8]) -> std::result::Result<(), LinkError> {
                Ok(())
            }
            async fn recv(&self, _timeout: Duration) -> std::result::Result<Vec<u8>, LinkError> {
                Ok(Vec::new())
            }
            async fn reconnect(
                &self,
                _cancel: &luracs_clients::CancelToken,
            ) -> std::result::Result<(), LinkError> {
                Ok(())
            }
            async fn close(&self) -> std::result::Result<(), LinkError> {
                std::future::pending::<()>().await;
                Ok(())
            }
            fn status(&self) -> LinkStatus {
                LinkStatus::Connected
            }
            fn reconnect_policy(&self) -> &ReconnectPolicy {
                static POLICY: std::sync::OnceLock<ReconnectPolicy> = std::sync::OnceLock::new();
                POLICY.get_or_init(ReconnectPolicy::never)
            }
            fn address_name(&self) -> &str {
                "HangingCloseLink"
            }
        }

        register_driver("RunMgrHangShutdown", |addr, conn| {
            Ok(ConnectedDriver {
                driver: Box::new(TestDriver::new(addr, conn, "RunMgrHangShutdown")),
                link: Box::new(HangingCloseLink),
            })
        });

        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut rm = RunManager::new(
                8,
                PollConfig {
                    update_loop_delay: 0.05,
                    spectrum_update_delay: 0.05,
                },
            )
            .unwrap();
            let jh = rm.add_device(
                DeviceAddress::Other("hang_dev".into()),
                DeviceKind::Custom("RunMgrHangShutdown".into()),
                ConnectionType::Network,
            );
            rm.runtime_handle().block_on(jh).unwrap();
            std::thread::sleep(Duration::from_millis(50));

            let start = Instant::now();
            rm.shutdown();
            let elapsed = start.elapsed();
            let evs = rm.poll();
            drop(done_tx.send((elapsed, evs)));
        });

        let (elapsed, evs) = done_rx
            .recv_timeout(Duration::from_secs(8))
            .expect("RunManager::shutdown() must not hang on a stalled device link");
        assert!(
            elapsed < Duration::from_secs(7),
            "shutdown should complete within bounded timeout, took {elapsed:?}"
        );
        let stopped_idx = evs.iter().position(|e| {
            matches!(
                e,
                RunManagerEvent::DeviceStateUpdated {
                    name,
                    state: DeviceState::Stopped,
                } if name == "hang_dev"
            )
        });
        let removed_idx = evs.iter().position(
            |e| matches!(e, RunManagerEvent::DeviceRemoved { name } if name == "hang_dev"),
        );
        assert!(
            matches!((stopped_idx, removed_idx), (Some(s), Some(r)) if s < r),
            "force-aborted runner must emit DeviceState::Stopped before DeviceRemoved, got {evs:?}"
        );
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

        // Register a live device so non-terminal events (SpectrumUpdated) are accepted
        register_driver("RunMgrExtraDummy", |addr, conn| {
            Ok(ConnectedDriver {
                driver: Box::new(TestDriver::new(addr, conn, "RunMgrExtraDummy")),
                link: Box::new(MockLink::usb_mock("MOCK:Extra")),
            })
        });
        let h_extra = rm.add_device(
            DeviceAddress::Other("u_extra".into()),
            DeviceKind::Custom("RunMgrExtraDummy".into()),
            ConnectionType::Network,
        );
        rm.runtime_handle().block_on(h_extra).unwrap();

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
    fn run_manager_skips_spectrum_events_for_zero_channel_dosimeter() {
        register_driver("ZeroChannelDosimeter", |_addr, conn| {
            struct ZeroChDriver(ConnectionType);
            #[async_trait::async_trait]
            impl DeviceDriver for ZeroChDriver {
                fn info(&self) -> DeviceInfo {
                    DeviceInfo {
                        name: "RadiaCode Zero#RC-410-000400".into(),
                        model: "RadiaCode Zero".into(),
                        kind: DeviceKind::Radiacode,
                        channels: 0,
                        connection_type: self.0,
                        supported_settings: Vec::new(),
                        settings_schema: Vec::new(),
                    }
                }
                async fn read_realtime(
                    &self,
                ) -> std::result::Result<WrappedRealTimePackage, DeviceError> {
                    Ok(WrappedRealTimePackage {
                        cps: 0.95,
                        dr: 0.05,
                        ..Default::default()
                    })
                }
                async fn read_spectrum(
                    &self,
                ) -> std::result::Result<WrappedSpectrumPackage, DeviceError> {
                    Err(DeviceError::NotSupported("spectrum"))
                }
                async fn read_status(
                    &self,
                ) -> std::result::Result<WrappedStatusPackage, DeviceError> {
                    Ok(WrappedStatusPackage::default())
                }
            }
            Ok(ConnectedDriver {
                driver: Box::new(ZeroChDriver(conn)),
                link: Box::new(luracs_clients::link::MockLink::ble_mock("BLE:RC-410")),
            })
        });

        let mut rm = RunManager::new(
            8,
            PollConfig {
                update_loop_delay: 0.05,
                spectrum_update_delay: 0.05,
            },
        )
        .unwrap();
        let h = rm.add_device(
            DeviceAddress::Ble {
                name: "RadiaCode Zero#RC-410-000400".into(),
                address: None,
            },
            DeviceKind::Custom("ZeroChannelDosimeter".into()),
            ConnectionType::Ble,
        );
        rm.runtime_handle().block_on(h).unwrap();

        std::thread::sleep(Duration::from_millis(80));
        let mut evs = rm.poll();
        assert!(
            evs.iter().any(|e| matches!(
                e,
                RunManagerEvent::DeviceConnected { name } if name == "RadiaCode Zero#RC-410-000400"
            ))
        );
        assert!(
            !evs.iter()
                .any(|e| matches!(e, RunManagerEvent::DeviceSpectrumRequested { .. })),
            "zero-channel dosimeter must not request a 0-bin spectrum: {evs:?}"
        );

        rm.remove_device("RadiaCode Zero#RC-410-000400".into(), true);
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline {
            evs.extend(rm.poll());
            if evs
                .iter()
                .any(|e| matches!(e, RunManagerEvent::DeviceRemoved { .. }))
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            !evs.iter()
                .any(|e| matches!(e, RunManagerEvent::DeviceSpectrumRemovalRequested { .. })),
            "zero-channel dosimeter must not emit DeviceSpectrumRemovalRequested: {evs:?}"
        );
        rm.shutdown();
    }

    #[test]
    fn run_manager_from_settings_reads_and_trims_ortec_rbf_dir() {
        let dir = std::env::temp_dir().join(format!(
            "luracs_test_rm_rbf_dir_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        let paths = crate::settings::Paths::with_overrides(
            crate::settings::PathOverrides::new()
                .base(dir.clone())
                .config(dir.join("cfg"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.clone()),
        )
        .unwrap();
        let mut settings = Settings::with_paths(paths);
        settings.scanning.ortec_rbf_dir = Some("  /opt/ortec/rbf  ".into());

        let mut rm = RunManager::from_settings(&settings).unwrap();
        assert_eq!(rm.ortec_rbf_dir(), Some(Path::new("/opt/ortec/rbf")));
        rm.set_ortec_rbf_dir(None);
        assert_eq!(rm.ortec_rbf_dir(), None);
        rm.shutdown();

        settings.scanning.ortec_rbf_dir = Some("   ".into());
        let mut rm_blank = RunManager::from_settings(&settings).unwrap();
        assert_eq!(rm_blank.ortec_rbf_dir(), None);
        rm_blank.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }

    impl TestDriver {
        fn new(addr: DeviceAddress, conn: ConnectionType, model: &str) -> Self {
            let name = match addr {
                DeviceAddress::Other(s) | DeviceAddress::Ble { name: s, .. } => s,
                DeviceAddress::Network { host, .. } => host,
                DeviceAddress::Serial { port, .. } => port,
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
        async fn read_spectrum(&self) -> std::result::Result<WrappedSpectrumPackage, DeviceError> {
            Ok(WrappedSpectrumPackage {
                y_axis: ndarray::Array1::zeros(self.info.channels),
                live_time: 1.0,
                ..Default::default()
            })
        }
        async fn read_status(&self) -> std::result::Result<WrappedStatusPackage, DeviceError> {
            Ok(WrappedStatusPackage::default())
        }
    }
}
