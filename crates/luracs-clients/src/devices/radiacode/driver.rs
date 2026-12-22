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
    link: Arc<dyn DeviceLink>,
    /// Serializes all link transactions and holds the persistent RX buffer for coalesced frames.
    io_lock: tokio::sync::Mutex<Vec<u8>>,
    seq: AtomicU8,
    spec_format_version: AtomicU32,
    spec_format_known: AtomicBool,
    has_spectrum: AtomicBool,
    vsfr_valid_mask: AtomicU32,
    vsfr_cache: Mutex<[Option<u32>; PROBED_VSFRS.len()]>,
    device_name: String,
    channels: AtomicUsize,
    latest_realtime: Mutex<WrappedRealTimePackage>,
    latest_status: Mutex<WrappedStatusPackage>,
    calib_coeff: Mutex<Option<[f64; 3]>>,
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
            vsfr_valid_mask: AtomicU32::new(0),
            vsfr_cache: Mutex::new([None; PROBED_VSFRS.len()]),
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
            calib_coeff: Mutex::new(None),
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

    /// Extracts an 8-bit or 16-bit subword from a 32-bit `RD_VIRT_SFR_BATCH` register word.
    ///
    /// Depending on firmware revision, sub-32-bit `VSFR` values are packed in either the low bits
    /// (`0x0000_00XX` / `0x0000_XXXX`) or the high bits (`0xXX00_0000` / `0xXXXX_0000`).
    /// Only falls back to the high bits when all lower bits are zero AND the high value is within
    /// `max_valid`, preventing uninitialized upper-byte firmware garbage from turning `0` (OFF)
    /// into a non-zero (ON) value on readback.
    const fn extract_subword(raw: u32, bits: u32, max_valid: u32) -> u32 {
        let low_mask = (1u32 << bits) - 1;
        let low = raw & low_mask;
        let lower_mask = (1u32 << (32 - bits)) - 1;
        let high = raw >> (32 - bits);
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
        } else if (raw & 0x00FF_FFFF) == 0 && (raw >> 24) != 0 {
            raw >> 24
        } else if (raw & 0x0000_FFFF) == 0 && ((raw >> 16) & !0xFF) == 0 {
            (raw >> 16) & 0xFF
        } else {
            0
        }
    }

    const fn normalize_probed_vsfr(idx: usize, raw: u32) -> u32 {
        match idx {
            IDX_SOUND_CTRL => Self::extract_subword(raw, 16, 0xFF),
            IDX_VIBRO_CTRL => Self::extract_vibro_ctrl(raw),
            IDX_SOUND_ON
            | IDX_VIBRO_ON
            | IDX_LEDS_ON
            | IDX_DEVICE_LANG
            | IDX_DS_UNITS
            | IDX_CR_UNITS
            | IDX_USE_NSV_H => Self::extract_subword(raw, 8, 1),
            IDX_DISP_DIR => Self::extract_subword(raw, 8, 2),
            IDX_DISP_OFF_TIME => Self::extract_subword(raw, 8, 3),
            IDX_DISP_BRT => Self::extract_subword(raw, 8, 9),
            _ => raw,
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

    const fn decode_disp_dir(raw: u32) -> &'static str {
        match Self::extract_subword(raw, 8, 2) {
            1 => "Right",
            2 => "Left",
            _ => "Auto",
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

    const fn decode_device_lang(raw: u32) -> &'static str {
        if Self::extract_subword(raw, 8, 1) == 0 {
            "Russian"
        } else {
            "English"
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

    fn store_probed_vsfrs(&self, indices: &[usize], vals: &[Option<u32>], replace_mask: bool) {
        let mut mask = if replace_mask {
            0u32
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
            if idx >= PROBED_VSFRS.len() {
                continue;
            }
            let normalized = opt.map(|raw| Self::normalize_probed_vsfr(idx, raw));
            if let Some(norm) = normalized {
                cache[idx] = Some(norm);
                mask |= 1u32 << idx;
                if idx == IDX_TEMP_DEGC {
                    temp_bits = Some(norm);
                }
            } else if replace_mask {
                cache[idx] = None;
            }
        }
        drop(cache);
        self.vsfr_valid_mask.store(mask, Ordering::Relaxed);

        if let Some(raw_bits) = temp_bits {
            let temp_c = f64::from(f32::from_bits(raw_bits));
            if temp_c.is_finite() && (-60.0..=120.0).contains(&temp_c) {
                self.latest_status
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .temperature = temp_c;
            }
        }
    }

    async fn refresh_probed_vsfrs_locked(
        &self,
        rx_buf: &mut Vec<u8>,
    ) -> Result<bool, DeviceError> {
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
        match protocol::read_vsfr_batch_buffered(
            &*self.link,
            rx_buf,
            seq,
            &ids,
            DEFAULT_TIMEOUT,
        )
        .await
        {
            Ok(vals) => {
                self.store_probed_vsfrs(&indices, &vals, replace_mask);
                Ok(true)
            }
            Err(DeviceError::Link(e)) => Err(DeviceError::Link(e)),
            Err(e) => {
                tracing::debug!(
                    device = %self.device_name,
                    error = %e,
                    "RadiaCode VSFR batch read unavailable"
                );
                Ok(false)
            }
        }
    }

    fn build_settings_schema(&self, has_spec: bool, mask: u32) -> Vec<SettingDescriptor> {
        let has = |idx: usize| ((mask >> idx) & 1) != 0;
        let mut schema = Vec::new();

        // Audio & Haptics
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
                        "5 s".to_string(),
                        "10 s".to_string(),
                        "15 s".to_string(),
                        "30 s".to_string(),
                    ],
                },
                default_value: SettingValue::Choice("15 s".to_string()),
                live_apply: true,
            });
        }
        if has(IDX_DISP_DIR) {
            schema.push(SettingDescriptor {
                id: "display_direction",
                group: "Display",
                label: "Orientation",
                kind: SettingKind::Choice {
                    options: vec![
                        "Auto".to_string(),
                        "Right".to_string(),
                        "Left".to_string(),
                    ],
                },
                default_value: SettingValue::Choice("Auto".to_string()),
                live_apply: true,
            });
        }
        if has(IDX_DEVICE_LANG) {
            schema.push(SettingDescriptor {
                id: "device_language",
                group: "Display",
                label: "Device Language",
                kind: SettingKind::Choice {
                    options: vec!["English".to_string(), "Russian".to_string()],
                },
                default_value: SettingValue::Choice("English".to_string()),
                live_apply: true,
            });
        }

        // Alarms & Units
        if has(IDX_DS_UNITS) {
            schema.push(SettingDescriptor {
                id: "dose_units",
                group: "Alarms & Units",
                label: "Dose Units",
                kind: SettingKind::Choice {
                    options: vec!["Sv".to_string(), "R".to_string()],
                },
                default_value: SettingValue::Choice("Sv".to_string()),
                live_apply: true,
            });
        }
        if has(IDX_CR_UNITS) {
            schema.push(SettingDescriptor {
                id: "count_rate_units",
                group: "Alarms & Units",
                label: "Count Rate Units",
                kind: SettingKind::Choice {
                    options: vec!["CPS".to_string(), "CPM".to_string()],
                },
                default_value: SettingValue::Choice("CPS".to_string()),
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
        if has(IDX_DR_LEV1) {
            schema.push(SettingDescriptor {
                id: "alarm_dr_l1_usv_h",
                group: "Alarms & Units",
                label: "Dose Rate Alarm L1",
                kind: SettingKind::Float {
                    min: 0.0,
                    max: 100_000.0,
                    step: 0.05,
                    unit: "µSv/h",
                },
                default_value: SettingValue::Float(0.6),
                live_apply: false,
            });
        }
        if has(IDX_DR_LEV2) {
            schema.push(SettingDescriptor {
                id: "alarm_dr_l2_usv_h",
                group: "Alarms & Units",
                label: "Dose Rate Alarm L2",
                kind: SettingKind::Float {
                    min: 0.0,
                    max: 100_000.0,
                    step: 0.1,
                    unit: "µSv/h",
                },
                default_value: SettingValue::Float(1.0),
                live_apply: false,
            });
        }
        if has(IDX_DS_LEV1) {
            schema.push(SettingDescriptor {
                id: "alarm_dose_l1_usv",
                group: "Alarms & Units",
                label: "Accumulated Dose Alarm L1",
                kind: SettingKind::Float {
                    min: 0.0,
                    max: 10_000_000.0,
                    step: 1.0,
                    unit: "µSv",
                },
                default_value: SettingValue::Float(100.0),
                live_apply: false,
            });
        }
        if has(IDX_DS_LEV2) {
            schema.push(SettingDescriptor {
                id: "alarm_dose_l2_usv",
                group: "Alarms & Units",
                label: "Accumulated Dose Alarm L2",
                kind: SettingKind::Float {
                    min: 0.0,
                    max: 10_000_000.0,
                    step: 10.0,
                    unit: "µSv",
                },
                default_value: SettingValue::Float(1000.0),
                live_apply: false,
            });
        }
        if has(IDX_CR_LEV1) {
            schema.push(SettingDescriptor {
                id: "alarm_cr_l1_cps",
                group: "Alarms & Units",
                label: "Count Rate Alarm L1",
                kind: SettingKind::Float {
                    min: 0.0,
                    max: 1_000_000.0,
                    step: 1.0,
                    unit: "CPS",
                },
                default_value: SettingValue::Float(25.0),
                live_apply: false,
            });
        }
        if has(IDX_CR_LEV2) {
            schema.push(SettingDescriptor {
                id: "alarm_cr_l2_cps",
                group: "Alarms & Units",
                label: "Count Rate Alarm L2",
                kind: SettingKind::Float {
                    min: 0.0,
                    max: 1_000_000.0,
                    step: 5.0,
                    unit: "CPS",
                },
                default_value: SettingValue::Float(100.0),
                live_apply: false,
            });
        }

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

    async fn write_vsfr_u32(&self, vsfr: Vsfr, val: u32, cache_idx: Option<usize>) -> Result<(), DeviceError> {
        let mut rx_buf = self.io_lock.lock().await;
        let seq = self.next_seq();
        protocol::write_vsfr_u32_buffered(&*self.link, &mut rx_buf, seq, vsfr as u32, val, DEFAULT_TIMEOUT).await?;
        drop(rx_buf);
        if let Some(idx) = cache_idx {
            self.vsfr_cache
                .lock()
                .unwrap_or_else(PoisonError::into_inner)[idx] = Some(val);
        }
        Ok(())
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

    async fn write_device_language(&self, target: u32) -> Result<(), DeviceError> {
        let mut rx_buf = self.io_lock.lock().await;

        // 1. Primary path: standard 4-byte WR_VIRT_SFR (0x0825)
        let seq = self.next_seq();
        let primary_res = protocol::write_vsfr_u32_buffered(
            &*self.link,
            &mut rx_buf,
            seq,
            Vsfr::DeviceLang as u32,
            target,
            DEFAULT_TIMEOUT,
        )
        .await;
        if let Err(DeviceError::Link(e)) = primary_res {
            return Err(DeviceError::Link(e));
        }

        if let Ok(Some(actual)) = self
            .read_single_u8_vsfr_locked(&mut rx_buf, Vsfr::DeviceLang)
            .await
        {
            if (actual != 0) == (target != 0) {
                drop(rx_buf);
                self.vsfr_cache
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)[IDX_DEVICE_LANG] = Some(target);
                return Ok(());
            }
        } else if primary_res.is_ok() {
            drop(rx_buf);
            self.vsfr_cache
                .lock()
                .unwrap_or_else(PoisonError::into_inner)[IDX_DEVICE_LANG] = Some(target);
            return Ok(());
        }

        // 2. Fallback A: WR_VIRT_SFR_BATCH (0x082B), used by modern BLE/Web configurators
        let seq = self.next_seq();
        match protocol::write_vsfr_batch_buffered(
            &*self.link,
            &mut rx_buf,
            seq,
            &[(Vsfr::DeviceLang as u32, target)],
            DEFAULT_TIMEOUT,
        )
        .await
        {
            Ok(()) => {}
            Err(DeviceError::Link(e)) => return Err(DeviceError::Link(e)),
            Err(_) => {}
        }
        if let Ok(Some(actual)) = self
            .read_single_u8_vsfr_locked(&mut rx_buf, Vsfr::DeviceLang)
            .await
            && (actual != 0) == (target != 0)
        {
            drop(rx_buf);
            self.vsfr_cache
                .lock()
                .unwrap_or_else(PoisonError::into_inner)[IDX_DEVICE_LANG] = Some(target);
            return Ok(());
        }

        // 3. Fallback B: 1-byte u8 WR_VIRT_SFR (0x0825) for firmwares expecting exact Size=1 width
        let seq = self.next_seq();
        match protocol::write_vsfr_raw_buffered(
            &*self.link,
            &mut rx_buf,
            seq,
            Vsfr::DeviceLang as u32,
            &[target as u8],
            DEFAULT_TIMEOUT,
        )
        .await
        {
            Ok(()) => {}
            Err(DeviceError::Link(e)) => return Err(DeviceError::Link(e)),
            Err(_) => {}
        }
        let final_read = self
            .read_single_u8_vsfr_locked(&mut rx_buf, Vsfr::DeviceLang)
            .await?;
        drop(rx_buf);

        if let Some(actual) = final_read {
            self.vsfr_cache
                .lock()
                .unwrap_or_else(PoisonError::into_inner)[IDX_DEVICE_LANG] = Some(actual);
            if (actual != 0) == (target != 0) {
                return Ok(());
            }
        }

        Err(DeviceError::Hardware(
            "detector firmware ignored language change (language is locked on this firmware)"
                .into(),
        ))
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
            .unwrap_or_else(PoisonError::into_inner)[cache_idx];
        let current = match cached {
            Some(v) => v,
            None => {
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
            }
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
        self.vsfr_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)[cache_idx] = Some(next);
        Ok(())
    }
}

#[async_trait]
impl DeviceDriver for RadiacodeDriver {
    async fn apply_setting(&self, id: &str, value: SettingValue) -> Result<(), DeviceError> {
        let encode_scaled = |val: f64, scale: f64, label: &str| -> Result<u32, DeviceError> {
            if !val.is_finite() || val < 0.0 || (val * scale) > f64::from(u32::MAX) {
                return Err(DeviceError::Protocol(format!(
                    "RadiaCode {label} {val} out of valid range"
                )));
            }
            Ok((val * scale).round() as u32)
        };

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
            ("display_brightness", SettingValue::Int(brt)) => {
                if !(0..=9).contains(&brt) {
                    return Err(DeviceError::Protocol(format!(
                        "RadiaCode display_brightness {brt} out of range 0..=9"
                    )));
                }
                self.write_vsfr_u32(Vsfr::DispBrt, brt as u32, Some(IDX_DISP_BRT))
                    .await
            }
            ("display_off_time", SettingValue::Choice(s)) => {
                let raw = Self::encode_disp_off_time(&s)?;
                self.write_vsfr_u32(Vsfr::DispOffTime, raw, Some(IDX_DISP_OFF_TIME))
                    .await
            }
            ("display_direction", SettingValue::Choice(s)) => {
                let raw = Self::encode_disp_dir(&s)?;
                self.write_vsfr_u32(Vsfr::DispDir, raw, Some(IDX_DISP_DIR))
                    .await
            }
            ("device_language", SettingValue::Choice(s)) => {
                let raw = Self::encode_device_lang(&s)?;
                self.write_device_language(raw).await
            }
            ("dose_units", SettingValue::Choice(s)) => {
                let sv = match s.as_str() {
                    "Sv" => 1u32,
                    "R" => 0u32,
                    other => {
                        return Err(DeviceError::Protocol(format!(
                            "invalid RadiaCode dose_units {other:?}"
                        )));
                    }
                };
                self.write_vsfr_u32(Vsfr::DsUnits, sv, Some(IDX_DS_UNITS))
                    .await
            }
            ("count_rate_units", SettingValue::Choice(s)) => {
                let cpm = match s.as_str() {
                    "CPS" => 0u32,
                    "CPM" => 1u32,
                    other => {
                        return Err(DeviceError::Protocol(format!(
                            "invalid RadiaCode count_rate_units {other:?}"
                        )));
                    }
                };
                self.write_vsfr_u32(Vsfr::CrUnits, cpm, Some(IDX_CR_UNITS))
                    .await
            }
            ("use_nsv_h", SettingValue::Bool(on)) => {
                self.write_vsfr_u32(Vsfr::UseNsvH, u32::from(on), Some(IDX_USE_NSV_H))
                    .await
            }
            ("alarm_dr_l1_usv_h", SettingValue::Float(v)) => {
                let raw = encode_scaled(v, 100.0, "alarm_dr_l1_usv_h")?;
                self.write_vsfr_u32(Vsfr::DrLev1UrH, raw, Some(IDX_DR_LEV1))
                    .await
            }
            ("alarm_dr_l2_usv_h", SettingValue::Float(v)) => {
                let raw = encode_scaled(v, 100.0, "alarm_dr_l2_usv_h")?;
                self.write_vsfr_u32(Vsfr::DrLev2UrH, raw, Some(IDX_DR_LEV2))
                    .await
            }
            ("alarm_dose_l1_usv", SettingValue::Float(v)) => {
                let raw = encode_scaled(v, 100.0, "alarm_dose_l1_usv")?;
                self.write_vsfr_u32(Vsfr::DsLev1Ur, raw, Some(IDX_DS_LEV1))
                    .await
            }
            ("alarm_dose_l2_usv", SettingValue::Float(v)) => {
                let raw = encode_scaled(v, 100.0, "alarm_dose_l2_usv")?;
                self.write_vsfr_u32(Vsfr::DsLev2Ur, raw, Some(IDX_DS_LEV2))
                    .await
            }
            ("alarm_cr_l1_cps", SettingValue::Float(v)) => {
                let raw = encode_scaled(v, 10.0, "alarm_cr_l1_cps")?;
                self.write_vsfr_u32(Vsfr::CrLev1Cp10s, raw, Some(IDX_CR_LEV1))
                    .await
            }
            ("alarm_cr_l2_cps", SettingValue::Float(v)) => {
                let raw = encode_scaled(v, 10.0, "alarm_cr_l2_cps")?;
                self.write_vsfr_u32(Vsfr::CrLev2Cp10s, raw, Some(IDX_CR_LEV2))
                    .await
            }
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
        let mask = self.vsfr_valid_mask.load(Ordering::Relaxed);
        let supported_settings = if has_spec {
            vec![SupportedSetting::Calibration]
        } else {
            Vec::new()
        };
        let settings_schema = self.build_settings_schema(has_spec, mask);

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

        // Probe supported control VSFRs and seed initial detector temperature (`VSFR::TEMP_degC = 0x8024`)
        // in one `RD_VIRT_SFR_BATCH` (`0x082A`) transaction so `read_status()` and `info().settings_schema`
        // reflect exact hardware capabilities immediately upon connect.
        let _ = self.refresh_probed_vsfrs_locked(&mut rx_buf).await?;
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
        // Refresh probed VSFR registers whenever at least one VSFR responded during handshake,
        // or if the device is a dosimeter-only model (whose only settings live in VSFRs).
        let should_probe = self.vsfr_valid_mask.load(Ordering::Relaxed) != 0
            || !self.has_spectrum.load(Ordering::Relaxed);
        if should_probe {
            let mut rx_buf = self.io_lock.lock().await;
            let _ = self.refresh_probed_vsfrs_locked(&mut rx_buf).await?;
        }

        let cache = *self
            .vsfr_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut out = HashMap::new();

        if let Some(v) = cache[IDX_SOUND_ON] {
            out.insert("sound_on".to_string(), SettingValue::Bool(v != 0));
        }
        if let Some(ctrl) = cache[IDX_SOUND_CTRL] {
            out.insert(
                "sound_clicks".to_string(),
                SettingValue::Bool((ctrl & ctrl_flags::CLICKS) != 0),
            );
            out.insert(
                "sound_buttons".to_string(),
                SettingValue::Bool((ctrl & ctrl_flags::BUTTONS) != 0),
            );
            out.insert(
                "sound_alarms".to_string(),
                SettingValue::Bool((ctrl & ctrl_flags::ALARMS) != 0),
            );
        }
        if let Some(v) = cache[IDX_VIBRO_ON] {
            out.insert("vibro_on".to_string(), SettingValue::Bool(v != 0));
        }
        if let Some(ctrl) = cache[IDX_VIBRO_CTRL] {
            out.insert(
                "vibro_buttons".to_string(),
                SettingValue::Bool((ctrl & ctrl_flags::BUTTONS) != 0),
            );
            out.insert(
                "vibro_alarms".to_string(),
                SettingValue::Bool((ctrl & ctrl_flags::ALARMS) != 0),
            );
        }
        if let Some(v) = cache[IDX_LEDS_ON] {
            out.insert("leds_on".to_string(), SettingValue::Bool(v != 0));
        }
        if let Some(v) = cache[IDX_DISP_BRT] {
            out.insert(
                "display_brightness".to_string(),
                SettingValue::Int(i64::from(v.min(9))),
            );
        }
        if let Some(v) = cache[IDX_DISP_OFF_TIME] {
            out.insert(
                "display_off_time".to_string(),
                SettingValue::Choice(Self::decode_disp_off_time(v).to_string()),
            );
        }
        if let Some(v) = cache[IDX_DISP_DIR] {
            out.insert(
                "display_direction".to_string(),
                SettingValue::Choice(Self::decode_disp_dir(v).to_string()),
            );
        }
        if let Some(v) = cache[IDX_DEVICE_LANG] {
            out.insert(
                "device_language".to_string(),
                SettingValue::Choice(Self::decode_device_lang(v).to_string()),
            );
        }
        if let Some(v) = cache[IDX_DS_UNITS] {
            out.insert(
                "dose_units".to_string(),
                SettingValue::Choice(if v != 0 { "Sv" } else { "R" }.to_string()),
            );
        }
        if let Some(v) = cache[IDX_CR_UNITS] {
            out.insert(
                "count_rate_units".to_string(),
                SettingValue::Choice(if v != 0 { "CPM" } else { "CPS" }.to_string()),
            );
        }
        if let Some(v) = cache[IDX_USE_NSV_H] {
            out.insert("use_nsv_h".to_string(), SettingValue::Bool(v != 0));
        }
        if let Some(v) = cache[IDX_DR_LEV1] {
            out.insert(
                "alarm_dr_l1_usv_h".to_string(),
                SettingValue::Float(f64::from(v) / 100.0),
            );
        }
        if let Some(v) = cache[IDX_DR_LEV2] {
            out.insert(
                "alarm_dr_l2_usv_h".to_string(),
                SettingValue::Float(f64::from(v) / 100.0),
            );
        }
        if let Some(v) = cache[IDX_DS_LEV1] {
            out.insert(
                "alarm_dose_l1_usv".to_string(),
                SettingValue::Float(f64::from(v) / 100.0),
            );
        }
        if let Some(v) = cache[IDX_DS_LEV2] {
            out.insert(
                "alarm_dose_l2_usv".to_string(),
                SettingValue::Float(f64::from(v) / 100.0),
            );
        }
        if let Some(v) = cache[IDX_CR_LEV1] {
            out.insert(
                "alarm_cr_l1_cps".to_string(),
                SettingValue::Float(f64::from(v) / 10.0),
            );
        }
        if let Some(v) = cache[IDX_CR_LEV2] {
            out.insert(
                "alarm_cr_l2_cps".to_string(),
                SettingValue::Float(f64::from(v) / 10.0),
            );
        }

        if self.has_spectrum.load(Ordering::Relaxed)
            && let Some(coeffs) = *self
                .calib_coeff
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
        {
            out.insert(
                "calibration".to_string(),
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
                .unwrap_or_else(PoisonError::into_inner) = Some(calib);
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
            .unwrap_or_else(PoisonError::into_inner) =
            Some([f64::from(a2), f64::from(a1), f64::from(a0)]);

        Ok(())
    }
}

#[cfg(test)]
mod subword_tests {
    use super::*;

    #[test]
    fn normalize_probed_vsfr_rejects_upper_garbage_when_zero_and_accepts_clean_high_byte() {
        // Low-byte packed OFF (0) with uninitialized upper garbage must decode as 0 (OFF).
        assert_eq!(RadiacodeDriver::normalize_probed_vsfr(IDX_SOUND_ON, 0x4200_0000), 0);
        assert_eq!(RadiacodeDriver::normalize_probed_vsfr(IDX_SOUND_ON, 0x0102_0300), 0);
        assert_eq!(RadiacodeDriver::normalize_probed_vsfr(IDX_VIBRO_ON, 0x00FF_0000), 0);
        assert_eq!(RadiacodeDriver::normalize_probed_vsfr(IDX_VIBRO_CTRL, 0xAB12_0000), 0);
        assert_eq!(RadiacodeDriver::normalize_probed_vsfr(IDX_SOUND_CTRL, 0x0102_0000), 0);

        // Clean high-byte packed firmwares (`0x0100_0000` for bool ON, `0x0200_0000` for DispDir/OffTime).
        assert_eq!(RadiacodeDriver::normalize_probed_vsfr(IDX_SOUND_ON, 0x0100_0000), 1);
        assert_eq!(RadiacodeDriver::normalize_probed_vsfr(IDX_DISP_DIR, 0x0200_0000), 2);
        assert_eq!(RadiacodeDriver::normalize_probed_vsfr(IDX_DISP_OFF_TIME, 0x0300_0000), 3);
        assert_eq!(RadiacodeDriver::normalize_probed_vsfr(IDX_DISP_BRT, 0x0700_0000), 7);
        assert_eq!(RadiacodeDriver::normalize_probed_vsfr(IDX_VIBRO_CTRL, 0x00FD_0000), 0xFD);

        // Standard low-byte packed values.
        assert_eq!(RadiacodeDriver::normalize_probed_vsfr(IDX_SOUND_ON, 0x0000_0001), 1);
        assert_eq!(RadiacodeDriver::normalize_probed_vsfr(IDX_SOUND_ON, 0x0000_0000), 0);
    }
}
