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
    id: u64,
    shared: Arc<RunManagerShared>,
}

struct DeviceEntry {
    addr_key: String,
    address: DeviceAddress,
    cancel: CancelToken,
    cps_buffer: BoundedDeque<f64>,
    dr_buffer: BoundedDeque<f64>,
    handle: DeviceHandle,
    info: DeviceInfo,
    last_setting_feedback: Option<(String, Result<(), String>)>,
    latest_state: Option<DeviceState>,
    latest_status: Option<luracs_clients::WrappedStatusPackage>,
    setting_feedback_version: u64,
    settings_values: HashMap<String, luracs_clients::SettingValue>,
    settings_version: u64,
}

struct PendingAddGuard {
    addr_key: Option<String>,
    shared: Arc<RunManagerShared>,
}

/// Convenience result alias for [`RunManager`] operations.
pub type RunManagerResult<T> = Result<T, RunManagerError>;

/// Orchestrates connected detector runners, GPS polling, and BLE/USB discovery scans.
pub struct RunManager {
    device_event_rx: mpsc::UnboundedReceiver<DeviceEvent>,
    event_rx: mpsc::UnboundedReceiver<RunManagerEvent>,
    gps: Option<Gps>,
    gps_port: Option<String>,
    has_gps: bool,
    ortec_rbf_dir: Option<PathBuf>,
    poll_start_time: Instant,
    shared: Arc<RunManagerShared>,
    // Dropped last so async handles (such as GPS `SerialStream`) deregister before runtime shutdown.
    tokio_runtime: tokio::runtime::Runtime,
}

/// Error returned when initializing [`RunManager`] or opening a GPS transport.
#[derive(Debug, Error)]
pub enum RunManagerError {
    /// Serial or mock GPS transport error.
    #[error("GPS error: {0}")]
    Gps(#[from] GpsError),
    /// Failed to construct the internal multi-threaded Tokio runtime.
    #[error("runtime initialization failed: {0}")]
    Runtime(String),
}

/// Thread-safe state shared between [`RunManager`] and its spawned async tasks.
pub struct RunManagerShared {
    ble_scan_cancels: Mutex<HashMap<u64, watch::Sender<bool>>>,
    cancel: CancelToken,
    device_event_tx: mpsc::UnboundedSender<DeviceEvent>,
    // INVARIANT: Lock ordering is strictly `devices` -> `pending_adds`. Never acquire
    // `devices` while holding `pending_adds`.
    devices: Mutex<HashMap<String, DeviceEntry>>,
    event_tx: mpsc::UnboundedSender<RunManagerEvent>,
    handle: tokio::runtime::Handle,
    next_scan_id: AtomicU64,
    pending_adds: Mutex<HashSet<String>>,
    poll_config: Arc<RwLock<PollConfig>>,
    queue_len: usize,
}

impl std::fmt::Debug for RunManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunManager")
            .field("has_gps", &self.has_gps)
            .field("gps_port", &self.gps_port)
            .field("ortec_rbf_dir", &self.ortec_rbf_dir)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for RunManagerShared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunManagerShared")
            .field("queue_len", &self.queue_len)
            .finish_non_exhaustive()
    }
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
            addr_key: Some(addr_key),
            shared,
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
    /// Spawns stateful in-memory debug mocks for every supported detector client.
    pub fn add_all_debug_mocks(&mut self) {
        for &kind in luracs_clients::DebugMockKind::all() {
            drop(self.add_debug_mock(kind));
        }
    }

    /// Spawns a stateful in-memory debug mock detector of the given `kind`.
    pub fn add_debug_mock(
        &mut self,
        kind: luracs_clients::DebugMockKind,
    ) -> tokio::task::JoinHandle<()> {
        let shared = Arc::clone(&self.shared);
        self.shared.handle.spawn(async move {
            add_debug_mock_async(shared, kind).await;
        })
    }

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
    pub fn connect_bluetooth_list(
        &mut self,
        targets: &[String],
        timeout: Duration,
    ) -> RunManagerResult<()> {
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
                        let matched = devices.iter().find(|dev| {
                            dev.address.eq_ignore_ascii_case(&target)
                                || dev.name.as_deref().is_some_and(|dev_name| {
                                    dev_name.to_ascii_lowercase().contains(&lower_target)
                                })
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
                                name: dev_name.to_owned(),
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
    pub fn connect_mock_gps(&mut self) -> RunManagerResult<()> {
        self.connect_serial_gps("Mock", 9600)
    }

    /// Opens a serial NMEA GPS connection on `port` at `baud_rate` and emits [`RunManagerEvent::GpsConnection`].
    ///
    /// # Errors
    ///
    /// Returns [`RunManagerError::Gps`] if opening `port` fails.
    pub fn connect_serial_gps(&mut self, port: &str, baud_rate: u32) -> RunManagerResult<()> {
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
        self.gps_port = Some(port.to_owned());
        self.has_gps = true;
        tracing::info!(port = %port, baud_rate, "Connected GPS");
        drop(
            self.shared
                .event_tx
                .send(RunManagerEvent::GpsConnection(true)),
        );
        Ok(())
    }

    /// Returns `(name, address)` for every currently active (non-finished) connected device.
    pub fn connected_device_addresses(&self) -> Vec<(String, DeviceAddress)> {
        self.shared
            .lock_devices()
            .iter()
            .filter(|(_, entry)| !entry.handle.is_finished())
            .map(|(name, entry)| (name.clone(), entry.address.clone()))
            .collect()
    }

    /// Returns the most recent `(setting_id, result)` feedback for device `name`, if any.
    pub fn device_setting_feedback(&self, name: &str) -> Option<(String, Result<(), String>)> {
        self.shared
            .lock_devices()
            .get(name)
            .and_then(|entry| entry.last_setting_feedback.clone())
    }

    /// Returns the monotonically versioned `(feedback_version, setting_id, result)` feedback for device `name`, if any.
    pub fn device_setting_feedback_versioned(
        &self,
        name: &str,
    ) -> Option<(u64, String, Result<(), String>)> {
        self.shared.lock_devices().get(name).and_then(|entry| {
            entry
                .last_setting_feedback
                .as_ref()
                .map(|(id, res)| (entry.setting_feedback_version, id.clone(), res.clone()))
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
            .map(|entry| (entry.settings_version, entry.settings_values.clone()))
    }

    /// Returns the most recently observed [`DeviceState`] for device `name`, if connected.
    pub fn device_state(&self, name: &str) -> Option<DeviceState> {
        self.shared
            .lock_devices()
            .get(name)
            .and_then(|entry| entry.latest_state)
    }

    /// Returns the most recently observed status telemetry packet for device `name`, if connected.
    pub fn device_status(&self, name: &str) -> Option<luracs_clients::WrappedStatusPackage> {
        self.shared
            .lock_devices()
            .get(name)
            .and_then(|entry| entry.latest_status)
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
    pub fn find_bluetooth(&mut self, timeout: Duration) -> RunManagerResult<()> {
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
            match tokio::task::spawn_blocking(scan_usb_devices).await {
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
    pub fn from_settings(settings: &Settings) -> RunManagerResult<Self> {
        let poll_config = PollConfig {
            update_loop_delay: settings.scanning.update_loop_delay_s,
            spectrum_update_delay: settings.scanning.spectrum_update_delay_s,
        };
        let mut mgr = Self::new(settings.real_time.values_buffer_length, poll_config)?;
        mgr.ortec_rbf_dir = settings
            .scanning
            .ortec_rbf_dir
            .as_deref()
            .map(str::trim)
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from);
        Ok(mgr)
    }

    /// Returns a cloned [`DeviceInfo`] for the connected device `name`, if present.
    pub fn get_device(&self, name: &str) -> Option<DeviceInfo> {
        self.shared
            .lock_devices()
            .get(name)
            .map(|entry| entry.info.clone())
    }

    fn handle_cmd_connect_device(
        &mut self,
        address: DeviceAddress,
        kind: DeviceKind,
        connection: ConnectionType,
        use_gps: bool,
    ) {
        let fpga_dir = self.ortec_rbf_dir.clone();
        drop(self.add_device_with_options(
            address,
            kind,
            connection,
            ConnectOptions { use_gps, fpga_dir },
        ));
    }

    fn handle_cmd_connect_mock_gps(&mut self) {
        if let Err(err) = self.connect_mock_gps() {
            tracing::error!(error = %err, "Failed to start mock GPS");
            self.shared.emit(RunManagerEvent::GpsError {
                title: "Mock GPS Error".into(),
                message: format!("Failed to start Mock GPS: {err}"),
            });
        }
    }

    fn handle_cmd_connect_serial_gps(&mut self, port: &str, baud_rate: u32) {
        if let Err(err) = self.connect_serial_gps(port, baud_rate) {
            tracing::error!(
                port = %port,
                baud_rate,
                error = %err,
                "Failed to connect serial GPS"
            );
            self.shared.emit(RunManagerEvent::GpsError {
                title: "Serial GPS Error".into(),
                message: format!("Failed to open {port} at {baud_rate} baud: {err}"),
            });
        }
    }

    fn handle_cmd_retry_bluetooth(&mut self, name: &str) {
        if let Err(err) = self.connect_bluetooth_list(&[name.to_owned()], Duration::from_secs(5)) {
            tracing::warn!(name, error = %err, "Bluetooth reconnect failed");
        }
    }

    /// Executes an [`AppCommand`](crate::core::AppCommand) targeting device or GPS orchestration.
    pub fn handle_command(&mut self, cmd: &crate::core::AppCommand) {
        use crate::core::AppCommand;
        match cmd {
            AppCommand::DisconnectDevice {
                name,
                remove_spectrum,
            } => self.remove_device(name.clone(), *remove_spectrum),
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
                self.handle_cmd_connect_device(
                    address.clone(),
                    kind.clone(),
                    *connection,
                    *use_gps,
                );
            }
            AppCommand::AddMockDevice => self.add_mock_device(),
            AppCommand::RetryBluetooth { name } => self.handle_cmd_retry_bluetooth(name),
            AppCommand::ConnectSerialGps { port, baud_rate } => {
                self.handle_cmd_connect_serial_gps(port, *baud_rate);
            }
            AppCommand::ConnectMockGps => self.handle_cmd_connect_mock_gps(),
            AppCommand::DisconnectGps => self.disconnect_gps(),
            AppCommand::PushExternalGpsData(data) => self.push_external_gps_data(data.clone()),
            AppCommand::CreateSpectrum { .. }
            | AppCommand::RemoveSpectrum { .. }
            | AppCommand::UpdateForeground { .. }
            | AppCommand::AddSpectrogram { .. }
            | AppCommand::CloseSpectrogram { .. }
            | AppCommand::ResizeSpectrogramDeque(_)
            | AppCommand::SetSpectrogramPaused { .. }
            | AppCommand::AddSpectrogramRoi { .. }
            | AppCommand::RemoveSpectrogramRoi { .. }
            | AppCommand::ClearSpectrogramRois
            | AppCommand::SetSpectrogramRoiEditMode(_)
            | AppCommand::UpdateSpectrogramRoiBounds { .. }
            | AppCommand::UpdateSpectrogramRoiAlias { .. }
            | AppCommand::FitRoi { .. }
            | AppCommand::SetRoiEmission { .. }
            | AppCommand::RefitRois { .. }
            | AppCommand::SetRoiOwner { .. }
            | AppCommand::AddRoi(_)
            | AppCommand::RemoveRoi { .. }
            | AppCommand::CalibrateSpectrum { .. }
            | AppCommand::ImportSpectrumBundle(_)
            | AppCommand::SetTheme { .. }
            | AppCommand::SetSpectrumVisibility { .. }
            | AppCommand::SetSpectrumColor { .. }
            | AppCommand::ClearSpectrumBackground { .. }
            | AppCommand::RenameSpectrum { .. }
            | AppCommand::SetSpectrumRemark { .. }
            | AppCommand::SetSpectrumBackgroundFromLoaded { .. }
            | AppCommand::ImportSpectrumBackgroundFile { .. }
            | AppCommand::SetSpectrumInstrumentFromLibrary { .. }
            | AppCommand::SetRoiCps(_)
            | AppCommand::TrackSelectedNuclide { .. }
            | AppCommand::AddAndSelectRoi(_)
            | AppCommand::AddAndFitRoi(_)
            | AppCommand::AddRois(_)
            | AppCommand::AddAndFitRois(_)
            | AppCommand::PasteRoiAt { .. }
            | AppCommand::ClearAllRois
            | AppCommand::SelectRoi(_)
            | AppCommand::SetRoiBoundRaw { .. }
            | AppCommand::SetRoiBkgSub(_)
            | AppCommand::SetInstrumentCalibration { .. }
            | AppCommand::SetInstrumentResolution { .. }
            | AppCommand::SetInstrumentEfficiency { .. }
            | AppCommand::CreateDeconvolvedSpectrum { .. }
            | AppCommand::RunFileIndex
            | AppCommand::LoadLibrarySpectrum { .. }
            | AppCommand::LoadLibrarySpectrogram { .. }
            | AppCommand::LoadRoisToSpectrum(_)
            | AppCommand::LoadRoisToSpectrogram(_)
            | AppCommand::DeleteLibraryFile { .. }
            | AppCommand::UpdateLibrarySpectrum { .. }
            | AppCommand::RenameLibrarySpectrogram { .. }
            | AppCommand::UpdateLibraryRois { .. }
            | AppCommand::SaveLibraryInstrument { .. }
            | AppCommand::SetTabbedSpectrumView(_)
            | AppCommand::StartSpectrogram { .. }
            | AppCommand::ExportDataLibrary { .. }
            | AppCommand::ImportDataLibrary { .. }
            | AppCommand::ImportDriverFiles { .. }
            | AppCommand::ImportPaths { .. }
            | AppCommand::UpdateRoiSettings { .. }
            | AppCommand::SendDeviceCommand { .. }
            | AppCommand::SaveSpectrumToLibrary { .. }
            | AppCommand::SaveRoisToLibrary { .. }
            | AppCommand::SetSpectrumBackground { .. }
            | AppCommand::EstimateContinuumBackground { .. }
            | AppCommand::ExportSpectrogramToSpectrum { .. } => {}
        }
    }

    fn handle_device_command_failed(&self, name: String, command: &str, message: &str) {
        tracing::warn!(
            device = %name,
            command = %command,
            "Device command failed: {message}"
        );
        self.shared.emit(RunManagerEvent::DeviceError {
            name,
            error: format!("{command}: {message}"),
        });
    }

    fn handle_device_event(&self, ev: DeviceEvent) {
        match ev {
            DeviceEvent::RealTimeUpdated { name, data } => self.handle_realtime_event(name, data),
            DeviceEvent::StatusUpdated { name, data } => self.handle_status_event(name, data),
            DeviceEvent::SpectrumUpdated { name, data } => {
                self.handle_device_spectrum_updated(name, data);
            }
            DeviceEvent::DeviceStateUpdated { name, state } => {
                self.handle_state_updated_event(name, state);
            }
            DeviceEvent::GpsUpdated { name, data } => self.handle_device_gps_updated(name, data),
            DeviceEvent::Reconnected { name } => self.handle_device_reconnected(&name),
            DeviceEvent::PollBehindSchedule { name, behind_secs } => {
                self.handle_device_poll_behind(&name, behind_secs);
            }
            DeviceEvent::PollFailed {
                name,
                state,
                reason,
            } => self.handle_device_poll_failed(name, state, reason),
            DeviceEvent::DeviceInfoUpdated { name, info } => {
                self.handle_device_info_event(name, info);
            }
            DeviceEvent::SettingsSnapshot { name, values } => {
                self.handle_settings_snapshot_event(name, values);
            }
            DeviceEvent::SettingApplyResult { name, id, result } => {
                self.handle_setting_apply_result_event(name, id, result);
            }
            DeviceEvent::CommandFailed {
                name,
                command,
                message,
            } => self.handle_device_command_failed(name, &command, &message),
            DeviceEvent::TaskPanicked { name, reason } => {
                self.handle_device_task_panicked(name, reason);
            }
        }
    }

    fn handle_device_gps_updated(&self, name: String, data: luracs_clients::GpsData) {
        if self.shared.lock_devices().contains_key(&name) {
            self.shared
                .emit(RunManagerEvent::DeviceGpsUpdated { name, data });
        }
    }

    fn handle_device_info_event(&self, name: String, info: DeviceInfo) {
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
                    .emit(RunManagerEvent::DeviceSpectrumRemovalRequested { name: name.clone() });
            }
            if next_channels > 0 {
                self.shared.emit(RunManagerEvent::DeviceSpectrumRequested {
                    device_name: name.clone(),
                    channels: next_channels,
                    connection: name,
                });
            }
        }
    }

    fn handle_device_poll_behind(&self, name: &str, behind_secs: f64) {
        if self.shared.lock_devices().contains_key(name) {
            tracing::warn!(device = %name, behind_secs, "poll loop behind schedule");
        }
    }

    fn handle_device_poll_failed(&self, name: String, state: DeviceState, reason: String) {
        tracing::error!(device = %name, ?state, reason = %reason, "Device poll failed");
        if let Some(entry) = self.shared.lock_devices().get_mut(&name) {
            entry.latest_state = Some(state);
        }
        self.shared.emit(RunManagerEvent::DeviceStateUpdated {
            name: name.clone(),
            state,
        });
        self.shared.emit(RunManagerEvent::DeviceError {
            name,
            error: reason,
        });
    }

    fn handle_device_reconnected(&self, name: &str) {
        if self.shared.lock_devices().contains_key(name) {
            tracing::info!(device = %name, "device reconnected");
        }
    }

    fn handle_device_spectrum_updated(
        &self,
        name: String,
        data: luracs_clients::WrappedSpectrumPackage,
    ) {
        if self.shared.lock_devices().contains_key(&name) {
            self.shared
                .emit(RunManagerEvent::SpectrumUpdated { name, data });
        }
    }

    fn handle_device_task_panicked(&self, name: String, reason: String) {
        tracing::error!(device = %name, reason = %reason, "Device runner task panicked");
        if let Some(entry) = self.shared.lock_devices().get_mut(&name) {
            entry.latest_state = Some(DeviceState::Error);
        }
        self.shared.emit(RunManagerEvent::DeviceStateUpdated {
            name: name.clone(),
            state: DeviceState::Error,
        });
        self.shared.emit(RunManagerEvent::DeviceError {
            name,
            error: reason,
        });
    }

    fn handle_realtime_event(&self, name: String, data: luracs_clients::WrappedRealTimePackage) {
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
        self.shared.emit(RunManagerEvent::RealTimeBuffersUpdated {
            name: name.clone(),
            cps: cps_vec,
            dr: dr_vec,
        });
        self.shared
            .emit(RunManagerEvent::RealTimeUpdated { name, data });
    }

    fn handle_setting_apply_result_event(
        &self,
        name: String,
        id: String,
        result: Result<(), String>,
    ) {
        let present = {
            let mut devices = self.shared.lock_devices();
            if let Some(entry) = devices.get_mut(&name) {
                entry.last_setting_feedback = Some((id.clone(), result.clone()));
                entry.setting_feedback_version = entry.setting_feedback_version.wrapping_add(1);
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

    fn handle_settings_snapshot_event(
        &self,
        name: String,
        values: HashMap<String, luracs_clients::SettingValue>,
    ) {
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

    fn handle_state_updated_event(&self, name: String, state: DeviceState) {
        let present = {
            let mut devices = self.shared.lock_devices();
            if let Some(entry) = devices.get_mut(&name) {
                entry.latest_state = Some(state);
                true
            } else {
                false
            }
        };
        if present || is_terminal_device_state(state) {
            self.shared
                .emit(RunManagerEvent::DeviceStateUpdated { name, state });
        }
    }

    fn handle_status_event(&self, name: String, data: luracs_clients::WrappedStatusPackage) {
        let present = {
            let mut devices = self.shared.lock_devices();
            if let Some(entry) = devices.get_mut(&name) {
                if let Some(st) = data.device_state {
                    entry.latest_state = Some(st);
                }
                entry.latest_status = Some(data);
                true
            } else {
                false
            }
        };
        if present {
            self.shared
                .emit(RunManagerEvent::StatusUpdated { name, data });
        }
    }

    /// Returns `true` if a standalone or external GPS source is currently active.
    pub const fn has_gps(&self) -> bool {
        self.has_gps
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
    pub fn new(queue_len: usize, poll_config: PollConfig) -> RunManagerResult<Self> {
        let tokio_runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|err| RunManagerError::Runtime(err.to_string()))?;

        let (device_tx, device_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::unbounded_channel();

        let shared = Arc::new(RunManagerShared {
            ble_scan_cancels: Mutex::new(HashMap::new()),
            cancel: CancelToken::new(),
            device_event_tx: device_tx,
            devices: Mutex::new(HashMap::new()),
            event_tx,
            handle: tokio_runtime.handle().clone(),
            next_scan_id: AtomicU64::new(0),
            pending_adds: Mutex::new(HashSet::new()),
            poll_config: Arc::new(RwLock::new(poll_config)),
            queue_len,
        });

        Ok(Self {
            device_event_rx: device_rx,
            event_rx,
            gps: None,
            gps_port: None,
            has_gps: false,
            ortec_rbf_dir: None,
            poll_start_time: Instant::now(),
            shared,
            tokio_runtime,
        })
    }

    /// Returns the configured ORTEC `digiBASE` `.rbf` FPGA firmware directory, if any.
    #[must_use]
    pub fn ortec_rbf_dir(&self) -> Option<&Path> {
        self.ortec_rbf_dir.as_deref()
    }

    /// Drains GPS and device events, updates rolling rate buffers, and returns
    /// accumulated [`RunManagerEvent`]s for the current frame.
    pub fn poll(&mut self) -> Vec<RunManagerEvent> {
        self.poll_gps();
        self.poll_device_events();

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

    fn poll_device_events(&mut self) {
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
                DeviceEvent::RealTimeUpdated { .. }
                | DeviceEvent::DeviceStateUpdated { .. }
                | DeviceEvent::GpsUpdated { .. }
                | DeviceEvent::Reconnected { .. }
                | DeviceEvent::PollBehindSchedule { .. }
                | DeviceEvent::PollFailed { .. }
                | DeviceEvent::DeviceInfoUpdated { .. }
                | DeviceEvent::SettingsSnapshot { .. }
                | DeviceEvent::SettingApplyResult { .. }
                | DeviceEvent::CommandFailed { .. }
                | DeviceEvent::TaskPanicked { .. } => {}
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
                DeviceEvent::RealTimeUpdated { .. }
                | DeviceEvent::StatusUpdated { .. }
                | DeviceEvent::SpectrumUpdated { .. }
                | DeviceEvent::DeviceStateUpdated { .. }
                | DeviceEvent::GpsUpdated { .. }
                | DeviceEvent::Reconnected { .. }
                | DeviceEvent::PollBehindSchedule { .. }
                | DeviceEvent::PollFailed { .. }
                | DeviceEvent::DeviceInfoUpdated { .. }
                | DeviceEvent::SettingsSnapshot { .. }
                | DeviceEvent::SettingApplyResult { .. }
                | DeviceEvent::CommandFailed { .. }
                | DeviceEvent::TaskPanicked { .. } => {}
            }
            self.handle_device_event(ev);
        }
    }

    fn poll_gps(&mut self) {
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

    fn send_command_to_all(&self, cmd_fn: impl Fn() -> DeviceCommand, label: &str) {
        let failures: Vec<(String, String)> = {
            let devices = self.shared.lock_devices();
            devices
                .iter()
                .filter_map(|(name, entry)| {
                    entry
                        .handle
                        .try_send_command(cmd_fn())
                        .err()
                        .map(|err| (name.clone(), format!("Failed to send {label}: {err}")))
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
            if let Some(entry) = devices.get(name) {
                entry
                    .handle
                    .try_send_command(cmd)
                    .err()
                    .map(|err| format!("Failed to send device command: {err}"))
            } else {
                tracing::warn!(
                    device = %name,
                    ?cmd,
                    "Cannot send command: device not connected"
                );
                Some(format!("Device {name:?} is not connected"))
            }
        };
        if let Some(error) = send_err {
            tracing::warn!(device = %name, %error, "Device command delivery failed");
            self.shared.emit(RunManagerEvent::DeviceError {
                name: name.to_owned(),
                error,
            });
        }
    }

    /// Sets the optional ORTEC `digiBASE` `.rbf` FPGA firmware directory used for USB connects.
    pub fn set_ortec_rbf_dir(&mut self, dir: Option<PathBuf>) {
        self.ortec_rbf_dir = dir;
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
            let mut scan_ids: Vec<u64> = scans.keys().copied().collect();
            scan_ids.sort_unstable();
            for scan_id in scan_ids {
                if let Some(tx) = scans.remove(&scan_id) {
                    let _send_res = tx.send(true);
                }
            }
        }

        // Remove all devices gracefully with bounded timeout + abort fallback.
        let shared = Arc::clone(&self.shared);
        self.tokio_runtime.block_on(async move {
            let device_names: Vec<String> = shared.lock_devices().keys().cloned().collect();
            let mut tasks = Vec::new();
            for name in device_names {
                let shared_clone = Arc::clone(&shared);
                tasks.push(tokio::spawn(async move {
                    remove_device_async(shared_clone, name, false).await;
                }));
            }
            for task in tasks {
                drop(task.await);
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
                let _send_res = tx.send(true);
            } else {
                cancels.insert(id, tx);
            }
        }
        (
            BleScanGuard {
                id,
                shared: Arc::clone(self),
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

async fn add_debug_mock_async(shared: Arc<RunManagerShared>, kind: luracs_clients::DebugMockKind) {
    if shared.cancel.is_cancelled() {
        return;
    }
    let address = kind.debug_address();
    let addr_key = address.display_name();
    let conn_type = kind.connection_type();
    {
        let mut pending = shared.lock_pending_adds();
        if !pending.insert(addr_key.clone()) {
            return;
        }
    }
    let mut pending_guard = PendingAddGuard::new(Arc::clone(&shared), addr_key.clone());

    let connected = luracs_clients::connect_debug_mock(kind);
    let init_res = tokio::select! {
        biased;
        () = shared.cancel.cancelled() => {
            drop(connected.link.close().await);
            return;
        }
        res = connected.driver.on_reconnect() => res,
    };
    if let Err(err) = init_res {
        tracing::error!(kind = %kind, error = %err, "Debug mock initialization failed");
        drop(connected.link.close().await);
        return;
    }

    register_connected_device(
        &shared,
        connected,
        address,
        &addr_key,
        conn_type,
        &mut pending_guard,
    )
    .await;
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
            .find(|(key, entry)| key.as_str() == addr_key || entry.addr_key == addr_key)
            .map(|(key, _)| key.clone());
        if let Some(key) = existing_key {
            if devices
                .get(&key)
                .is_some_and(|entry| entry.handle.is_finished())
            {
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
        shutdown_device_entry(old).await;
    }

    let connect_res = tokio::select! {
        biased;
        () = shared.cancel.cancelled() => return,
        res = connect_device_with_options(kind, conn_type, address.clone(), options) => res,
    };

    let connected = match connect_res {
        Ok(conn) => conn,
        Err(err) => {
            tracing::error!(address = %addr_key, ?conn_type, error = %err, "Device connection failed");
            shared.emit(RunManagerEvent::DeviceStateUpdated {
                name: addr_key.clone(),
                state: DeviceState::ConnectionFailed,
            });
            shared.emit(RunManagerEvent::DeviceError {
                name: addr_key,
                error: err.to_string(),
            });
            return;
        }
    };

    register_connected_device(
        &shared,
        connected,
        address,
        &addr_key,
        conn_type,
        &mut pending_guard,
    )
    .await;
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

fn register_commit_entry(
    shared: &Arc<RunManagerShared>,
    devices: &mut HashMap<String, DeviceEntry>,
    connected: luracs_clients::ConnectedDriver,
    info: DeviceInfo,
    address: DeviceAddress,
    addr_key: &str,
    conn_type: ConnectionType,
) -> Option<DeviceEntry> {
    let name = info.name.clone();
    let channels = info.channels;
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

    shared.lock_pending_adds().remove(addr_key);
    devices.insert(
        name,
        DeviceEntry {
            addr_key: addr_key.to_owned(),
            address,
            cancel: device_cancel,
            cps_buffer: BoundedDeque::filled_nan(shared.queue_len),
            dr_buffer: BoundedDeque::filled_nan(shared.queue_len),
            handle,
            info,
            last_setting_feedback: None,
            latest_state: Some(DeviceState::Connected),
            latest_status: None,
            setting_feedback_version: 0,
            settings_values: HashMap::new(),
            settings_version: 0,
        },
    );
    displaced
}

async fn register_connected_device(
    shared: &Arc<RunManagerShared>,
    connected: luracs_clients::ConnectedDriver,
    address: DeviceAddress,
    addr_key: &str,
    conn_type: ConnectionType,
    pending_guard: &mut PendingAddGuard,
) {
    let info = connected.driver.info();
    let name = &info.name;

    let (dup_link, displaced_zombie, disarmed) = {
        let mut devices = shared.lock_devices();
        if shared.cancel.is_cancelled() {
            (Some(connected.link), None, false)
        } else if devices
            .get(name)
            .is_some_and(|entry| !entry.handle.is_finished())
        {
            tracing::warn!(device = %name, "Duplicate device connection ignored");
            (Some(connected.link), None, false)
        } else {
            let displaced = register_commit_entry(
                shared,
                &mut devices,
                connected,
                info,
                address,
                addr_key,
                conn_type,
            );
            drop(devices);
            (None, displaced, true)
        }
    };
    if disarmed {
        pending_guard.disarm();
    }

    if let Some(old) = displaced_zombie {
        shutdown_device_entry(old).await;
    }
    if let Some(link) = dup_link {
        drop(link.close().await);
    }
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

    let started = tokio::time::Instant::now();
    while !entry.handle.is_finished() {
        if started.elapsed() >= DEVICE_SHUTDOWN_TIMEOUT {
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

#[cfg(test)]
mod tests {
    use super::*;
    use luracs_clients::link::{DeviceLink, LinkError, LinkStatus, MockLink, ReconnectPolicy};
    use luracs_clients::{
        ConnectedDriver, DeviceDriver, DeviceError, WrappedRealTimePackage, WrappedSpectrumPackage,
        WrappedStatusPackage, register_driver,
    };

    struct HangingCloseLink {
        name: String,
    }

    struct TestDriver {
        info: DeviceInfo,
    }

    struct ZombieOrLiveDriver {
        fail_immediately: bool,
        info: DeviceInfo,
    }

    #[async_trait::async_trait]
    impl DeviceLink for HangingCloseLink {
        fn address_name(&self) -> &str {
            &self.name
        }
        async fn close(&self) -> Result<(), LinkError> {
            std::future::pending::<()>().await;
            Ok(())
        }
        async fn reconnect(&self, _cancel: &CancelToken) -> Result<(), LinkError> {
            Ok(())
        }
        fn reconnect_policy(&self) -> &ReconnectPolicy {
            static POLICY: std::sync::OnceLock<ReconnectPolicy> = std::sync::OnceLock::new();
            POLICY.get_or_init(ReconnectPolicy::never)
        }
        async fn recv(&self, _timeout: Duration) -> Result<Vec<u8>, LinkError> {
            Ok(Vec::new())
        }
        async fn send(&self, _data: &[u8]) -> Result<(), LinkError> {
            Ok(())
        }
        fn status(&self) -> LinkStatus {
            LinkStatus::Connected
        }
    }

    impl TestDriver {
        fn new(addr: DeviceAddress, conn: ConnectionType, model: &str) -> Self {
            let name = match addr {
                DeviceAddress::Other(label) | DeviceAddress::Ble { name: label, .. } => label,
                DeviceAddress::Network { host, .. } => host,
                DeviceAddress::Serial { port, .. } => port,
                DeviceAddress::Usb { serial, .. } => serial.unwrap_or_else(|| model.to_owned()),
            };
            Self {
                info: DeviceInfo {
                    name,
                    model: model.to_owned(),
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
        async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
            Ok(WrappedRealTimePackage {
                cps: 10.0_f64,
                dr: 0.1_f64,
                ..Default::default()
            })
        }
        async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
            Ok(WrappedSpectrumPackage {
                y_axis: ndarray::Array1::zeros(self.info.channels),
                live_time: 1.0_f64,
                ..Default::default()
            })
        }
        async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
            Ok(WrappedStatusPackage::default())
        }
    }

    #[async_trait::async_trait]
    impl DeviceDriver for ZombieOrLiveDriver {
        fn info(&self) -> DeviceInfo {
            self.info.clone()
        }
        async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
            if self.fail_immediately {
                Err(DeviceError::NotSupported("fatal zombie test"))
            } else {
                Ok(WrappedRealTimePackage {
                    cps: 42.0_f64,
                    dr: 0.42_f64,
                    ..Default::default()
                })
            }
        }
        async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
            Ok(WrappedSpectrumPackage {
                y_axis: ndarray::Array1::zeros(self.info.channels),
                live_time: 1.0_f64,
                ..Default::default()
            })
        }
        async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
            Ok(WrappedStatusPackage::default())
        }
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
                .any(|ev| matches!(ev, RunManagerEvent::UsbFound(_)))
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
        let same_evs = rm.poll();
        assert!(
            same_evs
                .iter()
                .any(|ev| matches!(ev, RunManagerEvent::GpsConnection(false))),
            "same-port reopen failure must emit GpsConnection(false)"
        );

        // Reconnect mock GPS and verify explicit disconnect still emits GpsConnection(false).
        rm.connect_mock_gps().unwrap();
        assert!(rm.has_gps());
        drop(rm.poll());
        rm.disconnect_gps();
        assert!(!rm.has_gps());
        let disc_evs = rm.poll();
        assert!(
            disc_evs
                .iter()
                .any(|ev| matches!(ev, RunManagerEvent::GpsConnection(false))),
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
                update_loop_delay: 10.0_f64,
                spectrum_update_delay: 10.0_f64,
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
        send_coalesce_backlog(&tx, "coalesce_dev");

        let evs = rm.poll();
        let spectra: Vec<f64> = evs
            .iter()
            .filter_map(|ev| {
                if let RunManagerEvent::SpectrumUpdated { name, data } = ev
                    && name == "coalesce_dev"
                {
                    Some(data.live_time)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(
            spectra,
            vec![5.0_f64],
            "backlog SpectrumUpdated events must coalesce to the latest frame"
        );

        let statuses: Vec<f64> = evs
            .iter()
            .filter_map(|ev| {
                if let RunManagerEvent::StatusUpdated { name, data } = ev
                    && name == "coalesce_dev"
                {
                    Some(data.temperature)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(
            statuses,
            vec![40.0_f64],
            "backlog StatusUpdated events must coalesce to the latest frame"
        );

        // Removing an unknown device must NOT emit DeviceRemoved.
        rm.remove_device("never_existed".into(), true);
        std::thread::sleep(Duration::from_millis(40));
        let unknown_evs = rm.poll();
        assert!(
            !unknown_evs.iter().any(
                |ev| matches!(ev, RunManagerEvent::DeviceRemoved { name } if name == "never_existed")
            ),
            "removing a non-existent device must not emit DeviceRemoved"
        );

        // Remove the real device, then inject stale non-terminal events for it.
        rm.remove_device("coalesce_dev".into(), false);
        wait_until_device_removed(&mut rm);

        tx.send(DeviceEvent::RealTimeUpdated {
            name: "coalesce_dev".into(),
            data: WrappedRealTimePackage {
                cps: 99.0_f64,
                dr: 1.0_f64,
                ..Default::default()
            },
        })
        .unwrap();
        tx.send(DeviceEvent::SpectrumUpdated {
            name: "coalesce_dev".into(),
            data: WrappedSpectrumPackage {
                y_axis: ndarray::Array1::from_vec(vec![9.0_f64; 4]),
                live_time: 9.0_f64,
                ..Default::default()
            },
        })
        .unwrap();

        let post_evs = rm.poll();
        assert!(
            !post_evs.iter().any(|ev| matches!(
                ev,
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
    fn run_manager_devices_gps_and_poll() {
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
            update_loop_delay: 0.05_f64,
            spectrum_update_delay: 0.1_f64,
        };
        rm.set_poll_config(cfg);
        assert!((rm.poll_config_get().update_loop_delay - 0.05_f64).abs() < 1e-12_f64);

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
        assert_eq!(rm.list_devices(), vec!["rm_dummy".to_owned()]);
        assert!(rm.get_device("rm_dummy").is_some());

        rm.reset_all_spectra();
        rm.start_acquisition_all();
        rm.stop_acquisition_all();

        std::thread::sleep(Duration::from_millis(80));
        let evs = rm.poll();
        assert!(!evs.is_empty());

        rm.remove_device("rm_dummy".into(), true);
        std::thread::sleep(Duration::from_millis(30));
        drop(rm.poll());
        rm.remove_all_devices();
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
                update_loop_delay: 0.05_f64,
                spectrum_update_delay: 0.05_f64,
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
                |ev| matches!(ev, RunManagerEvent::DeviceConnected { name } if name == "order_dev"),
            )
            .expect("must emit DeviceConnected");
        let spec_req_idx = evs
            .iter()
            .position(|ev| matches!(ev, RunManagerEvent::DeviceSpectrumRequested { device_name, .. } if device_name == "order_dev"))
            .expect("must emit DeviceSpectrumRequested");
        let first_frame_idx = evs
            .iter()
            .position(|ev| {
                matches!(
                    ev,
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
            .filter(|ev| {
                matches!(
                    ev,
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
    fn run_manager_error_paths_runner_events_and_gps_forwarding() {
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
                .any(|ev| matches!(ev, RunManagerEvent::DeviceError { .. }))
        );
        assert!(evs.iter().any(|ev| matches!(
            ev,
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
        let pkg = WrappedSpectrumPackage {
            y_axis: vec![1.0_f64, 2.0_f64, 3.0_f64, 4.0_f64].into(),
            live_time: 1.0_f64,
            real_time: Some(1.0_f64),
            calib_coeff: None,
            timestamp: 1.0_f64,
        };
        tx.send(DeviceEvent::SpectrumUpdated {
            name: "u_extra".into(),
            data: pkg,
        })
        .unwrap();

        std::thread::sleep(Duration::from_millis(25));
        let polled = rm.poll();
        assert!(
            polled
                .iter()
                .any(|ev| matches!(ev, RunManagerEvent::DeviceError { .. }))
        );
        assert!(polled.iter().any(|ev| matches!(
            ev,
            RunManagerEvent::SpectrumUpdated { name, .. } if name == "u_extra"
        )));

        // remove_device with delete = false
        rm.remove_device("u_extra".into(), false);
        rm.shutdown();
    }

    #[test]
    fn run_manager_from_settings_reads_and_trims_ortec_rbf_dir() {
        let dir =
            std::env::temp_dir().join(format!("luracs_test_rm_rbf_dir_{}", std::process::id()));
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

    #[test]
    fn run_manager_register_connected_device_clears_pending_adds_atomically() {
        use std::sync::atomic::AtomicBool;

        let mut rm = RunManager::new(
            8,
            PollConfig {
                update_loop_delay: 0.05_f64,
                spectrum_update_delay: 0.05_f64,
            },
        )
        .unwrap();
        let addr = DeviceAddress::Other("RegAtomDev".into());
        let addr_key = "usb:reg-atom-dev".to_owned();
        let shared = Arc::clone(rm.shared());

        shared.lock_pending_adds().insert(addr_key.clone());
        let mut pending_guard = PendingAddGuard::new(Arc::clone(&shared), addr_key.clone());
        assert!(shared.lock_pending_adds().contains(&addr_key));

        let connected = ConnectedDriver {
            driver: Box::new(TestDriver::new(
                addr.clone(),
                ConnectionType::Usb,
                "RegAtom",
            )),
            link: Box::new(MockLink::usb_mock("MOCK:RegAtom")),
        };

        rm.runtime_handle().block_on(async {
            let obs_shared = Arc::clone(&shared);
            let obs_key = addr_key.clone();
            let stop_obs = Arc::new(AtomicBool::new(false));
            let stop_flag = Arc::clone(&stop_obs);
            let observer = std::thread::spawn(move || {
                while !stop_flag.load(Ordering::Acquire) {
                    let devices = obs_shared.lock_devices();
                    if devices.contains_key("RegAtomDev") {
                        assert!(
                            !obs_shared.lock_pending_adds().contains(&obs_key),
                            "pending_adds must be cleared before devices lock is released"
                        );
                    }
                    drop(devices);
                    std::thread::yield_now();
                }
            });

            register_connected_device(
                &shared,
                connected,
                addr,
                &addr_key,
                ConnectionType::Usb,
                &mut pending_guard,
            )
            .await;

            stop_obs.store(true, Ordering::Release);
            observer.join().unwrap();
        });

        assert!(!shared.lock_pending_adds().contains(&addr_key));
        assert!(shared.lock_devices().contains_key("RegAtomDev"));

        // Verify pending_guard was disarmed (re-inserting addr_key and dropping guard keeps it).
        shared.lock_pending_adds().insert(addr_key.clone());
        drop(pending_guard);
        assert!(shared.lock_pending_adds().contains(&addr_key));
        shared.lock_pending_adds().remove(&addr_key);

        rm.shutdown();
    }

    #[test]
    fn run_manager_replaces_finished_zombie_device_and_dedups_by_addr_key() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        static CONNECT_CALLS: AtomicUsize = AtomicUsize::new(0);
        register_driver("RunMgrZombieDedup", |_addr, conn| {
            let call_idx = CONNECT_CALLS.fetch_add(1, Ordering::SeqCst);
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
                    fail_immediately: call_idx == 0,
                }),
                link: Box::new(MockLink::usb_mock("MOCK:Zombie")),
            })
        });

        let mut rm = RunManager::new(
            8,
            PollConfig {
                update_loop_delay: 0.05_f64,
                spectrum_update_delay: 0.05_f64,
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

        wait_for_zombie_error_and_finish(&mut rm);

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
        assert_live_realtime_emitted(&mut rm, "FriendlyZombieDevice");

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
        register_driver("RunMgrHangShutdown", |addr, conn| {
            Ok(ConnectedDriver {
                driver: Box::new(TestDriver::new(addr, conn, "RunMgrHangShutdown")),
                link: Box::new(HangingCloseLink {
                    name: "HangingCloseLink".to_owned(),
                }),
            })
        });

        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut rm = RunManager::new(
                8,
                PollConfig {
                    update_loop_delay: 0.05_f64,
                    spectrum_update_delay: 0.05_f64,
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
        let stopped_idx = evs.iter().position(|ev| {
            matches!(
                ev,
                RunManagerEvent::DeviceStateUpdated {
                    name,
                    state: DeviceState::Stopped,
                } if name == "hang_dev"
            )
        });
        let removed_idx = evs.iter().position(
            |ev| matches!(ev, RunManagerEvent::DeviceRemoved { name } if name == "hang_dev"),
        );
        assert!(
            matches!((stopped_idx, removed_idx), (Some(stop_i), Some(rem_i)) if stop_i < rem_i),
            "force-aborted runner must emit DeviceState::Stopped before DeviceRemoved, got {evs:?}"
        );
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
                async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
                    Ok(WrappedRealTimePackage {
                        cps: 0.95_f64,
                        dr: 0.05_f64,
                        ..Default::default()
                    })
                }
                async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
                    Err(DeviceError::NotSupported("spectrum"))
                }
                async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
                    Ok(WrappedStatusPackage::default())
                }
            }
            Ok(ConnectedDriver {
                driver: Box::new(ZeroChDriver(conn)),
                link: Box::new(MockLink::ble_mock("BLE:RC-410")),
            })
        });

        let mut rm = RunManager::new(
            8,
            PollConfig {
                update_loop_delay: 0.05_f64,
                spectrum_update_delay: 0.05_f64,
            },
        )
        .unwrap();
        let handle = rm.add_device(
            DeviceAddress::Ble {
                name: "RadiaCode Zero#RC-410-000400".into(),
                address: None,
            },
            DeviceKind::Custom("ZeroChannelDosimeter".into()),
            ConnectionType::Ble,
        );
        rm.runtime_handle().block_on(handle).unwrap();

        std::thread::sleep(Duration::from_millis(80));
        let mut evs = rm.poll();
        assert!(evs.iter().any(|ev| matches!(
            ev,
            RunManagerEvent::DeviceConnected { name } if name == "RadiaCode Zero#RC-410-000400"
        )));
        assert!(
            !evs.iter()
                .any(|ev| matches!(ev, RunManagerEvent::DeviceSpectrumRequested { .. })),
            "zero-channel dosimeter must not request a 0-bin spectrum: {evs:?}"
        );

        rm.remove_device("RadiaCode Zero#RC-410-000400".into(), true);
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline {
            evs.extend(rm.poll());
            if evs
                .iter()
                .any(|ev| matches!(ev, RunManagerEvent::DeviceRemoved { .. }))
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            !evs.iter()
                .any(|ev| matches!(ev, RunManagerEvent::DeviceSpectrumRemovalRequested { .. })),
            "zero-channel dosimeter must not emit DeviceSpectrumRemovalRequested: {evs:?}"
        );
        rm.shutdown();
    }

    fn assert_live_realtime_emitted(rm: &mut RunManager, device_name: &str) {
        let started = Instant::now();
        let mut saw_live_rt = false;
        while started.elapsed() < Duration::from_secs(2) {
            if rm.poll().iter().any(|ev| {
                matches!(
                    ev,
                    RunManagerEvent::RealTimeUpdated { name, data }
                        if name == device_name && (data.cps - 42.0_f64).abs() < 1e-9_f64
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
    }

    fn send_coalesce_backlog(tx: &mpsc::UnboundedSender<DeviceEvent>, device: &str) {
        for idx in 1_u32..=5 {
            tx.send(DeviceEvent::SpectrumUpdated {
                name: device.to_owned(),
                data: WrappedSpectrumPackage {
                    y_axis: ndarray::Array1::from_vec(vec![f64::from(idx); 4]),
                    live_time: f64::from(idx),
                    ..Default::default()
                },
            })
            .unwrap();
        }
        for temp in [10.0_f64, 20.0_f64, 30.0_f64, 40.0_f64] {
            tx.send(DeviceEvent::StatusUpdated {
                name: device.to_owned(),
                data: WrappedStatusPackage {
                    temperature: temp,
                    ..Default::default()
                },
            })
            .unwrap();
        }
    }

    fn wait_for_zombie_error_and_finish(rm: &mut RunManager) {
        let err_started = Instant::now();
        let mut saw_error_state = false;
        while err_started.elapsed() < Duration::from_secs(3) {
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

        let finish_started = Instant::now();
        while finish_started.elapsed() < Duration::from_secs(2) {
            let finished = rm
                .shared()
                .lock_devices()
                .get("FriendlyZombieDevice")
                .is_some_and(|entry| entry.handle.is_finished());
            if finished {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_until_device_removed(rm: &mut RunManager) {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(2) {
            if rm.list_devices().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(40));
        drop(rm.poll());
    }
}
