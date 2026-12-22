//! [`DeviceDriver`] implementation for the `RaySID` BLE gamma spectrometer.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use ndarray::Array1;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use super::protocol::{
    self, AveragingLevel, BleMode, ButtonFunction, DEFAULT_CHANNEL_TH_AVG, DecodedSettings,
    EnergyRange, NUM_CHANNELS, SpectrumAccumulator, SpectrumAutoReset, SpectrumDetail,
    TickSoundType,
};
use crate::device_wrapper_base::{
    ConnectionType, SettingDescriptor, SettingKind, SettingValue, WrappedRealTimePackage,
    WrappedSpectrumPackage, WrappedStatusPackage,
};
use crate::devices::DeviceKind;
use crate::driver::{DeviceDriver, DeviceError, DeviceInfo};
use crate::link::{DeviceLink, LinkError};

const PING_INTERVAL: Duration = Duration::from_secs(10);
const SPECTRUM_REQUEST_RETRY_INTERVAL: Duration = Duration::from_secs(1);
const MAX_INITIAL_SPECTRUM_REQUEST_RETRIES: usize = 5;
const RX_TIMEOUT: Duration = Duration::from_secs(2);
/// Minimum spacing between consecutive TX2 writes over `RN487x` Transparent UART so
/// back-to-back GATT Write Commands do not collide in the BLE/UART FIFO.
const TX_MIN_GAP: Duration = Duration::from_millis(35);
/// How long an initial `1B 01` settings sync waits for the `0x0A` reply over BLE.
const INITIAL_SETTINGS_SYNC_TIMEOUT: Duration = Duration::from_millis(1200);
/// How long an explicit `RefreshSettings` request waits for a fresh `0x0A` reply.
const REFRESH_SETTINGS_SYNC_TIMEOUT: Duration = Duration::from_millis(800);
/// Retry interval for `1B 01` while awaiting a `0x0A` settings response (`BLEservice.java` uses `500 ms`).
const SETTINGS_SYNC_RETRY_INTERVAL: Duration = Duration::from_millis(450);
/// Window after a local `apply_setting` during which stale in-flight `0x0A` frames are ignored.
const STALE_SETTINGS_GUARD_WINDOW: Duration = Duration::from_millis(400);
/// Upper bound on queued raw RX bytes before trimming oldest unframed noise.
const MAX_RX_BUFFER_BYTES: usize = 4096;
const TRIM_RX_BUFFER_TO: usize = 2048;

struct CachedCalib {
    coeffs: Vec<f64>,
    range: EnergyRange,
    th_rounded: u16,
}

/// `RaySID` BLE gamma spectrometer driver.
pub struct RaysidDriver {
    acquiring: Arc<AtomicBool>,
    active_tab: Arc<AtomicU8>,
    cached_calib: Mutex<Option<CachedCalib>>,
    channel_th_avg_rounded: Arc<AtomicU16>,
    device_name: String,
    latest_realtime: Arc<Mutex<WrappedRealTimePackage>>,
    latest_status: Arc<Mutex<WrappedStatusPackage>>,
    link: Arc<dyn DeviceLink>,
    ping_task: Mutex<Option<JoinHandle<()>>>,
    post_apply_skip_query: AtomicBool,
    rx_task: Mutex<Option<JoinHandle<()>>>,
    settings: Arc<Mutex<DecodedSettings>>,
    settings_notify: Arc<Notify>,
    settings_synced: Arc<AtomicBool>,
    spectrum_acc: Arc<Mutex<SpectrumAccumulator>>,
    spectrum_synced: Arc<AtomicBool>,
    stream_error: Arc<Mutex<Option<LinkError>>>,
    suppress_rx_settings_until: Arc<Mutex<Option<Instant>>>,
    tx_lock: Arc<tokio::sync::Mutex<Option<Instant>>>,
    worker_gen: Arc<AtomicU64>,
}

struct RxDispatchContext<'ctx> {
    acquiring: bool,
    channel_th_avg_rounded: &'ctx AtomicU16,
    rt_cache: &'ctx Mutex<WrappedRealTimePackage>,
    settings_cache: &'ctx Mutex<DecodedSettings>,
    settings_notify: &'ctx Notify,
    settings_synced: &'ctx AtomicBool,
    spec_acc: &'ctx Mutex<SpectrumAccumulator>,
    spectrum_synced: &'ctx AtomicBool,
    status_cache: &'ctx Mutex<WrappedStatusPackage>,
    suppress_rx_settings_until: &'ctx Mutex<Option<Instant>>,
}

impl RaysidDriver {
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

    fn current_timestamp() -> f64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64()
    }

    fn is_rx_worker_running(&self) -> bool {
        self.rx_task
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
    }

    /// Returns the shared [`DeviceLink`] owned by this driver.
    #[must_use]
    pub fn link(&self) -> &Arc<dyn DeviceLink> {
        &self.link
    }

    fn mark_local_setting_applied(&self) {
        self.post_apply_skip_query.store(true, Ordering::Release);
        if self.settings_synced.load(Ordering::Acquire) {
            *self
                .suppress_rx_settings_until
                .lock()
                .unwrap_or_else(PoisonError::into_inner) =
                Instant::now().checked_add(STALE_SETTINGS_GUARD_WINDOW);
        }
    }

    /// Constructs a new `RaySID` driver wrapping a [`DeviceLink`] (typically [`BleLink`](crate::link::BleLink) or [`MockLink`](crate::link::MockLink)).
    pub fn new<S: Into<String>>(link: Arc<dyn DeviceLink>, device_name: S) -> Self {
        Self {
            acquiring: Arc::new(AtomicBool::new(true)),
            active_tab: Arc::new(AtomicU8::new(1)),
            cached_calib: Mutex::new(None),
            channel_th_avg_rounded: Arc::new(AtomicU16::new(f64_to_u16_saturating(
                DEFAULT_CHANNEL_TH_AVG.round(),
            ))),
            device_name: device_name.into(),
            latest_realtime: Arc::new(Mutex::new(WrappedRealTimePackage {
                cps: 0.0_f64,
                dr: 0.0_f64,
                ..Default::default()
            })),
            latest_status: Arc::new(Mutex::new(WrappedStatusPackage {
                connection_type: Some(ConnectionType::Ble),
                ..Default::default()
            })),
            link,
            ping_task: Mutex::new(None),
            post_apply_skip_query: AtomicBool::new(false),
            rx_task: Mutex::new(None),
            settings: Arc::new(Mutex::new(DecodedSettings::default())),
            settings_notify: Arc::new(Notify::new()),
            settings_synced: Arc::new(AtomicBool::new(false)),
            spectrum_acc: Arc::new(Mutex::new(SpectrumAccumulator::new())),
            spectrum_synced: Arc::new(AtomicBool::new(false)),
            stream_error: Arc::new(Mutex::new(None)),
            suppress_rx_settings_until: Arc::new(Mutex::new(None)),
            tx_lock: Arc::new(tokio::sync::Mutex::new(None)),
            worker_gen: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Sends a raw `RaySID` command payload wrapped in TX2 framing with inter-command pacing.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::Protocol`] if `payload` exceeds [`protocol::MAX_TX2_PAYLOAD_LEN`],
    /// or [`DeviceError::Link`] if transmitting over the link fails.
    pub async fn send_command(&self, payload: &[u8]) -> Result<(), DeviceError> {
        send_tx2_paced(&self.link, &self.tx_lock, payload).await
    }

    /// Notifies the device of the active UI tab (controls telemetry streaming priority on `RaySID`).
    ///
    /// # Errors
    ///
    /// Propagates any error from [`Self::send_command`].
    pub async fn set_active_tab(&self, tab: u8) -> Result<(), DeviceError> {
        self.active_tab.store(tab, Ordering::Relaxed);
        let ping = protocol::build_ping_packet(tab, Self::unix_secs());
        self.send_command(&ping).await
    }

    /// Switches the `RaySID` energy range (`TX 0x1E`) and resets the accumulated spectrum.
    ///
    /// # Errors
    ///
    /// Propagates any error from [`Self::send_command`].
    pub async fn set_energy_range(&self, range: EnergyRange) -> Result<(), DeviceError> {
        let cmd = protocol::build_energy_range_packet(range);
        self.send_command(&cmd).await?;
        self.settings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .energy_range = range;
        self.spectrum_acc
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .reset();
        self.spectrum_synced.store(true, Ordering::Release);
        Ok(())
    }

    fn snapshot_settings_map(&self) -> HashMap<String, SettingValue> {
        let settings = *self.settings.lock().unwrap_or_else(PoisonError::into_inner);
        let mut out = HashMap::with_capacity(26);
        out.insert(
            "energy_range".to_owned(),
            SettingValue::Choice(settings.energy_range.as_setting_str().to_owned()),
        );
        out.insert(
            "averaging_level".to_owned(),
            SettingValue::Choice(settings.averaging_level.as_setting_str().to_owned()),
        );
        out.insert(
            "spectrum_detail".to_owned(),
            SettingValue::Choice(settings.spectrum_detail.as_setting_str().to_owned()),
        );
        out.insert(
            "spectrum_auto_reset".to_owned(),
            SettingValue::Choice(settings.spectrum_auto_reset.as_setting_str().to_owned()),
        );
        out.insert(
            "noise_filter_range".to_owned(),
            SettingValue::Int(i64::from(settings.noise_filter_range)),
        );
        out.insert(
            "ble_mode".to_owned(),
            SettingValue::Choice(settings.ble_mode.as_setting_str().to_owned()),
        );
        out.insert(
            "button_single".to_owned(),
            SettingValue::Choice(settings.button_single.as_setting_str().to_owned()),
        );
        out.insert(
            "button_double".to_owned(),
            SettingValue::Choice(settings.button_double.as_setting_str().to_owned()),
        );
        out.insert(
            "button_triple".to_owned(),
            SettingValue::Choice(settings.button_triple.as_setting_str().to_owned()),
        );
        insert_tick_and_alarm_settings(&settings, &mut out);
        out
    }

    fn spawn_ping_worker(&self, my_gen: u64) -> JoinHandle<()> {
        let link_tx = Arc::clone(&self.link);
        let tx_lock = Arc::clone(&self.tx_lock);
        let active_tab = Arc::clone(&self.active_tab);
        let synced_tx = Arc::clone(&self.settings_synced);
        let spec_synced_tx = Arc::clone(&self.spectrum_synced);
        let stream_err_tx = Arc::clone(&self.stream_error);
        let gen_tx = Arc::clone(&self.worker_gen);

        tokio::spawn(async move {
            let initial_tab = active_tab.load(Ordering::Relaxed);
            let initial_ping = protocol::build_ping_packet(initial_tab, Self::unix_secs());
            if let Err(DeviceError::Link(err)) =
                send_tx2_paced(&link_tx, &tx_lock, &initial_ping).await
                && !matches!(err, LinkError::Timeout(_))
            {
                tracing::warn!(error = %err, "RaySID ping_task initial active-tab ping failed");
                record_stream_error(&gen_tx, my_gen, &stream_err_tx, err);
                return;
            }

            if !synced_tx.load(Ordering::Acquire) {
                let settings_req = protocol::build_request_settings_packet();
                if let Err(DeviceError::Link(err)) =
                    send_tx2_paced(&link_tx, &tx_lock, &settings_req).await
                    && !matches!(err, LinkError::Timeout(_))
                {
                    tracing::warn!(
                        error = %err,
                        "RaySID ping_task initial settings sync request failed"
                    );
                    record_stream_error(&gen_tx, my_gen, &stream_err_tx, err);
                    return;
                }
            }

            let spec_req = protocol::build_spectrum_request_full();
            for _ in 0..MAX_INITIAL_SPECTRUM_REQUEST_RETRIES {
                if spec_synced_tx.load(Ordering::Acquire) {
                    break;
                }
                if let Err(DeviceError::Link(err)) =
                    send_tx2_paced(&link_tx, &tx_lock, &spec_req).await
                    && !matches!(err, LinkError::Timeout(_))
                {
                    tracing::warn!(error = %err, "RaySID ping_task initial spectrum request failed");
                    record_stream_error(&gen_tx, my_gen, &stream_err_tx, err);
                    return;
                }
                tokio::time::sleep(SPECTRUM_REQUEST_RETRY_INTERVAL).await;
            }

            loop {
                let tab = active_tab.load(Ordering::Relaxed);
                let ping = protocol::build_ping_packet(tab, Self::unix_secs());
                if let Err(DeviceError::Link(err)) = send_tx2_paced(&link_tx, &tx_lock, &ping).await
                    && !matches!(err, LinkError::Timeout(_))
                {
                    tracing::warn!(error = %err, "RaySID ping_task stopped due to link error");
                    record_stream_error(&gen_tx, my_gen, &stream_err_tx, err);
                    break;
                }
                tokio::time::sleep(PING_INTERVAL).await;
            }
        })
    }

    fn spawn_rx_worker(&self, my_gen: u64) -> JoinHandle<()> {
        let link_rx = Arc::clone(&self.link);
        let acquiring_rx = Arc::clone(&self.acquiring);
        let rt_cache = Arc::clone(&self.latest_realtime);
        let status_cache = Arc::clone(&self.latest_status);
        let spec_acc = Arc::clone(&self.spectrum_acc);
        let spec_synced_rx = Arc::clone(&self.spectrum_synced);
        let th_avg_rx = Arc::clone(&self.channel_th_avg_rounded);
        let settings_cache = Arc::clone(&self.settings);
        let settings_synced = Arc::clone(&self.settings_synced);
        let settings_notify = Arc::clone(&self.settings_notify);
        let suppress_until = Arc::clone(&self.suppress_rx_settings_until);
        let stream_err_rx = Arc::clone(&self.stream_error);
        let gen_rx = Arc::clone(&self.worker_gen);

        tokio::spawn(async move {
            let mut buf: Vec<u8> = Vec::new();
            let mut delimiter_hits = 0_u8;
            loop {
                match link_rx.recv(RX_TIMEOUT).await {
                    Ok(chunk) => {
                        if chunk.is_empty() {
                            continue;
                        }
                        buf.extend_from_slice(&chunk);
                        let ctx = RxDispatchContext {
                            acquiring: acquiring_rx.load(Ordering::Acquire),
                            channel_th_avg_rounded: &th_avg_rx,
                            rt_cache: &rt_cache,
                            settings_cache: &settings_cache,
                            settings_notify: &settings_notify,
                            settings_synced: &settings_synced,
                            spec_acc: &spec_acc,
                            spectrum_synced: &spec_synced_rx,
                            status_cache: &status_cache,
                            suppress_rx_settings_until: &suppress_until,
                        };
                        process_rx_buffer_filtered(&mut buf, &mut delimiter_hits, &ctx);
                    }
                    Err(LinkError::Timeout(_)) => {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "RaySID rx_task stopped due to link error");
                        record_stream_error(&gen_rx, my_gen, &stream_err_rx, err);
                        break;
                    }
                }
            }
        })
    }

    /// Spawns background RX notification decoder and keepalive ping workers.
    pub fn start_workers(&self) {
        self.stop_workers();
        // INVARIANT: Increment `worker_gen` on every restart/stop so aborted RX/ping tasks
        // from a previous generation cannot record stale errors into `stream_error`.
        let my_gen = self
            .worker_gen
            .fetch_add(1, Ordering::SeqCst)
            .wrapping_add(1);
        *self
            .stream_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;

        let rx_handle = self.spawn_rx_worker(my_gen);
        let ping_handle = self.spawn_ping_worker(my_gen);

        *self.rx_task.lock().unwrap_or_else(PoisonError::into_inner) = Some(rx_handle);
        *self
            .ping_task
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(ping_handle);
    }

    /// Stops and aborts the background RX decoder and keepalive ping tasks.
    pub fn stop_workers(&self) {
        self.worker_gen.fetch_add(1, Ordering::SeqCst);
        let rx = self
            .rx_task
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(handle) = rx {
            handle.abort();
        }
        let ping = self
            .ping_task
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(handle) = ping {
            handle.abort();
        }
    }

    fn unix_secs() -> u32 {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        u32::try_from(secs).unwrap_or(u32::MAX)
    }
}

#[async_trait]
impl DeviceDriver for RaysidDriver {
    async fn apply_setting(&self, id: &str, value: SettingValue) -> Result<(), DeviceError> {
        match id {
            "energy_range"
            | "averaging_level"
            | "spectrum_detail"
            | "spectrum_auto_reset"
            | "tick_sound_type"
            | "ble_mode"
            | "button_single"
            | "button_double"
            | "button_triple" => {
                if let SettingValue::Choice(choice) = value {
                    self.apply_choice_setting(id, &choice).await
                } else {
                    Err(DeviceError::NotSupported("unknown or incompatible setting"))
                }
            }
            "noise_filter_range" | "ticks_scale" | "led_flash_ms" | "ticks_enabled"
            | "ticks_led" | "ticks_buzzer" => self.apply_tick_or_filter_setting(id, value).await,
            "alarm1_enabled" | "alarm1_cps" | "alarm1_led" | "alarm1_sound" | "alarm1_vibro"
            | "alarm1_ticks" | "alarm2_enabled" | "alarm2_usv_h" | "alarm2_led"
            | "alarm2_sound" | "alarm2_vibro" | "alarm2_ticks" => {
                self.apply_alarm_setting(id, value).await
            }
            "reset_dose" => {
                if matches!(value, SettingValue::Action) {
                    self.send_command(&protocol::build_reset_dose_packet())
                        .await?;
                    self.mark_local_setting_applied();
                    Ok(())
                } else {
                    Err(DeviceError::NotSupported("unknown or incompatible setting"))
                }
            }
            "factory_reset_settings" => {
                if matches!(value, SettingValue::Action) {
                    self.send_command(&protocol::build_factory_reset_settings_packet())
                        .await?;
                    *self.settings.lock().unwrap_or_else(PoisonError::into_inner) =
                        DecodedSettings::default();
                    *self
                        .suppress_rx_settings_until
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = None;
                    self.post_apply_skip_query.store(false, Ordering::Release);
                    self.settings_synced.store(false, Ordering::Release);
                    Ok(())
                } else {
                    Err(DeviceError::NotSupported("unknown or incompatible setting"))
                }
            }
            _ => Err(DeviceError::NotSupported("unknown or incompatible setting")),
        }
    }

    fn info(&self) -> DeviceInfo {
        let mut settings_schema = Vec::with_capacity(28);
        push_acquisition_schema(&mut settings_schema);
        push_clicks_schema(&mut settings_schema);
        push_alarm1_schema(&mut settings_schema);
        push_alarm2_schema(&mut settings_schema);
        push_hardware_schema(&mut settings_schema);
        DeviceInfo {
            name: self.device_name.clone(),
            model: "RaySID".into(),
            kind: DeviceKind::Raysid,
            channels: NUM_CHANNELS,
            connection_type: ConnectionType::Ble,
            supported_settings: Vec::new(),
            settings_schema,
        }
    }

    async fn on_reconnect(&self) -> Result<(), DeviceError> {
        self.stop_workers();
        self.acquiring.store(true, Ordering::Release);
        self.spectrum_synced.store(false, Ordering::Release);
        self.channel_th_avg_rounded.store(
            f64_to_u16_saturating(DEFAULT_CHANNEL_TH_AVG.round()),
            Ordering::Relaxed,
        );
        *self
            .cached_calib
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        self.settings_synced.store(false, Ordering::Release);
        self.post_apply_skip_query.store(false, Ordering::Release);
        *self
            .suppress_rx_settings_until
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        *self
            .latest_realtime
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = WrappedRealTimePackage {
            cps: 0.0_f64,
            dr: 0.0_f64,
            ..Default::default()
        };
        *self
            .latest_status
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = WrappedStatusPackage {
            connection_type: Some(ConnectionType::Ble),
            ..Default::default()
        };
        self.spectrum_acc
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .reset();
        let configured_range = self
            .settings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .energy_range;
        if configured_range != EnergyRange::Mid {
            let cmd = protocol::build_energy_range_packet(configured_range);
            self.send_command(&cmd).await?;
        }
        self.start_workers();
        Ok(())
    }

    async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
        self.check_stream_health()?;
        Ok(*self
            .latest_realtime
            .lock()
            .unwrap_or_else(PoisonError::into_inner))
    }

    async fn read_settings(&self) -> Result<HashMap<String, SettingValue>, DeviceError> {
        let was_synced = self.settings_synced.load(Ordering::Acquire);
        if self.post_apply_skip_query.swap(false, Ordering::AcqRel) {
            return Ok(self.snapshot_settings_map());
        }
        self.post_apply_skip_query.store(false, Ordering::Release);
        *self
            .suppress_rx_settings_until
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;

        if !self.is_rx_worker_running() {
            if let Err(err) = self
                .send_command(&protocol::build_request_settings_packet())
                .await
            {
                tracing::debug!(
                    error = %err,
                    "RaySID 1B 01 settings request failed without active rx_task; returning cached settings"
                );
            }
            return Ok(self.snapshot_settings_map());
        }

        let wait_budget = if was_synced {
            // If an explicit RefreshSettings was requested (as opposed to a `0x0A` packet that was
            // pre-queued before `start_workers()`), request a fresh hardware snapshot.
            REFRESH_SETTINGS_SYNC_TIMEOUT
        } else {
            INITIAL_SETTINGS_SYNC_TIMEOUT
        };

        let Some(deadline) = Instant::now().checked_add(wait_budget) else {
            return Ok(self.snapshot_settings_map());
        };
        self.settings_synced.store(false, Ordering::Release);

        loop {
            let notified = self.settings_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            if self.settings_synced.load(Ordering::Acquire) {
                break;
            }

            if let Err(err) = self
                .send_command(&protocol::build_request_settings_packet())
                .await
            {
                tracing::debug!(
                    error = %err,
                    "RaySID 1B 01 settings request failed; returning cached settings"
                );
                break;
            }

            if self.settings_synced.load(Ordering::Acquire) {
                break;
            }

            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let step = deadline
                .saturating_duration_since(now)
                .min(SETTINGS_SYNC_RETRY_INTERVAL);
            if tokio::time::timeout(step, notified).await.is_ok()
                || self.settings_synced.load(Ordering::Acquire)
            {
                break;
            }
            if Instant::now() >= deadline {
                break;
            }
        }

        if was_synced {
            self.settings_synced.store(true, Ordering::Release);
        }

        Ok(self.snapshot_settings_map())
    }

    async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
        self.check_stream_health()?;
        let range = self
            .settings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .energy_range;
        let th_rounded = self.channel_th_avg_rounded.load(Ordering::Relaxed);
        let calib_coeff = {
            let mut cache = self
                .cached_calib
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(prev) = cache.as_ref()
                && prev.range == range
                && prev.th_rounded == th_rounded
            {
                prev.coeffs.clone()
            } else {
                let coeffs =
                    protocol::default_calibration_coefficients(range, f64::from(th_rounded));
                *cache = Some(CachedCalib {
                    coeffs: coeffs.clone(),
                    range,
                    th_rounded,
                });
                coeffs
            }
        };
        let acc = self
            .spectrum_acc
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let pkg = WrappedSpectrumPackage {
            y_axis: Array1::from_vec(acc.spectrum.clone()),
            live_time: acc.uptime_secs,
            real_time: Some(acc.uptime_secs),
            calib_coeff: Some(calib_coeff),
            timestamp: Self::current_timestamp(),
        };
        drop(acc);
        Ok(pkg)
    }

    async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
        self.check_stream_health()?;
        Ok(*self
            .latest_status
            .lock()
            .unwrap_or_else(PoisonError::into_inner))
    }

    async fn reset_spectrum(&self) -> Result<(), DeviceError> {
        let range = self
            .settings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .energy_range;
        let cmd = protocol::build_reset_packet(range);
        self.send_command(&cmd).await?;
        self.spectrum_acc
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .reset();
        self.spectrum_synced.store(true, Ordering::Release);
        Ok(())
    }

    async fn start_acquisition(&self) -> Result<(), DeviceError> {
        self.acquiring.store(true, Ordering::Release);
        let workers_running = {
            let rx_ok = self.is_rx_worker_running();
            let ping_ok = self
                .ping_task
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
                .is_some_and(|handle| !handle.is_finished());
            let has_err = self
                .stream_error
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_some();
            rx_ok && ping_ok && !has_err
        };
        if !workers_running {
            self.start_workers();
        }
        Ok(())
    }

    async fn stop_acquisition(&self) -> Result<(), DeviceError> {
        // Keep `rx_task` and `ping_task` running while paused so the RaySID 10 s BLE
        // keepalive watchdog does not drop the connection during a paused run.
        self.acquiring.store(false, Ordering::Release);
        Ok(())
    }
}

impl std::fmt::Debug for RaysidDriver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RaysidDriver")
            .field("device_name", &self.device_name)
            .field("acquiring", &self.acquiring.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl Drop for RaysidDriver {
    fn drop(&mut self) {
        self.stop_workers();
    }
}

impl RaysidDriver {
    async fn apply_alarm2_setting(&self, id: &str, value: SettingValue) -> Result<(), DeviceError> {
        match (id, value) {
            ("alarm2_enabled", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x18, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm2
                    .enabled = on;
            }
            ("alarm2_usv_h", SettingValue::Float(val)) => {
                let ur_h =
                    f64_to_u16_saturating((val.clamp(0.0_f64, 50.0_f64) * 100.0_f64).round());
                self.send_command(&protocol::build_alarm2_level_packet(ur_h))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm2
                    .threshold = ur_h;
            }
            ("alarm2_led", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x08, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm2
                    .flags
                    .set_led(on);
            }
            ("alarm2_sound", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x09, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm2
                    .flags
                    .set_sound(on);
            }
            ("alarm2_vibro", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x0A, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm2
                    .flags
                    .set_vibro(on);
            }
            ("alarm2_ticks", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x3C, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm2
                    .flags
                    .set_ticks(on);
            }
            _ => return Err(DeviceError::NotSupported("unknown or incompatible setting")),
        }
        self.mark_local_setting_applied();
        Ok(())
    }

    async fn apply_alarm_setting(&self, id: &str, value: SettingValue) -> Result<(), DeviceError> {
        match (id, &value) {
            ("alarm1_enabled", &SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x17, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm1
                    .enabled = on;
            }
            ("alarm1_cps", &SettingValue::Int(val)) => {
                let cps = u16::try_from(val.clamp(0, 5_000)).unwrap_or(0);
                self.send_command(&protocol::build_alarm1_level_packet(cps))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm1
                    .threshold = cps;
            }
            ("alarm1_led", &SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x05, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm1
                    .flags
                    .set_led(on);
            }
            ("alarm1_sound", &SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x06, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm1
                    .flags
                    .set_sound(on);
            }
            ("alarm1_vibro", &SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x07, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm1
                    .flags
                    .set_vibro(on);
            }
            ("alarm1_ticks", &SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x3B, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm1
                    .flags
                    .set_ticks(on);
            }
            _ => return self.apply_alarm2_setting(id, value).await,
        }
        self.mark_local_setting_applied();
        Ok(())
    }

    async fn apply_button_choice_setting(&self, id: &str, choice: &str) -> Result<(), DeviceError> {
        let press_count = match id {
            "button_single" => 1_u8,
            "button_double" => 2_u8,
            _ => 3_u8,
        };
        let func = ButtonFunction::from_setting_str(choice)
            .ok_or_else(|| DeviceError::Protocol(format!("unknown {id} choice: {choice}")))?;
        self.send_command(&protocol::build_button_function_packet(press_count, func))
            .await?;
        let mut guard = self.settings.lock().unwrap_or_else(PoisonError::into_inner);
        match press_count {
            1 => guard.button_single = func,
            2 => guard.button_double = func,
            _ => guard.button_triple = func,
        }
        drop(guard);
        self.mark_local_setting_applied();
        Ok(())
    }

    async fn apply_choice_setting(&self, id: &str, choice: &str) -> Result<(), DeviceError> {
        match id {
            "energy_range" => {
                let range = EnergyRange::from_setting_str(choice).ok_or_else(|| {
                    DeviceError::Protocol(format!("unknown energy_range choice: {choice}"))
                })?;
                self.set_energy_range(range).await?;
            }
            "averaging_level" => {
                let level = AveragingLevel::from_setting_str(choice).ok_or_else(|| {
                    DeviceError::Protocol(format!("unknown averaging_level choice: {choice}"))
                })?;
                self.send_command(&protocol::build_averaging_level_packet(level))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .averaging_level = level;
            }
            "spectrum_detail" => {
                let detail = SpectrumDetail::from_setting_str(choice).ok_or_else(|| {
                    DeviceError::Protocol(format!("unknown spectrum_detail choice: {choice}"))
                })?;
                self.send_command(&protocol::build_spectrum_detail_packet(detail))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .spectrum_detail = detail;
            }
            "spectrum_auto_reset" => {
                let mode = SpectrumAutoReset::from_setting_str(choice).ok_or_else(|| {
                    DeviceError::Protocol(format!("unknown spectrum_auto_reset choice: {choice}"))
                })?;
                self.send_command(&protocol::build_spectrum_auto_reset_packet(mode))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .spectrum_auto_reset = mode;
            }
            "tick_sound_type" => {
                let kind = TickSoundType::from_setting_str(choice).ok_or_else(|| {
                    DeviceError::Protocol(format!("unknown tick_sound_type choice: {choice}"))
                })?;
                self.send_command(&protocol::build_tick_sound_type_packet(kind))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .ticks
                    .sound_type = kind;
            }
            "ble_mode" => {
                let mode = BleMode::from_setting_str(choice).ok_or_else(|| {
                    DeviceError::Protocol(format!("unknown ble_mode choice: {choice}"))
                })?;
                self.send_command(&protocol::build_ble_mode_packet(mode))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .ble_mode = mode;
            }
            "button_single" | "button_double" | "button_triple" => {
                return self.apply_button_choice_setting(id, choice).await;
            }
            _ => return Err(DeviceError::NotSupported("unknown or incompatible setting")),
        }
        self.mark_local_setting_applied();
        Ok(())
    }

    async fn apply_tick_or_filter_setting(
        &self,
        id: &str,
        value: SettingValue,
    ) -> Result<(), DeviceError> {
        match (id, value) {
            ("noise_filter_range", SettingValue::Int(val)) => {
                let clamped = u8::try_from(val.clamp(20, 100)).unwrap_or(30);
                self.send_command(&protocol::build_noise_filter_packet(clamped))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .noise_filter_range = clamped;
            }
            ("ticks_enabled", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x15, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .ticks
                    .enabled = on;
            }
            ("ticks_scale", SettingValue::Int(val)) => {
                let clamped = u8::try_from(val.clamp(1, 250)).unwrap_or(20);
                self.send_command(&protocol::build_ticks_scale_packet(clamped))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .ticks
                    .scale = clamped;
            }
            ("ticks_led", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x02, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .ticks
                    .led = on;
            }
            ("led_flash_ms", SettingValue::Int(val)) => {
                let units_10ms = u16::try_from(val.clamp(10, 200) / 10).unwrap_or(2);
                self.send_command(&protocol::build_led_flash_duration_packet(units_10ms))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .led_flash_10ms = units_10ms;
            }
            ("ticks_buzzer", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x03, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .ticks
                    .buzzer = on;
            }
            _ => return Err(DeviceError::NotSupported("unknown or incompatible setting")),
        }
        self.mark_local_setting_applied();
        Ok(())
    }
}

fn button_options() -> Vec<String> {
    vec![
        ButtonFunction::None.as_setting_str().to_owned(),
        ButtonFunction::ClicksSound.as_setting_str().to_owned(),
        ButtonFunction::AlarmsToggle.as_setting_str().to_owned(),
        ButtonFunction::RestartSpectrum.as_setting_str().to_owned(),
        ButtonFunction::RebootBt.as_setting_str().to_owned(),
    ]
}

fn dispatch_cps_packet(packet: &[u8], now: f64, ctx: &RxDispatchContext<'_>) {
    if ctx.acquiring
        && let Some(cps) = protocol::decode_cps_packet(packet)
        && cps.cps.is_finite()
        && cps.dose_rate.is_finite()
        && cps.cps >= 0.0_f64
        && cps.dose_rate >= 0.0_f64
    {
        if cps.overloaded {
            tracing::warn!(
                cps = cps.cps,
                dose_rate_usv_h = cps.dose_rate,
                "RaySID radiation detector overload / saturation active"
            );
        }
        *ctx.rt_cache.lock().unwrap_or_else(PoisonError::into_inner) = WrappedRealTimePackage {
            cps: cps.cps,
            dr: cps.dose_rate,
            dead_time: if cps.overloaded { 100.0_f64 } else { f64::NAN },
            timestamp: now,
            ..Default::default()
        };
    }
}

fn dispatch_settings_packet(packet: &[u8], ctx: &RxDispatchContext<'_>) {
    let suppressed = ctx
        .suppress_rx_settings_until
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_some_and(|until| Instant::now() < until);
    if !suppressed && let Some(decoded) = protocol::decode_settings_packet(packet) {
        *ctx.settings_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = decoded;
        ctx.settings_synced.store(true, Ordering::Release);
        ctx.settings_notify.notify_waiters();
    }
}

fn dispatch_status_packet(packet: &[u8], now: f64, ctx: &RxDispatchContext<'_>) {
    if let Some(st) = protocol::decode_status_packet(packet) {
        if st.uart_errors > 0 {
            tracing::debug!(
                uart_errors = st.uart_errors,
                "RaySID reported non-zero internal UART error counter"
            );
        }
        if let Some(th_avg) = st.channel_th_avg {
            ctx.channel_th_avg_rounded
                .store(f64_to_u16_saturating(th_avg.round()), Ordering::Relaxed);
        }
        *ctx.status_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = WrappedStatusPackage {
            battery: Some(st.battery.min(100)),
            temperature: st.temperature,
            charging: st.charging,
            connection_type: Some(ConnectionType::Ble),
            timestamp: now,
            ..Default::default()
        };
    }
}

fn dispatch_valid_packet(packet: &[u8], ctx: &RxDispatchContext<'_>) {
    let Some(opcode) = packet.get(1).copied() else {
        return;
    };
    let now = RaysidDriver::current_timestamp();
    match opcode {
        0x01 if ctx.acquiring => {
            if let Some(meta) = protocol::decode_meta_packet(packet) {
                ctx.spec_acc
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .update_meta(&meta);
            }
        }
        0x02 => dispatch_status_packet(packet, now, ctx),
        0x17 => dispatch_cps_packet(packet, now, ctx),
        0x30..=0x32 => {
            if let Some(chunk) = protocol::decode_spectrum_packet(packet) {
                ctx.spectrum_synced.store(true, Ordering::Release);
                if ctx.acquiring {
                    ctx.spec_acc
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert(&chunk);
                }
            }
        }
        0x64..=0x93 if ctx.acquiring => {
            if let Some(chunk) = protocol::decode_linear_sync_spectrum_packet(packet) {
                ctx.spec_acc
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(&chunk);
            }
        }
        0x94..=0xAB if ctx.acquiring => {
            if let Some(entries) = protocol::decode_sparse_channel_spectrum_packet(packet) {
                ctx.spec_acc
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert_sparse(&entries);
            }
        }
        0x0A => dispatch_settings_packet(packet, ctx),
        0x18 if packet.len() >= 7 => {
            // Physical button push notification (`Main.java:3713-3758`)
            let mut settings = ctx
                .settings_cache
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let on = packet.get(3).copied() == Some(1);
            match packet.get(2).copied() {
                Some(2) => settings.ticks.buzzer = on,
                Some(3) => {
                    settings.alarm1.enabled = on;
                    settings.alarm2.enabled = on;
                }
                _ => {}
            }
        }
        0x28 if packet.len() >= 6 => {
            // Auto-reset mode update notification (`BLEservice.java:5814-5819`)
            if let Some(mode_byte) = packet.get(2).copied() {
                ctx.settings_cache
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .spectrum_auto_reset = SpectrumAutoReset::from_wire(mode_byte);
            }
        }
        _ => {}
    }
}

fn f64_to_u16_saturating(val: f64) -> u16 {
    if !val.is_finite() || val <= 0.0_f64 {
        return 0;
    }
    let truncated = val.trunc();
    if truncated >= f64::from(u16::MAX) {
        return u16::MAX;
    }
    let bits = truncated.to_bits();
    let exp_raw = i32::try_from((bits >> 52_u32) & 0x7FF_u64).unwrap_or(0_i32);
    let exp = exp_raw.saturating_sub(1023_i32);
    if exp < 0_i32 {
        return 0;
    }
    let mantissa = (bits & 0x000F_FFFF_FFFF_FFFF_u64) | 0x0010_0000_0000_0000_u64;
    let shift = 52_i32.saturating_sub(exp);
    let mag = if shift >= 0_i32 {
        mantissa >> u32::try_from(shift).unwrap_or(0_u32)
    } else {
        mantissa << u32::try_from(shift.saturating_neg()).unwrap_or(0_u32)
    };
    u16::try_from(mag).unwrap_or(u16::MAX)
}

fn insert_tick_and_alarm_settings(
    settings: &DecodedSettings,
    out: &mut HashMap<String, SettingValue>,
) {
    out.insert(
        "ticks_enabled".to_owned(),
        SettingValue::Bool(settings.ticks.enabled),
    );
    out.insert(
        "ticks_scale".to_owned(),
        SettingValue::Int(i64::from(settings.ticks.scale)),
    );
    out.insert(
        "ticks_led".to_owned(),
        SettingValue::Bool(settings.ticks.led),
    );
    out.insert(
        "led_flash_ms".to_owned(),
        SettingValue::Int(i64::from(settings.led_flash_10ms).saturating_mul(10)),
    );
    out.insert(
        "ticks_buzzer".to_owned(),
        SettingValue::Bool(settings.ticks.buzzer),
    );
    out.insert(
        "tick_sound_type".to_owned(),
        SettingValue::Choice(settings.ticks.sound_type.as_setting_str().to_owned()),
    );
    out.insert(
        "alarm1_enabled".to_owned(),
        SettingValue::Bool(settings.alarm1.enabled),
    );
    out.insert(
        "alarm1_cps".to_owned(),
        SettingValue::Int(i64::from(settings.alarm1.threshold)),
    );
    out.insert(
        "alarm1_led".to_owned(),
        SettingValue::Bool(settings.alarm1.flags.led()),
    );
    out.insert(
        "alarm1_sound".to_owned(),
        SettingValue::Bool(settings.alarm1.flags.sound()),
    );
    out.insert(
        "alarm1_vibro".to_owned(),
        SettingValue::Bool(settings.alarm1.flags.vibro()),
    );
    out.insert(
        "alarm1_ticks".to_owned(),
        SettingValue::Bool(settings.alarm1.flags.ticks()),
    );
    out.insert(
        "alarm2_enabled".to_owned(),
        SettingValue::Bool(settings.alarm2.enabled),
    );
    out.insert(
        "alarm2_usv_h".to_owned(),
        SettingValue::Float(f64::from(settings.alarm2.threshold) / 100.0_f64),
    );
    out.insert(
        "alarm2_led".to_owned(),
        SettingValue::Bool(settings.alarm2.flags.led()),
    );
    out.insert(
        "alarm2_sound".to_owned(),
        SettingValue::Bool(settings.alarm2.flags.sound()),
    );
    out.insert(
        "alarm2_vibro".to_owned(),
        SettingValue::Bool(settings.alarm2.flags.vibro()),
    );
    out.insert(
        "alarm2_ticks".to_owned(),
        SettingValue::Bool(settings.alarm2.flags.ticks()),
    );
}

/// Extracts and dispatches all complete, checksum-verified `[len][type][...][chk3]` packets in `buf`.
pub fn process_rx_buffer(
    buf: &mut Vec<u8>,
    rt_cache: &Mutex<WrappedRealTimePackage>,
    status_cache: &Mutex<WrappedStatusPackage>,
    spec_acc: &Mutex<SpectrumAccumulator>,
) {
    let settings_cache = Mutex::new(DecodedSettings::default());
    let settings_synced = AtomicBool::new(false);
    let spectrum_synced = AtomicBool::new(false);
    let channel_th_avg_rounded =
        AtomicU16::new(f64_to_u16_saturating(DEFAULT_CHANNEL_TH_AVG.round()));
    let settings_notify = Notify::new();
    let suppress_until = Mutex::new(None);
    let mut delimiter_hits = 0_u8;
    let ctx = RxDispatchContext {
        acquiring: true,
        channel_th_avg_rounded: &channel_th_avg_rounded,
        rt_cache,
        settings_cache: &settings_cache,
        settings_notify: &settings_notify,
        settings_synced: &settings_synced,
        spec_acc,
        spectrum_synced: &spectrum_synced,
        status_cache,
        suppress_rx_settings_until: &suppress_until,
    };
    process_rx_buffer_filtered(buf, &mut delimiter_hits, &ctx);
}

fn process_rx_buffer_filtered(
    buf: &mut Vec<u8>,
    delimiter_hits: &mut u8,
    ctx: &RxDispatchContext<'_>,
) {
    if buf.len() > MAX_RX_BUFFER_BYTES {
        let drop_count = buf.len().saturating_sub(TRIM_RX_BUFFER_TO);
        buf.drain(..drop_count);
    }

    'extract: loop {
        let mut pos = 0_usize;
        while pos < buf.len() {
            let first = buf.get(pos).copied().unwrap_or(0);
            let pkt_len = if first == 0 { 256 } else { usize::from(first) };

            if pkt_len >= 4
                && let Some(end) = pos.checked_add(pkt_len)
                && end <= buf.len()
            {
                let delimiter_ok = if pos > 0 && *delimiter_hits >= 2 && end < buf.len() {
                    buf.get(end).copied() == Some(protocol::PACKET_DELIMITER)
                } else {
                    true
                };

                if let Some(candidate) = buf.get(pos..end)
                    && let Some(opcode) = candidate.get(1).copied()
                    && delimiter_ok
                    && protocol::is_known_rx_packet_type(opcode)
                    && protocol::verify_packet_checksum(candidate)
                {
                    let packet = candidate.to_vec();
                    if let Some(prev_idx) = pos.checked_sub(1)
                        && buf.get(prev_idx).copied() == Some(protocol::PACKET_DELIMITER)
                    {
                        *delimiter_hits = delimiter_hits.saturating_add(1);
                    }
                    let mut drain_end = end;
                    if *delimiter_hits >= 2
                        && buf.get(drain_end).copied() == Some(protocol::PACKET_DELIMITER)
                    {
                        drain_end = drain_end.saturating_add(1);
                    }
                    buf.drain(..drain_end);
                    dispatch_valid_packet(&packet, ctx);
                    continue 'extract;
                }
            }
            pos = pos.saturating_add(1);
        }
        break 'extract;
    }
}

fn push_acquisition_schema(schema: &mut Vec<SettingDescriptor>) {
    schema.push(SettingDescriptor {
        id: "energy_range",
        group: "Acquisition",
        label: "Energy Range",
        kind: SettingKind::Choice {
            options: vec![
                EnergyRange::Low.as_setting_str().to_owned(),
                EnergyRange::Mid.as_setting_str().to_owned(),
                EnergyRange::High.as_setting_str().to_owned(),
            ],
        },
        default_value: SettingValue::Choice(EnergyRange::Mid.as_setting_str().to_owned()),
        live_apply: false,
    });
    schema.push(SettingDescriptor {
        id: "averaging_level",
        group: "Acquisition",
        label: "Sensitivity / Accuracy",
        kind: SettingKind::Choice {
            options: vec![
                AveragingLevel::HighSens.as_setting_str().to_owned(),
                AveragingLevel::Medium.as_setting_str().to_owned(),
                AveragingLevel::LowSens.as_setting_str().to_owned(),
                AveragingLevel::VeryHighAcc.as_setting_str().to_owned(),
            ],
        },
        default_value: SettingValue::Choice(AveragingLevel::Medium.as_setting_str().to_owned()),
        live_apply: true,
    });
    schema.push(SettingDescriptor {
        id: "spectrum_detail",
        group: "Acquisition",
        label: "Spectrum Resolution",
        kind: SettingKind::Choice {
            options: vec![
                SpectrumDetail::Auto.as_setting_str().to_owned(),
                SpectrumDetail::Full1800.as_setting_str().to_owned(),
                SpectrumDetail::Medium600.as_setting_str().to_owned(),
                SpectrumDetail::Coarse200.as_setting_str().to_owned(),
            ],
        },
        default_value: SettingValue::Choice(SpectrumDetail::Auto.as_setting_str().to_owned()),
        live_apply: true,
    });
    schema.push(SettingDescriptor {
        id: "spectrum_auto_reset",
        group: "Acquisition",
        label: "Spectrum Auto-Reset",
        kind: SettingKind::Choice {
            options: vec![
                SpectrumAutoReset::Off.as_setting_str().to_owned(),
                SpectrumAutoReset::On.as_setting_str().to_owned(),
                SpectrumAutoReset::OnWithBeep.as_setting_str().to_owned(),
            ],
        },
        default_value: SettingValue::Choice(SpectrumAutoReset::Off.as_setting_str().to_owned()),
        live_apply: true,
    });
    schema.push(SettingDescriptor {
        id: "noise_filter_range",
        group: "Acquisition",
        label: "Noise Filter Range",
        kind: SettingKind::Int {
            min: 20,
            max: 100,
            unit: "",
        },
        default_value: SettingValue::Int(30),
        live_apply: false,
    });
}

fn push_alarm1_schema(schema: &mut Vec<SettingDescriptor>) {
    schema.push(SettingDescriptor {
        id: "alarm1_enabled",
        group: "Alarm 1 (CPS)",
        label: "Enabled",
        kind: SettingKind::Bool,
        default_value: SettingValue::Bool(true),
        live_apply: true,
    });
    schema.push(SettingDescriptor {
        id: "alarm1_cps",
        group: "Alarm 1 (CPS)",
        label: "Threshold (0 = Dynamic)",
        kind: SettingKind::Int {
            min: 0,
            max: 5_000,
            unit: "cps",
        },
        default_value: SettingValue::Int(50),
        live_apply: false,
    });
    schema.push(SettingDescriptor {
        id: "alarm1_led",
        group: "Alarm 1 (CPS)",
        label: "Red LED",
        kind: SettingKind::Bool,
        default_value: SettingValue::Bool(false),
        live_apply: true,
    });
    schema.push(SettingDescriptor {
        id: "alarm1_sound",
        group: "Alarm 1 (CPS)",
        label: "Buzzer Sound",
        kind: SettingKind::Bool,
        default_value: SettingValue::Bool(false),
        live_apply: true,
    });
    schema.push(SettingDescriptor {
        id: "alarm1_vibro",
        group: "Alarm 1 (CPS)",
        label: "Vibration",
        kind: SettingKind::Bool,
        default_value: SettingValue::Bool(true),
        live_apply: true,
    });
    schema.push(SettingDescriptor {
        id: "alarm1_ticks",
        group: "Alarm 1 (CPS)",
        label: "Alarm Clicks",
        kind: SettingKind::Bool,
        default_value: SettingValue::Bool(false),
        live_apply: true,
    });
}

fn push_alarm2_schema(schema: &mut Vec<SettingDescriptor>) {
    schema.push(SettingDescriptor {
        id: "alarm2_enabled",
        group: "Alarm 2 (Dose Rate)",
        label: "Enabled",
        kind: SettingKind::Bool,
        default_value: SettingValue::Bool(true),
        live_apply: true,
    });
    schema.push(SettingDescriptor {
        id: "alarm2_usv_h",
        group: "Alarm 2 (Dose Rate)",
        label: "Threshold (0 = Dynamic)",
        kind: SettingKind::Float {
            min: 0.0_f64,
            max: 50.0_f64,
            step: 0.05_f64,
            unit: "µSv/h",
        },
        default_value: SettingValue::Float(0.50_f64),
        live_apply: false,
    });
    schema.push(SettingDescriptor {
        id: "alarm2_led",
        group: "Alarm 2 (Dose Rate)",
        label: "Red LED",
        kind: SettingKind::Bool,
        default_value: SettingValue::Bool(true),
        live_apply: true,
    });
    schema.push(SettingDescriptor {
        id: "alarm2_sound",
        group: "Alarm 2 (Dose Rate)",
        label: "Buzzer Sound",
        kind: SettingKind::Bool,
        default_value: SettingValue::Bool(true),
        live_apply: true,
    });
    schema.push(SettingDescriptor {
        id: "alarm2_vibro",
        group: "Alarm 2 (Dose Rate)",
        label: "Vibration",
        kind: SettingKind::Bool,
        default_value: SettingValue::Bool(true),
        live_apply: true,
    });
    schema.push(SettingDescriptor {
        id: "alarm2_ticks",
        group: "Alarm 2 (Dose Rate)",
        label: "Alarm Clicks",
        kind: SettingKind::Bool,
        default_value: SettingValue::Bool(true),
        live_apply: true,
    });
}

fn push_clicks_schema(schema: &mut Vec<SettingDescriptor>) {
    let tick_sound_options: Vec<String> = TickSoundType::ALL
        .iter()
        .map(|preset| preset.as_setting_str().to_owned())
        .collect();
    schema.push(SettingDescriptor {
        id: "ticks_enabled",
        group: "Count Clicks",
        label: "Clicks Enabled",
        kind: SettingKind::Bool,
        default_value: SettingValue::Bool(true),
        live_apply: true,
    });
    schema.push(SettingDescriptor {
        id: "ticks_scale",
        group: "Count Clicks",
        label: "Clicks Divider (1 per N)",
        kind: SettingKind::Int {
            min: 1,
            max: 250,
            unit: "cnt",
        },
        default_value: SettingValue::Int(20),
        live_apply: false,
    });
    schema.push(SettingDescriptor {
        id: "ticks_led",
        group: "Count Clicks",
        label: "Tick LED Flash",
        kind: SettingKind::Bool,
        default_value: SettingValue::Bool(true),
        live_apply: true,
    });
    schema.push(SettingDescriptor {
        id: "led_flash_ms",
        group: "Count Clicks",
        label: "LED Flash Duration",
        kind: SettingKind::Int {
            min: 10,
            max: 200,
            unit: "ms",
        },
        default_value: SettingValue::Int(20),
        live_apply: false,
    });
    schema.push(SettingDescriptor {
        id: "ticks_buzzer",
        group: "Count Clicks",
        label: "Tick Buzzer Sound",
        kind: SettingKind::Bool,
        default_value: SettingValue::Bool(true),
        live_apply: true,
    });
    schema.push(SettingDescriptor {
        id: "tick_sound_type",
        group: "Count Clicks",
        label: "Sound Clicks Type",
        kind: SettingKind::Choice {
            options: tick_sound_options,
        },
        default_value: SettingValue::Choice(TickSoundType::Type3.as_setting_str().to_owned()),
        live_apply: true,
    });
}

fn push_hardware_schema(schema: &mut Vec<SettingDescriptor>) {
    schema.push(SettingDescriptor {
        id: "ble_mode",
        group: "Hardware & Power",
        label: "Bluetooth Mode",
        kind: SettingKind::Choice {
            options: vec![
                BleMode::Fast.as_setting_str().to_owned(),
                BleMode::Medium.as_setting_str().to_owned(),
                BleMode::BatterySaving.as_setting_str().to_owned(),
            ],
        },
        default_value: SettingValue::Choice(BleMode::Medium.as_setting_str().to_owned()),
        live_apply: false,
    });
    schema.push(SettingDescriptor {
        id: "button_single",
        group: "Hardware & Power",
        label: "Button Single Press",
        kind: SettingKind::Choice {
            options: button_options(),
        },
        default_value: SettingValue::Choice(ButtonFunction::None.as_setting_str().to_owned()),
        live_apply: true,
    });
    schema.push(SettingDescriptor {
        id: "button_double",
        group: "Hardware & Power",
        label: "Button Double Press",
        kind: SettingKind::Choice {
            options: button_options(),
        },
        default_value: SettingValue::Choice(ButtonFunction::None.as_setting_str().to_owned()),
        live_apply: true,
    });
    schema.push(SettingDescriptor {
        id: "button_triple",
        group: "Hardware & Power",
        label: "Button Triple Press",
        kind: SettingKind::Choice {
            options: button_options(),
        },
        default_value: SettingValue::Choice(ButtonFunction::None.as_setting_str().to_owned()),
        live_apply: true,
    });
    schema.push(SettingDescriptor {
        id: "reset_dose",
        group: "Hardware & Power",
        label: "Reset Accumulated Dose",
        kind: SettingKind::Action,
        default_value: SettingValue::Action,
        live_apply: false,
    });
    schema.push(SettingDescriptor {
        id: "factory_reset_settings",
        group: "Hardware & Power",
        label: "Factory Reset Settings",
        kind: SettingKind::Action,
        default_value: SettingValue::Action,
        live_apply: false,
    });
}

/// Record a worker link error only if `my_gen` still matches the active worker generation.
pub(super) fn record_stream_error(
    current_gen: &AtomicU64,
    my_gen: u64,
    stream_error: &Mutex<Option<LinkError>>,
    err: LinkError,
) {
    let mut guard = stream_error.lock().unwrap_or_else(PoisonError::into_inner);
    if current_gen.load(Ordering::SeqCst) == my_gen {
        *guard = Some(err);
    }
}

async fn send_tx2_paced(
    link: &Arc<dyn DeviceLink>,
    tx_lock: &tokio::sync::Mutex<Option<Instant>>,
    payload: &[u8],
) -> Result<(), DeviceError> {
    let pkt = protocol::build_tx2_packet(payload)?;
    let mut last_tx = tx_lock.lock().await;
    if let Some(prev) = *last_tx {
        let elapsed = prev.elapsed();
        if elapsed < TX_MIN_GAP {
            tokio::time::sleep(TX_MIN_GAP.saturating_sub(elapsed)).await;
        }
    }
    let res = link.send(&pkt).await;
    *last_tx = Some(Instant::now());
    drop(last_tx);
    res?;
    Ok(())
}
