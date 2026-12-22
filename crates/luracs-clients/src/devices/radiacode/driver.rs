//! [`DeviceDriver`] implementation for `RadiaCode` 101/102/103/110 and `RadiaCode Zero` (`RC-410`) over USB and BLE.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use ndarray::Array1;

use super::protocol::{
    self, BLE_NOTIFY_UUID, BLE_WRITE_UUID, Command, DecodedSpectrum, VirtualString, Vsfr,
    ctrl_flags,
};
use crate::device_wrapper_base::{
    ConnectionType, SettingDescriptor, SettingKind, SettingValue, SupportedSetting,
    WrappedRealTimePackage, WrappedSpectrumPackage, WrappedStatusPackage,
};
use crate::devices::DeviceKind;
use crate::driver::{
    DeviceDriver, DeviceError, DeviceInfo, apply_standard_setting, calibration_poly_schema,
};
use crate::link::{BleLink, DeviceLink};

const DEFAULT_CHANNELS: usize = 1024;
const DEFAULT_TIMEOUT: Duration = Duration::from_millis(2500);

/// Ordered list of readable user-facing `VSFR` registers probed in a single
/// `RD_VIRT_SFR_BATCH` (`0x082A`) transaction.
///
/// Bit `i` in `vsfr_valid_mask` corresponds to `PROBED_VSFRS[i]`.
/// Internal factory/transient registers (`SOUND_VOL` `0x0521` piezo drive trim,
/// `DISP_BACKLT_ON` `0x0516` instantaneous lamp state) are intentionally excluded.
const PROBED_VSFRS: [u32; 19] = [
    Vsfr::TempDegC as u32,    // 0
    Vsfr::SoundOn as u32,     // 1
    Vsfr::SoundCtrl as u32,   // 2
    Vsfr::VibroOn as u32,     // 3
    Vsfr::VibroCtrl as u32,   // 4
    Vsfr::LedsOn as u32,      // 5
    Vsfr::DispBrt as u32,     // 6
    Vsfr::DispOffTime as u32, // 7
    Vsfr::DispDir as u32,     // 8
    Vsfr::DeviceLang as u32,  // 9
    Vsfr::DsUnits as u32,     // 10
    Vsfr::CrUnits as u32,     // 11
    Vsfr::UseNsvH as u32,     // 12
    Vsfr::DrLev1UrH as u32,   // 13
    Vsfr::DrLev2UrH as u32,   // 14
    Vsfr::DsLev1Ur as u32,    // 15
    Vsfr::DsLev2Ur as u32,    // 16
    Vsfr::CrLev1Cp10s as u32, // 17
    Vsfr::CrLev2Cp10s as u32, // 18
];

const IDX_TEMP_DEGC: usize = 0;
const IDX_SOUND_ON: usize = 1;
const IDX_SOUND_CTRL: usize = 2;
const IDX_VIBRO_ON: usize = 3;
const IDX_VIBRO_CTRL: usize = 4;
const IDX_LEDS_ON: usize = 5;
const IDX_DISP_BRT: usize = 6;
const IDX_DISP_OFF_TIME: usize = 7;
const IDX_DISP_DIR: usize = 8;
const IDX_DEVICE_LANG: usize = 9;
const IDX_DS_UNITS: usize = 10;
const IDX_CR_UNITS: usize = 11;
const IDX_USE_NSV_H: usize = 12;
const IDX_DR_LEV1: usize = 13;
const IDX_DR_LEV2: usize = 14;
const IDX_DS_LEV1: usize = 15;
const IDX_DS_LEV2: usize = 16;
const IDX_CR_LEV1: usize = 17;
const IDX_CR_LEV2: usize = 18;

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

    async fn apply_vsfr_choice_setting(&self, id: &str, choice: &str) -> Result<(), DeviceError> {
        match id {
            "display_off_time" => {
                let raw = Self::encode_disp_off_time(choice)?;
                self.write_vsfr_u32(Vsfr::DispOffTime, raw, Some(IDX_DISP_OFF_TIME))
                    .await
            }
            "display_direction" => {
                let raw = Self::encode_disp_dir(choice)?;
                self.write_vsfr_u32(Vsfr::DispDir, raw, Some(IDX_DISP_DIR))
                    .await
            }
            "device_language" => {
                let raw = Self::encode_device_lang(choice)?;
                self.write_device_language(raw).await
            }
            "dose_units" => {
                let sv_flag = match choice {
                    "Sv" => 1_u32,
                    "R" => 0_u32,
                    other => {
                        return Err(DeviceError::Protocol(format!(
                            "invalid RadiaCode dose_units {other:?}"
                        )));
                    }
                };
                self.write_vsfr_u32(Vsfr::DsUnits, sv_flag, Some(IDX_DS_UNITS))
                    .await
            }
            "count_rate_units" => {
                let cpm_flag = match choice {
                    "CPS" => 0_u32,
                    "CPM" => 1_u32,
                    other => {
                        return Err(DeviceError::Protocol(format!(
                            "invalid RadiaCode count_rate_units {other:?}"
                        )));
                    }
                };
                self.write_vsfr_u32(Vsfr::CrUnits, cpm_flag, Some(IDX_CR_UNITS))
                    .await
            }
            _ => Err(DeviceError::NotSupported("unknown choice setting")),
        }
    }

    async fn apply_vsfr_float_setting(&self, id: &str, val: f64) -> Result<(), DeviceError> {
        let (vsfr, idx, scale) = match id {
            "alarm_dr_l1_usv_h" => (Vsfr::DrLev1UrH, IDX_DR_LEV1, 100.0_f64),
            "alarm_dr_l2_usv_h" => (Vsfr::DrLev2UrH, IDX_DR_LEV2, 100.0_f64),
            "alarm_dose_l1_usv" => (Vsfr::DsLev1Ur, IDX_DS_LEV1, 100.0_f64),
            "alarm_dose_l2_usv" => (Vsfr::DsLev2Ur, IDX_DS_LEV2, 100.0_f64),
            "alarm_cr_l1_cps" => (Vsfr::CrLev1Cp10s, IDX_CR_LEV1, 10.0_f64),
            "alarm_cr_l2_cps" => (Vsfr::CrLev2Cp10s, IDX_CR_LEV2, 10.0_f64),
            _ => return Err(DeviceError::NotSupported("unknown float setting")),
        };
        let raw = encode_scaled_u32(val, scale, id)?;
        self.write_vsfr_u32(vsfr, raw, Some(idx)).await
    }

    fn build_settings_schema(has_spec: bool, mask: u32) -> Vec<SettingDescriptor> {
        let mut schema = Vec::new();
        push_audio_haptics_schema(mask, &mut schema);
        push_display_schema(mask, &mut schema);
        push_alarms_units_schema(mask, &mut schema);

        // One-shot hardware actions (exposed whenever control VSFRs are active on the device)
        if (mask & !1) != 0 {
            schema.push(SettingDescriptor {
                id: "locate_beep",
                group: "Device Actions",
                label: "Find Device (Beep / Vibrate)",
                kind: SettingKind::Action,
                default_value: SettingValue::Action,
                live_apply: false,
            });
            schema.push(SettingDescriptor {
                id: "reset_dose",
                group: "Device Actions",
                label: "Reset Accumulated Dose",
                kind: SettingKind::Action,
                default_value: SettingValue::Action,
                live_apply: false,
            });
            schema.push(SettingDescriptor {
                id: "power_off",
                group: "Device Actions",
                label: "Power Off Detector",
                kind: SettingKind::Action,
                default_value: SettingValue::Action,
                live_apply: false,
            });
        }

        if has_spec {
            schema.push(calibration_poly_schema(2));
        }

        schema
    }

    fn current_timestamp() -> f64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64()
    }

    const fn decode_device_lang(raw: u32) -> &'static str {
        if Self::extract_subword(raw, 8, 1) == 0 {
            "Russian"
        } else {
            "English"
        }
    }

    const fn decode_disp_dir(raw: u32) -> &'static str {
        match Self::extract_subword(raw, 8, 2) {
            1 => "Right",
            2 => "Left",
            _ => "Auto",
        }
    }

    const fn decode_disp_off_time(raw: u32) -> &'static str {
        match raw {
            0 => "5 s",
            1 => "10 s",
            2 => "15 s",
            _ => "30 s",
        }
    }

    fn encode_device_lang(label: &str) -> Result<u32, DeviceError> {
        match label {
            "Russian" => Ok(0),
            "English" => Ok(1),
            other => Err(DeviceError::Protocol(format!(
                "invalid RadiaCode device language {other:?}"
            ))),
        }
    }

    fn encode_disp_dir(label: &str) -> Result<u32, DeviceError> {
        match label {
            "Auto" => Ok(0),
            "Right" => Ok(1),
            "Left" => Ok(2),
            other => Err(DeviceError::Protocol(format!(
                "invalid RadiaCode display orientation {other:?}"
            ))),
        }
    }

    fn encode_disp_off_time(label: &str) -> Result<u32, DeviceError> {
        match label {
            "5 s" => Ok(0),
            "10 s" => Ok(1),
            "15 s" => Ok(2),
            "30 s" => Ok(3),
            other => Err(DeviceError::Protocol(format!(
                "invalid RadiaCode display auto-off timeout {other:?}"
            ))),
        }
    }

    /// Extracts an 8-bit or 16-bit subword from a 32-bit `RD_VIRT_SFR_BATCH` register word.
    ///
    /// Depending on firmware revision, sub-32-bit `VSFR` values are packed in either the low bits
    /// (`0x0000_00XX` / `0x0000_XXXX`) or the high bits (`0xXX00_0000` / `0xXXXX_0000`).
    /// Only falls back to the high bits when all lower bits are zero AND the high value is within
    /// `max_valid`, preventing uninitialized upper-byte firmware garbage from turning `0` (OFF)
    /// into a non-zero (ON) value on readback.
    const fn extract_subword(raw: u32, bits: u32, max_valid: u32) -> u32 {
        let low_mask = (1_u32 << bits).wrapping_sub(1);
        let low = raw & low_mask;
        let shift = 32_u32.saturating_sub(bits);
        let lower_mask = (1_u32 << shift).wrapping_sub(1);
        let high = raw >> shift;
        if (raw & lower_mask) == 0 && high != 0 && high <= max_valid {
            high
        } else {
            low
        }
    }

    const fn extract_vibro_ctrl(raw: u32) -> u32 {
        let low16 = raw & 0xFFFF;
        if low16 != 0 {
            low16
        } else if raw.trailing_zeros() >= 24 && (raw >> 24) != 0 {
            raw >> 24
        } else if raw.trailing_zeros() >= 16 && ((raw >> 16) & !0xFF) == 0 {
            (raw >> 16) & 0xFF
        } else {
            0
        }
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

    const fn normalize_probed_vsfr(idx: usize, raw: u32) -> u32 {
        match idx {
            IDX_SOUND_CTRL => Self::extract_subword(raw, 16, 0xFF),
            IDX_VIBRO_CTRL => Self::extract_vibro_ctrl(raw),
            IDX_SOUND_ON | IDX_VIBRO_ON | IDX_LEDS_ON | IDX_DEVICE_LANG | IDX_DS_UNITS
            | IDX_CR_UNITS | IDX_USE_NSV_H => Self::extract_subword(raw, 8, 1),
            IDX_DISP_DIR => Self::extract_subword(raw, 8, 2),
            IDX_DISP_OFF_TIME => Self::extract_subword(raw, 8, 3),
            IDX_DISP_BRT => Self::extract_subword(raw, 8, 9),
            _ => raw,
        }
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

    async fn read_single_u8_vsfr_locked(
        &self,
        rx_buf: &mut Vec<u8>,
        vsfr: Vsfr,
    ) -> Result<Option<u32>, DeviceError> {
        let seq = self.next_seq();
        let vals = protocol::read_vsfr_batch_buffered(
            &*self.link,
            rx_buf,
            seq,
            &[vsfr as u32],
            DEFAULT_TIMEOUT,
        )
        .await?;
        Ok(vals
            .first()
            .copied()
            .flatten()
            .map(|raw| Self::extract_subword(raw, 8, 1)))
    }

    async fn refresh_probed_vsfrs_locked(&self, rx_buf: &mut Vec<u8>) -> Result<bool, DeviceError> {
        let known_mask = self.vsfr_valid_mask.load(Ordering::Relaxed);
        let (indices, ids, replace_mask): (Vec<usize>, Vec<u32>, bool) = if known_mask == 0 {
            (
                (0..PROBED_VSFRS.len()).collect(),
                PROBED_VSFRS.to_vec(),
                true,
            )
        } else {
            let mut idxs = Vec::with_capacity(PROBED_VSFRS.len());
            let mut req_ids = Vec::with_capacity(PROBED_VSFRS.len());
            for (idx, &id) in PROBED_VSFRS.iter().enumerate() {
                if ((known_mask >> idx) & 1) != 0 {
                    idxs.push(idx);
                    req_ids.push(id);
                }
            }
            (idxs, req_ids, false)
        };

        let seq = self.next_seq();
        match protocol::read_vsfr_batch_buffered(&*self.link, rx_buf, seq, &ids, DEFAULT_TIMEOUT)
            .await
        {
            Ok(vals) => {
                self.store_probed_vsfrs(&indices, &vals, replace_mask);
                Ok(true)
            }
            Err(DeviceError::Link(err)) => Err(DeviceError::Link(err)),
            Err(err) => {
                tracing::debug!(
                    device = %self.device_name,
                    error = %err,
                    "RadiaCode VSFR batch read unavailable"
                );
                Ok(false)
            }
        }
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

    fn set_cached_vsfr(&self, idx: usize, val: u32) {
        if let Some(slot) = self
            .vsfr_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(idx)
        {
            *slot = Some(val);
        }
    }

    fn store_probed_vsfrs(&self, indices: &[usize], vals: &[Option<u32>], replace_mask: bool) {
        let mut mask = if replace_mask {
            0_u32
        } else {
            self.vsfr_valid_mask.load(Ordering::Relaxed)
        };
        let mut temp_bits: Option<u32> = None;
        let mut cache = self
            .vsfr_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if replace_mask {
            *cache = [None; PROBED_VSFRS.len()];
        }
        for (&idx, &opt) in indices.iter().zip(vals.iter()) {
            let Some(slot) = cache.get_mut(idx) else {
                continue;
            };
            let normalized = opt.map(|raw| Self::normalize_probed_vsfr(idx, raw));
            if let Some(norm) = normalized {
                *slot = Some(norm);
                mask |= 1_u32 << idx;
                if idx == IDX_TEMP_DEGC {
                    temp_bits = Some(norm);
                }
            } else if replace_mask {
                *slot = None;
            }
        }
        drop(cache);
        self.vsfr_valid_mask.store(mask, Ordering::Relaxed);

        if let Some(raw_bits) = temp_bits {
            let temp_c = f64::from(f32::from_bits(raw_bits));
            if temp_c.is_finite() && (-60.0_f64..=120.0_f64).contains(&temp_c) {
                self.latest_status
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .temperature = temp_c;
            }
        }
    }

    async fn update_ctrl_bits(
        &self,
        vsfr: Vsfr,
        cache_idx: usize,
        bits: u32,
        enable: bool,
        forbid_mask: u32,
    ) -> Result<(), DeviceError> {
        let mut rx_buf = self.io_lock.lock().await;
        let cached = self
            .vsfr_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(cache_idx)
            .copied()
            .flatten();
        let current = if let Some(val) = cached {
            val
        } else {
            let seq = self.next_seq();
            let vals = protocol::read_vsfr_batch_buffered(
                &*self.link,
                &mut rx_buf,
                seq,
                &[vsfr as u32],
                DEFAULT_TIMEOUT,
            )
            .await?;
            vals.first()
                .copied()
                .flatten()
                .map_or(0, |raw| Self::normalize_probed_vsfr(cache_idx, raw))
        };
        let next = (if enable {
            current | bits
        } else {
            current & !bits
        }) & !forbid_mask;
        let seq = self.next_seq();
        protocol::write_vsfr_u32_buffered(
            &*self.link,
            &mut rx_buf,
            seq,
            vsfr as u32,
            next,
            DEFAULT_TIMEOUT,
        )
        .await?;
        drop(rx_buf);
        self.set_cached_vsfr(cache_idx, next);
        Ok(())
    }

    async fn write_device_language(&self, target: u32) -> Result<(), DeviceError> {
        let mut rx_buf = self.io_lock.lock().await;

        // 1. Primary path: standard 4-byte WR_VIRT_SFR (0x0825)
        let seq_primary = self.next_seq();
        let primary_res = protocol::write_vsfr_u32_buffered(
            &*self.link,
            &mut rx_buf,
            seq_primary,
            Vsfr::DeviceLang as u32,
            target,
            DEFAULT_TIMEOUT,
        )
        .await;
        if let Err(DeviceError::Link(err)) = primary_res {
            return Err(DeviceError::Link(err));
        }

        if let Ok(Some(actual)) = self
            .read_single_u8_vsfr_locked(&mut rx_buf, Vsfr::DeviceLang)
            .await
        {
            if (actual != 0) == (target != 0) {
                drop(rx_buf);
                self.set_cached_vsfr(IDX_DEVICE_LANG, target);
                return Ok(());
            }
        } else if primary_res.is_ok() {
            drop(rx_buf);
            self.set_cached_vsfr(IDX_DEVICE_LANG, target);
            return Ok(());
        }

        // 2. Fallback A: WR_VIRT_SFR_BATCH (0x082B), used by modern BLE/Web configurators
        let seq_batch = self.next_seq();
        if let Err(DeviceError::Link(err)) = protocol::write_vsfr_batch_buffered(
            &*self.link,
            &mut rx_buf,
            seq_batch,
            &[(Vsfr::DeviceLang as u32, target)],
            DEFAULT_TIMEOUT,
        )
        .await
        {
            return Err(DeviceError::Link(err));
        }
        if let Ok(Some(actual)) = self
            .read_single_u8_vsfr_locked(&mut rx_buf, Vsfr::DeviceLang)
            .await
            && (actual != 0) == (target != 0)
        {
            drop(rx_buf);
            self.set_cached_vsfr(IDX_DEVICE_LANG, target);
            return Ok(());
        }

        // 3. Fallback B: 1-byte u8 WR_VIRT_SFR (0x0825) for firmwares expecting exact Size=1 width
        let seq_raw = self.next_seq();
        let target_byte = u8::try_from(target).unwrap_or(0);
        if let Err(DeviceError::Link(err)) = protocol::write_vsfr_raw_buffered(
            &*self.link,
            &mut rx_buf,
            seq_raw,
            Vsfr::DeviceLang as u32,
            &[target_byte],
            DEFAULT_TIMEOUT,
        )
        .await
        {
            return Err(DeviceError::Link(err));
        }
        let final_read = self
            .read_single_u8_vsfr_locked(&mut rx_buf, Vsfr::DeviceLang)
            .await?;
        drop(rx_buf);

        if let Some(actual) = final_read {
            self.set_cached_vsfr(IDX_DEVICE_LANG, actual);
            if (actual != 0) == (target != 0) {
                return Ok(());
            }
        }

        Err(DeviceError::Hardware(
            "detector firmware ignored language change (language is locked on this firmware)"
                .into(),
        ))
    }

    async fn write_vsfr_u32(
        &self,
        vsfr: Vsfr,
        val: u32,
        cache_idx: Option<usize>,
    ) -> Result<(), DeviceError> {
        let mut rx_buf = self.io_lock.lock().await;
        let seq = self.next_seq();
        protocol::write_vsfr_u32_buffered(
            &*self.link,
            &mut rx_buf,
            seq,
            vsfr as u32,
            val,
            DEFAULT_TIMEOUT,
        )
        .await?;
        drop(rx_buf);
        if let Some(idx) = cache_idx {
            self.set_cached_vsfr(idx, val);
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
        let settings_schema = Self::build_settings_schema(has_spec, mask);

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

fn encode_scaled_u32(val: f64, scale: f64, label: &str) -> Result<u32, DeviceError> {
    if !val.is_finite() || val < 0.0_f64 || (val * scale) > f64::from(u32::MAX) {
        return Err(DeviceError::Protocol(format!(
            "RadiaCode {label} {val} out of valid range"
        )));
    }
    Ok(f64_to_u32_saturating((val * scale).round()))
}

pub(super) fn f64_to_f32(val: f64) -> f32 {
    if val == 0.0_f64 {
        return if val.is_sign_negative() {
            -0.0_f32
        } else {
            0.0_f32
        };
    }
    if val.is_nan() {
        return f32::NAN;
    }
    if val.is_infinite() {
        return if val.is_sign_negative() {
            f32::NEG_INFINITY
        } else {
            f32::INFINITY
        };
    }
    let bits = val.to_bits();
    let sign = u32::try_from((bits >> 63_u32) & 1_u64).unwrap_or(0) << 31_u32;
    let exp64 = i32::try_from((bits >> 52_u32) & 0x7FF_u64).unwrap_or(0_i32);
    if exp64 == 0_i32 {
        return f32::from_bits(sign);
    }
    let sig = (bits & 0x000F_FFFF_FFFF_FFFF_u64) | (1_u64 << 52_u32);
    let exp32 = exp64.saturating_sub(1023).saturating_add(127);
    if exp32 >= 255_i32 {
        return f32::from_bits(sign | 0x7F80_0000_u32);
    }
    if exp32 <= 0_i32 {
        return round_subnormal_f32(sign, sig, exp32);
    }
    let truncated = sig >> 29_u32;
    let round_bit = (sig >> 28_u32) & 1_u64;
    let sticky = (sig & 0x0FFF_FFFF_u64) != 0;
    let inc = u64::from(round_bit == 1_u64 && (sticky || (truncated & 1_u64) != 0));
    let rounded = truncated.saturating_add(inc);
    let (final_exp, mant) = if rounded >= (1_u64 << 24_u32) {
        (exp32.saturating_add(1), 0_u32)
    } else {
        (exp32, u32::try_from(rounded & 0x007F_FFFF_u64).unwrap_or(0))
    };
    if final_exp >= 255_i32 {
        return f32::from_bits(sign | 0x7F80_0000_u32);
    }
    let exp_bits = u32::try_from(final_exp).unwrap_or(0) << 23_u32;
    f32::from_bits(sign | exp_bits | mant)
}

fn f64_to_u32_saturating(val: f64) -> u32 {
    if val.is_nan() || val <= 0.0_f64 {
        return 0_u32;
    }
    let bits = val.to_bits();
    let biased_exp = (bits >> 52_u32) & 0x7FF_u64;
    if biased_exp < 1023_u64 {
        return 0_u32;
    }
    let exp = biased_exp.saturating_sub(1023_u64);
    if exp >= 32_u64 {
        return u32::MAX;
    }
    let mantissa = (bits & 0x000F_FFFF_FFFF_FFFF_u64) | (1_u64 << 52_u32);
    let mag = if exp >= 52_u64 {
        mantissa << u32::try_from(exp.saturating_sub(52_u64)).unwrap_or(0)
    } else {
        mantissa >> u32::try_from(52_u64.saturating_sub(exp)).unwrap_or(0)
    };
    u32::try_from(mag).unwrap_or(u32::MAX)
}

fn populate_vsfr_settings_map(
    cache: &[Option<u32>; PROBED_VSFRS.len()],
    out: &mut HashMap<String, SettingValue>,
) {
    populate_vsfr_device_settings(cache, out);
    populate_vsfr_alarm_unit_settings(cache, out);
}

fn populate_vsfr_device_settings(
    cache: &[Option<u32>; PROBED_VSFRS.len()],
    out: &mut HashMap<String, SettingValue>,
) {
    if let Some(val) = cache[IDX_SOUND_ON] {
        out.insert("sound_on".to_owned(), SettingValue::Bool(val != 0));
    }
    if let Some(ctrl) = cache[IDX_SOUND_CTRL] {
        out.insert(
            "sound_clicks".to_owned(),
            SettingValue::Bool((ctrl & ctrl_flags::CLICKS) != 0),
        );
        out.insert(
            "sound_buttons".to_owned(),
            SettingValue::Bool((ctrl & ctrl_flags::BUTTONS) != 0),
        );
        out.insert(
            "sound_alarms".to_owned(),
            SettingValue::Bool((ctrl & ctrl_flags::ALARMS) != 0),
        );
    }
    if let Some(val) = cache[IDX_VIBRO_ON] {
        out.insert("vibro_on".to_owned(), SettingValue::Bool(val != 0));
    }
    if let Some(ctrl) = cache[IDX_VIBRO_CTRL] {
        out.insert(
            "vibro_buttons".to_owned(),
            SettingValue::Bool((ctrl & ctrl_flags::BUTTONS) != 0),
        );
        out.insert(
            "vibro_alarms".to_owned(),
            SettingValue::Bool((ctrl & ctrl_flags::ALARMS) != 0),
        );
    }
    if let Some(val) = cache[IDX_LEDS_ON] {
        out.insert("leds_on".to_owned(), SettingValue::Bool(val != 0));
    }
    if let Some(val) = cache[IDX_DISP_BRT] {
        out.insert(
            "display_brightness".to_owned(),
            SettingValue::Int(i64::from(val.min(9))),
        );
    }
    if let Some(val) = cache[IDX_DISP_OFF_TIME] {
        out.insert(
            "display_off_time".to_owned(),
            SettingValue::Choice(RadiacodeDriver::decode_disp_off_time(val).to_owned()),
        );
    }
    if let Some(val) = cache[IDX_DISP_DIR] {
        out.insert(
            "display_direction".to_owned(),
            SettingValue::Choice(RadiacodeDriver::decode_disp_dir(val).to_owned()),
        );
    }
    if let Some(val) = cache[IDX_DEVICE_LANG] {
        out.insert(
            "device_language".to_owned(),
            SettingValue::Choice(RadiacodeDriver::decode_device_lang(val).to_owned()),
        );
    }
}

fn populate_vsfr_alarm_unit_settings(
    cache: &[Option<u32>; PROBED_VSFRS.len()],
    out: &mut HashMap<String, SettingValue>,
) {
    if let Some(val) = cache[IDX_DS_UNITS] {
        out.insert(
            "dose_units".to_owned(),
            SettingValue::Choice(if val != 0 { "Sv" } else { "R" }.to_owned()),
        );
    }
    if let Some(val) = cache[IDX_CR_UNITS] {
        out.insert(
            "count_rate_units".to_owned(),
            SettingValue::Choice(if val != 0 { "CPM" } else { "CPS" }.to_owned()),
        );
    }
    if let Some(val) = cache[IDX_USE_NSV_H] {
        out.insert("use_nsv_h".to_owned(), SettingValue::Bool(val != 0));
    }
    if let Some(val) = cache[IDX_DR_LEV1] {
        out.insert(
            "alarm_dr_l1_usv_h".to_owned(),
            SettingValue::Float(f64::from(val) / 100.0_f64),
        );
    }
    if let Some(val) = cache[IDX_DR_LEV2] {
        out.insert(
            "alarm_dr_l2_usv_h".to_owned(),
            SettingValue::Float(f64::from(val) / 100.0_f64),
        );
    }
    if let Some(val) = cache[IDX_DS_LEV1] {
        out.insert(
            "alarm_dose_l1_usv".to_owned(),
            SettingValue::Float(f64::from(val) / 100.0_f64),
        );
    }
    if let Some(val) = cache[IDX_DS_LEV2] {
        out.insert(
            "alarm_dose_l2_usv".to_owned(),
            SettingValue::Float(f64::from(val) / 100.0_f64),
        );
    }
    if let Some(val) = cache[IDX_CR_LEV1] {
        out.insert(
            "alarm_cr_l1_cps".to_owned(),
            SettingValue::Float(f64::from(val) / 10.0_f64),
        );
    }
    if let Some(val) = cache[IDX_CR_LEV2] {
        out.insert(
            "alarm_cr_l2_cps".to_owned(),
            SettingValue::Float(f64::from(val) / 10.0_f64),
        );
    }
}

fn push_alarms_units_schema(mask: u32, schema: &mut Vec<SettingDescriptor>) {
    push_units_schema(mask, schema);
    push_alarms_schema(mask, schema);
}

fn push_units_schema(mask: u32, schema: &mut Vec<SettingDescriptor>) {
    let has = |idx: usize| ((mask >> idx) & 1) != 0;
    if has(IDX_DS_UNITS) {
        schema.push(SettingDescriptor {
            id: "dose_units",
            group: "Alarms & Units",
            label: "Dose Units",
            kind: SettingKind::Choice {
                options: vec!["Sv".to_owned(), "R".to_owned()],
            },
            default_value: SettingValue::Choice("Sv".to_owned()),
            live_apply: true,
        });
    }
    if has(IDX_CR_UNITS) {
        schema.push(SettingDescriptor {
            id: "count_rate_units",
            group: "Alarms & Units",
            label: "Count Rate Units",
            kind: SettingKind::Choice {
                options: vec!["CPS".to_owned(), "CPM".to_owned()],
            },
            default_value: SettingValue::Choice("CPS".to_owned()),
            live_apply: true,
        });
    }
    if has(IDX_USE_NSV_H) {
        schema.push(SettingDescriptor {
            id: "use_nsv_h",
            group: "Alarms & Units",
            label: "Display Dose Rate in nSv/h",
            kind: SettingKind::Bool,
            default_value: SettingValue::Bool(false),
            live_apply: true,
        });
    }
}

fn push_alarms_schema(mask: u32, schema: &mut Vec<SettingDescriptor>) {
    let has = |idx: usize| ((mask >> idx) & 1) != 0;
    if has(IDX_DR_LEV1) {
        schema.push(SettingDescriptor {
            id: "alarm_dr_l1_usv_h",
            group: "Alarms & Units",
            label: "Dose Rate Alarm L1",
            kind: SettingKind::Float {
                min: 0.0_f64,
                max: 100_000.0_f64,
                step: 0.05_f64,
                unit: "µSv/h",
            },
            default_value: SettingValue::Float(0.6_f64),
            live_apply: false,
        });
    }
    if has(IDX_DR_LEV2) {
        schema.push(SettingDescriptor {
            id: "alarm_dr_l2_usv_h",
            group: "Alarms & Units",
            label: "Dose Rate Alarm L2",
            kind: SettingKind::Float {
                min: 0.0_f64,
                max: 100_000.0_f64,
                step: 0.1_f64,
                unit: "µSv/h",
            },
            default_value: SettingValue::Float(1.0_f64),
            live_apply: false,
        });
    }
    if has(IDX_DS_LEV1) {
        schema.push(SettingDescriptor {
            id: "alarm_dose_l1_usv",
            group: "Alarms & Units",
            label: "Accumulated Dose Alarm L1",
            kind: SettingKind::Float {
                min: 0.0_f64,
                max: 10_000_000.0_f64,
                step: 1.0_f64,
                unit: "µSv",
            },
            default_value: SettingValue::Float(100.0_f64),
            live_apply: false,
        });
    }
    if has(IDX_DS_LEV2) {
        schema.push(SettingDescriptor {
            id: "alarm_dose_l2_usv",
            group: "Alarms & Units",
            label: "Accumulated Dose Alarm L2",
            kind: SettingKind::Float {
                min: 0.0_f64,
                max: 10_000_000.0_f64,
                step: 10.0_f64,
                unit: "µSv",
            },
            default_value: SettingValue::Float(1000.0_f64),
            live_apply: false,
        });
    }
    if has(IDX_CR_LEV1) {
        schema.push(SettingDescriptor {
            id: "alarm_cr_l1_cps",
            group: "Alarms & Units",
            label: "Count Rate Alarm L1",
            kind: SettingKind::Float {
                min: 0.0_f64,
                max: 1_000_000.0_f64,
                step: 1.0_f64,
                unit: "CPS",
            },
            default_value: SettingValue::Float(25.0_f64),
            live_apply: false,
        });
    }
    if has(IDX_CR_LEV2) {
        schema.push(SettingDescriptor {
            id: "alarm_cr_l2_cps",
            group: "Alarms & Units",
            label: "Count Rate Alarm L2",
            kind: SettingKind::Float {
                min: 0.0_f64,
                max: 1_000_000.0_f64,
                step: 5.0_f64,
                unit: "CPS",
            },
            default_value: SettingValue::Float(100.0_f64),
            live_apply: false,
        });
    }
}

fn push_audio_haptics_schema(mask: u32, schema: &mut Vec<SettingDescriptor>) {
    let has = |idx: usize| ((mask >> idx) & 1) != 0;
    if has(IDX_SOUND_ON) {
        schema.push(SettingDescriptor {
            id: "sound_on",
            group: "Audio & Haptics",
            label: "Sound Master",
            kind: SettingKind::Bool,
            default_value: SettingValue::Bool(true),
            live_apply: true,
        });
    }
    if has(IDX_SOUND_CTRL) {
        schema.push(SettingDescriptor {
            id: "sound_clicks",
            group: "Audio & Haptics",
            label: "Particle Clicks",
            kind: SettingKind::Bool,
            default_value: SettingValue::Bool(false),
            live_apply: true,
        });
        schema.push(SettingDescriptor {
            id: "sound_buttons",
            group: "Audio & Haptics",
            label: "Button Beeps",
            kind: SettingKind::Bool,
            default_value: SettingValue::Bool(true),
            live_apply: true,
        });
        schema.push(SettingDescriptor {
            id: "sound_alarms",
            group: "Audio & Haptics",
            label: "Alarm Sounds",
            kind: SettingKind::Bool,
            default_value: SettingValue::Bool(true),
            live_apply: true,
        });
    }
    if has(IDX_VIBRO_ON) {
        schema.push(SettingDescriptor {
            id: "vibro_on",
            group: "Audio & Haptics",
            label: "Vibration Master",
            kind: SettingKind::Bool,
            default_value: SettingValue::Bool(true),
            live_apply: true,
        });
    }
    if has(IDX_VIBRO_CTRL) {
        schema.push(SettingDescriptor {
            id: "vibro_buttons",
            group: "Audio & Haptics",
            label: "Vibration on Buttons",
            kind: SettingKind::Bool,
            default_value: SettingValue::Bool(false),
            live_apply: true,
        });
        schema.push(SettingDescriptor {
            id: "vibro_alarms",
            group: "Audio & Haptics",
            label: "Vibration on Alarms",
            kind: SettingKind::Bool,
            default_value: SettingValue::Bool(true),
            live_apply: true,
        });
    }
    if has(IDX_LEDS_ON) {
        schema.push(SettingDescriptor {
            id: "leds_on",
            group: "Audio & Haptics",
            label: "Status LEDs",
            kind: SettingKind::Bool,
            default_value: SettingValue::Bool(true),
            live_apply: true,
        });
    }
}

fn push_display_schema(mask: u32, schema: &mut Vec<SettingDescriptor>) {
    let has = |idx: usize| ((mask >> idx) & 1) != 0;
    // Display (automatically omitted on screenless RadiaCode Zero / RC-410)
    if has(IDX_DISP_BRT) {
        schema.push(SettingDescriptor {
            id: "display_brightness",
            group: "Display",
            label: "Brightness",
            kind: SettingKind::Int {
                min: 0,
                max: 9,
                unit: "",
            },
            default_value: SettingValue::Int(5),
            live_apply: false,
        });
    }
    if has(IDX_DISP_OFF_TIME) {
        schema.push(SettingDescriptor {
            id: "display_off_time",
            group: "Display",
            label: "Auto-Off Timeout",
            kind: SettingKind::Choice {
                options: vec![
                    "5 s".to_owned(),
                    "10 s".to_owned(),
                    "15 s".to_owned(),
                    "30 s".to_owned(),
                ],
            },
            default_value: SettingValue::Choice("15 s".to_owned()),
            live_apply: true,
        });
    }
    if has(IDX_DISP_DIR) {
        schema.push(SettingDescriptor {
            id: "display_direction",
            group: "Display",
            label: "Orientation",
            kind: SettingKind::Choice {
                options: vec!["Auto".to_owned(), "Right".to_owned(), "Left".to_owned()],
            },
            default_value: SettingValue::Choice("Auto".to_owned()),
            live_apply: true,
        });
    }
    if has(IDX_DEVICE_LANG) {
        schema.push(SettingDescriptor {
            id: "device_language",
            group: "Display",
            label: "Device Language",
            kind: SettingKind::Choice {
                options: vec!["English".to_owned(), "Russian".to_owned()],
            },
            default_value: SettingValue::Choice("English".to_owned()),
            live_apply: true,
        });
    }
}

fn round_subnormal_f32(sign: u32, sig: u64, exp32: i32) -> f32 {
    let shift = u32::try_from(30_i32.saturating_sub(exp32)).unwrap_or(64);
    if shift >= 54 {
        return f32::from_bits(sign);
    }
    let truncated = sig >> shift;
    let half_bit = 1_u64 << shift.saturating_sub(1);
    let low_mask = half_bit.saturating_sub(1);
    let round_bit = (sig & half_bit) != 0;
    let sticky = (sig & low_mask) != 0;
    let inc = u64::from(round_bit && (sticky || (truncated & 1_u64) != 0));
    let rounded = truncated.saturating_add(inc);
    f32::from_bits(sign | u32::try_from(rounded).unwrap_or(0))
}

#[cfg(test)]
mod subword_tests {
    use super::*;

    #[test]
    fn normalize_probed_vsfr_rejects_upper_garbage_when_zero_and_accepts_clean_high_byte() {
        // Low-byte packed OFF (0) with uninitialized upper garbage must decode as 0 (OFF).
        assert_eq!(
            RadiacodeDriver::normalize_probed_vsfr(IDX_SOUND_ON, 0x4200_0000),
            0
        );
        assert_eq!(
            RadiacodeDriver::normalize_probed_vsfr(IDX_SOUND_ON, 0x0102_0300),
            0
        );
        assert_eq!(
            RadiacodeDriver::normalize_probed_vsfr(IDX_VIBRO_ON, 0x00FF_0000),
            0
        );
        assert_eq!(
            RadiacodeDriver::normalize_probed_vsfr(IDX_VIBRO_CTRL, 0xAB12_0000),
            0
        );
        assert_eq!(
            RadiacodeDriver::normalize_probed_vsfr(IDX_SOUND_CTRL, 0x0102_0000),
            0
        );

        // Clean high-byte packed firmwares (`0x0100_0000` for bool ON, `0x0200_0000` for DispDir/OffTime).
        assert_eq!(
            RadiacodeDriver::normalize_probed_vsfr(IDX_SOUND_ON, 0x0100_0000),
            1
        );
        assert_eq!(
            RadiacodeDriver::normalize_probed_vsfr(IDX_DISP_DIR, 0x0200_0000),
            2
        );
        assert_eq!(
            RadiacodeDriver::normalize_probed_vsfr(IDX_DISP_OFF_TIME, 0x0300_0000),
            3
        );
        assert_eq!(
            RadiacodeDriver::normalize_probed_vsfr(IDX_DISP_BRT, 0x0700_0000),
            7
        );
        assert_eq!(
            RadiacodeDriver::normalize_probed_vsfr(IDX_VIBRO_CTRL, 0x00FD_0000),
            0xFD
        );

        // Standard low-byte packed values.
        assert_eq!(
            RadiacodeDriver::normalize_probed_vsfr(IDX_SOUND_ON, 0x0000_0001),
            1
        );
        assert_eq!(
            RadiacodeDriver::normalize_probed_vsfr(IDX_SOUND_ON, 0x0000_0000),
            0
        );
    }
}
