//! Managed Tauri application state ([`MobileState`]), 20 Hz `AppCore` ticker,
//! and subscriber fan-out for binary frames and coalesced JSON events.
//!
//! Lock ordering invariant: whenever both mutexes are needed, lock `core` before
//! `telemetry`, release both before locking `subscribers`, and never hold `core`
//! across `.await` points or blocking Android JNI calls.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use luracs_clients::{
    DeviceCommand, DeviceState, GpsData, SupportedSetting, WrappedRealTimePackage,
    WrappedStatusPackage,
};
use luracs_core::logging::LogBuffer;
use luracs_core::settings::{Settings, SharedSettings, SharedSettingsExt};
use luracs_core::spectrogram::{SpectrogramState, WrappedSpectrogramData};
use luracs_core::theme::craft_theme::{self, Mode, Resolved, ThemeDef};
use luracs_core::theme::{ResolvedPlotColors, default_appearance_for, rgba_to_color};
use luracs_core::{
    AppCommand, AppCore, AppEvent, FileIndexEvent, IndexKind, IoManager, IoManagerEvent,
    MappingBuffer, NuclideLibraryEvent, RoiManager, RoiManagerEvent, RunManager, RunManagerEvent,
    SpectrogramManager, SpectrogramManagerEvent, SpectrogramRoi, SpectrumManager,
    SpectrumManagerEvent,
};
use luracs_domain::{Emission, Roi, Spectrum};
use iridium::NuclideId;
use tauri::AppHandle;
use tauri::async_runtime::JoinHandle;
use tauri::ipc::Channel;
use tauri_plugin_luracs_android::{AndroidGpsFix, LuracsAndroidExt, PendingPlatformEvents};

use crate::dto::{
    BleDiscoveredDeviceDto, BootstrapSnapshotDto, CoreEventBatchDto, CoreEventDto,
    DetectorCapabilitiesDto, DetectorRealTimeDto, DetectorStatusDto, DetectorSummaryDto,
    EmissionDto, GpsFixDto, GpsStatusDto, MappingBufferDto, MappingPointDto, RoiDto, RoiFitDto,
    SettingsDto, SpectraSnapshotDto, SpectrogramRoiDto, SpectrogramSummaryDto, SpectrumMetadataDto,
    ThemeTokensDto, TrackedNuclideDto, color_to_hex, finite_opt, finite_or, sanitize_f64_opt_vec,
};
use crate::frames::{encode_spectrogram_frame, encode_spectrum_frame, evaluate_fit_group_curves};
use crate::resources::{build_mobile_settings, theme_manager_from_settings};

/// Step cadence of the background `AppCore` ticker in milliseconds (50 ms = 20 Hz).
pub const TICK_INTERVAL_MS: u64 = 50;
// NOTE: Throttle Android ForegroundService notification updates to 1 Hz to avoid OS rate-limiting.
const FGS_UPDATE_THROTTLE_MS: u64 = 1000;

/// Returns the current wall-clock time in milliseconds since the Unix epoch.
pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Desired Android foreground-service lifecycle transition produced by [`MobileState::process_tick`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FgsAction {
    /// No foreground service change needed on this tick.
    None,
    /// Start the foreground service with the given notification title and body text.
    Start {
        /// Notification title.
        title: String,
        /// Initial live-rate summary text (CPS and µSv/h).
        text: String,
    },
    /// Update the ongoing notification with refreshed live-rate text (throttled to 1 Hz).
    Update {
        /// Notification title.
        title: String,
        /// Updated live-rate summary text (CPS and µSv/h).
        text: String,
    },
    /// Stop the foreground service once all detectors and spectrograms cease acquiring.
    Stop,
}

/// Cached per-detector telemetry mirrored from `RunManagerEvent` for bootstrap snapshots and FGS text.
#[derive(Debug, Clone)]
pub struct CachedDeviceTelemetry {
    /// Last reported connection state.
    pub state: DeviceState,
    /// Whether the detector is currently acquiring spectrum/rate data.
    pub acquiring: bool,
    /// Most recent hardware status package (battery, temperature, HV, gain).
    pub status: Option<WrappedStatusPackage>,
    /// Most recent real-time rate package (CPS, dose rate in µSv/h, dead time).
    pub real_time: Option<WrappedRealTimePackage>,
    /// Rolling count-rate history in counts per second (CPS).
    pub cps_history: Vec<f64>,
    /// Rolling dose-rate history in µSv/h.
    pub dr_history: Vec<f64>,
}

impl Default for CachedDeviceTelemetry {
    fn default() -> Self {
        Self {
            state: DeviceState::Connecting,
            acquiring: false,
            status: None,
            real_time: None,
            cps_history: Vec::new(),
            dr_history: Vec::new(),
        }
    }
}

/// Active Tier-1 1D spectrum binary-frame subscriber and its per-spectrum x-axis hash cache.
pub struct SpectrumFrameSubscriber {
    /// Tauri binary IPC channel delivering encoded spectrum frames.
    pub channel: Channel<tauri::ipc::Response>,
    /// Last `x_axis_hash` sent per spectrum name so unchanged energy axes are elided.
    pub last_x_hashes: HashMap<String, u32>,
}

impl std::fmt::Debug for SpectrumFrameSubscriber {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpectrumFrameSubscriber")
            .field("last_x_hashes", &self.last_x_hashes)
            .finish_non_exhaustive()
    }
}

/// Active Tier-1 2D spectrogram waterfall binary-frame subscriber.
pub struct SpectrogramFrameSubscriber {
    /// Optional spectrogram database name filter (`None` receives all spectrograms).
    pub db_name: Option<String>,
    /// Tauri binary IPC channel delivering encoded waterfall frames.
    pub channel: Channel<tauri::ipc::Response>,
}

impl std::fmt::Debug for SpectrogramFrameSubscriber {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpectrogramFrameSubscriber")
            .field("db_name", &self.db_name)
            .finish_non_exhaustive()
    }
}

#[derive(Default)]
struct Subscribers {
    core_events: Vec<Channel<CoreEventBatchDto>>,
    spectrum_frames: Vec<SpectrumFrameSubscriber>,
    spectrogram_frames: Vec<SpectrogramFrameSubscriber>,
    legacy_spectrum_frames: Vec<Channel<tauri::ipc::Response>>,
}

struct RuntimeTelemetry {
    tick_seq: u64,
    devices: HashMap<String, CachedDeviceTelemetry>,
    auto_acquire_on_connect: bool,
    acquiring: bool,
    fgs_running: bool,
    last_fgs_update_ms: u64,
    android_gps_active: bool,
    last_android_gps_ts_ms: Option<u64>,
    gps_connected: bool,
    latest_gps_fix: Option<GpsData>,
    tracked_nuclide_colors: HashMap<NuclideId, luracs_domain::Color>,
    spectrogram_snapshots: HashMap<String, Arc<WrappedSpectrogramData>>,
    tabbed_selected_spectrum: Option<String>,
}

impl Default for RuntimeTelemetry {
    fn default() -> Self {
        Self {
            tick_seq: 0,
            devices: HashMap::new(),
            auto_acquire_on_connect: true,
            acquiring: false,
            fgs_running: false,
            last_fgs_update_ms: 0,
            android_gps_active: false,
            last_android_gps_ts_ms: None,
            gps_connected: false,
            latest_gps_fix: None,
            tracked_nuclide_colors: HashMap::new(),
            spectrogram_snapshots: HashMap::new(),
            tabbed_selected_spectrum: None,
        }
    }
}

/// Inner shared storage behind [`MobileState`].
pub struct MobileStateInner {
    app_data_dir: PathBuf,
    pmtiles_dir: PathBuf,
    // INVARIANT: Lock order is `core` -> `telemetry`; release both before locking
    // `subscribers` or awaiting/calling blocking Android JNI.
    core: Mutex<AppCore>,
    telemetry: Mutex<RuntimeTelemetry>,
    subscribers: Mutex<Subscribers>,
    ticker_task: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for MobileStateInner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MobileStateInner")
            .field("app_data_dir", &self.app_data_dir)
            .field("pmtiles_dir", &self.pmtiles_dir)
            .finish_non_exhaustive()
    }
}

/// Cloneable handle to the Tauri-managed mobile backend state wrapping `AppCore`.
#[derive(Debug, Clone)]
pub struct MobileState {
    inner: Arc<MobileStateInner>,
}

impl MobileState {
    /// Creates a new [`MobileState`] by extracting bundled resources and initializing `AppCore`.
    ///
    /// # Errors
    ///
    /// Returns an error if bundled resources, settings, or `AppCore` managers fail to initialize.
    pub fn new(
        app_data_dir: PathBuf,
        pmtiles_dir: PathBuf,
        log_buffer: Arc<LogBuffer>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let core = build_app_core(&app_data_dir, log_buffer)?;
        Ok(Self {
            inner: Arc::new(MobileStateInner {
                app_data_dir,
                pmtiles_dir,
                core: Mutex::new(core),
                telemetry: Mutex::new(RuntimeTelemetry::default()),
                subscribers: Mutex::new(Subscribers::default()),
                ticker_task: Mutex::new(None),
            }),
        })
    }

    /// Returns the root application data directory containing settings, resources, and libraries.
    pub fn app_data_dir(&self) -> &Path {
        &self.inner.app_data_dir
    }

    /// Returns the directory where local offline `PMTiles` archives are stored.
    pub fn pmtiles_dir(&self) -> &Path {
        &self.inner.pmtiles_dir
    }

    /// Runs a short synchronous closure against `AppCore` while holding its mutex.
    ///
    /// Never hold this lock across `.await` points or blocking JNI calls.
    ///
    /// # Errors
    ///
    /// Returns an error message if the `AppCore` mutex is poisoned.
    pub fn with_core<R>(&self, f: impl FnOnce(&mut AppCore) -> R) -> Result<R, String> {
        let mut guard = self
            .inner
            .core
            .lock()
            .map_err(|_| "failed to lock AppCore".to_string())?;
        Ok(f(&mut guard))
    }

    /// Enqueues one or more [`AppCommand`]s for the next 20 Hz ticker cycle.
    ///
    /// # Errors
    ///
    /// Returns an error message if the `AppCore` mutex is poisoned.
    pub fn send_commands<I>(&self, cmds: I) -> Result<(), String>
    where
        I: IntoIterator<Item = AppCommand>,
    {
        let batch: Vec<AppCommand> = cmds.into_iter().collect();
        self.observe_commands(&batch);
        self.with_core(|core| {
            core.send_commands(batch);
        })
    }

    /// Executes `cmds` immediately via a synchronous tick cycle and broadcasts resulting events/frames.
    ///
    /// Leaves `tel.fgs_running` untouched (`consume_fgs: false`) so [`Self::start_background_ticker`]
    /// still observes and applies any [`FgsAction::Start`] or [`FgsAction::Stop`] transition on Android.
    ///
    /// # Errors
    ///
    /// Returns an error message if any internal state mutex is poisoned.
    pub fn execute_commands_now<I>(&self, cmds: I) -> Result<(), String>
    where
        I: IntoIterator<Item = AppCommand>,
    {
        let batch: Vec<AppCommand> = cmds.into_iter().collect();
        // INVARIANT: Pass `consume_fgs = false` so synchronous command ticks never swallow
        // an FGS Start/Stop transition before the 20 Hz ticker applies it.
        drop(self.process_tick_inner(
            batch,
            PendingPlatformEvents::default(),
            None,
            now_unix_ms(),
            false,
        )?);
        Ok(())
    }

    /// Sets whether the 20 Hz ticker should poll Android `LocationManager` for GPS fixes.
    ///
    /// # Errors
    ///
    /// Returns an error message if the telemetry mutex is poisoned.
    pub fn set_android_gps_active(&self, active: bool) -> Result<(), String> {
        let mut tel = self
            .inner
            .telemetry
            .lock()
            .map_err(|_| "failed to lock telemetry".to_string())?;
        tel.android_gps_active = active;
        if !active {
            tel.last_android_gps_ts_ms = None;
        }
        Ok(())
    }

    /// Returns whether Android GPS polling is currently enabled.
    pub fn is_android_gps_active(&self) -> bool {
        self.inner
            .telemetry
            .lock()
            .is_ok_and(|t| t.android_gps_active)
    }

    /// Records the currently selected spectrum tab when tabbed spectrum view is active.
    pub fn set_tabbed_selected_spectrum(&self, selected: Option<String>) {
        if let Ok(mut tel) = self.inner.telemetry.lock() {
            tel.tabbed_selected_spectrum = selected;
        }
    }

    /// Registers a Tier-2 coalesced JSON event batch channel subscriber.
    ///
    /// # Errors
    ///
    /// Returns an error message if the subscribers mutex is poisoned.
    pub fn add_core_event_subscriber(
        &self,
        channel: Channel<CoreEventBatchDto>,
    ) -> Result<(), String> {
        let mut subs = self
            .inner
            .subscribers
            .lock()
            .map_err(|_| "failed to lock subscribers".to_string())?;
        subs.core_events.push(channel);
        Ok(())
    }

    /// Registers a Tier-1 1D spectrum binary-frame subscriber and sends initial full frames with `x_kev`.
    ///
    /// # Errors
    ///
    /// Returns an error message if the `AppCore` or subscribers mutex is poisoned.
    pub fn add_spectrum_frame_subscriber(
        &self,
        channel: Channel<tauri::ipc::Response>,
    ) -> Result<(), String> {
        let initial_frames: Vec<(String, Vec<u8>, u32)> = self.with_core(|core| {
            let mut names: Vec<&String> =
                core.spectrum_manager().spectrum_registry.keys().collect();
            names.sort();
            names
                .into_iter()
                .filter_map(|name| {
                    let spec = core.spectrum_manager().get_spectrum(name)?;
                    let (bytes, hash) = encode_spectrum_frame(spec, true);
                    Some((name.clone(), bytes, hash))
                })
                .collect()
        })?;

        let mut last_x_hashes = HashMap::with_capacity(initial_frames.len());
        for (name, bytes, hash) in initial_frames {
            if channel.send(tauri::ipc::Response::new(bytes)).is_err() {
                return Ok(());
            }
            last_x_hashes.insert(name, hash);
        }

        let mut subs = self
            .inner
            .subscribers
            .lock()
            .map_err(|_| "failed to lock subscribers".to_string())?;
        subs.spectrum_frames.push(SpectrumFrameSubscriber {
            channel,
            last_x_hashes,
        });
        Ok(())
    }

    /// Registers a Tier-1 2D spectrogram waterfall subscriber and sends any cached snapshots.
    ///
    /// # Errors
    ///
    /// Returns an error message if the telemetry or subscribers mutex is poisoned.
    pub fn add_spectrogram_frame_subscriber(
        &self,
        db_name: Option<String>,
        channel: Channel<tauri::ipc::Response>,
    ) -> Result<(), String> {
        let initial_frames: Vec<Vec<u8>> = {
            let tel = self
                .inner
                .telemetry
                .lock()
                .map_err(|_| "failed to lock telemetry".to_string())?;
            let mut keys: Vec<&String> = tel.spectrogram_snapshots.keys().collect();
            keys.sort();
            keys.into_iter()
                .filter(|k| db_name.as_ref().is_none_or(|target| target == *k))
                .filter_map(|k| tel.spectrogram_snapshots.get(k))
                .map(|snap| encode_spectrogram_frame(snap))
                .collect()
        };

        for bytes in initial_frames {
            if channel.send(tauri::ipc::Response::new(bytes)).is_err() {
                return Ok(());
            }
        }

        let mut subs = self
            .inner
            .subscribers
            .lock()
            .map_err(|_| "failed to lock subscribers".to_string())?;
        subs.spectrogram_frames
            .push(SpectrogramFrameSubscriber { db_name, channel });
        Ok(())
    }

    /// Replaces the legacy Phase-0 raw `f32` spectrum stream channel subscriber.
    ///
    /// # Errors
    ///
    /// Returns an error message if the subscribers mutex is poisoned.
    pub fn set_legacy_spectrum_subscriber(
        &self,
        channel: Channel<tauri::ipc::Response>,
    ) -> Result<(), String> {
        let mut subs = self
            .inner
            .subscribers
            .lock()
            .map_err(|_| "failed to lock subscribers".to_string())?;
        subs.legacy_spectrum_frames.clear();
        subs.legacy_spectrum_frames.push(channel);
        Ok(())
    }

    /// Removes all legacy Phase-0 raw `f32` spectrum stream subscribers.
    ///
    /// # Errors
    ///
    /// Returns an error message if the subscribers mutex is poisoned.
    pub fn clear_legacy_spectrum_subscribers(&self) -> Result<(), String> {
        let mut subs = self
            .inner
            .subscribers
            .lock()
            .map_err(|_| "failed to lock subscribers".to_string())?;
        subs.legacy_spectrum_frames.clear();
        Ok(())
    }

    /// Removes any subscribed Tauri `Channel` matching `channel_id`.
    ///
    /// Dropping the sender stops encoding and queueing frames for unmounted views.
    ///
    /// # Errors
    ///
    /// Returns an error message if the subscribers mutex is poisoned.
    pub fn unsubscribe_channel(&self, channel_id: u32) -> Result<(), String> {
        let mut subs = self
            .inner
            .subscribers
            .lock()
            .map_err(|_| "failed to lock subscribers".to_string())?;
        subs.core_events.retain(|ch| ch.id() != channel_id);
        subs.spectrum_frames
            .retain(|sub| sub.channel.id() != channel_id);
        subs.spectrogram_frames
            .retain(|sub| sub.channel.id() != channel_id);
        subs.legacy_spectrum_frames
            .retain(|ch| ch.id() != channel_id);
        Ok(())
    }

    /// Spawns the persistent 50 ms (20 Hz) Tokio background ticker task.
    ///
    /// # Errors
    ///
    /// Returns an error message if the ticker task mutex is poisoned.
    pub fn start_background_ticker(&self, app: AppHandle) -> Result<(), String> {
        let state = self.clone();
        let handle = tauri::async_runtime::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(TICK_INTERVAL_MS));
            // NOTE: Skip missed ticks instead of bursting catch-up steps after Doze or slow JNI calls.
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut gps_poll_counter: u8 = 0;

            loop {
                interval.tick().await;
                gps_poll_counter = gps_poll_counter.wrapping_add(1);
                // NOTE: Poll Android LocationManager at 4 Hz (every 5th 20 Hz tick) to limit JNI overhead.
                let poll_gps_now =
                    state.is_android_gps_active() && gps_poll_counter.is_multiple_of(5);

                let (pending, gps_fix) = poll_platform_bridge(&app, poll_gps_now).await;
                let now_ms = now_unix_ms();

                let fgs_action = match state.process_tick(Vec::new(), pending, gps_fix, now_ms) {
                    Ok(action) => action,
                    Err(e) => {
                        tracing::error!(error = %e, "MobileState 20 Hz tick failed");
                        break;
                    }
                };

                if !matches!(fgs_action, FgsAction::None)
                    && tokio::time::timeout(
                        Duration::from_secs(2),
                        apply_fgs_action(&app, fgs_action),
                    )
                    .await
                    .is_err()
                {
                    tracing::warn!("Timed out waiting for Android ForegroundService transition");
                }
            }
        });

        let mut guard = self
            .inner
            .ticker_task
            .lock()
            .map_err(|_| "failed to lock ticker task".to_string())?;
        if let Some(prev) = guard.take() {
            prev.abort();
        }
        *guard = Some(handle);
        Ok(())
    }

    /// Stops the 20 Hz background task and shuts down `AppCore`.
    ///
    /// Persists settings, closes SQLite spectrogram databases, and stops device runners.
    pub fn shutdown(&self) {
        if let Ok(mut guard) = self.inner.ticker_task.lock()
            && let Some(handle) = guard.take()
        {
            handle.abort();
        }
        if let Ok(mut core) = self.inner.core.lock() {
            core.shutdown();
        }
    }

    fn observe_commands(&self, cmds: &[AppCommand]) {
        let Ok(mut tel) = self.inner.telemetry.lock() else {
            return;
        };
        for cmd in cmds {
            match cmd {
                AppCommand::StartAcquisitionAll => {
                    tel.auto_acquire_on_connect = true;
                    for dev in tel.devices.values_mut() {
                        if dev.state == DeviceState::Connected {
                            dev.acquiring = true;
                        }
                    }
                }
                AppCommand::StopAcquisitionAll => {
                    tel.auto_acquire_on_connect = false;
                    for dev in tel.devices.values_mut() {
                        dev.acquiring = false;
                    }
                }
                AppCommand::DisconnectAllDevices => {
                    for dev in tel.devices.values_mut() {
                        dev.acquiring = false;
                    }
                }
                AppCommand::DisconnectDevice { name, .. } => {
                    if let Some(dev) = tel.devices.get_mut(name) {
                        dev.acquiring = false;
                    }
                }
                AppCommand::SendDeviceCommand { name, command } => match command {
                    DeviceCommand::StartAcquisition => {
                        if let Some(dev) = tel.devices.get_mut(name) {
                            dev.acquiring = true;
                        }
                    }
                    DeviceCommand::StopAcquisition => {
                        if let Some(dev) = tel.devices.get_mut(name) {
                            dev.acquiring = false;
                        }
                    }
                    _ => {}
                },
                AppCommand::TrackSelectedNuclide { id, show, color } => {
                    if *show {
                        tel.tracked_nuclide_colors.insert(*id, *color);
                    } else {
                        tel.tracked_nuclide_colors.remove(id);
                    }
                }
                _ => {}
            }
        }
    }

    /// Executes one deterministic 20 Hz step cycle and returns any [`FgsAction`] transition.
    ///
    /// Converts Android `opened_files`, `usb_events`, and updated `android_fix` into
    /// `AppCore` commands/events, steps `AppCore`, updates cached telemetry, encodes
    /// binary frames, and delivers broadcasts after releasing `AppCore`'s mutex.
    ///
    /// # Errors
    ///
    /// Returns an error message if any internal state mutex is poisoned.
    pub fn process_tick(
        &self,
        incoming_cmds: Vec<AppCommand>,
        pending: PendingPlatformEvents,
        android_fix: Option<AndroidGpsFix>,
        now_ms: u64,
    ) -> Result<FgsAction, String> {
        let (fgs_action, _) =
            self.process_tick_inner(incoming_cmds, pending, android_fix, now_ms, true)?;
        Ok(fgs_action)
    }

    fn process_tick_inner(
        &self,
        mut incoming_cmds: Vec<AppCommand>,
        pending: PendingPlatformEvents,
        android_fix: Option<AndroidGpsFix>,
        now_ms: u64,
        consume_fgs: bool,
    ) -> Result<(FgsAction, Vec<CoreEventDto>), String> {
        let mut extra_dtos = Vec::new();

        if !pending.opened_files.is_empty() {
            let paths: Vec<PathBuf> = pending
                .opened_files
                .iter()
                .map(|f| PathBuf::from(&f.local_path))
                .collect();
            incoming_cmds.push(AppCommand::ImportPaths { paths });
            extra_dtos.push(CoreEventDto::ExternalFilesOpened {
                files: pending.opened_files,
            });
        }
        for usb_ev in pending.usb_events {
            extra_dtos.push(CoreEventDto::UsbAttachmentChanged { event: usb_ev });
        }

        if let Some(fix) = android_fix {
            let is_new = {
                let mut tel = self
                    .inner
                    .telemetry
                    .lock()
                    .map_err(|_| "failed to lock telemetry".to_string())?;
                if tel.android_gps_active && tel.last_android_gps_ts_ms != Some(fix.timestamp_ms) {
                    tel.last_android_gps_ts_ms = Some(fix.timestamp_ms);
                    true
                } else {
                    false
                }
            };
            if is_new {
                incoming_cmds.push(AppCommand::PushExternalGpsData(android_fix_to_gps_data(
                    &fix,
                )));
            }
        }

        self.observe_commands(&incoming_cmds);

        let (
            tick_seq,
            batch_dtos,
            removed_spectra,
            dirty_spectra_snapshots,
            dirty_spectrogram_frames,
            legacy_raw_frames,
            fgs_action,
        ) = {
            let mut core = self
                .inner
                .core
                .lock()
                .map_err(|_| "failed to lock AppCore".to_string())?;
            let core_events = core.step_with_commands(incoming_cmds);

            let mut tel = self
                .inner
                .telemetry
                .lock()
                .map_err(|_| "failed to lock telemetry".to_string())?;
            tel.tick_seq = tel.tick_seq.wrapping_add(1);
            let tick_seq = tel.tick_seq;

            let mut dirty_spectra: HashSet<String> = HashSet::new();
            let mut removed_spectra: HashSet<String> = HashSet::new();
            let mut fit_curve_dirty_spectra: HashSet<String> = HashSet::new();
            let mut fit_curves_dirty_all = false;
            let mut dirty_spectrograms: Vec<(String, Vec<u8>)> = Vec::new();
            let mut legacy_frames: Vec<Vec<u8>> = Vec::new();
            let mut mapped_events = extra_dtos;

            for ev in &core_events {
                match ev {
                    AppEvent::Run(run_ev) => match run_ev {
                        RunManagerEvent::DeviceWrapped { name } => {
                            tel.devices.entry(name.clone()).or_default();
                            mapped_events.push(CoreEventDto::DeviceWrapped { name: name.clone() });
                        }
                        RunManagerEvent::DeviceStateUpdated { name, state } => {
                            let auto_acq = tel.auto_acquire_on_connect;
                            let entry = tel.devices.entry(name.clone()).or_default();
                            entry.state = *state;
                            if *state == DeviceState::Connected {
                                if auto_acq {
                                    entry.acquiring = true;
                                }
                            } else if matches!(
                                state,
                                DeviceState::Stopped
                                    | DeviceState::Stopping
                                    | DeviceState::ConnectionFailed
                                    | DeviceState::ConnectionLost
                                    | DeviceState::Error
                            ) {
                                entry.acquiring = false;
                            }
                            mapped_events.push(CoreEventDto::DeviceStateUpdated {
                                name: name.clone(),
                                state: format!("{state:?}"),
                            });
                        }
                        RunManagerEvent::DeviceConnected { name } => {
                            let auto_acq = tel.auto_acquire_on_connect;
                            let entry = tel.devices.entry(name.clone()).or_default();
                            entry.state = DeviceState::Connected;
                            if auto_acq {
                                entry.acquiring = true;
                            }
                            mapped_events
                                .push(CoreEventDto::DeviceConnected { name: name.clone() });
                        }
                        RunManagerEvent::DeviceRemoved { name } => {
                            tel.devices.remove(name);
                            mapped_events.push(CoreEventDto::DeviceRemoved { name: name.clone() });
                        }
                        RunManagerEvent::DeviceError { name, error } => {
                            mapped_events.push(CoreEventDto::DeviceError {
                                name: name.clone(),
                                error: error.clone(),
                            });
                        }
                        RunManagerEvent::RealTimeUpdated { name, data } => {
                            let auto_acq = tel.auto_acquire_on_connect;
                            let entry = tel.devices.entry(name.clone()).or_default();
                            if entry.state == DeviceState::Connecting {
                                entry.state = DeviceState::Connected;
                                if auto_acq {
                                    entry.acquiring = true;
                                }
                            }
                            entry.real_time = Some(data.clone());
                            mapped_events.push(CoreEventDto::RealTimeUpdated {
                                name: name.clone(),
                                data: map_realtime_dto(data),
                            });
                        }
                        RunManagerEvent::StatusUpdated { name, data } => {
                            let entry = tel.devices.entry(name.clone()).or_default();
                            if let Some(st) = data.device_state {
                                entry.state = st;
                            }
                            entry.status = Some(data.clone());
                            mapped_events.push(CoreEventDto::StatusUpdated {
                                name: name.clone(),
                                data: map_status_dto(data),
                            });
                        }
                        RunManagerEvent::RealTimeBuffersUpdated { name, cps, dr } => {
                            let entry = tel.devices.entry(name.clone()).or_default();
                            entry.cps_history.clone_from(cps);
                            entry.dr_history.clone_from(dr);
                            mapped_events.push(CoreEventDto::RealTimeBuffersUpdated {
                                name: name.clone(),
                                cps: sanitize_f64_opt_vec(cps),
                                dr: sanitize_f64_opt_vec(dr),
                            });
                        }
                        RunManagerEvent::SpectrumUpdated { name, data } => {
                            dirty_spectra.insert(name.clone());
                            let mut raw = Vec::with_capacity(data.y_axis.len() * 4);
                            for &v in &data.y_axis {
                                let vf = if v.is_finite() { v as f32 } else { 0.0 };
                                raw.extend_from_slice(&vf.to_le_bytes());
                            }
                            legacy_frames.push(raw);
                        }
                        RunManagerEvent::GpsConnection(connected) => {
                            tel.gps_connected = *connected;
                            if !*connected {
                                tel.latest_gps_fix = None;
                            }
                            mapped_events.push(CoreEventDto::GpsConnection {
                                connected: *connected,
                            });
                        }
                        RunManagerEvent::GpsUpdated(fix) => {
                            tel.gps_connected = true;
                            tel.latest_gps_fix = Some(fix.clone());
                            mapped_events.push(CoreEventDto::GpsUpdated {
                                fix: map_gps_fix_dto(fix),
                            });
                        }
                        RunManagerEvent::DeviceGpsUpdated { name, data } => {
                            mapped_events.push(CoreEventDto::DeviceGpsUpdated {
                                name: name.clone(),
                                fix: map_gps_fix_dto(data),
                            });
                        }
                        RunManagerEvent::GpsError { title, message } => {
                            mapped_events.push(CoreEventDto::GpsError {
                                title: title.clone(),
                                message: message.clone(),
                            });
                        }
                        RunManagerEvent::BluetoothFound(devices) => {
                            mapped_events.push(CoreEventDto::BluetoothFound {
                                devices: devices
                                    .iter()
                                    .map(|d| BleDiscoveredDeviceDto {
                                        name: d.name.clone(),
                                        address: d.address.clone(),
                                        rssi: d.rssi,
                                    })
                                    .collect(),
                            });
                        }
                        RunManagerEvent::BluetoothError(message) => {
                            mapped_events.push(CoreEventDto::BluetoothError {
                                message: message.clone(),
                            });
                        }
                        RunManagerEvent::DeviceSpectrumRequested { .. }
                        | RunManagerEvent::DeviceSpectrumRemovalRequested { .. }
                        | RunManagerEvent::DeviceSettingsUpdated { .. }
                        | RunManagerEvent::DeviceSettingApplied { .. }
                        | RunManagerEvent::UsbFound(..)
                        | RunManagerEvent::ShutdownStarted
                        | RunManagerEvent::ShutdownFinished => {}
                    },
                    AppEvent::Spectrum(spec_ev) => match spec_ev {
                        SpectrumManagerEvent::SpectrumCreated(name) => {
                            dirty_spectra.insert(name.clone());
                            mapped_events
                                .push(CoreEventDto::SpectrumCreated { name: name.clone() });
                        }
                        SpectrumManagerEvent::SpectrumUpdated(name) => {
                            dirty_spectra.insert(name.clone());
                            mapped_events
                                .push(CoreEventDto::SpectrumUpdated { name: name.clone() });
                        }
                        SpectrumManagerEvent::SpectrumRemoved(name) => {
                            removed_spectra.insert(name.clone());
                            dirty_spectra.remove(name);
                            mapped_events
                                .push(CoreEventDto::SpectrumRemoved { name: name.clone() });
                        }
                        SpectrumManagerEvent::SpectrumRenamed { old_name, new_name } => {
                            removed_spectra.insert(old_name.clone());
                            dirty_spectra.remove(old_name);
                            dirty_spectra.insert(new_name.clone());
                            mapped_events.push(CoreEventDto::SpectrumRenamed {
                                old_name: old_name.clone(),
                                new_name: new_name.clone(),
                            });
                        }
                        SpectrumManagerEvent::BackgroundRemoved(name, _) => {
                            dirty_spectra.insert(name.clone());
                            fit_curve_dirty_spectra.insert(name.clone());
                            mapped_events
                                .push(CoreEventDto::BackgroundRemoved { name: name.clone() });
                        }
                        SpectrumManagerEvent::VisibilityChanged(name, visible) => {
                            mapped_events.push(CoreEventDto::VisibilityChanged {
                                name: name.clone(),
                                visible: *visible,
                            });
                        }
                        SpectrumManagerEvent::ColorUpdated(name) => {
                            mapped_events.push(CoreEventDto::ColorUpdated { name: name.clone() });
                        }
                        SpectrumManagerEvent::NewInstrumentLoaded(_)
                        | SpectrumManagerEvent::PeaksImported(_)
                        | SpectrumManagerEvent::InstrumentDiscovered(_) => {}
                    },
                    AppEvent::Roi(roi_ev) => match roi_ev {
                        RoiManagerEvent::Created { tag } => {
                            mapped_events.push(CoreEventDto::RoiCreated { tag: tag.clone() });
                        }
                        RoiManagerEvent::Updated {
                            tag,
                            spectrum,
                            data,
                        } => {
                            fit_curve_dirty_spectra.insert(spectrum.clone());
                            let dto = map_roi_dto(data, core.roi_manager());
                            mapped_events.push(CoreEventDto::RoiUpdated {
                                tag: tag.clone(),
                                spectrum: spectrum.clone(),
                                roi: Box::new(dto),
                            });
                        }
                        RoiManagerEvent::Deleted { tag } => {
                            fit_curves_dirty_all = true;
                            mapped_events.push(CoreEventDto::RoiDeleted { tag: tag.clone() });
                        }
                        RoiManagerEvent::CpsChanged(is_cps) => {
                            fit_curves_dirty_all = true;
                            mapped_events.push(CoreEventDto::RoiCpsChanged { is_cps: *is_cps });
                        }
                        RoiManagerEvent::BkgSubChanged(is_bkg_sub) => {
                            fit_curves_dirty_all = true;
                            mapped_events.push(CoreEventDto::RoiBkgSubChanged {
                                is_bkg_sub: *is_bkg_sub,
                            });
                        }
                    },
                    AppEvent::Spectrogram(sg_box) => match sg_box.as_ref() {
                        SpectrogramManagerEvent::Started { name } => {
                            mapped_events
                                .push(CoreEventDto::SpectrogramStarted { name: name.clone() });
                        }
                        SpectrogramManagerEvent::Closed { name } => {
                            tel.spectrogram_snapshots.remove(name);
                            mapped_events
                                .push(CoreEventDto::SpectrogramClosed { name: name.clone() });
                        }
                        SpectrogramManagerEvent::DequeResized => {
                            mapped_events.push(CoreEventDto::SpectrogramDequeResized);
                        }
                        SpectrogramManagerEvent::DataUpdated { name, data } => {
                            tel.spectrogram_snapshots
                                .insert(name.clone(), Arc::clone(data));
                            dirty_spectrograms.push((name.clone(), encode_spectrogram_frame(data)));
                            mapped_events.push(CoreEventDto::SpectrogramUpdated {
                                summary: map_spectrogram_summary_dto(data),
                            });
                        }
                        SpectrogramManagerEvent::RoiAdded { roi } => {
                            mapped_events.push(CoreEventDto::SpectrogramRoiAdded {
                                roi: map_spectrogram_roi_dto(roi),
                            });
                        }
                        SpectrogramManagerEvent::RoiUpdated { roi } => {
                            mapped_events.push(CoreEventDto::SpectrogramRoiUpdated {
                                roi: map_spectrogram_roi_dto(roi),
                            });
                        }
                        SpectrogramManagerEvent::RoiRemoved { roi } => {
                            mapped_events.push(CoreEventDto::SpectrogramRoiRemoved {
                                roi: map_spectrogram_roi_dto(roi),
                            });
                        }
                        SpectrogramManagerEvent::RoiCountsUpdated {
                            logger_name,
                            counts,
                        } => {
                            let sanitized: HashMap<String, Vec<Option<f64>>> = counts
                                .iter()
                                .map(|(k, v)| (k.clone(), sanitize_f64_opt_vec(v)))
                                .collect();
                            mapped_events.push(CoreEventDto::SpectrogramRoiCountsUpdated {
                                logger_name: logger_name.clone(),
                                counts: sanitized,
                            });
                        }
                        SpectrogramManagerEvent::MapBufferUpdated {
                            logger_name,
                            buffer,
                        } => {
                            mapped_events.push(CoreEventDto::MapBufferUpdated {
                                buffer: map_mapping_buffer_dto(logger_name, buffer),
                            });
                        }
                    },
                    AppEvent::FileIndex(fi_ev) => match fi_ev {
                        FileIndexEvent::IndexUpdated { which }
                        | FileIndexEvent::ItemAdded { which, .. } => {
                            mapped_events.push(CoreEventDto::LibraryIndexUpdated {
                                kind: index_kind_name(*which).to_string(),
                            });
                        }
                    },
                    AppEvent::Io(io_ev) => match io_ev {
                        IoManagerEvent::StatusMessage(message) => {
                            mapped_events.push(CoreEventDto::IoStatus {
                                message: message.clone(),
                            });
                        }
                        IoManagerEvent::Error { title, message } => {
                            mapped_events.push(CoreEventDto::IoError {
                                title: title.clone(),
                                message: message.clone(),
                            });
                        }
                    },
                    AppEvent::Theme(_) => {
                        let s = core.settings.read_settings();
                        let theme_dto = build_theme_tokens_dto(core.theme_manager(), &s);
                        mapped_events.push(CoreEventDto::ThemeChanged {
                            theme: Box::new(theme_dto),
                        });
                    }
                    AppEvent::Nuclide(NuclideLibraryEvent::ViewCheckChanged {
                        nuclide,
                        show,
                        color,
                    }) => {
                        if *show {
                            tel.tracked_nuclide_colors.insert(*nuclide, *color);
                        } else {
                            tel.tracked_nuclide_colors.remove(nuclide);
                        }
                        mapped_events.push(CoreEventDto::NuclideTrackingChanged {
                            nuclide: nuclide.to_name(),
                            show: *show,
                            color: color_to_hex(*color),
                        });
                    }
                    AppEvent::Settings(s_ev) => {
                        if let luracs_core::settings::SettingsEvent::SettingChanged(sc) = s_ev {
                            mapped_events.push(CoreEventDto::SettingsChanged {
                                category: sc.category.as_str().to_string(),
                                field: sc.field.clone(),
                            });
                        }
                    }
                    AppEvent::Instrument(_) => {
                        mapped_events.push(CoreEventDto::LibraryIndexUpdated {
                            kind: "instrument".to_string(),
                        });
                    }
                }
            }

            if fit_curves_dirty_all {
                fit_curve_dirty_spectra
                    .extend(core.spectrum_manager().spectrum_registry.keys().cloned());
            }
            if !fit_curve_dirty_spectra.is_empty() {
                let tabbed = core.settings.read_settings().plotting.tabbed_spectrum_view;
                let is_cps = core.roi_manager().spectrum_is_cps();
                let mut sorted_fit_names: Vec<String> =
                    fit_curve_dirty_spectra.into_iter().collect();
                sorted_fit_names.sort();
                for spec_name in sorted_fit_names {
                    if let Some(spec) = core.spectrum_manager().get_spectrum(&spec_name) {
                        let owned_filter = if tabbed {
                            Some(spec_name.as_str())
                        } else {
                            None
                        };
                        let fit_curves = evaluate_fit_group_curves(
                            spec,
                            core.roi_manager(),
                            owned_filter,
                            is_cps,
                        );
                        mapped_events.push(CoreEventDto::SpectrumFitCurvesUpdated {
                            spectrum: spec_name,
                            fit_curves,
                        });
                    }
                }
            }

            // Recompute acquisition state and Android ForegroundService transition.
            let any_dev_acquiring = tel
                .devices
                .values()
                .any(|d| d.state == DeviceState::Connected && d.acquiring);
            let any_sg_active = tel
                .spectrogram_snapshots
                .values()
                .any(|s| s.status == SpectrogramState::Active);
            let now_acquiring = any_dev_acquiring || any_sg_active;

            if now_acquiring != tel.acquiring {
                tel.acquiring = now_acquiring;
                mapped_events.push(CoreEventDto::AcquisitionStateChanged {
                    acquiring: now_acquiring,
                });
            }

            let fgs_action = if consume_fgs {
                compute_fgs_action(&mut tel, now_ms)
            } else {
                FgsAction::None
            };

            let mut sorted_dirty_names: Vec<String> = dirty_spectra.into_iter().collect();
            sorted_dirty_names.sort();
            let dirty_spectra_snapshots: Vec<Spectrum> = sorted_dirty_names
                .into_iter()
                .filter_map(|name| core.spectrum_manager().get_spectrum(&name).cloned())
                .collect();

            (
                tick_seq,
                mapped_events,
                removed_spectra,
                dirty_spectra_snapshots,
                dirty_spectrograms,
                legacy_frames,
                fgs_action,
            )
        };

        // INVARIANT: `core` and `telemetry` mutexes are released above before locking
        // `subscribers` and sending batches/frames over IPC channels.
        let mut subs = self
            .inner
            .subscribers
            .lock()
            .map_err(|_| "failed to lock subscribers".to_string())?;

        if !batch_dtos.is_empty() && !subs.core_events.is_empty() {
            let payload = CoreEventBatchDto {
                tick_seq,
                timestamp_ms: now_ms,
                events: batch_dtos.clone(),
            };
            subs.core_events
                .retain(|ch| ch.send(payload.clone()).is_ok());
        }

        // INVARIANT: Purge `last_x_hashes` on removal/rename so a recreated spectrum with the
        // same name resends `x_kev` on its next frame.
        if !removed_spectra.is_empty() && !subs.spectrum_frames.is_empty() {
            for sub in &mut subs.spectrum_frames {
                for rem_name in &removed_spectra {
                    sub.last_x_hashes.remove(rem_name);
                }
            }
        }

        if !dirty_spectra_snapshots.is_empty() && !subs.spectrum_frames.is_empty() {
            subs.spectrum_frames.retain_mut(|sub| {
                for spec in &dirty_spectra_snapshots {
                    let cur_hash =
                        crate::frames::compute_x_axis_hash(&spec.x_axis, spec.calibrated);
                    let include_x = sub.last_x_hashes.get(&spec.name) != Some(&cur_hash);
                    let (bytes, _) = encode_spectrum_frame(spec, include_x);
                    if sub.channel.send(tauri::ipc::Response::new(bytes)).is_err() {
                        return false;
                    }
                    sub.last_x_hashes.insert(spec.name.clone(), cur_hash);
                }
                true
            });
        }

        if !dirty_spectrogram_frames.is_empty() && !subs.spectrogram_frames.is_empty() {
            subs.spectrogram_frames.retain(|sub| {
                for (name, bytes) in &dirty_spectrogram_frames {
                    if sub.db_name.as_ref().is_none_or(|target| target == name)
                        && sub
                            .channel
                            .send(tauri::ipc::Response::new(bytes.clone()))
                            .is_err()
                    {
                        return false;
                    }
                }
                true
            });
        }

        if !legacy_raw_frames.is_empty() && !subs.legacy_spectrum_frames.is_empty() {
            subs.legacy_spectrum_frames.retain(|ch| {
                for raw in &legacy_raw_frames {
                    if ch.send(tauri::ipc::Response::new(raw.clone())).is_err() {
                        return false;
                    }
                }
                true
            });
        }

        Ok((fgs_action, batch_dtos))
    }

    /// Builds a complete [`BootstrapSnapshotDto`] of detectors, GPS, spectra, spectrograms, theme, and settings.
    ///
    /// # Errors
    ///
    /// Returns an error message if the `AppCore` or telemetry mutex is poisoned.
    pub fn build_bootstrap_snapshot(&self) -> Result<BootstrapSnapshotDto, String> {
        let core = self
            .inner
            .core
            .lock()
            .map_err(|_| "failed to lock AppCore".to_string())?;
        let tel = self
            .inner
            .telemetry
            .lock()
            .map_err(|_| "failed to lock telemetry".to_string())?;
        let s = core.settings.read_settings();

        let mut dev_names = core.run_manager().list_devices();
        dev_names.sort();
        let detectors: Vec<DetectorSummaryDto> = dev_names
            .into_iter()
            .filter_map(|name| {
                let info = core.run_manager().get_device(&name)?;
                let cached = tel.devices.get(&name);
                Some(DetectorSummaryDto {
                    name: info.name,
                    model: info.model,
                    channels: info.channels,
                    connection_type: format!("{:?}", info.connection_type),
                    state: format!("{:?}", cached.map_or(DeviceState::Connected, |c| c.state)),
                    acquiring: cached.is_some_and(|c| c.acquiring),
                    capabilities: DetectorCapabilitiesDto {
                        supports_calibration: info
                            .supported_settings
                            .contains(&SupportedSetting::Calibration),
                        supports_hv_and_amp: info
                            .supported_settings
                            .contains(&SupportedSetting::HvAndAmp),
                    },
                    status: cached.and_then(|c| c.status.as_ref()).map(map_status_dto),
                    real_time: cached
                        .and_then(|c| c.real_time.as_ref())
                        .map(map_realtime_dto),
                    cps_history: cached
                        .map(|c| sanitize_f64_opt_vec(&c.cps_history))
                        .unwrap_or_default(),
                    dr_history: cached
                        .map(|c| sanitize_f64_opt_vec(&c.dr_history))
                        .unwrap_or_default(),
                })
            })
            .collect();

        let gps = GpsStatusDto {
            connected: core.run_manager().has_gps() || tel.gps_connected,
            android_gps_active: tel.android_gps_active,
            latest_fix: tel.latest_gps_fix.as_ref().map(map_gps_fix_dto),
        };

        let spectra_snapshot = build_spectra_snapshot_inner(&core, &tel, &s);

        let mut sg_names: Vec<&String> = core
            .spectrogram_manager()
            .spectrogram_registry
            .iter()
            .collect();
        sg_names.sort();
        let spectrograms: Vec<SpectrogramSummaryDto> = sg_names
            .into_iter()
            .filter_map(|name| {
                if let Some(snap) = tel.spectrogram_snapshots.get(name) {
                    return Some(map_spectrogram_summary_dto(snap));
                }
                let sp = core.spectrogram_manager().get_spectrogram(name)?;
                Some(SpectrogramSummaryDto {
                    db_name: sp.db_name.clone(),
                    instrument: String::new(),
                    status: format!("{:?}", sp.state),
                    paused: sp.paused,
                    n_rows: 0,
                    channels: 0,
                    concat: 1,
                    save_interval: 1.0,
                    start_date: 0.0,
                    duration: finite_or(sp.buffers.duration, 0.0),
                    // NOTE: Core accumulates estimated dose in µSv; convert to Sv for frontend DTOs.
                    total_dose_sv: finite_or(sp.buffers.accumulated_dose_estimate * 1e-6, 0.0),
                    calibration_coefficients: Vec::new(),
                })
            })
            .collect();

        let mut sg_rois: Vec<SpectrogramRoiDto> = core
            .spectrogram_manager()
            .roi_registry
            .values()
            .map(map_spectrogram_roi_dto)
            .collect();
        sg_rois.sort_by(|a, b| a.x_low.total_cmp(&b.x_low).then_with(|| a.tag.cmp(&b.tag)));

        let theme = build_theme_tokens_dto(core.theme_manager(), &s);
        let settings = build_settings_dto(&s);

        Ok(BootstrapSnapshotDto {
            version: env!("CARGO_PKG_VERSION").to_string(),
            platform: std::env::consts::OS.to_string(),
            detectors,
            acquiring: tel.acquiring,
            gps,
            spectra_snapshot,
            spectrograms,
            spectrogram_rois: sg_rois,
            theme,
            settings,
        })
    }

    /// Builds a [`SpectraSnapshotDto`] of all loaded spectra, ROIs, fit curves, and tracked nuclides.
    ///
    /// # Errors
    ///
    /// Returns an error message if the `AppCore` or telemetry mutex is poisoned.
    pub fn build_spectra_snapshot(&self) -> Result<SpectraSnapshotDto, String> {
        let core = self
            .inner
            .core
            .lock()
            .map_err(|_| "failed to lock AppCore".to_string())?;
        let tel = self
            .inner
            .telemetry
            .lock()
            .map_err(|_| "failed to lock telemetry".to_string())?;
        let s = core.settings.read_settings();
        Ok(build_spectra_snapshot_inner(&core, &tel, &s))
    }

    /// Returns the hex color string assigned to a tracked nuclide `id`, if any.
    pub fn tracked_nuclide_color(&self, id: NuclideId) -> Option<String> {
        self.inner
            .telemetry
            .lock()
            .ok()
            .and_then(|t| t.tracked_nuclide_colors.get(&id).copied())
            .map(color_to_hex)
    }

    /// Returns the most recently cached [`WrappedSpectrogramData`] snapshot for `db_name`.
    pub fn cached_spectrogram_snapshot(
        &self,
        db_name: &str,
    ) -> Option<Arc<WrappedSpectrogramData>> {
        self.inner
            .telemetry
            .lock()
            .ok()
            .and_then(|t| t.spectrogram_snapshots.get(db_name).cloned())
    }
}

fn build_app_core(
    app_data_dir: &Path,
    log_buffer: Arc<LogBuffer>,
) -> Result<AppCore, Box<dyn std::error::Error>> {
    let mut settings = build_mobile_settings(app_data_dir)?;
    let theme_manager = theme_manager_from_settings(&mut settings);
    let shared_settings: SharedSettings = Arc::new(RwLock::new(settings));

    let (run_manager, spectrum_manager, spectrogram_manager, mut io_manager) = {
        let s = shared_settings.read_settings();
        (
            RunManager::from_settings(&s)?,
            SpectrumManager::from_settings(&s)?,
            SpectrogramManager::new(),
            IoManager::from_settings(&s),
        )
    };

    io_manager.file_index.run_index_all();
    io_manager.load_indexed_instruments();

    Ok(AppCore::new(
        shared_settings,
        run_manager,
        spectrum_manager,
        RoiManager::new(),
        spectrogram_manager,
        io_manager,
        Some(theme_manager),
        log_buffer,
    ))
}

async fn poll_platform_bridge(
    app: &AppHandle,
    poll_gps: bool,
) -> (PendingPlatformEvents, Option<AndroidGpsFix>) {
    #[cfg(target_os = "android")]
    {
        let app_clone = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let pending = app_clone
                .luracs_android()
                .drain_pending_events()
                .unwrap_or_default();
            let fix = if poll_gps {
                app_clone
                    .luracs_android()
                    .get_latest_gps_fix()
                    .ok()
                    .flatten()
            } else {
                None
            };
            (pending, fix)
        })
        .await
        .unwrap_or_default()
    }
    #[cfg(not(target_os = "android"))]
    {
        let pending = app
            .luracs_android()
            .drain_pending_events()
            .unwrap_or_default();
        let fix = if poll_gps {
            app.luracs_android().get_latest_gps_fix().ok().flatten()
        } else {
            None
        };
        (pending, fix)
    }
}

async fn apply_fgs_action(app: &AppHandle, action: FgsAction) {
    match action {
        FgsAction::None => {}
        FgsAction::Start { title, text } => {
            let app_clone = app.clone();
            drop(
                tauri::async_runtime::spawn_blocking(move || {
                    if let Err(e) = app_clone
                        .luracs_android()
                        .start_foreground_service(title, text)
                    {
                        tracing::debug!(error = %e, "ForegroundService start skipped or failed");
                    }
                })
                .await,
            );
        }
        FgsAction::Update { title, text } => {
            let app_clone = app.clone();
            drop(
                tauri::async_runtime::spawn_blocking(move || {
                    if let Err(e) = app_clone
                        .luracs_android()
                        .update_foreground_notification(title, text)
                    {
                        tracing::debug!(error = %e, "ForegroundService notification update failed");
                    }
                })
                .await,
            );
        }
        FgsAction::Stop => {
            let app_clone = app.clone();
            drop(
                tauri::async_runtime::spawn_blocking(move || {
                    if let Err(e) = app_clone.luracs_android().stop_foreground_service() {
                        tracing::debug!(error = %e, "ForegroundService stop skipped or failed");
                    }
                })
                .await,
            );
        }
    }
}

fn compute_fgs_action(tel: &mut RuntimeTelemetry, now_ms: u64) -> FgsAction {
    let format_live_text = |tel: &RuntimeTelemetry| -> String {
        let mut total_cps = 0.0_f64;
        let mut max_dr = 0.0_f64;
        for dev in tel.devices.values() {
            if dev.state == DeviceState::Connected
                && dev.acquiring
                && let Some(rt) = &dev.real_time
            {
                if rt.cps.is_finite() {
                    total_cps += rt.cps;
                }
                if rt.dr.is_finite() && rt.dr > max_dr {
                    max_dr = rt.dr;
                }
            }
        }
        format!("{total_cps:.1} CPS • {max_dr:.3} µSv/h")
    };

    if tel.acquiring && !tel.fgs_running {
        tel.fgs_running = true;
        tel.last_fgs_update_ms = now_ms;
        return FgsAction::Start {
            title: "LuRaCs Acquisition".to_string(),
            text: format_live_text(tel),
        };
    }
    if tel.acquiring
        && tel.fgs_running
        && now_ms.saturating_sub(tel.last_fgs_update_ms) >= FGS_UPDATE_THROTTLE_MS
    {
        tel.last_fgs_update_ms = now_ms;
        return FgsAction::Update {
            title: "LuRaCs Acquisition".to_string(),
            text: format_live_text(tel),
        };
    }
    if !tel.acquiring && tel.fgs_running {
        tel.fgs_running = false;
        return FgsAction::Stop;
    }
    FgsAction::None
}

/// Converts an [`AndroidGpsFix`] from `LocationManager` into `luracs_clients::GpsData`.
pub fn android_fix_to_gps_data(fix: &AndroidGpsFix) -> GpsData {
    GpsData {
        latitude: finite_opt(fix.latitude),
        longitude: finite_opt(fix.longitude),
        altitude: fix.altitude.and_then(finite_opt),
        speed: fix.speed_mps.and_then(finite_opt),
        course: fix.bearing.and_then(finite_opt),
        fix_type: 3,
        valid: fix.latitude.is_finite() && fix.longitude.is_finite(),
        update_rate: 1.0,
        source: format!("Android ({})", fix.provider),
        timestamp: fix.timestamp_ms / 1000,
        ..Default::default()
    }
}

/// Maps an [`IndexKind`] to its camelCase frontend identifier string.
pub fn index_kind_name(kind: IndexKind) -> &'static str {
    match kind {
        IndexKind::Spectrum => "spectrum",
        IndexKind::Spectrogram => "spectrogram",
        IndexKind::Roi => "roi",
        IndexKind::UniqueInstrument => "uniqueInstrument",
        IndexKind::GenericInstrument => "genericInstrument",
    }
}

/// Converts a [`WrappedRealTimePackage`] into a JSON-safe [`DetectorRealTimeDto`].
pub fn map_realtime_dto(rt: &WrappedRealTimePackage) -> DetectorRealTimeDto {
    DetectorRealTimeDto {
        cps: finite_or(rt.cps, 0.0),
        dr: finite_or(rt.dr, 0.0),
        dead_time: finite_opt(rt.dead_time),
        cps_error: finite_opt(rt.cps_error),
        dr_error: finite_opt(rt.dr_error),
        timestamp: finite_or(rt.timestamp, 0.0),
    }
}

/// Converts a [`WrappedStatusPackage`] into a JSON-safe [`DetectorStatusDto`].
pub fn map_status_dto(st: &WrappedStatusPackage) -> DetectorStatusDto {
    DetectorStatusDto {
        battery: st.battery,
        temperature: finite_opt(st.temperature),
        charging: st.charging,
        total_dose: finite_opt(st.total_dose),
        total_uptime: finite_opt(st.total_uptime),
        voltage: finite_opt(st.voltage),
        desired_voltage: finite_opt(st.desired_voltage),
        lower_level_discriminator: finite_opt(st.lower_level_discriminator),
        upper_level_discriminator: finite_opt(st.upper_level_discriminator),
        fine_gain: finite_opt(st.fine_gain),
        timestamp: finite_or(st.timestamp, 0.0),
    }
}

/// Converts a [`GpsData`] fix into a JSON-safe [`GpsFixDto`].
pub fn map_gps_fix_dto(fix: &GpsData) -> GpsFixDto {
    GpsFixDto {
        latitude: fix.latitude.and_then(finite_opt),
        longitude: fix.longitude.and_then(finite_opt),
        altitude: fix.altitude.and_then(finite_opt),
        speed: fix.speed.and_then(finite_opt),
        course: fix.course.and_then(finite_opt),
        fix_type: fix.fix_type,
        valid: fix.valid,
        update_rate: finite_or(fix.update_rate, 0.0),
        source: fix.source.clone(),
        timestamp: fix.timestamp,
    }
}

/// Converts a domain [`Emission`] into an [`EmissionDto`].
pub fn map_emission_dto(em: &Emission) -> EmissionDto {
    EmissionDto {
        parent_nuclide: em.parent_nuclide.map(|id| id.to_name()),
        energy_kev: em
            .energy_kev
            .as_ref()
            .and_then(|q| finite_opt(q.value.mean())),
        intensity_percent: em
            .intensity_percent
            .as_ref()
            .and_then(|q| finite_opt(q.value.mean())),
        emission_type: em.r#type.map(|t| format!("{t:?}")),
        origin: em.r#type.map(|_| {
            if em.is_annihilation() {
                "Annihilation".to_string()
            } else {
                "NuclearDecay".to_string()
            }
        }),
    }
}

/// Converts a compact [`luracs_domain::EmissionSummary`] with its `parent` nuclide into an [`EmissionDto`].
pub fn map_emission_summary_dto(parent: NuclideId, em: luracs_domain::EmissionSummary) -> EmissionDto {
    let owned = em.to_emission(parent);
    map_emission_dto(&owned)
}

/// Converts a domain [`Roi`] and its manager metadata (group size, color, selection) into a [`RoiDto`].
pub fn map_roi_dto(roi: &Roi, roi_mgr: &RoiManager) -> RoiDto {
    let group_size = roi_mgr
        .groupings()
        .iter()
        .find(|g| g.contains(&roi.tag))
        .map_or(1, HashSet::len);
    let color = color_to_hex(roi_mgr.get_roi_color(&roi.tag));
    let selected = roi_mgr.selected_roi() == Some(roi.tag.as_str());

    let fit = roi.fit.as_ref().map(|f| RoiFitDto {
        lower: finite_or(f.lower, roi.roi_bound.0),
        upper: finite_or(f.upper, roi.roi_bound.1),
        region_lower: f.region_lower.and_then(finite_opt),
        region_upper: f.region_upper.and_then(finite_opt),
        amplitude: finite_opt(f.amplitude()),
        amplitude_err: finite_opt(f.a_err()),
        mu: finite_opt(f.mu()),
        mu_err: finite_opt(f.mu_err()),
        sigma: finite_opt(f.sigma()),
        sigma_err: finite_opt(f.sigma_err()),
        fwhm: finite_opt(f.fwhm()),
        fwhm_err: finite_opt(f.fwhm_err()),
        gross_counts: finite_opt(f.gross_counts),
        gross_counts_err: finite_opt(f.g_err),
        bkg_counts: finite_opt(f.bkg_counts),
        bkg_counts_err: finite_opt(f.b_err),
        net_counts: finite_opt(f.n),
        net_counts_err: finite_opt(f.n_err),
        peak_area: finite_opt(f.peak_area),
        peak_area_err: finite_opt(f.peak_area_err),
        reduced_chisq: f.quality.reduced_chisq.and_then(finite_opt),
        p_value: f.quality.p_value.and_then(finite_opt),
        dof: f.quality.dof,
        durbin_watson: f.quality.durbin_watson.and_then(finite_opt),
        runs_p_value: f.quality.runs_p_value.and_then(finite_opt),
        mode: finite_opt(f.mode()),
        mode_err: finite_opt(f.mode_err()),
        iterations: f.quality.iterations,
    });

    RoiDto {
        tag: roi.tag.clone(),
        alias: roi.alias.clone(),
        spectrum: roi.spectrum.clone(),
        owner_spectrum: roi.owner_spectrum.clone(),
        x_low: finite_or(roi.roi_bound.0, 0.0),
        x_high: finite_or(roi.roi_bound.1, 0.0),
        region_low: finite_or(roi.region_bound.0, 0.0),
        region_high: finite_or(roi.region_bound.1, 0.0),
        fit_type: format!("{:?}", roi.fit_type),
        bkg_type: format!("{:?}", roi.bkg_type),
        bkg_est_channels: roi.bkg_est_channels,
        roi_counts: finite_or(roi.roi_counts, 0.0),
        live_time: finite_or(roi.live_time, 0.0),
        merge: roi.merge,
        movable: roi.movable,
        weighting: roi.weighting.as_str().to_owned(),
        selected,
        group_size,
        color,
        emission: roi.emission.as_ref().map(map_emission_dto),
        fit,
    }
}

/// Converts a [`SpectrogramRoi`] into a [`SpectrogramRoiDto`].
pub fn map_spectrogram_roi_dto(roi: &SpectrogramRoi) -> SpectrogramRoiDto {
    SpectrogramRoiDto {
        tag: roi.tag.clone(),
        alias: roi.alias.clone(),
        x_low: finite_or(roi.e_region.0, 0.0),
        x_high: finite_or(roi.e_region.1, 0.0),
        movable: roi.movable,
        emission: roi.emission.as_ref().map(map_emission_dto),
    }
}

/// Converts a [`WrappedSpectrogramData`] snapshot into a [`SpectrogramSummaryDto`].
pub fn map_spectrogram_summary_dto(data: &WrappedSpectrogramData) -> SpectrogramSummaryDto {
    let concat = data.concat.max(1);
    let channels = data
        .spectrogram
        .first()
        .map_or_else(|| data.spect_channels / concat, ndarray::Array1::len);
    SpectrogramSummaryDto {
        db_name: data.db_name.clone(),
        instrument: data.instrument.clone(),
        status: format!("{:?}", data.status),
        paused: data.status == SpectrogramState::Paused,
        n_rows: data.spectrogram.len(),
        channels,
        concat,
        save_interval: finite_or(data.save_interval, 1.0),
        start_date: finite_or(data.start_date, 0.0),
        duration: finite_or(data.duration, 0.0),
        // NOTE: Core accumulates estimated dose in µSv; convert to Sv for frontend DTOs.
        total_dose_sv: finite_or(data.estimated_dose * 1e-6, 0.0),
        calibration_coefficients: crate::dto::sanitize_f64_vec(&data.calibration_coefficients),
    }
}

fn map_mapping_buffer_dto(logger_name: &str, buf: &MappingBuffer) -> MappingBufferDto {
    let mut points = Vec::with_capacity(buf.timestamps.len());
    for i in 0..buf.timestamps.len() {
        let gps = buf.gps.get(i).and_then(Option::as_ref).filter(|g| g.valid);
        let mut roi_counts = HashMap::new();
        for (tag, vals) in buf.roi_counts.iter() {
            roi_counts.insert(tag.clone(), vals.get(i).copied().and_then(finite_opt));
        }
        points.push(MappingPointDto {
            timestamp: finite_or(buf.timestamps[i], 0.0),
            latitude: gps.and_then(|g| g.latitude).and_then(finite_opt),
            longitude: gps.and_then(|g| g.longitude).and_then(finite_opt),
            count_rate: buf.count_rate.get(i).copied().and_then(finite_opt),
            dose_rate: buf.dose_rate.get(i).copied().and_then(finite_opt),
            roi_counts,
        });
    }
    MappingBufferDto {
        logger_name: logger_name.to_string(),
        points,
    }
}

fn build_spectra_snapshot_inner(
    core: &AppCore,
    tel: &RuntimeTelemetry,
    settings: &Settings,
) -> SpectraSnapshotDto {
    let roi_mgr = core.roi_manager();
    let is_cps = roi_mgr.spectrum_is_cps();
    let is_bkg_sub = roi_mgr.spectrum_is_bkg_sub();
    let tabbed = settings.plotting.tabbed_spectrum_view;

    let mut names: Vec<&String> = core.spectrum_manager().spectrum_registry.keys().collect();
    names.sort();

    let spectra: Vec<SpectrumMetadataDto> = names
        .into_iter()
        .filter_map(|name| {
            let spec = core.spectrum_manager().get_spectrum(name)?;
            let owned_filter = if tabbed { Some(name.as_str()) } else { None };
            let fit_curves = evaluate_fit_group_curves(spec, roi_mgr, owned_filter, is_cps);

            let mut spec_rois: Vec<RoiDto> = spec
                .rois
                .values()
                .map(|r| map_roi_dto(r, roi_mgr))
                .collect();
            spec_rois.sort_by(|a, b| a.x_low.total_cmp(&b.x_low).then_with(|| a.tag.cmp(&b.tag)));

            let (lt, rt, counts) = spec.foreground.as_ref().map_or((0.0, 0.0, 0), |fg| {
                let l = finite_or(fg.live_time, 0.0);
                let r = finite_or(fg.real_time.unwrap_or(l), l);
                (l, r, fg.total_counts)
            });
            let (bg_lt, bg_counts) = spec.background.as_ref().map_or((0.0, 0), |bg| {
                (finite_or(bg.live_time, 0.0), bg.total_counts)
            });

            let x_min = spec
                .x_axis
                .first()
                .copied()
                .map_or(0.0, |v| finite_or(v, 0.0));
            let x_max = spec
                .x_axis
                .last()
                .copied()
                .map_or(0.0, |v| finite_or(v, 0.0));

            Some(SpectrumMetadataDto {
                name: spec.name.clone(),
                channels: spec.channels,
                remark: spec.remark.clone(),
                connection: spec.connection.clone(),
                instrument_name: spec.instrument.as_ref().map(|i| i.name.clone()),
                instrument_model: spec
                    .instrument_model
                    .clone()
                    .or_else(|| spec.instrument.as_ref().map(|i| i.model.clone())),
                instrument_id: spec.instrument_id.clone(),
                has_foreground: spec.foreground.is_some(),
                has_background: spec.background.is_some(),
                live_time: lt,
                real_time: rt,
                total_counts: counts,
                bg_live_time: bg_lt,
                bg_total_counts: bg_counts,
                calibrated: spec.calibrated,
                calibration_coefficients: spec
                    .calibration_coefficients
                    .as_ref()
                    .map(|c| crate::dto::sanitize_f64_vec(c)),
                show_in_plot: spec.show_in_plot,
                color_foreground: color_to_hex(spec.color_foreground),
                color_background: color_to_hex(spec.color_background),
                x_min,
                x_max,
                rois: spec_rois,
                fit_curves,
            })
        })
        .collect();

    let mut global_rois: Vec<RoiDto> = roi_mgr
        .registry()
        .values()
        .map(|r| {
            // Prefer the evaluated ROI (with Gaussian fit, centroid, FWHM, counts) from its
            // owner spectrum or first loaded spectrum that has evaluated this tag.
            let evaluated = r
                .owner_spectrum
                .as_deref()
                .and_then(|owner| {
                    spectra
                        .iter()
                        .find(|s| s.name == owner)
                        .and_then(|s| s.rois.iter().find(|sr| sr.tag == r.tag))
                })
                .or_else(|| {
                    spectra
                        .iter()
                        .find_map(|s| s.rois.iter().find(|sr| sr.tag == r.tag))
                });
            evaluated
                .cloned()
                .unwrap_or_else(|| map_roi_dto(r, roi_mgr))
        })
        .collect();
    global_rois.sort_by(|a, b| a.x_low.total_cmp(&b.x_low).then_with(|| a.tag.cmp(&b.tag)));

    let nuc_lib = &core.spectrum_manager().nuclide_library;
    let mut tracked_ids: Vec<NuclideId> = nuc_lib.selected().iter().copied().collect();
    tracked_ids.sort_by_key(|id| id.a());
    let tracked_nuclides: Vec<TrackedNuclideDto> = tracked_ids
        .into_iter()
        .filter_map(|id| {
            let nuc = nuc_lib.get_nuclide(id)?;
            let color = tel
                .tracked_nuclide_colors
                .get(&id)
                .copied()
                .map_or_else(|| "#78b4ff".to_string(), color_to_hex);
            Some(TrackedNuclideDto {
                name: id.to_name(),
                color,
                emissions: nuc
                    .emissions()
                    .into_iter()
                    .map(|em| map_emission_summary_dto(id, em))
                    .collect(),
            })
        })
        .collect();

    SpectraSnapshotDto {
        spectra,
        rois: global_rois,
        selected_roi: roi_mgr.selected_roi().map(str::to_string),
        is_cps,
        is_bkg_sub,
        tabbed_spectrum_view: tabbed,
        tracked_nuclides,
    }
}

/// Builds a [`ThemeTokensDto`] from the active theme in `theme_mgr` (or Catppuccin Mocha fallback).
pub fn build_theme_tokens_dto(
    theme_mgr: Option<&luracs_core::theme::ThemeManager>,
    settings: &Settings,
) -> ThemeTokensDto {
    let fallback_def: ThemeDef;
    let fallback_resolved: Resolved;
    let (def, resolved, version) = match theme_mgr {
        Some(tm) => (tm.current(), tm.resolved(), tm.version()),
        None => {
            fallback_def = luracs_core::theme::catppuccin_mocha();
            fallback_resolved =
                craft_theme::resolve(&fallback_def, default_appearance_for(&fallback_def), None);
            (&fallback_def, &fallback_resolved, 0)
        }
    };
    let c = &resolved.tokens.color;
    let plot = ResolvedPlotColors::from_resolved(resolved);
    let hex = |rgba| color_to_hex(rgba_to_color(rgba));
    ThemeTokensDto {
        name: def.id.as_str().to_string(),
        display_name: def.name.clone(),
        variant: match resolved.variant_used {
            Mode::Light => "light".to_string(),
            Mode::Dark => "dark".to_string(),
        },
        version,
        color_scheme: format!("{:?}", settings.theme.color_rotator_scheme),
        background: hex(c.surface.panel),
        surface: hex(c.surface.sunken),
        surface_raised: hex(c.surface.raised),
        text: hex(c.text.normal),
        text_muted: hex(c.text.muted),
        accent: hex(c.accent.fill),
        accent_hover: hex(c.accent.fill_hover),
        border: hex(c.line.border),
        error: hex(c.status.bad.text),
        warning: hex(c.status.warn.text),
        success: hex(c.status.good.text),
        plot_background: color_to_hex(plot.background),
        plot_grid: color_to_hex(plot.grid),
        plot_axis: color_to_hex(plot.axis),
        plot_series: plot.series.into_iter().map(color_to_hex).collect(),
    }
}

/// Serializes all [`Settings`] categories into a [`SettingsDto`] for the frontend.
pub fn build_settings_dto(s: &Settings) -> SettingsDto {
    let to_val = |v: Result<serde_json::Value, serde_json::Error>| v.unwrap_or_default();
    SettingsDto {
        theme: to_val(serde_json::to_value(&s.theme)),
        plotting: to_val(serde_json::to_value(&s.plotting)),
        importing: to_val(serde_json::to_value(&s.importing)),
        scanning: to_val(serde_json::to_value(&s.scanning)),
        gps: to_val(serde_json::to_value(&s.gps)),
        optimizer: to_val(serde_json::to_value(&s.optimizer)),
        real_time: to_val(serde_json::to_value(&s.real_time)),
        spectrogram: to_val(serde_json::to_value(&s.spectrogram)),
        logging: to_val(serde_json::to_value(&s.logging)),
        connections: to_val(serde_json::to_value(&s.connections)),
        workspace: serde_json::json!({}),
        session: to_val(serde_json::to_value(&s.session)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn make_test_state(tag: &str) -> (MobileState, PathBuf) {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "luracs_test_mobile_state_{tag}_{}_{id}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        luracs_core::settings::set_app_data_root(dir.clone());

        let pmtiles_dir = dir.join("pmtiles");
        std::fs::create_dir_all(&pmtiles_dir).unwrap();
        let log_buf = Arc::new(LogBuffer::new(256));
        let state = MobileState::new(dir.clone(), pmtiles_dir, log_buf)
            .expect("MobileState::new should succeed");
        (state, dir)
    }

    #[test]
    fn mobile_state_initializes_bundled_resources_theme_manager_and_bootstrap_snapshot() {
        let (state, dir) = make_test_state("bootstrap");

        let (total_nuclides, photon_nuclides) = state
            .with_core(|core| {
                assert!(core.theme_manager().is_some());
                let lib = &core.spectrum_manager().nuclide_library;
                (
                    lib.sorted_nuclide_ids(false).len(),
                    lib.sorted_nuclide_ids(true).len(),
                )
            })
            .unwrap();
        assert!(
            total_nuclides > 3000,
            "expected full embedded iridium nuclide catalog, got {total_nuclides}"
        );
        assert!(
            photon_nuclides > 1000,
            "expected photon-emitting nuclides from embedded DB, got {photon_nuclides}"
        );

        let snap = state
            .build_bootstrap_snapshot()
            .expect("bootstrap snapshot");
        assert!(snap.detectors.is_empty());
        assert!(!snap.theme.name.is_empty());
        assert!(!snap.theme.plot_series.is_empty());

        state.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn fgs_auto_management_and_gps_tick_deduplication_work_deterministically() {
        let (state, dir) = make_test_state("tick");
        state.set_android_gps_active(true).unwrap();

        let fix = AndroidGpsFix {
            latitude: 55.6761,
            longitude: 12.5683,
            altitude: Some(14.0),
            accuracy_m: Some(3.5),
            speed_mps: Some(1.2),
            bearing: Some(90.0),
            timestamp_ms: 1_700_000_000_000,
            provider: "gps".to_string(),
        };

        let act = state
            .process_tick(
                Vec::new(),
                PendingPlatformEvents::default(),
                Some(fix.clone()),
                1000,
            )
            .unwrap();
        assert_eq!(act, FgsAction::None);

        let snap = state.build_bootstrap_snapshot().unwrap();
        assert!(snap.gps.connected);
        assert!(snap.gps.android_gps_active);
        assert_eq!(snap.gps.latest_fix.unwrap().latitude, Some(55.6761));

        // Duplicate timestamp does not re-emit GPS fix.
        drop(
            state
                .process_tick(
                    Vec::new(),
                    PendingPlatformEvents::default(),
                    Some(fix),
                    1050,
                )
                .unwrap(),
        );

        // Simulate connected acquiring detector -> Start, 1 Hz Update, Stop.
        {
            let mut tel = state.inner.telemetry.lock().unwrap();
            tel.devices.insert(
                "MockDet".to_string(),
                CachedDeviceTelemetry {
                    state: DeviceState::Connected,
                    acquiring: true,
                    real_time: Some(WrappedRealTimePackage {
                        cps: 42.5,
                        dr: 0.123,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            );
        }

        let start_act = state
            .process_tick(Vec::new(), PendingPlatformEvents::default(), None, 2000)
            .unwrap();
        assert!(matches!(start_act, FgsAction::Start { .. }));

        // Within 1000ms throttle -> None
        let throttled = state
            .process_tick(Vec::new(), PendingPlatformEvents::default(), None, 2500)
            .unwrap();
        assert_eq!(throttled, FgsAction::None);

        // After 1000ms -> Update with live CPS & uSv/h
        let update_act = state
            .process_tick(Vec::new(), PendingPlatformEvents::default(), None, 3100)
            .unwrap();
        match update_act {
            FgsAction::Update { text, .. } => {
                assert!(text.contains("42.5 CPS"));
                assert!(text.contains("0.123 µSv/h"));
            }
            other => panic!("expected FgsAction::Update, got {other:?}"),
        }

        // StopAcquisitionAll -> Stop
        let stop_act = state
            .process_tick(
                vec![AppCommand::StopAcquisitionAll],
                PendingPlatformEvents::default(),
                None,
                3200,
            )
            .unwrap();
        assert_eq!(stop_act, FgsAction::Stop);

        state.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn mobile_state_executes_spectrum_roi_library_theme_and_nuclide_workflows_end_to_end() {
        let (state, dir) = make_test_state("e2e");

        let y: ndarray::Array1<f64> = (0..128)
            .map(|i| {
                let dx = i as f64 - 66.0;
                600.0 * (-0.5 * (dx / 3.0).powi(2)).exp() + 15.0
            })
            .collect();

        state
            .execute_commands_now([
                AppCommand::CreateSpectrum {
                    name: "LabCs137".to_string(),
                    channels: 128,
                    connection: None,
                    load_calibration: false,
                },
                AppCommand::UpdateForeground {
                    name: "LabCs137".to_string(),
                    package: luracs_clients::WrappedSpectrumPackage {
                        y_axis: y,
                        live_time: 20.0,
                        real_time: Some(20.5),
                        calib_coeff: None,
                        timestamp: 100.0,
                    },
                },
                AppCommand::CalibrateSpectrum {
                    name: "LabCs137".to_string(),
                    coefficients: vec![10.0, 0.0],
                },
                AppCommand::AddAndSelectRoi(Box::new(luracs_core::NewRoi::new(560.0, 760.0))),
                AppCommand::TrackSelectedNuclide {
                    id: NuclideId::from_name("Cs-137").unwrap(),
                    show: true,
                    color: luracs_domain::Color::from_rgb(0x40, 0xc0, 0xff),
                },
                AppCommand::SetTheme {
                    name: "catppuccin-latte".to_string(),
                },
                AppCommand::SaveSpectrumToLibrary {
                    name: "LabCs137".to_string(),
                },
                AppCommand::SaveRoisToLibrary {
                    name: "Cs137Rois".to_string(),
                    owner_spectrum: None,
                },
                AppCommand::RunFileIndex,
            ])
            .unwrap();

        let boot = state.build_bootstrap_snapshot().unwrap();
        assert_eq!(boot.theme.name, "catppuccin-latte");
        assert_eq!(boot.theme.variant, "light");

        let spec_snap = &boot.spectra_snapshot;
        assert_eq!(spec_snap.spectra.len(), 1);
        assert_eq!(spec_snap.spectra[0].name, "LabCs137");
        assert!(spec_snap.spectra[0].calibrated);
        assert_eq!(spec_snap.spectra[0].rois.len(), 1);
        assert_eq!(spec_snap.spectra[0].fit_curves.len(), 1);
        assert!(spec_snap.selected_roi.is_some());
        assert_eq!(spec_snap.tracked_nuclides.len(), 1);
        assert_eq!(spec_snap.tracked_nuclides[0].color, "#40c0ff");

        let (spec_lib_len, roi_lib_len) = state
            .with_core(|core| {
                let fi = &core.io_manager().file_index;
                (fi.spectrum.len(), fi.roi.len())
            })
            .unwrap();
        assert_eq!(spec_lib_len, 1);
        assert_eq!(roi_lib_len, 1);

        state.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn execute_commands_now_preserves_fgs_start_and_stop_for_next_ticker_cycle() {
        let (state, dir) = make_test_state("fgs_preserve");

        {
            let mut tel = state.inner.telemetry.lock().unwrap();
            tel.devices.insert(
                "MockDet".to_string(),
                CachedDeviceTelemetry {
                    state: DeviceState::Connected,
                    acquiring: false,
                    real_time: Some(WrappedRealTimePackage {
                        cps: 88.0,
                        dr: 0.250,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            );
        }

        // Command handler runs execute_commands_now -> must NOT swallow FgsAction::Start.
        state
            .execute_commands_now([AppCommand::StartAcquisitionAll])
            .unwrap();
        let tick_start = state
            .process_tick(Vec::new(), PendingPlatformEvents::default(), None, 5_000)
            .unwrap();
        assert!(
            matches!(tick_start, FgsAction::Start { .. }),
            "expected ticker to observe Start transition after execute_commands_now, got {tick_start:?}"
        );

        // Command handler runs execute_commands_now([StopAcquisitionAll]) -> must NOT swallow FgsAction::Stop.
        state
            .execute_commands_now([AppCommand::StopAcquisitionAll])
            .unwrap();
        let tick_stop = state
            .process_tick(Vec::new(), PendingPlatformEvents::default(), None, 5_050)
            .unwrap();
        assert_eq!(tick_stop, FgsAction::Stop);

        state.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn spectrum_removal_purges_x_axis_hash_and_roi_events_emit_fit_curves() {
        use tauri::ipc::InvokeResponseBody;

        let (state, dir) = make_test_state("x_hash_and_fit_events");
        let received_flags: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
        let flags_sink = Arc::clone(&received_flags);
        let ch = Channel::new(move |body| {
            if let InvokeResponseBody::Raw(bytes) = body
                && bytes.len() >= 2
            {
                flags_sink.lock().unwrap().push(bytes[1]);
            }
            Ok(())
        });
        state.add_spectrum_frame_subscriber(ch).unwrap();

        let make_pkg = || luracs_clients::WrappedSpectrumPackage {
            y_axis: (0..64)
                .map(|i| {
                    let dx = i as f64 - 32.0;
                    400.0 * (-0.5 * (dx / 2.5).powi(2)).exp() + 10.0
                })
                .collect(),
            live_time: 10.0,
            real_time: Some(10.0),
            calib_coeff: None,
            timestamp: 1.0,
        };

        // 1. Create spectrum -> first frame includes x_kev (bit1 = 0x02).
        state
            .execute_commands_now([
                AppCommand::CreateSpectrum {
                    name: "Spec1".to_string(),
                    channels: 64,
                    connection: None,
                    load_calibration: false,
                },
                AppCommand::UpdateForeground {
                    name: "Spec1".to_string(),
                    package: make_pkg(),
                },
            ])
            .unwrap();

        // 2. Subsequent foreground update with unchanged x_axis -> elides x_kev (bit1 == 0).
        state
            .execute_commands_now([AppCommand::UpdateForeground {
                name: "Spec1".to_string(),
                package: make_pkg(),
            }])
            .unwrap();

        // 3. Remove spectrum and recreate with same name & x_axis -> must resend x_kev (bit1 = 0x02)!
        state
            .execute_commands_now([AppCommand::RemoveSpectrum {
                name: "Spec1".to_string(),
            }])
            .unwrap();
        state
            .execute_commands_now([
                AppCommand::CreateSpectrum {
                    name: "Spec1".to_string(),
                    channels: 64,
                    connection: None,
                    load_calibration: false,
                },
                AppCommand::UpdateForeground {
                    name: "Spec1".to_string(),
                    package: make_pkg(),
                },
            ])
            .unwrap();

        {
            let flags = received_flags.lock().unwrap();
            assert_eq!(flags.len(), 3);
            assert_ne!(flags[0] & crate::frames::SPECTRUM_FLAG_HAS_X_AXIS, 0);
            assert_eq!(flags[1] & crate::frames::SPECTRUM_FLAG_HAS_X_AXIS, 0);
            assert_ne!(
                flags[2] & crate::frames::SPECTRUM_FLAG_HAS_X_AXIS,
                0,
                "recreated spectrum must re-include x_kev after SpectrumRemoved purged last_x_hashes"
            );
        }

        // 4. Adding/fitting ROI, toggling CPS, and clearing ROIs emit SpectrumFitCurvesUpdated.
        let (_, add_events) = state
            .process_tick_inner(
                vec![AppCommand::AddAndSelectRoi(Box::new(
                    luracs_core::NewRoi::new(22.0, 42.0),
                ))],
                PendingPlatformEvents::default(),
                None,
                6_000,
                false,
            )
            .unwrap();
        assert!(add_events.iter().any(|ev| matches!(
            ev,
            CoreEventDto::SpectrumFitCurvesUpdated { spectrum, fit_curves }
                if spectrum == "Spec1" && fit_curves.len() == 1
        )));

        let (_, cps_events) = state
            .process_tick_inner(
                vec![AppCommand::SetRoiCps(true)],
                PendingPlatformEvents::default(),
                None,
                6_050,
                false,
            )
            .unwrap();
        assert!(cps_events.iter().any(|ev| matches!(
            ev,
            CoreEventDto::SpectrumFitCurvesUpdated { spectrum, fit_curves }
                if spectrum == "Spec1" && fit_curves.len() == 1
        )));

        let (_, del_events) = state
            .process_tick_inner(
                vec![AppCommand::ClearAllRois],
                PendingPlatformEvents::default(),
                None,
                6_100,
                false,
            )
            .unwrap();
        assert!(del_events.iter().any(|ev| matches!(
            ev,
            CoreEventDto::SpectrumFitCurvesUpdated { spectrum, fit_curves }
                if spectrum == "Spec1" && fit_curves.is_empty()
        )));

        state.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }
}
