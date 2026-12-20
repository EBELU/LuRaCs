//! [`DeviceDriver`] implementation for `RadiaCode` 101/102/103/110 and `RadiaCode Zero` (`RC-410`) over USB and BLE.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use ndarray::Array1;

use super::protocol::{
    self, BLE_NOTIFY_UUID, BLE_WRITE_UUID, Command, DecodedSpectrum, VirtualString, Vsfr,
};
use crate::device_wrapper_base::{
    ConnectionType, SettingValue, SupportedSetting, WrappedRealTimePackage, WrappedSpectrumPackage,
    WrappedStatusPackage,
};
use crate::devices::DeviceKind;
use crate::driver::{DeviceDriver, DeviceError, DeviceInfo, calibration_poly_schema};
use crate::link::{BleLink, DeviceLink};

const DEFAULT_CHANNELS: usize = 1024;
const DEFAULT_TIMEOUT: Duration = Duration::from_millis(2500);

/// `RadiaCode` device protocol driver.
pub struct RadiacodeDriver {
    link: Arc<dyn DeviceLink>,
    /// Serializes all link transactions and holds the persistent RX buffer for coalesced frames.
    io_lock: tokio::sync::Mutex<Vec<u8>>,
    seq: AtomicU8,
    spec_format_version: AtomicU32,
    spec_format_known: AtomicBool,
    has_spectrum: AtomicBool,
    device_name: String,
    channels: AtomicUsize,
    latest_realtime: Mutex<WrappedRealTimePackage>,
    latest_status: Mutex<WrappedStatusPackage>,
    calib_coeff: Mutex<[f64; 3]>,
}

/// Connects to a `RadiaCode` detector over BLE using an optional hardware address for disambiguation.
///
/// # Errors
///
/// Returns [`DeviceError`] if BLE connection or the initial handshake fails.
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn connect_ble_with_address(
    target_name: impl Into<String>,
    target_address: Option<String>,
) -> Result<RadiacodeDriver, DeviceError> {
    let name_str = target_name.into();
    let driver_name = if name_str.is_empty() {
        target_address.clone().unwrap_or_default()
    } else {
        name_str.clone()
    };
    let link = Arc::new(
        BleLink::with_default_policy(&name_str, BLE_WRITE_UUID, BLE_NOTIFY_UUID)
            .with_target_address(target_address),
    );
    link.connect().await?;
    let driver = RadiacodeDriver::new(link, driver_name);
    driver.on_reconnect().await?;
    Ok(driver)
}

impl RadiacodeDriver {
    /// Returns the shared [`DeviceLink`] owned by this driver.
    #[must_use]
    pub fn link(&self) -> &Arc<dyn DeviceLink> {
        &self.link
    }

    /// Constructs a new `RadiaCode` driver wrapping an active [`DeviceLink`].
    pub fn new(link: Arc<dyn DeviceLink>, name: impl Into<String>) -> Self {
        let device_name = name.into();
        let dosimeter_only = Self::is_dosimeter_only_id(&device_name);
        let initial_channels = if dosimeter_only { 0 } else { DEFAULT_CHANNELS };
        let now = Self::current_timestamp();
        Self {
            link,
            io_lock: tokio::sync::Mutex::new(Vec::new()),
            seq: AtomicU8::new(0),
            spec_format_version: AtomicU32::new(0),
            spec_format_known: AtomicBool::new(false),
            has_spectrum: AtomicBool::new(!dosimeter_only),
            device_name,
            channels: AtomicUsize::new(initial_channels),
            latest_realtime: Mutex::new(WrappedRealTimePackage {
                timestamp: now,
                ..Default::default()
            }),
            latest_status: Mutex::new(WrappedStatusPackage {
                timestamp: now,
                ..Default::default()
            }),
            calib_coeff: Mutex::new([0.0, 1.0, 0.0]),
        }
    }
}

impl RadiacodeDriver {
    fn current_timestamp() -> f64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64()
    }

    fn is_dosimeter_only_id(text: &str) -> bool {
        let lower = text.to_ascii_lowercase();
        lower.contains("radiacode zero") || lower.contains("rc-410") || lower.contains("rczero")
    }
    fn next_seq(&self) -> u8 {
        // NOTE: RadiaCode frame headers carry a 5-bit sequence number (`0..32`) with bit 7 set (`0x80`).
        self.seq.fetch_add(1, Ordering::SeqCst) % 32
    }
    /// Reads the raw configuration text (`VirtualString::Configuration`) from the instrument.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError`] on transport timeout, framing error, or non-1 device retcode.
    pub async fn read_configuration(&self) -> Result<String, DeviceError> {
        let mut rx_buf = self.io_lock.lock().await;
        self.read_configuration_locked(&mut rx_buf).await
    }

    async fn read_configuration_locked(&self, rx_buf: &mut Vec<u8>) -> Result<String, DeviceError> {
        let seq = self.next_seq();
        let bytes = protocol::read_virtual_string_buffered(
            &*self.link,
            rx_buf,
            seq,
            VirtualString::Configuration as u32,
            DEFAULT_TIMEOUT,
        )
        .await?;
        Ok(String::from_utf8_lossy(&bytes).to_string())
    }
    /// Reads the hardware serial number string (`VirtualString::SerialNumber`).
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError`] on transport timeout, framing error, or non-1 device retcode.
    pub async fn read_serial_number(&self) -> Result<String, DeviceError> {
        let mut rx_buf = self.io_lock.lock().await;
        let seq = self.next_seq();
        let bytes = protocol::read_virtual_string_buffered(
            &*self.link,
            &mut rx_buf,
            seq,
            VirtualString::SerialNumber as u32,
            DEFAULT_TIMEOUT,
        )
        .await?;
        drop(rx_buf);
        Ok(String::from_utf8_lossy(&bytes)
            .trim_end_matches('\0')
            .to_string())
    }
}

#[async_trait]
impl DeviceDriver for RadiacodeDriver {
    fn info(&self) -> DeviceInfo {
        let conn_type = if self.link.address_name().starts_with("USB") {
            ConnectionType::Usb
        } else if self.link.address_name().starts_with("BLE") {
            ConnectionType::Ble
        } else {
            ConnectionType::Usb
        };

        let has_spec = self.has_spectrum.load(Ordering::Relaxed);
        let channels = if has_spec {
            self.channels.load(Ordering::Relaxed)
        } else {
            0
        };
        let (supported_settings, settings_schema) = if has_spec {
            (
                vec![SupportedSetting::Calibration],
                vec![calibration_poly_schema(2)],
            )
        } else {
            (Vec::new(), Vec::new())
        };

        DeviceInfo {
            name: self.device_name.clone(),
            model: "RadiaCode".into(),
            kind: DeviceKind::Radiacode,
            channels,
            connection_type: conn_type,
            supported_settings,
            settings_schema,
        }
    }

    async fn on_reconnect(&self) -> Result<(), DeviceError> {
        let mut rx_buf = self.io_lock.lock().await;
        rx_buf.clear();
        self.seq.store(0, Ordering::Relaxed);
        self.spec_format_version.store(0, Ordering::Relaxed);
        self.spec_format_known.store(false, Ordering::Relaxed);
        let dosimeter_by_name = Self::is_dosimeter_only_id(&self.device_name);
        if dosimeter_by_name {
            self.has_spectrum.store(false, Ordering::Relaxed);
            self.channels.store(0, Ordering::Relaxed);
        }
        let now_ts = Self::current_timestamp();
        *self
            .latest_realtime
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = WrappedRealTimePackage {
            timestamp: now_ts,
            ..Default::default()
        };
        *self
            .latest_status
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = WrappedStatusPackage {
            timestamp: now_ts,
            ..Default::default()
        };

        let seq = self.next_seq();
        protocol::execute_transaction_buffered(
            &*self.link,
            &mut rx_buf,
            Command::SetExchange as u16,
            seq,
            &[0x01, 0xff, 0x12, 0xff],
            DEFAULT_TIMEOUT,
        )
        .await?;

        let seq = self.next_seq();
        let now = jiff::ZonedDateTime::now();
        let year_offset = now.year().saturating_sub(2000).clamp(0, 255) as u8;
        let time_payload = [
            now.day() as u8,
            now.month() as u8,
            year_offset,
            0u8,
            now.second() as u8,
            now.minute() as u8,
            now.hour() as u8,
            0u8,
        ];
        protocol::execute_transaction_buffered(
            &*self.link,
            &mut rx_buf,
            Command::SetTime as u16,
            seq,
            &time_payload,
            DEFAULT_TIMEOUT,
        )
        .await?;

        // Match upstream RadiaCode initialization (`device_time(0)`): reset device session timer
        // so `DATA_BUF` timestamp offsets and periodic `RareData` frames synchronize immediately.
        let seq = self.next_seq();
        match protocol::write_vsfr_u32_buffered(
            &*self.link,
            &mut rx_buf,
            seq,
            Vsfr::DeviceTime as u32,
            0,
            DEFAULT_TIMEOUT,
        )
        .await
        {
            Ok(()) => {}
            Err(DeviceError::Link(e)) => return Err(DeviceError::Link(e)),
            Err(e) => {
                tracing::debug!(
                    device = %self.device_name,
                    error = %e,
                    "RadiaCode firmware rejected VSFR::DEVICE_TIME reset; continuing"
                );
            }
        }

        let cfg_res = self.read_configuration_locked(&mut rx_buf).await;
        match cfg_res {
            Ok(cfg) => {
                if Self::is_dosimeter_only_id(&cfg) {
                    self.has_spectrum.store(false, Ordering::Relaxed);
                    self.channels.store(0, Ordering::Relaxed);
                }
                for line in cfg.lines() {
                    let trimmed = line.trim();
                    if let Some(rest) = trimmed.strip_prefix("SpecFormatVersion=")
                        && let Ok(ver) = rest.trim().parse::<u32>()
                    {
                        self.spec_format_version.store(ver, Ordering::Relaxed);
                        self.spec_format_known.store(true, Ordering::Relaxed);
                    } else if let Some(rest) = trimmed.strip_prefix("SpecSize=")
                        && let Ok(size) = rest.trim().parse::<usize>()
                    {
                        if size == 0 {
                            self.has_spectrum.store(false, Ordering::Relaxed);
                            self.channels.store(0, Ordering::Relaxed);
                        } else if size <= protocol::MAX_SPECTRUM_CHANNELS {
                            self.has_spectrum.store(true, Ordering::Relaxed);
                            self.channels.store(size, Ordering::Relaxed);
                        }
                    }
                }
            }
            Err(DeviceError::Link(e)) => {
                tracing::warn!(
                    device = %self.device_name,
                    error = %e,
                    "RadiaCode link error reading configuration during reconnect"
                );
                return Err(DeviceError::Link(e));
            }
            Err(e) => {
                tracing::warn!(
                    device = %self.device_name,
                    error = %e,
                    "RadiaCode failed to read configuration during reconnect; using default SpecFormatVersion"
                );
            }
        }

        // Seed initial detector temperature via `RD_VIRT_SFR_BATCH` (`VSFR::TEMP_degC = 0x8024`)
        // so `read_status()` reports live temperature immediately before the first `RareData` packet.
        let seq = self.next_seq();
        match protocol::read_vsfr_batch_buffered(
            &*self.link,
            &mut rx_buf,
            seq,
            &[Vsfr::TempDegC as u32],
            DEFAULT_TIMEOUT,
        )
        .await
        {
            Ok(vals) => {
                if let Some(Some(raw_bits)) = vals.first() {
                    let temp_c = f64::from(f32::from_bits(*raw_bits));
                    if temp_c.is_finite() && (-60.0..=120.0).contains(&temp_c) {
                        self.latest_status
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .temperature = temp_c;
                    }
                }
            }
            Err(DeviceError::Link(e)) => return Err(DeviceError::Link(e)),
            Err(e) => {
                tracing::debug!(
                    device = %self.device_name,
                    error = %e,
                    "RadiaCode initial VSFR::TEMP_degC read unavailable; awaiting RareData"
                );
            }
        }
        drop(rx_buf);

        Ok(())
    }

    async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
        let data = {
            let mut rx_buf = self.io_lock.lock().await;
            let seq = self.next_seq();
            protocol::read_virtual_string_buffered(
                &*self.link,
                &mut rx_buf,
                seq,
                VirtualString::DataBuf as u32,
                DEFAULT_TIMEOUT,
            )
            .await?
        };

        let now = Self::current_timestamp();
        let (opt_rt, opt_status) = protocol::decode_data_buf(&data, now);

        if let Some(status) = opt_status {
            *self
                .latest_status
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = status;
        }

        opt_rt.map_or_else(
            || {
                Ok(self
                    .latest_realtime
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone())
            },
            |rt| {
                *self
                    .latest_realtime
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = rt.clone();
                Ok(rt)
            },
        )
    }

    async fn read_settings(&self) -> Result<HashMap<String, SettingValue>, DeviceError> {
        if !self.has_spectrum.load(Ordering::Relaxed) {
            return Ok(HashMap::new());
        }
        let coeffs = *self
            .calib_coeff
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut out = HashMap::new();
        out.insert(
            "calibration".to_string(),
            SettingValue::CalibrationPoly(coeffs.to_vec()),
        );
        Ok(out)
    }

    async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
        if !self.has_spectrum.load(Ordering::Relaxed) {
            return Err(DeviceError::NotSupported("spectrum"));
        }

        let data = {
            let mut rx_buf = self.io_lock.lock().await;
            let seq = self.next_seq();
            match protocol::read_virtual_string_buffered(
                &*self.link,
                &mut rx_buf,
                seq,
                VirtualString::Spectrum as u32,
                DEFAULT_TIMEOUT,
            )
            .await
            {
                Ok(bytes) => bytes,
                Err(DeviceError::Hardware(msg)) => {
                    tracing::info!(
                        device = %self.device_name,
                        reason = %msg,
                        "RadiaCode hardware rejected VirtualString::Spectrum; latching dosimeter-only mode"
                    );
                    self.has_spectrum.store(false, Ordering::Relaxed);
                    self.channels.store(0, Ordering::Relaxed);
                    return Err(DeviceError::NotSupported("spectrum"));
                }
                Err(err) => return Err(err),
            }
        };

        let expected_channels = self.channels.load(Ordering::Relaxed);
        let format_ver = self.spec_format_version.load(Ordering::Relaxed);
        let decoded = match protocol::decode_spectrum(&data, format_ver) {
            Ok(dec) if dec.counts.len() == expected_channels => dec,
            primary_res => {
                if !self.spec_format_known.load(Ordering::Relaxed) {
                    let alt_ver = u32::from(format_ver == 0);
                    if let Ok(alt_dec) = protocol::decode_spectrum(&data, alt_ver)
                        && alt_dec.counts.len() == expected_channels
                    {
                        self.spec_format_version.store(alt_ver, Ordering::Relaxed);
                        self.spec_format_known.store(true, Ordering::Relaxed);
                        alt_dec
                    } else {
                        match primary_res {
                            Ok(dec) => dec,
                            Err(err) => return Err(err),
                        }
                    }
                } else {
                    match primary_res {
                        Ok(dec) => dec,
                        Err(err) => return Err(err),
                    }
                }
            }
        };

        let DecodedSpectrum {
            duration_secs,
            a0,
            a1,
            a2,
            counts,
        } = decoded;

        if counts.len() != expected_channels {
            return Err(DeviceError::Protocol(format!(
                "spectrum channel count mismatch: expected {expected_channels}, got {}",
                counts.len()
            )));
        }

        // Update polynomial calibration coefficients in [a2, a1, a0] order
        // (descending order used by SpectrumManager polynomial evaluation)
        let calib_opt = if a0.is_finite() && a1.is_finite() && a2.is_finite() {
            let calib = [f64::from(a2), f64::from(a1), f64::from(a0)];
            *self
                .calib_coeff
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = calib;
            Some(calib.to_vec())
        } else {
            None
        };

        let now = Self::current_timestamp();
        let pkg = WrappedSpectrumPackage {
            y_axis: Array1::from_vec(counts.into_iter().map(f64::from).collect()),
            live_time: f64::from(duration_secs),
            real_time: Some(f64::from(duration_secs)),
            calib_coeff: calib_opt,
            timestamp: now,
        };

        Ok(pkg)
    }

    async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
        Ok(self
            .latest_status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone())
    }

    async fn reset_spectrum(&self) -> Result<(), DeviceError> {
        if !self.has_spectrum.load(Ordering::Relaxed) {
            return Ok(());
        }
        let mut rx_buf = self.io_lock.lock().await;
        let seq = self.next_seq();
        protocol::write_virtual_string_buffered(
            &*self.link,
            &mut rx_buf,
            seq,
            VirtualString::Spectrum as u32,
            &[],
            DEFAULT_TIMEOUT,
        )
        .await
    }

    async fn set_calibration(&self, coeffs: &[f64]) -> Result<(), DeviceError> {
        if !self.has_spectrum.load(Ordering::Relaxed) {
            return Err(DeviceError::NotSupported("calibration write"));
        }
        if coeffs.len() != 3 {
            return Err(DeviceError::Protocol(format!(
                "expected 3 calibration coefficients, got {}",
                coeffs.len()
            )));
        }
        if !coeffs.iter().all(|c| c.is_finite()) {
            return Err(DeviceError::Protocol(
                "calibration coefficients must be finite".into(),
            ));
        }

        // GUI / SpectrumManager supplies descending polynomial [a2, a1, a0].
        // RadiaCode hardware registers expect ascending order [a0, a1, a2].
        let a0 = coeffs[2] as f32;
        let a1 = coeffs[1] as f32;
        let a2 = coeffs[0] as f32;
        if !(a0.is_finite() && a1.is_finite() && a2.is_finite()) {
            return Err(DeviceError::Protocol(
                "calibration coefficients exceed f32 finite range".into(),
            ));
        }

        let mut data = Vec::with_capacity(12);
        data.extend_from_slice(&a0.to_le_bytes());
        data.extend_from_slice(&a1.to_le_bytes());
        data.extend_from_slice(&a2.to_le_bytes());

        {
            let mut rx_buf = self.io_lock.lock().await;
            let seq = self.next_seq();
            protocol::write_virtual_string_buffered(
                &*self.link,
                &mut rx_buf,
                seq,
                VirtualString::EnergyCalib as u32,
                &data,
                DEFAULT_TIMEOUT,
            )
            .await?;
        }

        *self
            .calib_coeff
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = [coeffs[0], coeffs[1], coeffs[2]];

        Ok(())
    }
}
