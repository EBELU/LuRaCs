//! [`DeviceDriver`] implementation for `RadiaCode` 101/102/103/110 and `RadiaCode Zero` (`RC-410`) over USB and BLE.

mod numeric;
mod settings;
mod vsfr;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use ndarray::Array1;

pub(super) use numeric::f64_to_f32;
use settings::{build_settings_schema, populate_vsfr_settings_map};
use vsfr::{
    IDX_DISP_BRT, IDX_LEDS_ON, IDX_SOUND_CTRL, IDX_SOUND_ON, IDX_USE_NSV_H, IDX_VIBRO_CTRL,
    IDX_VIBRO_ON, PROBED_VSFRS,
};

use super::protocol::{
    self, BLE_NOTIFY_UUID, BLE_WRITE_UUID, Command, DecodedSpectrum, VirtualString, Vsfr,
    ctrl_flags,
};
use crate::device_wrapper_base::{
    ConnectionType, SettingValue, SupportedSetting, WrappedRealTimePackage, WrappedSpectrumPackage,
    WrappedStatusPackage,
};
use crate::devices::DeviceKind;
use crate::driver::{DeviceDriver, DeviceError, DeviceInfo, apply_standard_setting};
use crate::link::{BleLink, DeviceLink};

const DEFAULT_CHANNELS: usize = 1024;
const DEFAULT_TIMEOUT: Duration = Duration::from_millis(2500);

/// `RadiaCode` device protocol driver.
pub struct RadiacodeDriver {
    calib_coeff: Mutex<Option<[f64; 3]>>,
    channels: AtomicUsize,
    device_name: String,
    has_spectrum: AtomicBool,
    io_lock: tokio::sync::Mutex<Vec<u8>>,
    latest_realtime: Mutex<WrappedRealTimePackage>,
    latest_status: Mutex<WrappedStatusPackage>,
    link: Arc<dyn DeviceLink>,
    seq: AtomicU8,
    spec_format_known: AtomicBool,
    spec_format_version: AtomicU32,
    vsfr_cache: Mutex<[Option<u32>; PROBED_VSFRS.len()]>,
    vsfr_valid_mask: AtomicU32,
}

impl RadiacodeDriver {
    fn apply_configuration_text(&self, cfg: &str) {
        if Self::is_dosimeter_only_id(&self.device_name) {
            // Device name already latched dosimeter-only mode.
        }
        if Self::is_dosimeter_only_id(cfg) {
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

    /// Returns the shared [`DeviceLink`] owned by this driver.
    #[must_use]
    pub fn link(&self) -> &Arc<dyn DeviceLink> {
        &self.link
    }

    /// Constructs a new `RadiaCode` driver wrapping an active [`DeviceLink`].
    pub fn new<S: Into<String>>(link: Arc<dyn DeviceLink>, name: S) -> Self {
        let device_name = name.into();
        let dosimeter_only = Self::is_dosimeter_only_id(&device_name);
        let initial_channels = if dosimeter_only { 0 } else { DEFAULT_CHANNELS };
        let now = Self::current_timestamp();
        Self {
            calib_coeff: Mutex::new(None),
            channels: AtomicUsize::new(initial_channels),
            device_name,
            has_spectrum: AtomicBool::new(!dosimeter_only),
            io_lock: tokio::sync::Mutex::new(Vec::new()),
            latest_realtime: Mutex::new(WrappedRealTimePackage {
                timestamp: now,
                ..Default::default()
            }),
            latest_status: Mutex::new(WrappedStatusPackage {
                timestamp: now,
                ..Default::default()
            }),
            link,
            seq: AtomicU8::new(0),
            spec_format_known: AtomicBool::new(false),
            spec_format_version: AtomicU32::new(0),
            vsfr_cache: Mutex::new([None; PROBED_VSFRS.len()]),
            vsfr_valid_mask: AtomicU32::new(0),
        }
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
        Ok(String::from_utf8_lossy(&bytes).into_owned())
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
            .to_owned())
    }

    async fn send_reconnect_handshake_locked(
        &self,
        rx_buf: &mut Vec<u8>,
    ) -> Result<(), DeviceError> {
        let seq_exch = self.next_seq();
        protocol::execute_transaction_buffered(
            &*self.link,
            rx_buf,
            Command::SetExchange as u16,
            seq_exch,
            &[0x01, 0xff, 0x12, 0xff],
            DEFAULT_TIMEOUT,
        )
        .await?;

        let seq_time = self.next_seq();
        let now = jiff::ZonedDateTime::now();
        let year_offset = u8::try_from(now.year().saturating_sub(2000).clamp(0, 255)).unwrap_or(0);
        let time_payload = [
            now.day().cast_unsigned(),
            now.month().cast_unsigned(),
            year_offset,
            0_u8,
            now.second().cast_unsigned(),
            now.minute().cast_unsigned(),
            now.hour().cast_unsigned(),
            0_u8,
        ];
        protocol::execute_transaction_buffered(
            &*self.link,
            rx_buf,
            Command::SetTime as u16,
            seq_time,
            &time_payload,
            DEFAULT_TIMEOUT,
        )
        .await?;

        // Match upstream RadiaCode initialization (`device_time(0)`): reset device session timer
        // so `DATA_BUF` timestamp offsets and periodic `RareData` frames synchronize immediately.
        let seq_dev_time = self.next_seq();
        match protocol::write_vsfr_u32_buffered(
            &*self.link,
            rx_buf,
            seq_dev_time,
            Vsfr::DeviceTime as u32,
            0,
            DEFAULT_TIMEOUT,
        )
        .await
        {
            Ok(()) => {}
            Err(DeviceError::Link(err)) => return Err(DeviceError::Link(err)),
            Err(err) => {
                tracing::debug!(
                    device = %self.device_name,
                    error = %err,
                    "RadiaCode firmware rejected VSFR::DEVICE_TIME reset; continuing"
                );
            }
        }
        Ok(())
    }
}

#[async_trait]
impl DeviceDriver for RadiacodeDriver {
    async fn apply_setting(&self, id: &str, value: SettingValue) -> Result<(), DeviceError> {
        match (id, value) {
            ("sound_on", SettingValue::Bool(on)) => {
                self.write_vsfr_u32(Vsfr::SoundOn, u32::from(on), Some(IDX_SOUND_ON))
                    .await
            }
            ("sound_clicks", SettingValue::Bool(on)) => {
                self.update_ctrl_bits(Vsfr::SoundCtrl, IDX_SOUND_CTRL, ctrl_flags::CLICKS, on, 0)
                    .await
            }
            ("sound_buttons", SettingValue::Bool(on)) => {
                self.update_ctrl_bits(Vsfr::SoundCtrl, IDX_SOUND_CTRL, ctrl_flags::BUTTONS, on, 0)
                    .await
            }
            ("sound_alarms", SettingValue::Bool(on)) => {
                self.update_ctrl_bits(Vsfr::SoundCtrl, IDX_SOUND_CTRL, ctrl_flags::ALARMS, on, 0)
                    .await
            }
            ("vibro_on", SettingValue::Bool(on)) => {
                self.write_vsfr_u32(Vsfr::VibroOn, u32::from(on), Some(IDX_VIBRO_ON))
                    .await
            }
            ("vibro_buttons", SettingValue::Bool(on)) => {
                self.update_ctrl_bits(
                    Vsfr::VibroCtrl,
                    IDX_VIBRO_CTRL,
                    ctrl_flags::BUTTONS,
                    on,
                    ctrl_flags::CLICKS,
                )
                .await
            }
            ("vibro_alarms", SettingValue::Bool(on)) => {
                self.update_ctrl_bits(
                    Vsfr::VibroCtrl,
                    IDX_VIBRO_CTRL,
                    ctrl_flags::ALARMS,
                    on,
                    ctrl_flags::CLICKS,
                )
                .await
            }
            ("leds_on", SettingValue::Bool(on)) => {
                self.write_vsfr_u32(Vsfr::LedsOn, u32::from(on), Some(IDX_LEDS_ON))
                    .await
            }
            ("use_nsv_h", SettingValue::Bool(on)) => {
                self.write_vsfr_u32(Vsfr::UseNsvH, u32::from(on), Some(IDX_USE_NSV_H))
                    .await
            }
            ("display_brightness", SettingValue::Int(brt)) => {
                let raw = u32::try_from(brt)
                    .ok()
                    .filter(|&val| val <= 9)
                    .ok_or_else(|| {
                        DeviceError::Protocol(format!(
                            "RadiaCode display_brightness {brt} out of range 0..=9"
                        ))
                    })?;
                self.write_vsfr_u32(Vsfr::DispBrt, raw, Some(IDX_DISP_BRT))
                    .await
            }
            (
                "display_off_time" | "display_direction" | "device_language" | "dose_units"
                | "count_rate_units",
                SettingValue::Choice(choice),
            ) => self.apply_vsfr_choice_setting(id, &choice).await,
            (
                "alarm_dr_l1_usv_h" | "alarm_dr_l2_usv_h" | "alarm_dose_l1_usv"
                | "alarm_dose_l2_usv" | "alarm_cr_l1_cps" | "alarm_cr_l2_cps",
                SettingValue::Float(val),
            ) => self.apply_vsfr_float_setting(id, val).await,
            ("locate_beep", SettingValue::Action) => {
                self.write_vsfr_u32(Vsfr::PlaySignal, 1, None).await
            }
            ("reset_dose", SettingValue::Action) => {
                let mut rx_buf = self.io_lock.lock().await;
                let seq = self.next_seq();
                protocol::write_vsfr_raw_buffered(
                    &*self.link,
                    &mut rx_buf,
                    seq,
                    Vsfr::DoseReset as u32,
                    &[],
                    DEFAULT_TIMEOUT,
                )
                .await
            }
            ("power_off", SettingValue::Action) => {
                self.write_vsfr_u32(Vsfr::DeviceOn, 0, None).await
            }
            (other_id, other_val) => apply_standard_setting(self, other_id, other_val).await,
        }
    }

    fn info(&self) -> DeviceInfo {
        let conn_type = if self.link.address_name().starts_with("BLE") {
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
        let mask = self.vsfr_valid_mask.load(Ordering::Relaxed);
        let supported_settings = if has_spec {
            vec![SupportedSetting::Calibration]
        } else {
            Vec::new()
        };
        let settings_schema = build_settings_schema(has_spec, mask);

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
        self.vsfr_valid_mask.store(0, Ordering::Relaxed);
        *self
            .vsfr_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = [None; PROBED_VSFRS.len()];
        *self
            .calib_coeff
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        if Self::is_dosimeter_only_id(&self.device_name) {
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

        self.send_reconnect_handshake_locked(&mut rx_buf).await?;

        match self.read_configuration_locked(&mut rx_buf).await {
            Ok(cfg) => self.apply_configuration_text(&cfg),
            Err(DeviceError::Link(err)) => {
                tracing::warn!(
                    device = %self.device_name,
                    error = %err,
                    "RadiaCode link error reading configuration during reconnect"
                );
                return Err(DeviceError::Link(err));
            }
            Err(err) => {
                tracing::warn!(
                    device = %self.device_name,
                    error = %err,
                    "RadiaCode failed to read configuration during reconnect; using default SpecFormatVersion"
                );
            }
        }

        // Probe supported control VSFRs and seed initial detector temperature (`VSFR::TEMP_degC = 0x8024`)
        // in one `RD_VIRT_SFR_BATCH` (`0x082A`) transaction so `read_status()` and `info().settings_schema`
        // reflect exact hardware capabilities immediately upon connect.
        let _probed = self.refresh_probed_vsfrs_locked(&mut rx_buf).await?;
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
                Ok(*self
                    .latest_realtime
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner))
            },
            |rt| {
                *self
                    .latest_realtime
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = rt;
                Ok(rt)
            },
        )
    }

    async fn read_settings(&self) -> Result<HashMap<String, SettingValue>, DeviceError> {
        // Refresh probed VSFR registers whenever at least one VSFR responded during handshake,
        // or if the device is a dosimeter-only model (whose only settings live in VSFRs).
        let should_probe = self.vsfr_valid_mask.load(Ordering::Relaxed) != 0
            || !self.has_spectrum.load(Ordering::Relaxed);
        if should_probe {
            let mut rx_buf = self.io_lock.lock().await;
            let _probed = self.refresh_probed_vsfrs_locked(&mut rx_buf).await?;
            drop(rx_buf);
        }

        let cache = *self
            .vsfr_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut out = HashMap::new();
        populate_vsfr_settings_map(&cache, &mut out);

        if self.has_spectrum.load(Ordering::Relaxed)
            && let Some(coeffs) = *self
                .calib_coeff
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
        {
            out.insert(
                "calibration".to_owned(),
                SettingValue::CalibrationPoly(coeffs.to_vec()),
            );
        }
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
                if self.spec_format_known.load(Ordering::Relaxed) {
                    primary_res?
                } else {
                    let alt_ver = u32::from(format_ver == 0);
                    if let Ok(alt_dec) = protocol::decode_spectrum(&data, alt_ver)
                        && alt_dec.counts.len() == expected_channels
                    {
                        self.spec_format_version.store(alt_ver, Ordering::Relaxed);
                        self.spec_format_known.store(true, Ordering::Relaxed);
                        alt_dec
                    } else {
                        primary_res?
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
        let calib_opt = (a0.is_finite() && a1.is_finite() && a2.is_finite()).then(|| {
            let calib = [f64::from(a2), f64::from(a1), f64::from(a0)];
            *self
                .calib_coeff
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(calib);
            calib.to_vec()
        });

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
        Ok(*self
            .latest_status
            .lock()
            .unwrap_or_else(PoisonError::into_inner))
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
        let [coeff_2, coeff_1, coeff_0]: [f64; 3] = coeffs.try_into().map_err(|err| {
            DeviceError::Protocol(format!(
                "expected 3 calibration coefficients, got {} ({err})",
                coeffs.len()
            ))
        })?;
        if !(coeff_2.is_finite() && coeff_1.is_finite() && coeff_0.is_finite()) {
            return Err(DeviceError::Protocol(
                "calibration coefficients must be finite".into(),
            ));
        }

        // GUI / SpectrumManager supplies descending polynomial [a2, a1, a0].
        // RadiaCode hardware registers expect ascending order [a0, a1, a2].
        let a0 = f64_to_f32(coeff_0);
        let a1 = f64_to_f32(coeff_1);
        let a2 = f64_to_f32(coeff_2);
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
            .unwrap_or_else(PoisonError::into_inner) =
            Some([f64::from(a2), f64::from(a1), f64::from(a0)]);

        Ok(())
    }
}

impl std::fmt::Debug for RadiacodeDriver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RadiacodeDriver")
            .field("device_name", &self.device_name)
            .field("channels", &self.channels.load(Ordering::Relaxed))
            .field("has_spectrum", &self.has_spectrum.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

/// Connects to a `RadiaCode` detector over BLE using an optional hardware address for disambiguation.
///
/// # Errors
///
/// Returns [`DeviceError`] if BLE connection or the initial handshake fails.
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn connect_ble_with_address<S: Into<String>>(
    target_name: S,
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
