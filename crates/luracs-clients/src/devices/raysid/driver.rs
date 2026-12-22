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
    range: EnergyRange,
    th_rounded: u16,
    coeffs: Vec<f64>,
}

/// `RaySID` BLE gamma spectrometer driver.
pub struct RaysidDriver {
    link: Arc<dyn DeviceLink>,
    device_name: String,
    active_tab: Arc<AtomicU8>,
    acquiring: Arc<AtomicBool>,
    settings: Arc<Mutex<DecodedSettings>>,
    settings_synced: Arc<AtomicBool>,
    settings_notify: Arc<Notify>,
    post_apply_skip_query: AtomicBool,
    suppress_rx_settings_until: Arc<Mutex<Option<Instant>>>,
    tx_lock: Arc<tokio::sync::Mutex<Option<Instant>>>,
    latest_realtime: Arc<Mutex<WrappedRealTimePackage>>,
    latest_status: Arc<Mutex<WrappedStatusPackage>>,
    spectrum_acc: Arc<Mutex<SpectrumAccumulator>>,
    spectrum_synced: Arc<AtomicBool>,
    channel_th_avg_rounded: Arc<AtomicU16>,
    cached_calib: Mutex<Option<CachedCalib>>,
    stream_error: Arc<Mutex<Option<LinkError>>>,
    worker_gen: Arc<AtomicU64>,
    rx_task: Mutex<Option<JoinHandle<()>>>,
    ping_task: Mutex<Option<JoinHandle<()>>>,
}

struct RxDispatchContext<'a> {
    acquiring: bool,
    rt_cache: &'a Mutex<WrappedRealTimePackage>,
    status_cache: &'a Mutex<WrappedStatusPackage>,
    spec_acc: &'a Mutex<SpectrumAccumulator>,
    spectrum_synced: &'a AtomicBool,
    channel_th_avg_rounded: &'a AtomicU16,
    settings_cache: &'a Mutex<DecodedSettings>,
    settings_synced: &'a AtomicBool,
    settings_notify: &'a Notify,
    suppress_rx_settings_until: &'a Mutex<Option<Instant>>,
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
    let channel_th_avg_rounded = AtomicU16::new(DEFAULT_CHANNEL_TH_AVG as u16);
    let settings_notify = Notify::new();
    let suppress_until = Mutex::new(None);
    let mut delimiter_hits = 0u8;
    let ctx = RxDispatchContext {
        acquiring: true,
        rt_cache,
        status_cache,
        spec_acc,
        spectrum_synced: &spectrum_synced,
        channel_th_avg_rounded: &channel_th_avg_rounded,
        settings_cache: &settings_cache,
        settings_synced: &settings_synced,
        settings_notify: &settings_notify,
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
        let drop_count = buf.len() - TRIM_RX_BUFFER_TO;
        buf.drain(..drop_count);
    }

    'extract: loop {
        let mut pos = 0usize;
        while pos < buf.len() {
            let pkt_len = if buf[pos] == 0 {
                256
            } else {
                usize::from(buf[pos])
            };

            if pkt_len >= 4 && pos + pkt_len <= buf.len() {
                // Once `0x55` packet delimiters are confirmed on this stream, require a non-zero
                // resync offset (`pos > 0`) to also match the trailing delimiter when available
                // so mid-packet bytes cannot prematurely match an incomplete large frame.
                let delimiter_ok = if pos > 0 && *delimiter_hits >= 2 && pos + pkt_len < buf.len() {
                    buf[pos + pkt_len] == protocol::PACKET_DELIMITER
                } else {
                    true
                };

                let candidate = &buf[pos..pos + pkt_len];
                if delimiter_ok
                    && protocol::is_known_rx_packet_type(candidate[1])
                    && protocol::verify_packet_checksum(candidate)
                {
                    let packet = candidate.to_vec();
                    if pos >= 1 && buf[pos - 1] == protocol::PACKET_DELIMITER {
                        *delimiter_hits = delimiter_hits.saturating_add(1);
                    }
                    let mut drain_end = pos + pkt_len;
                    if *delimiter_hits >= 2
                        && drain_end < buf.len()
                        && buf[drain_end] == protocol::PACKET_DELIMITER
                    {
                        drain_end += 1;
                    }
                    buf.drain(..drain_end);
                    dispatch_valid_packet(&packet, ctx);
                    continue 'extract;
                }
            }
            pos += 1;
        }
        break 'extract;
    }
}

fn dispatch_valid_packet(packet: &[u8], ctx: &RxDispatchContext<'_>) {
    let now = RaysidDriver::current_timestamp();
    match packet[1] {
        0x01 => {
            if ctx.acquiring
                && let Some(meta) = protocol::decode_meta_packet(packet)
            {
                ctx.spec_acc
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .update_meta(&meta);
            }
        }
        0x02 => {
            if let Some(st) = protocol::decode_status_packet(packet) {
                if st.uart_errors > 0 {
                    tracing::debug!(
                        uart_errors = st.uart_errors,
                        "RaySID reported non-zero internal UART error counter"
                    );
                }
                if let Some(th_avg) = st.channel_th_avg {
                    ctx.channel_th_avg_rounded
                        .store(th_avg.round() as u16, Ordering::Relaxed);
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
        0x17 => {
            if ctx.acquiring
                && let Some(cps) = protocol::decode_cps_packet(packet)
                && cps.cps.is_finite()
                && cps.dose_rate.is_finite()
                && cps.cps >= 0.0
                && cps.dose_rate >= 0.0
            {
                if cps.overloaded {
                    tracing::warn!(
                        cps = cps.cps,
                        dose_rate_usv_h = cps.dose_rate,
                        "RaySID radiation detector overload / saturation active"
                    );
                }
                *ctx.rt_cache.lock().unwrap_or_else(PoisonError::into_inner) =
                    WrappedRealTimePackage {
                        cps: cps.cps,
                        dr: cps.dose_rate,
                        dead_time: if cps.overloaded { 100.0 } else { f64::NAN },
                        timestamp: now,
                        ..Default::default()
                    };
            }
        }
        0x30..=0x32 => {
            if let Some(chunk) = protocol::decode_spectrum_packet(packet) {
                // Only `0x30..=0x32` replies satisfy the initial `[0x3E]` full-spectrum request
                // (`Main.java:3514-3525`); sparse `148..=171` single-channel hits must not suppress `[0x3E]`.
                ctx.spectrum_synced.store(true, Ordering::Release);
                if ctx.acquiring {
                    ctx.spec_acc
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert(&chunk);
                }
            }
        }
        0x64..=0x93 => {
            if ctx.acquiring
                && let Some(chunk) = protocol::decode_linear_sync_spectrum_packet(packet)
            {
                ctx.spec_acc
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(&chunk);
            }
        }
        0x94..=0xAB => {
            if ctx.acquiring
                && let Some(entries) = protocol::decode_sparse_channel_spectrum_packet(packet)
            {
                ctx.spec_acc
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert_sparse(&entries);
            }
        }
        0x0A => {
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
        0x18 if packet.len() >= 7 => {
            // Physical button push notification (`Main.java:3713-3758`)
            let mut s = ctx
                .settings_cache
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            match packet[2] {
                2 => s.ticks_buzzer = packet[3] == 1,
                3 => {
                    let on = packet[3] == 1;
                    s.alarm1_enabled = on;
                    s.alarm2_enabled = on;
                }
                _ => {}
            }
        }
        0x28 if packet.len() >= 6 => {
            // Auto-reset mode update notification (`BLEservice.java:5814-5819`)
            ctx.settings_cache
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .spectrum_auto_reset = SpectrumAutoReset::from_wire(packet[2]);
        }
        _ => {
            // Validated telemetry / command ACK / diagnostic packet; frame consumed cleanly.
        }
    }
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
            tokio::time::sleep(TX_MIN_GAP - elapsed).await;
        }
    }
    let res = link.send(&pkt).await;
    *last_tx = Some(Instant::now());
    drop(last_tx);
    res?;
    Ok(())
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
            .is_some_and(|h| !h.is_finished())
    }

    fn mark_local_setting_applied(&self) {
        self.post_apply_skip_query.store(true, Ordering::Release);
        if self.settings_synced.load(Ordering::Acquire) {
            *self
                .suppress_rx_settings_until
                .lock()
                .unwrap_or_else(PoisonError::into_inner) =
                Some(Instant::now() + STALE_SETTINGS_GUARD_WINDOW);
        }
    }

    fn snapshot_settings_map(&self) -> HashMap<String, SettingValue> {
        let s = self
            .settings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let mut out = HashMap::with_capacity(26);
        out.insert(
            "energy_range".to_string(),
            SettingValue::Choice(s.energy_range.as_setting_str().to_string()),
        );
        out.insert(
            "averaging_level".to_string(),
            SettingValue::Choice(s.averaging_level.as_setting_str().to_string()),
        );
        out.insert(
            "spectrum_detail".to_string(),
            SettingValue::Choice(s.spectrum_detail.as_setting_str().to_string()),
        );
        out.insert(
            "spectrum_auto_reset".to_string(),
            SettingValue::Choice(s.spectrum_auto_reset.as_setting_str().to_string()),
        );
        out.insert(
            "noise_filter_range".to_string(),
            SettingValue::Int(i64::from(s.noise_filter_range)),
        );
        out.insert(
            "ticks_enabled".to_string(),
            SettingValue::Bool(s.ticks_enabled),
        );
        out.insert(
            "ticks_scale".to_string(),
            SettingValue::Int(i64::from(s.ticks_scale)),
        );
        out.insert("ticks_led".to_string(), SettingValue::Bool(s.ticks_led));
        out.insert(
            "led_flash_ms".to_string(),
            SettingValue::Int(i64::from(s.led_flash_10ms) * 10),
        );
        out.insert(
            "ticks_buzzer".to_string(),
            SettingValue::Bool(s.ticks_buzzer),
        );
        out.insert(
            "tick_sound_type".to_string(),
            SettingValue::Choice(s.tick_sound_type.as_setting_str().to_string()),
        );
        out.insert(
            "alarm1_enabled".to_string(),
            SettingValue::Bool(s.alarm1_enabled),
        );
        out.insert(
            "alarm1_cps".to_string(),
            SettingValue::Int(i64::from(s.alarm1_cps)),
        );
        out.insert("alarm1_led".to_string(), SettingValue::Bool(s.alarm1_led));
        out.insert(
            "alarm1_sound".to_string(),
            SettingValue::Bool(s.alarm1_sound),
        );
        out.insert(
            "alarm1_vibro".to_string(),
            SettingValue::Bool(s.alarm1_vibro),
        );
        out.insert(
            "alarm1_ticks".to_string(),
            SettingValue::Bool(s.alarm1_ticks),
        );
        out.insert(
            "alarm2_enabled".to_string(),
            SettingValue::Bool(s.alarm2_enabled),
        );
        out.insert(
            "alarm2_usv_h".to_string(),
            SettingValue::Float(f64::from(s.alarm2_ur_h) / 100.0),
        );
        out.insert("alarm2_led".to_string(), SettingValue::Bool(s.alarm2_led));
        out.insert(
            "alarm2_sound".to_string(),
            SettingValue::Bool(s.alarm2_sound),
        );
        out.insert(
            "alarm2_vibro".to_string(),
            SettingValue::Bool(s.alarm2_vibro),
        );
        out.insert(
            "alarm2_ticks".to_string(),
            SettingValue::Bool(s.alarm2_ticks),
        );
        out.insert(
            "ble_mode".to_string(),
            SettingValue::Choice(s.ble_mode.as_setting_str().to_string()),
        );
        out.insert(
            "button_single".to_string(),
            SettingValue::Choice(s.button_single.as_setting_str().to_string()),
        );
        out.insert(
            "button_double".to_string(),
            SettingValue::Choice(s.button_double.as_setting_str().to_string()),
        );
        out.insert(
            "button_triple".to_string(),
            SettingValue::Choice(s.button_triple.as_setting_str().to_string()),
        );
        out
    }

    /// Returns the shared [`DeviceLink`] owned by this driver.
    #[must_use]
    pub fn link(&self) -> &Arc<dyn DeviceLink> {
        &self.link
    }

    /// Constructs a new `RaySID` driver wrapping a [`DeviceLink`] (typically [`BleLink`](crate::link::BleLink) or [`MockLink`](crate::link::MockLink)).
    pub fn new(link: Arc<dyn DeviceLink>, device_name: impl Into<String>) -> Self {
        Self {
            link,
            device_name: device_name.into(),
            active_tab: Arc::new(AtomicU8::new(1)),
            acquiring: Arc::new(AtomicBool::new(true)),
            settings: Arc::new(Mutex::new(DecodedSettings::default())),
            settings_synced: Arc::new(AtomicBool::new(false)),
            settings_notify: Arc::new(Notify::new()),
            post_apply_skip_query: AtomicBool::new(false),
            suppress_rx_settings_until: Arc::new(Mutex::new(None)),
            tx_lock: Arc::new(tokio::sync::Mutex::new(None)),
            latest_realtime: Arc::new(Mutex::new(WrappedRealTimePackage {
                cps: 0.0,
                dr: 0.0,
                ..Default::default()
            })),
            latest_status: Arc::new(Mutex::new(WrappedStatusPackage {
                connection_type: Some(ConnectionType::Ble),
                ..Default::default()
            })),
            spectrum_acc: Arc::new(Mutex::new(SpectrumAccumulator::new())),
            spectrum_synced: Arc::new(AtomicBool::new(false)),
            channel_th_avg_rounded: Arc::new(AtomicU16::new(DEFAULT_CHANNEL_TH_AVG as u16)),
            cached_calib: Mutex::new(None),
            stream_error: Arc::new(Mutex::new(None)),
            worker_gen: Arc::new(AtomicU64::new(0)),
            rx_task: Mutex::new(None),
            ping_task: Mutex::new(None),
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

        let link_rx = self.link.clone();
        let acquiring_rx = self.acquiring.clone();
        let rt_cache = self.latest_realtime.clone();
        let status_cache = self.latest_status.clone();
        let spec_acc = self.spectrum_acc.clone();
        let spec_synced_rx = self.spectrum_synced.clone();
        let th_avg_rx = self.channel_th_avg_rounded.clone();
        let settings_cache = self.settings.clone();
        let settings_synced = self.settings_synced.clone();
        let settings_notify = self.settings_notify.clone();
        let suppress_until = self.suppress_rx_settings_until.clone();
        let stream_err_rx = self.stream_error.clone();
        let gen_rx = self.worker_gen.clone();

        let rx_handle = tokio::spawn(async move {
            let mut buf: Vec<u8> = Vec::new();
            let mut delimiter_hits = 0u8;
            loop {
                match link_rx.recv(RX_TIMEOUT).await {
                    Ok(chunk) => {
                        if chunk.is_empty() {
                            continue;
                        }
                        buf.extend_from_slice(&chunk);
                        let ctx = RxDispatchContext {
                            acquiring: acquiring_rx.load(Ordering::Acquire),
                            rt_cache: &rt_cache,
                            status_cache: &status_cache,
                            spec_acc: &spec_acc,
                            spectrum_synced: &spec_synced_rx,
                            channel_th_avg_rounded: &th_avg_rx,
                            settings_cache: &settings_cache,
                            settings_synced: &settings_synced,
                            settings_notify: &settings_notify,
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
        });

        let link_tx = self.link.clone();
        let tx_lock = self.tx_lock.clone();
        let active_tab = self.active_tab.clone();
        let synced_tx = self.settings_synced.clone();
        let spec_synced_tx = self.spectrum_synced.clone();
        let stream_err_tx = self.stream_error.clone();
        let gen_tx = self.worker_gen.clone();
        let ping_handle = tokio::spawn(async move {
            // 1. Switch RaySID from idle `activeTab = 9` to `activeTab = 1` (Spectrum mode) first
            //    so live `100..=171` spectrum updates and `0x3E` sync responses are enabled.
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

            // 2. Request hardware settings snapshot (`1B 01` -> `0x0A`) if not yet synced.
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

            // 3. Request initial full-spectrum dump using official 1-byte `[0x3E]` command
            //    (`Tab2.java:4304-4320`), retrying until the first spectrum packet arrives.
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
        });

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
        if let Some(h) = rx {
            h.abort();
        }
        let ping = self
            .ping_task
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(h) = ping {
            h.abort();
        }
    }

    fn unix_secs() -> u32 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as u32
    }
}

#[async_trait]
impl DeviceDriver for RaysidDriver {
    async fn apply_setting(&self, id: &str, value: SettingValue) -> Result<(), DeviceError> {
        match (id, value) {
            ("energy_range", SettingValue::Choice(choice)) => {
                let range = EnergyRange::from_setting_str(&choice).ok_or_else(|| {
                    DeviceError::Protocol(format!("unknown energy_range choice: {choice}"))
                })?;
                self.set_energy_range(range).await?;
                self.mark_local_setting_applied();
                Ok(())
            }
            ("averaging_level", SettingValue::Choice(choice)) => {
                let level = AveragingLevel::from_setting_str(&choice).ok_or_else(|| {
                    DeviceError::Protocol(format!("unknown averaging_level choice: {choice}"))
                })?;
                self.send_command(&protocol::build_averaging_level_packet(level))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .averaging_level = level;
                self.mark_local_setting_applied();
                Ok(())
            }
            ("spectrum_detail", SettingValue::Choice(choice)) => {
                let detail = SpectrumDetail::from_setting_str(&choice).ok_or_else(|| {
                    DeviceError::Protocol(format!("unknown spectrum_detail choice: {choice}"))
                })?;
                self.send_command(&protocol::build_spectrum_detail_packet(detail))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .spectrum_detail = detail;
                self.mark_local_setting_applied();
                Ok(())
            }
            ("spectrum_auto_reset", SettingValue::Choice(choice)) => {
                let mode = SpectrumAutoReset::from_setting_str(&choice).ok_or_else(|| {
                    DeviceError::Protocol(format!("unknown spectrum_auto_reset choice: {choice}"))
                })?;
                self.send_command(&protocol::build_spectrum_auto_reset_packet(mode))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .spectrum_auto_reset = mode;
                self.mark_local_setting_applied();
                Ok(())
            }
            ("noise_filter_range", SettingValue::Int(val)) => {
                let clamped = val.clamp(20, 100) as u8;
                self.send_command(&protocol::build_noise_filter_packet(clamped))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .noise_filter_range = clamped;
                self.mark_local_setting_applied();
                Ok(())
            }
            ("ticks_enabled", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x15, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .ticks_enabled = on;
                self.mark_local_setting_applied();
                Ok(())
            }
            ("ticks_scale", SettingValue::Int(val)) => {
                let clamped = val.clamp(1, 250) as u8;
                self.send_command(&protocol::build_ticks_scale_packet(clamped))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .ticks_scale = clamped;
                self.mark_local_setting_applied();
                Ok(())
            }
            ("ticks_led", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x02, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .ticks_led = on;
                self.mark_local_setting_applied();
                Ok(())
            }
            ("led_flash_ms", SettingValue::Int(val)) => {
                let units_10ms = (val.clamp(10, 200) / 10) as u16;
                self.send_command(&protocol::build_led_flash_duration_packet(units_10ms))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .led_flash_10ms = units_10ms;
                self.mark_local_setting_applied();
                Ok(())
            }
            ("ticks_buzzer", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x03, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .ticks_buzzer = on;
                self.mark_local_setting_applied();
                Ok(())
            }
            ("tick_sound_type", SettingValue::Choice(choice)) => {
                let kind = TickSoundType::from_setting_str(&choice).ok_or_else(|| {
                    DeviceError::Protocol(format!("unknown tick_sound_type choice: {choice}"))
                })?;
                self.send_command(&protocol::build_tick_sound_type_packet(kind))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .tick_sound_type = kind;
                self.mark_local_setting_applied();
                Ok(())
            }
            ("alarm1_enabled", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x17, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm1_enabled = on;
                self.mark_local_setting_applied();
                Ok(())
            }
            ("alarm1_cps", SettingValue::Int(val)) => {
                let cps = val.clamp(0, 5_000) as u16;
                self.send_command(&protocol::build_alarm1_level_packet(cps))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm1_cps = cps;
                self.mark_local_setting_applied();
                Ok(())
            }
            ("alarm1_led", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x05, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm1_led = on;
                self.mark_local_setting_applied();
                Ok(())
            }
            ("alarm1_sound", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x06, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm1_sound = on;
                self.mark_local_setting_applied();
                Ok(())
            }
            ("alarm1_vibro", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x07, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm1_vibro = on;
                self.mark_local_setting_applied();
                Ok(())
            }
            ("alarm1_ticks", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x3B, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm1_ticks = on;
                self.mark_local_setting_applied();
                Ok(())
            }
            ("alarm2_enabled", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x18, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm2_enabled = on;
                self.mark_local_setting_applied();
                Ok(())
            }
            ("alarm2_usv_h", SettingValue::Float(val)) => {
                let ur_h = (val.clamp(0.0, 50.0) * 100.0).round() as u16;
                self.send_command(&protocol::build_alarm2_level_packet(ur_h))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm2_ur_h = ur_h;
                self.mark_local_setting_applied();
                Ok(())
            }
            ("alarm2_led", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x08, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm2_led = on;
                self.mark_local_setting_applied();
                Ok(())
            }
            ("alarm2_sound", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x09, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm2_sound = on;
                self.mark_local_setting_applied();
                Ok(())
            }
            ("alarm2_vibro", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x0A, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm2_vibro = on;
                self.mark_local_setting_applied();
                Ok(())
            }
            ("alarm2_ticks", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x3C, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm2_ticks = on;
                self.mark_local_setting_applied();
                Ok(())
            }
            ("ble_mode", SettingValue::Choice(choice)) => {
                let mode = BleMode::from_setting_str(&choice).ok_or_else(|| {
                    DeviceError::Protocol(format!("unknown ble_mode choice: {choice}"))
                })?;
                self.send_command(&protocol::build_ble_mode_packet(mode))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .ble_mode = mode;
                self.mark_local_setting_applied();
                Ok(())
            }
            ("button_single", SettingValue::Choice(choice)) => {
                let func = ButtonFunction::from_setting_str(&choice).ok_or_else(|| {
                    DeviceError::Protocol(format!("unknown button_single choice: {choice}"))
                })?;
                self.send_command(&protocol::build_button_function_packet(1, func))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .button_single = func;
                self.mark_local_setting_applied();
                Ok(())
            }
            ("button_double", SettingValue::Choice(choice)) => {
                let func = ButtonFunction::from_setting_str(&choice).ok_or_else(|| {
                    DeviceError::Protocol(format!("unknown button_double choice: {choice}"))
                })?;
                self.send_command(&protocol::build_button_function_packet(2, func))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .button_double = func;
                self.mark_local_setting_applied();
                Ok(())
            }
            ("button_triple", SettingValue::Choice(choice)) => {
                let func = ButtonFunction::from_setting_str(&choice).ok_or_else(|| {
                    DeviceError::Protocol(format!("unknown button_triple choice: {choice}"))
                })?;
                self.send_command(&protocol::build_button_function_packet(3, func))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .button_triple = func;
                self.mark_local_setting_applied();
                Ok(())
            }
            ("reset_dose", SettingValue::Action) => {
                self.send_command(&protocol::build_reset_dose_packet())
                    .await?;
                self.mark_local_setting_applied();
                Ok(())
            }
            ("factory_reset_settings", SettingValue::Action) => {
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
            }
            _ => Err(DeviceError::NotSupported("unknown or incompatible setting")),
        }
    }

    fn info(&self) -> DeviceInfo {
        let button_options = || {
            vec![
                ButtonFunction::None.as_setting_str().to_string(),
                ButtonFunction::ClicksSound.as_setting_str().to_string(),
                ButtonFunction::AlarmsToggle.as_setting_str().to_string(),
                ButtonFunction::RestartSpectrum.as_setting_str().to_string(),
                ButtonFunction::RebootBt.as_setting_str().to_string(),
            ]
        };
        let tick_sound_options: Vec<String> = TickSoundType::ALL
            .iter()
            .map(|t| t.as_setting_str().to_string())
            .collect();
        DeviceInfo {
            name: self.device_name.clone(),
            model: "RaySID".into(),
            kind: DeviceKind::Raysid,
            channels: NUM_CHANNELS,
            connection_type: ConnectionType::Ble,
            supported_settings: Vec::new(),
            settings_schema: vec![
                // --- Acquisition ---
                SettingDescriptor {
                    id: "energy_range",
                    group: "Acquisition",
                    label: "Energy Range",
                    kind: SettingKind::Choice {
                        options: vec![
                            EnergyRange::Low.as_setting_str().to_string(),
                            EnergyRange::Mid.as_setting_str().to_string(),
                            EnergyRange::High.as_setting_str().to_string(),
                        ],
                    },
                    default_value: SettingValue::Choice(
                        EnergyRange::Mid.as_setting_str().to_string(),
                    ),
                    live_apply: false,
                },
                SettingDescriptor {
                    id: "averaging_level",
                    group: "Acquisition",
                    label: "Sensitivity / Accuracy",
                    kind: SettingKind::Choice {
                        options: vec![
                            AveragingLevel::HighSens.as_setting_str().to_string(),
                            AveragingLevel::Medium.as_setting_str().to_string(),
                            AveragingLevel::LowSens.as_setting_str().to_string(),
                            AveragingLevel::VeryHighAcc.as_setting_str().to_string(),
                        ],
                    },
                    default_value: SettingValue::Choice(
                        AveragingLevel::Medium.as_setting_str().to_string(),
                    ),
                    live_apply: true,
                },
                SettingDescriptor {
                    id: "spectrum_detail",
                    group: "Acquisition",
                    label: "Spectrum Resolution",
                    kind: SettingKind::Choice {
                        options: vec![
                            SpectrumDetail::Auto.as_setting_str().to_string(),
                            SpectrumDetail::Full1800.as_setting_str().to_string(),
                            SpectrumDetail::Medium600.as_setting_str().to_string(),
                            SpectrumDetail::Coarse200.as_setting_str().to_string(),
                        ],
                    },
                    default_value: SettingValue::Choice(
                        SpectrumDetail::Auto.as_setting_str().to_string(),
                    ),
                    live_apply: true,
                },
                SettingDescriptor {
                    id: "spectrum_auto_reset",
                    group: "Acquisition",
                    label: "Spectrum Auto-Reset",
                    kind: SettingKind::Choice {
                        options: vec![
                            SpectrumAutoReset::Off.as_setting_str().to_string(),
                            SpectrumAutoReset::On.as_setting_str().to_string(),
                            SpectrumAutoReset::OnWithBeep.as_setting_str().to_string(),
                        ],
                    },
                    default_value: SettingValue::Choice(
                        SpectrumAutoReset::Off.as_setting_str().to_string(),
                    ),
                    live_apply: true,
                },
                SettingDescriptor {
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
                },
                // --- Count Clicks ---
                SettingDescriptor {
                    id: "ticks_enabled",
                    group: "Count Clicks",
                    label: "Clicks Enabled",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(true),
                    live_apply: true,
                },
                SettingDescriptor {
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
                },
                SettingDescriptor {
                    id: "ticks_led",
                    group: "Count Clicks",
                    label: "Tick LED Flash",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(true),
                    live_apply: true,
                },
                SettingDescriptor {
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
                },
                SettingDescriptor {
                    id: "ticks_buzzer",
                    group: "Count Clicks",
                    label: "Tick Buzzer Sound",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(true),
                    live_apply: true,
                },
                SettingDescriptor {
                    id: "tick_sound_type",
                    group: "Count Clicks",
                    label: "Sound Clicks Type",
                    kind: SettingKind::Choice {
                        options: tick_sound_options,
                    },
                    default_value: SettingValue::Choice(
                        TickSoundType::Type3.as_setting_str().to_string(),
                    ),
                    live_apply: true,
                },
                // --- Alarm 1 (CPS) ---
                SettingDescriptor {
                    id: "alarm1_enabled",
                    group: "Alarm 1 (CPS)",
                    label: "Enabled",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(true),
                    live_apply: true,
                },
                SettingDescriptor {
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
                },
                SettingDescriptor {
                    id: "alarm1_led",
                    group: "Alarm 1 (CPS)",
                    label: "Red LED",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(false),
                    live_apply: true,
                },
                SettingDescriptor {
                    id: "alarm1_sound",
                    group: "Alarm 1 (CPS)",
                    label: "Buzzer Sound",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(false),
                    live_apply: true,
                },
                SettingDescriptor {
                    id: "alarm1_vibro",
                    group: "Alarm 1 (CPS)",
                    label: "Vibration",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(true),
                    live_apply: true,
                },
                SettingDescriptor {
                    id: "alarm1_ticks",
                    group: "Alarm 1 (CPS)",
                    label: "Alarm Clicks",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(false),
                    live_apply: true,
                },
                // --- Alarm 2 (Dose Rate) ---
                SettingDescriptor {
                    id: "alarm2_enabled",
                    group: "Alarm 2 (Dose Rate)",
                    label: "Enabled",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(true),
                    live_apply: true,
                },
                SettingDescriptor {
                    id: "alarm2_usv_h",
                    group: "Alarm 2 (Dose Rate)",
                    label: "Threshold (0 = Dynamic)",
                    kind: SettingKind::Float {
                        min: 0.0,
                        max: 50.0,
                        step: 0.05,
                        unit: "µSv/h",
                    },
                    default_value: SettingValue::Float(0.50),
                    live_apply: false,
                },
                SettingDescriptor {
                    id: "alarm2_led",
                    group: "Alarm 2 (Dose Rate)",
                    label: "Red LED",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(true),
                    live_apply: true,
                },
                SettingDescriptor {
                    id: "alarm2_sound",
                    group: "Alarm 2 (Dose Rate)",
                    label: "Buzzer Sound",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(true),
                    live_apply: true,
                },
                SettingDescriptor {
                    id: "alarm2_vibro",
                    group: "Alarm 2 (Dose Rate)",
                    label: "Vibration",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(true),
                    live_apply: true,
                },
                SettingDescriptor {
                    id: "alarm2_ticks",
                    group: "Alarm 2 (Dose Rate)",
                    label: "Alarm Clicks",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(true),
                    live_apply: true,
                },
                // --- Hardware & Power ---
                SettingDescriptor {
                    id: "ble_mode",
                    group: "Hardware & Power",
                    label: "Bluetooth Mode",
                    kind: SettingKind::Choice {
                        options: vec![
                            BleMode::Fast.as_setting_str().to_string(),
                            BleMode::Medium.as_setting_str().to_string(),
                            BleMode::BatterySaving.as_setting_str().to_string(),
                        ],
                    },
                    default_value: SettingValue::Choice(
                        BleMode::Medium.as_setting_str().to_string(),
                    ),
                    live_apply: false,
                },
                SettingDescriptor {
                    id: "button_single",
                    group: "Hardware & Power",
                    label: "Button Single Press",
                    kind: SettingKind::Choice {
                        options: button_options(),
                    },
                    default_value: SettingValue::Choice(
                        ButtonFunction::None.as_setting_str().to_string(),
                    ),
                    live_apply: true,
                },
                SettingDescriptor {
                    id: "button_double",
                    group: "Hardware & Power",
                    label: "Button Double Press",
                    kind: SettingKind::Choice {
                        options: button_options(),
                    },
                    default_value: SettingValue::Choice(
                        ButtonFunction::None.as_setting_str().to_string(),
                    ),
                    live_apply: true,
                },
                SettingDescriptor {
                    id: "button_triple",
                    group: "Hardware & Power",
                    label: "Button Triple Press",
                    kind: SettingKind::Choice {
                        options: button_options(),
                    },
                    default_value: SettingValue::Choice(
                        ButtonFunction::None.as_setting_str().to_string(),
                    ),
                    live_apply: true,
                },
                SettingDescriptor {
                    id: "reset_dose",
                    group: "Hardware & Power",
                    label: "Reset Accumulated Dose",
                    kind: SettingKind::Action,
                    default_value: SettingValue::Action,
                    live_apply: false,
                },
                SettingDescriptor {
                    id: "factory_reset_settings",
                    group: "Hardware & Power",
                    label: "Factory Reset Settings",
                    kind: SettingKind::Action,
                    default_value: SettingValue::Action,
                    live_apply: false,
                },
            ],
        }
    }

    async fn on_reconnect(&self) -> Result<(), DeviceError> {
        self.stop_workers();
        self.acquiring.store(true, Ordering::Release);
        self.spectrum_synced.store(false, Ordering::Release);
        self.channel_th_avg_rounded
            .store(DEFAULT_CHANNEL_TH_AVG as u16, Ordering::Relaxed);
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
            cps: 0.0,
            dr: 0.0,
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
        Ok(self
            .latest_realtime
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone())
    }

    async fn read_settings(&self) -> Result<HashMap<String, SettingValue>, DeviceError> {
        let was_synced = self.settings_synced.load(Ordering::Acquire);
        if was_synced && self.post_apply_skip_query.swap(false, Ordering::AcqRel) {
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

        let deadline = Instant::now() + wait_budget;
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
            let step = (deadline - now).min(SETTINGS_SYNC_RETRY_INTERVAL);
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
                    range,
                    th_rounded,
                    coeffs: coeffs.clone(),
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
        Ok(self
            .latest_status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone())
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
                .is_some_and(|h| !h.is_finished());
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

impl Drop for RaysidDriver {
    fn drop(&mut self) {
        self.stop_workers();
    }
}
