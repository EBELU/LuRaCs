//! [`DeviceDriver`] implementation for the `RaySID` BLE gamma spectrometer.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use ndarray::Array1;
use tokio::task::JoinHandle;

use super::protocol::{
    self, AveragingLevel, BleMode, ButtonFunction, DecodedSettings, EnergyRange, NUM_CHANNELS,
    SpectrumAccumulator, SpectrumAutoReset, SpectrumDetail,
};
use crate::device_wrapper_base::{
    ConnectionType, SettingDescriptor, SettingKind, SettingValue, WrappedRealTimePackage,
    WrappedSpectrumPackage, WrappedStatusPackage,
};
use crate::devices::DeviceKind;
use crate::driver::{DeviceDriver, DeviceError, DeviceInfo};
use crate::link::{DeviceLink, LinkError};

const PING_INTERVAL: Duration = Duration::from_secs(10);

const RX_TIMEOUT: Duration = Duration::from_secs(2);

/// `RaySID` BLE gamma spectrometer driver.
pub struct RaysidDriver {
    link: Arc<dyn DeviceLink>,
    device_name: String,
    active_tab: Arc<AtomicU8>,
    acquiring: Arc<AtomicBool>,
    settings: Arc<Mutex<DecodedSettings>>,
    settings_synced: Arc<AtomicBool>,
    latest_realtime: Arc<Mutex<WrappedRealTimePackage>>,
    latest_status: Arc<Mutex<WrappedStatusPackage>>,
    spectrum_acc: Arc<Mutex<SpectrumAccumulator>>,
    stream_error: Arc<Mutex<Option<LinkError>>>,
    worker_gen: Arc<AtomicU64>,
    rx_task: Mutex<Option<JoinHandle<()>>>,
    ping_task: Mutex<Option<JoinHandle<()>>>,
}

/// Extracts and dispatches all complete `[len][type][...]` packets currently buffered in `buf`.
pub fn process_rx_buffer(
    buf: &mut Vec<u8>,
    rt_cache: &Mutex<WrappedRealTimePackage>,
    status_cache: &Mutex<WrappedStatusPackage>,
    spec_acc: &Mutex<SpectrumAccumulator>,
) {
    let settings_cache = Mutex::new(DecodedSettings::default());
    let settings_synced = AtomicBool::new(false);
    process_rx_buffer_filtered(
        buf,
        true,
        rt_cache,
        status_cache,
        spec_acc,
        &settings_cache,
        &settings_synced,
    );
}

fn process_rx_buffer_filtered(
    buf: &mut Vec<u8>,
    acquiring: bool,
    rt_cache: &Mutex<WrappedRealTimePackage>,
    status_cache: &Mutex<WrappedStatusPackage>,
    spec_acc: &Mutex<SpectrumAccumulator>,
    settings_cache: &Mutex<DecodedSettings>,
    settings_synced: &AtomicBool,
) {
    while buf.len() >= 2 {
        let pkt_type = buf[1];
        if !matches!(
            pkt_type,
            0x01 | 0x02
                | 0x03
                | 0x06
                | 0x09
                | 0x0A
                | 0x11
                | 0x17
                | 0x18
                | 0x22
                | 0x23
                | 0x28
                | 0x2B
                | 0x30..=0x32
        ) {
            // NOTE: Framing has no sync header; clear on unknown packet type to resynchronize.
            buf.clear();
            break;
        }

        // NOTE: A leading length byte of `0` encodes a 256-byte payload.
        let expected_len = if buf[0] == 0 {
            256
        } else {
            usize::from(buf[0])
        };

        // Full packet is `expected_len + 1` bytes (length byte + payload/checksum)
        if buf.len() < expected_len + 1 {
            break;
        }

        let packet: Vec<u8> = buf.drain(..=expected_len).collect();
        let now = RaysidDriver::current_timestamp();

        match pkt_type {
            0x01 => {
                if acquiring && let Some(meta) = protocol::decode_meta_packet(&packet) {
                    spec_acc
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .update_meta(&meta);
                }
            }
            0x02 => {
                if let Some(st) = protocol::decode_status_packet(&packet) {
                    if st.uart_errors > 0 {
                        tracing::debug!(
                            uart_errors = st.uart_errors,
                            "RaySID reported non-zero internal UART error counter"
                        );
                    }
                    *status_cache.lock().unwrap_or_else(PoisonError::into_inner) =
                        WrappedStatusPackage {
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
                if acquiring
                    && protocol::verify_cps_checksum(&packet)
                    && let Some(cps) = protocol::decode_cps_packet(&packet)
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
                    *rt_cache.lock().unwrap_or_else(PoisonError::into_inner) =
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
                if acquiring
                    && protocol::verify_spectrum_checksum(&packet)
                    && let Some(chunk) = protocol::decode_spectrum_packet(&packet)
                {
                    spec_acc
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert(&chunk);
                }
            }
            0x0A => {
                if let Some(decoded) = protocol::decode_settings_packet(&packet) {
                    *settings_cache
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = decoded;
                    settings_synced.store(true, Ordering::Release);
                }
            }
            0x03 | 0x06 | 0x09 | 0x11 | 0x18 | 0x22 | 0x23 | 0x28 | 0x2B => {
                // Known telemetry/ack/event packets
            }
            _ => unreachable!("pkt_type already validated above"),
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
            stream_error: Arc::new(Mutex::new(None)),
            worker_gen: Arc::new(AtomicU64::new(0)),
            rx_task: Mutex::new(None),
            ping_task: Mutex::new(None),
        }
    }
    /// Sends a raw `RaySID` command payload wrapped in TX2 framing.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::Protocol`] if `payload` exceeds [`protocol::MAX_TX2_PAYLOAD_LEN`],
    /// or [`DeviceError::Link`] if transmitting over the link fails.
    pub async fn send_command(&self, payload: &[u8]) -> Result<(), DeviceError> {
        let pkt = protocol::build_tx2_packet(payload)?;
        self.link.send(&pkt).await?;
        Ok(())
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
    /// Switches the `RaySID` energy range and resets the accumulated spectrum.
    ///
    /// # Errors
    ///
    /// Propagates any error from [`Self::send_command`].
    pub async fn set_energy_range(&self, range: EnergyRange) -> Result<(), DeviceError> {
        let cmd = protocol::build_reset_packet(range);
        self.send_command(&cmd).await?;
        self.settings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .energy_range = range;
        self.spectrum_acc
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .reset();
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
        let settings_cache = self.settings.clone();
        let settings_synced = self.settings_synced.clone();
        let stream_err_rx = self.stream_error.clone();
        let gen_rx = self.worker_gen.clone();

        let rx_handle = tokio::spawn(async move {
            let mut buf: Vec<u8> = Vec::new();
            loop {
                match link_rx.recv(RX_TIMEOUT).await {
                    Ok(chunk) => {
                        if chunk.is_empty() {
                            continue;
                        }
                        buf.extend_from_slice(&chunk);
                        process_rx_buffer_filtered(
                            &mut buf,
                            acquiring_rx.load(Ordering::Acquire),
                            &rt_cache,
                            &status_cache,
                            &spec_acc,
                            &settings_cache,
                            &settings_synced,
                        );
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
        let active_tab = self.active_tab.clone();
        let stream_err_tx = self.stream_error.clone();
        let gen_tx = self.worker_gen.clone();
        let ping_handle = tokio::spawn(async move {
            if let Ok(spec_req) = protocol::build_tx2_packet(&protocol::build_spectrum_request(
                0,
                (NUM_CHANNELS - 1) as u16,
            )) && let Err(err) = link_tx.send(&spec_req).await
                && !matches!(err, LinkError::Timeout(_))
            {
                tracing::warn!(error = %err, "RaySID ping_task initial spectrum request failed");
                record_stream_error(&gen_tx, my_gen, &stream_err_tx, err);
                return;
            }

            loop {
                let tab = active_tab.load(Ordering::Relaxed);
                if let Ok(ping) =
                    protocol::build_tx2_packet(&protocol::build_ping_packet(tab, Self::unix_secs()))
                    && let Err(err) = link_tx.send(&ping).await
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
                self.set_energy_range(range).await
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
                Ok(())
            }
            ("ticks_enabled", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x15, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .ticks_enabled = on;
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
                Ok(())
            }
            ("ticks_led", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x02, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .ticks_led = on;
                Ok(())
            }
            ("ticks_buzzer", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x03, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .ticks_buzzer = on;
                Ok(())
            }
            ("ticks_vibro", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x04, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .ticks_vibro = on;
                Ok(())
            }
            ("tick_length_us", SettingValue::Int(val)) => {
                let len_units = (val.clamp(50, 12_750) / 50) as u8;
                let freq_units = self
                    .settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .tick_freq_20hz;
                self.send_command(&protocol::build_tick_tone_packet(len_units, freq_units))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .tick_length_50us = len_units;
                Ok(())
            }
            ("tick_freq_hz", SettingValue::Int(val)) => {
                let freq_units = (val.clamp(20, 5_100) / 20) as u8;
                let len_units = self
                    .settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .tick_length_50us;
                self.send_command(&protocol::build_tick_tone_packet(len_units, freq_units))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .tick_freq_20hz = freq_units;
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
                Ok(())
            }
            ("alarm1_enabled", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x17, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm1_enabled = on;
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
                Ok(())
            }
            ("alarm1_led", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x05, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm1_led = on;
                Ok(())
            }
            ("alarm1_sound", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x06, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm1_sound = on;
                Ok(())
            }
            ("alarm1_vibro", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x07, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm1_vibro = on;
                Ok(())
            }
            ("alarm1_ticks", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x3B, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm1_ticks = on;
                Ok(())
            }
            ("test_alarm1", SettingValue::Action) => {
                self.send_command(&protocol::build_test_alarm_packet(1))
                    .await
            }
            ("alarm2_enabled", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x18, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm2_enabled = on;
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
                Ok(())
            }
            ("alarm2_led", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x08, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm2_led = on;
                Ok(())
            }
            ("alarm2_sound", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x09, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm2_sound = on;
                Ok(())
            }
            ("alarm2_vibro", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x0A, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm2_vibro = on;
                Ok(())
            }
            ("alarm2_ticks", SettingValue::Bool(on)) => {
                self.send_command(&protocol::build_bool_command(0x3C, on))
                    .await?;
                self.settings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .alarm2_ticks = on;
                Ok(())
            }
            ("test_alarm2", SettingValue::Action) => {
                self.send_command(&protocol::build_test_alarm_packet(2))
                    .await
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
                Ok(())
            }
            ("reset_dose", SettingValue::Action) => {
                self.send_command(&protocol::build_reset_dose_packet())
                    .await
            }
            ("factory_reset_settings", SettingValue::Action) => {
                self.send_command(&protocol::build_factory_reset_settings_packet())
                    .await?;
                *self.settings.lock().unwrap_or_else(PoisonError::into_inner) =
                    DecodedSettings::default();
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
                },
                // --- Count Clicks ---
                SettingDescriptor {
                    id: "ticks_enabled",
                    group: "Count Clicks",
                    label: "Clicks Enabled",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(false),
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
                },
                SettingDescriptor {
                    id: "ticks_led",
                    group: "Count Clicks",
                    label: "Tick LED Flash",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(false),
                },
                SettingDescriptor {
                    id: "ticks_buzzer",
                    group: "Count Clicks",
                    label: "Tick Buzzer Sound",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(false),
                },
                SettingDescriptor {
                    id: "ticks_vibro",
                    group: "Count Clicks",
                    label: "Tick Vibration",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(false),
                },
                SettingDescriptor {
                    id: "tick_length_us",
                    group: "Count Clicks",
                    label: "Tick Pulse Length",
                    kind: SettingKind::Int {
                        min: 50,
                        max: 12_750,
                        unit: "µs",
                    },
                    default_value: SettingValue::Int(5_000),
                },
                SettingDescriptor {
                    id: "tick_freq_hz",
                    group: "Count Clicks",
                    label: "Tick Tone Frequency",
                    kind: SettingKind::Int {
                        min: 20,
                        max: 5_100,
                        unit: "Hz",
                    },
                    default_value: SettingValue::Int(3_000),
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
                },
                // --- Alarm 1 (CPS) ---
                SettingDescriptor {
                    id: "alarm1_enabled",
                    group: "Alarm 1 (CPS)",
                    label: "Enabled",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(false),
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
                },
                SettingDescriptor {
                    id: "alarm1_led",
                    group: "Alarm 1 (CPS)",
                    label: "Red LED",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(true),
                },
                SettingDescriptor {
                    id: "alarm1_sound",
                    group: "Alarm 1 (CPS)",
                    label: "Buzzer Sound",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(true),
                },
                SettingDescriptor {
                    id: "alarm1_vibro",
                    group: "Alarm 1 (CPS)",
                    label: "Vibration",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(true),
                },
                SettingDescriptor {
                    id: "alarm1_ticks",
                    group: "Alarm 1 (CPS)",
                    label: "Alarm Clicks",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(false),
                },
                SettingDescriptor {
                    id: "test_alarm1",
                    group: "Alarm 1 (CPS)",
                    label: "Test Alarm 1",
                    kind: SettingKind::Action,
                    default_value: SettingValue::Action,
                },
                // --- Alarm 2 (Dose Rate) ---
                SettingDescriptor {
                    id: "alarm2_enabled",
                    group: "Alarm 2 (Dose Rate)",
                    label: "Enabled",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(false),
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
                },
                SettingDescriptor {
                    id: "alarm2_led",
                    group: "Alarm 2 (Dose Rate)",
                    label: "Red LED",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(true),
                },
                SettingDescriptor {
                    id: "alarm2_sound",
                    group: "Alarm 2 (Dose Rate)",
                    label: "Buzzer Sound",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(true),
                },
                SettingDescriptor {
                    id: "alarm2_vibro",
                    group: "Alarm 2 (Dose Rate)",
                    label: "Vibration",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(true),
                },
                SettingDescriptor {
                    id: "alarm2_ticks",
                    group: "Alarm 2 (Dose Rate)",
                    label: "Alarm Clicks",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(false),
                },
                SettingDescriptor {
                    id: "test_alarm2",
                    group: "Alarm 2 (Dose Rate)",
                    label: "Test Alarm 2",
                    kind: SettingKind::Action,
                    default_value: SettingValue::Action,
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
                    default_value: SettingValue::Choice(BleMode::Medium.as_setting_str().to_string()),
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
                },
                SettingDescriptor {
                    id: "reset_dose",
                    group: "Hardware & Power",
                    label: "Reset Accumulated Dose",
                    kind: SettingKind::Action,
                    default_value: SettingValue::Action,
                },
                SettingDescriptor {
                    id: "factory_reset_settings",
                    group: "Hardware & Power",
                    label: "Factory Reset Settings",
                    kind: SettingKind::Action,
                    default_value: SettingValue::Action,
                },
            ],
        }
    }

    async fn on_reconnect(&self) -> Result<(), DeviceError> {
        self.stop_workers();
        self.acquiring.store(true, Ordering::Release);
        self.settings_synced.store(false, Ordering::Release);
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
            let cmd = protocol::build_reset_packet(configured_range);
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
        self.settings_synced.store(false, Ordering::Release);
        if let Err(err) = self
            .send_command(&protocol::build_request_settings_packet())
            .await
        {
            tracing::debug!(
                error = %err,
                "RaySID 1B 01 settings request failed; returning cached settings"
            );
        }
        for _ in 0..10 {
            if self.settings_synced.load(Ordering::Acquire) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        let s = self
            .settings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let mut out = HashMap::with_capacity(28);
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
            "ticks_buzzer".to_string(),
            SettingValue::Bool(s.ticks_buzzer),
        );
        out.insert("ticks_vibro".to_string(), SettingValue::Bool(s.ticks_vibro));
        out.insert(
            "tick_length_us".to_string(),
            SettingValue::Int(i64::from(s.tick_length_50us) * 50),
        );
        out.insert(
            "tick_freq_hz".to_string(),
            SettingValue::Int(i64::from(s.tick_freq_20hz) * 20),
        );
        out.insert(
            "led_flash_ms".to_string(),
            SettingValue::Int(i64::from(s.led_flash_10ms) * 10),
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
        Ok(out)
    }

    async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
        self.check_stream_health()?;
        let acc = self
            .spectrum_acc
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let pkg = WrappedSpectrumPackage {
            y_axis: Array1::from_vec(acc.spectrum.clone()),
            live_time: acc.uptime_secs,
            real_time: Some(acc.uptime_secs),
            calib_coeff: None,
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
        self.set_energy_range(range).await
    }

    async fn start_acquisition(&self) -> Result<(), DeviceError> {
        self.acquiring.store(true, Ordering::Release);
        let workers_running = {
            let rx_ok = self
                .rx_task
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
                .is_some_and(|h| !h.is_finished());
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
