//! [`DeviceDriver`] implementation for the `RaySID` BLE gamma spectrometer.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use ndarray::Array1;
use tokio::task::JoinHandle;

use super::protocol::{self, EnergyRange, NUM_CHANNELS, SpectrumAccumulator};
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
    energy_range: Mutex<EnergyRange>,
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
    process_rx_buffer_filtered(buf, true, rt_cache, status_cache, spec_acc);
}

fn process_rx_buffer_filtered(
    buf: &mut Vec<u8>,
    acquiring: bool,
    rt_cache: &Mutex<WrappedRealTimePackage>,
    status_cache: &Mutex<WrappedStatusPackage>,
    spec_acc: &Mutex<SpectrumAccumulator>,
) {
    while buf.len() >= 2 {
        let pkt_type = buf[1];
        if !matches!(pkt_type, 0x01 | 0x02 | 0x03 | 0x06 | 0x17 | 0x30..=0x32) {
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
            0x03 | 0x06 => {
                // Known keepalive/ack packets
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
            energy_range: Mutex::new(EnergyRange::Mid),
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
        *self
            .energy_range
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = range;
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
                let Some(range) = EnergyRange::from_setting_str(&choice) else {
                    return Err(DeviceError::Protocol(format!(
                        "unknown energy_range choice: {choice}"
                    )));
                };
                self.set_energy_range(range).await
            }
            _ => Err(DeviceError::NotSupported("unknown or incompatible setting")),
        }
    }

    fn info(&self) -> DeviceInfo {
        DeviceInfo {
            name: self.device_name.clone(),
            model: "RaySID".into(),
            kind: DeviceKind::Raysid,
            channels: NUM_CHANNELS,
            connection_type: ConnectionType::Ble,
            supported_settings: Vec::new(),
            settings_schema: vec![SettingDescriptor {
                id: "energy_range",
                group: "Acquisition",
                label: "Energy Range",
                kind: SettingKind::Choice {
                    options: vec![
                        "Low (25-1000 keV)".to_string(),
                        "Mid (30-2000 keV)".to_string(),
                        "High (40-3500 keV)".to_string(),
                    ],
                },
                default_value: SettingValue::Choice("Mid (30-2000 keV)".to_string()),
            }],
        }
    }

    async fn on_reconnect(&self) -> Result<(), DeviceError> {
        self.stop_workers();
        self.acquiring.store(true, Ordering::Release);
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
        let configured_range = *self
            .energy_range
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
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
        let range = *self
            .energy_range
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut out = HashMap::new();
        out.insert(
            "energy_range".to_string(),
            SettingValue::Choice(range.as_setting_str().to_string()),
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
        let range = *self
            .energy_range
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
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
