//! [`DeviceDriver`] (and USB [`HvControl`]) implementation for ORTEC `Detective-X`
//! (HTTP `/remote/v1/...` + USB) and legacy `Detective`-family USB spectrometers, backed
//! natively by [`detective_x::DetectiveX`].

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use detective_x::{
    AudioVolume, ClickerSensitivity, DetectiveUsbVariant, GateMode, GpsFix, Polarity,
};
use ndarray::Array1;

use crate::device_wrapper_base::{
    ConnectionType, SettingDescriptor, SettingKind, SettingValue, SupportedSetting,
    WrappedRealTimePackage, WrappedSpectrumPackage, WrappedStatusPackage,
};
use crate::devices::DeviceKind;
use crate::devices::ortec_common::{
    OrtecLifecycleLink, i64_to_f64, map_detective_x_error, rounded_f64_to_u32, unix_timestamp_secs,
    unix_timestamp_u64,
};
use crate::driver::{
    CpsEstimator, DeviceDriver, DeviceError, DeviceInfo, HvControl, HvRampingGuard,
    apply_standard_setting, compute_dead_time_pct, hv_and_amp_schema,
};
use crate::gps::GpsData;
use crate::link::{LinkError, ReconnectPolicy};

const DETECTIVE_X_CHANNELS: usize = 0x4000;
const LEGACY_DETECTIVE_CHANNELS: usize = 8_192;
const MAX_HV_VOLTS: f64 = 5_000.0;
const FINE_GAIN_MIN: f64 = 0.45;
const FINE_GAIN_MAX: f64 = 1.0;
const MAX_PRESET_SECS: f64 = 86_400.0;

const COARSE_GAIN_OPTIONS: &[&str] = &["1", "2", "4", "8", "16", "32"];
const CONV_GAIN_OPTIONS: &[&str] = &["512", "1024", "2048", "4096", "8192", "16384"];
const POLARITY_OPTIONS: &[&str] = &["Positive", "Negative"];
const GATE_MODE_OPTIONS: &[&str] = &["Off", "Coincident", "Anticoincident", "Inhibit"];
const AUDIO_VOLUME_OPTIONS: &[&str] = &["Mute", "Soft", "Medium", "Loud"];
const CLICKER_SENS_OPTIONS: &[&str] = &["Maximum", "High", "Medium", "Low"];

/// ORTEC `Detective-X` / `Detective`-family protocol driver backed by [`detective_x::DetectiveX`].
pub struct DetectiveXDriver {
    base_url: Option<String>,
    channels: AtomicUsize,
    client: Arc<RwLock<Option<Arc<detective_x::DetectiveX>>>>,
    connection_type: ConnectionType,
    cps_estimator: Mutex<CpsEstimator>,
    device_name: String,
    hv_ramping: AtomicBool,
    is_usb: bool,
    latest_dead_time: Mutex<f64>,
    latest_gps: Mutex<Option<GpsData>>,
    link: Arc<OrtecLifecycleLink>,
    model: String,
    risetime_min_us: Mutex<f64>,
    use_gps: bool,
}

impl fmt::Debug for DetectiveXDriver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DetectiveXDriver")
            .field("device_name", &self.device_name)
            .field("model", &self.model)
            .field("base_url", &self.base_url)
            .field("connection_type", &self.connection_type)
            .field("channels", &self.channels.load(Ordering::Relaxed))
            .field("link", &self.link)
            .finish_non_exhaustive()
    }
}

impl DetectiveXDriver {
    async fn apply_usb_audio_or_stabilizer(
        usb: &detective_x::DetectiveXUsb,
        id: &str,
        value: SettingValue,
    ) -> Result<(), DeviceError> {
        match id {
            "headphone_volume" => {
                let SettingValue::Choice(choice) = value else {
                    return Err(DeviceError::Protocol(
                        "Detective-X headphone_volume expects SettingValue::Choice".into(),
                    ));
                };
                let vol = Self::parse_audio_volume(&choice)?;
                usb.audio()
                    .set_headphone_volume(vol)
                    .await
                    .map_err(map_detective_x_error)
            }
            "speaker_volume" => {
                let SettingValue::Choice(choice) = value else {
                    return Err(DeviceError::Protocol(
                        "Detective-X speaker_volume expects SettingValue::Choice".into(),
                    ));
                };
                let vol = Self::parse_audio_volume(&choice)?;
                usb.audio()
                    .set_speaker_volume(vol)
                    .await
                    .map_err(map_detective_x_error)
            }
            "clicker_sensitivity" => {
                let SettingValue::Choice(choice) = value else {
                    return Err(DeviceError::Protocol(
                        "Detective-X clicker_sensitivity expects SettingValue::Choice".into(),
                    ));
                };
                let sens = Self::parse_clicker_sensitivity(&choice)?;
                usb.audio()
                    .set_clicker_sensitivity(sens)
                    .await
                    .map_err(map_detective_x_error)
            }
            "gain_stabilizer" => {
                let SettingValue::Bool(enabled) = value else {
                    return Err(DeviceError::Protocol(
                        "Detective-X gain_stabilizer expects SettingValue::Bool".into(),
                    ));
                };
                if enabled {
                    usb.stabilizer().enable_gain().await
                } else {
                    usb.stabilizer().disable_gain().await
                }
                .map_err(map_detective_x_error)
            }
            "zero_stabilizer" => {
                let SettingValue::Bool(enabled) = value else {
                    return Err(DeviceError::Protocol(
                        "Detective-X zero_stabilizer expects SettingValue::Bool".into(),
                    ));
                };
                if enabled {
                    usb.stabilizer().enable_zero().await
                } else {
                    usb.stabilizer().disable_zero().await
                }
                .map_err(map_detective_x_error)
            }
            _ => Err(DeviceError::NotSupported("unknown or incompatible setting")),
        }
    }

    async fn apply_usb_setting(&self, id: &str, value: SettingValue) -> Result<(), DeviceError> {
        let dev = self.client()?;
        let usb_required = || DeviceError::NotSupported("Detective-X setting requires USB");
        match id {
            "hv_polarity" => {
                let SettingValue::Choice(choice) = value else {
                    return Err(DeviceError::Protocol(
                        "Detective-X hv_polarity expects SettingValue::Choice".into(),
                    ));
                };
                let pol = Self::parse_polarity(&choice)?;
                let usb = dev.as_usb().ok_or_else(usb_required)?;
                usb.hv()
                    .set_polarity(pol)
                    .await
                    .map_err(map_detective_x_error)
            }
            "coarse_gain" => {
                let coarse = Self::parse_u32_choice_or_int(id, &value)?;
                let usb = dev.as_usb().ok_or_else(usb_required)?;
                usb.amp()
                    .set_coarse_gain(coarse)
                    .await
                    .map_err(map_detective_x_error)
            }
            "conversion_gain" => {
                let conv = Self::parse_u32_choice_or_int(id, &value)?;
                let usb = dev.as_usb().ok_or_else(usb_required)?;
                usb.amp()
                    .set_conversion_gain(conv)
                    .await
                    .map_err(map_detective_x_error)?;
                self.channels.store(conv as usize, Ordering::Relaxed);
                Ok(())
            }
            "shaping_risetime_us" | "shaping_flattop_us" | "live_preset" | "real_preset" => {
                let usb = dev.as_usb().ok_or_else(usb_required)?;
                Self::apply_usb_shaping_or_preset(usb, id, value).await
            }
            "gate_mode" => {
                let SettingValue::Choice(choice) = value else {
                    return Err(DeviceError::Protocol(
                        "Detective-X gate_mode expects SettingValue::Choice".into(),
                    ));
                };
                let mode = Self::parse_gate_mode(&choice)?;
                let usb = dev.as_usb().ok_or_else(usb_required)?;
                usb.gate()
                    .set_mode(mode)
                    .await
                    .map_err(map_detective_x_error)
            }
            "cooler_setpoint_k" => {
                let kelvin = Self::parse_cooler_setpoint(&value)?;
                let usb = dev.as_usb().ok_or_else(usb_required)?;
                usb.cooler()
                    .set_setpoint(kelvin)
                    .await
                    .map_err(map_detective_x_error)
            }
            "headphone_volume"
            | "speaker_volume"
            | "clicker_sensitivity"
            | "gain_stabilizer"
            | "zero_stabilizer" => {
                let usb = dev.as_usb().ok_or_else(usb_required)?;
                Self::apply_usb_audio_or_stabilizer(usb, id, value).await
            }
            _ => apply_standard_setting(self, id, value).await,
        }
    }

    async fn apply_usb_shaping_or_preset(
        usb: &detective_x::DetectiveXUsb,
        id: &str,
        value: SettingValue,
    ) -> Result<(), DeviceError> {
        match id {
            "shaping_risetime_us" => {
                let rise_us = Self::setting_to_f64(id, &value)?;
                usb.shaping()
                    .set_rise_time_us(rise_us)
                    .await
                    .map(|_| ())
                    .map_err(map_detective_x_error)
            }
            "shaping_flattop_us" => {
                let flat_us = Self::setting_to_f64(id, &value)?;
                usb.shaping()
                    .set_flat_top_us(flat_us)
                    .await
                    .map(|_| ())
                    .map_err(map_detective_x_error)
            }
            "live_preset" => {
                let dur = Self::setting_to_duration(id, &value)?;
                usb.presets()
                    .set_live_time(dur)
                    .await
                    .map(|_| ())
                    .map_err(map_detective_x_error)
            }
            "real_preset" => {
                let dur = Self::setting_to_duration(id, &value)?;
                usb.presets()
                    .set_real_time(dur)
                    .await
                    .map(|_| ())
                    .map_err(map_detective_x_error)
            }
            _ => Err(DeviceError::NotSupported("unknown or incompatible setting")),
        }
    }

    /// Returns the base URL of the HTTP REST endpoint, if this driver uses HTTP.
    #[must_use]
    pub fn base_url(&self) -> Option<&str> {
        self.base_url.as_deref()
    }

    fn build_usb_amp_and_shaping_schema(channels: usize, rise_min: f64) -> Vec<SettingDescriptor> {
        let to_strings =
            |opts: &[&str]| -> Vec<String> { opts.iter().map(|&opt| opt.to_owned()).collect() };
        vec![
            SettingDescriptor {
                id: "hv_polarity",
                group: "High Voltage",
                label: "HV Polarity",
                kind: SettingKind::Choice {
                    options: to_strings(POLARITY_OPTIONS),
                },
                default_value: SettingValue::Choice("Positive".to_owned()),
                live_apply: false,
            },
            SettingDescriptor {
                id: "coarse_gain",
                group: "Amplifier",
                label: "Coarse Gain",
                kind: SettingKind::Choice {
                    options: to_strings(COARSE_GAIN_OPTIONS),
                },
                default_value: SettingValue::Choice("1".to_owned()),
                live_apply: false,
            },
            SettingDescriptor {
                id: "conversion_gain",
                group: "Amplifier",
                label: "Conversion Gain (Channels)",
                kind: SettingKind::Choice {
                    options: to_strings(CONV_GAIN_OPTIONS),
                },
                default_value: SettingValue::Choice(channels.to_string()),
                live_apply: false,
            },
            SettingDescriptor {
                id: "shaping_risetime_us",
                group: "Shaping",
                label: "Shaping Rise Time",
                kind: SettingKind::Float {
                    min: rise_min,
                    max: 23.0_f64,
                    step: 0.2_f64,
                    unit: "us",
                },
                default_value: SettingValue::Float(1.2),
                live_apply: false,
            },
            SettingDescriptor {
                id: "shaping_flattop_us",
                group: "Shaping",
                label: "Shaping Flat Top",
                kind: SettingKind::Float {
                    min: 0.3_f64,
                    max: 2.4_f64,
                    step: 0.1_f64,
                    unit: "us",
                },
                default_value: SettingValue::Float(0.8),
                live_apply: false,
            },
            SettingDescriptor {
                id: "gate_mode",
                group: "Gating",
                label: "Gate Mode",
                kind: SettingKind::Choice {
                    options: to_strings(GATE_MODE_OPTIONS),
                },
                default_value: SettingValue::Choice("Off".to_owned()),
                live_apply: false,
            },
            SettingDescriptor {
                id: "cooler_setpoint_k",
                group: "Cooler",
                label: "Cooler Setpoint",
                kind: SettingKind::Int {
                    min: 90,
                    max: 150,
                    unit: "K",
                },
                default_value: SettingValue::Int(95),
                live_apply: false,
            },
        ]
    }

    fn build_usb_audio_and_preset_schema() -> Vec<SettingDescriptor> {
        let to_strings =
            |opts: &[&str]| -> Vec<String> { opts.iter().map(|&opt| opt.to_owned()).collect() };
        vec![
            SettingDescriptor {
                id: "headphone_volume",
                group: "Audio",
                label: "Headphone Volume",
                kind: SettingKind::Choice {
                    options: to_strings(AUDIO_VOLUME_OPTIONS),
                },
                default_value: SettingValue::Choice("Medium".to_owned()),
                live_apply: true,
            },
            SettingDescriptor {
                id: "speaker_volume",
                group: "Audio",
                label: "Speaker Volume",
                kind: SettingKind::Choice {
                    options: to_strings(AUDIO_VOLUME_OPTIONS),
                },
                default_value: SettingValue::Choice("Medium".to_owned()),
                live_apply: true,
            },
            SettingDescriptor {
                id: "clicker_sensitivity",
                group: "Audio",
                label: "Clicker Sensitivity",
                kind: SettingKind::Choice {
                    options: to_strings(CLICKER_SENS_OPTIONS),
                },
                default_value: SettingValue::Choice("Medium".to_owned()),
                live_apply: true,
            },
            SettingDescriptor {
                id: "gain_stabilizer",
                group: "Stabilizer",
                label: "Gain Stabilizer",
                kind: SettingKind::Bool,
                default_value: SettingValue::Bool(false),
                live_apply: true,
            },
            SettingDescriptor {
                id: "zero_stabilizer",
                group: "Stabilizer",
                label: "Zero Stabilizer",
                kind: SettingKind::Bool,
                default_value: SettingValue::Bool(false),
                live_apply: true,
            },
            SettingDescriptor {
                id: "live_preset",
                group: "Presets",
                label: "Live Time Preset",
                kind: SettingKind::Float {
                    min: 0.0_f64,
                    max: MAX_PRESET_SECS,
                    step: 1.0_f64,
                    unit: "s",
                },
                default_value: SettingValue::Float(0.0),
                live_apply: false,
            },
            SettingDescriptor {
                id: "real_preset",
                group: "Presets",
                label: "Real Time Preset",
                kind: SettingKind::Float {
                    min: 0.0_f64,
                    max: MAX_PRESET_SECS,
                    step: 1.0_f64,
                    unit: "s",
                },
                default_value: SettingValue::Float(0.0),
                live_apply: false,
            },
        ]
    }

    fn build_usb_settings_schema(channels: usize, rise_min: f64) -> Vec<SettingDescriptor> {
        let mut settings_schema = hv_and_amp_schema(
            MAX_HV_VOLTS,
            FINE_GAIN_MIN,
            FINE_GAIN_MAX,
            channels.saturating_sub(1),
        );
        settings_schema.extend(Self::build_usb_amp_and_shaping_schema(channels, rise_min));
        settings_schema.extend(Self::build_usb_audio_and_preset_schema());
        settings_schema
    }

    fn client(&self) -> Result<Arc<detective_x::DetectiveX>, DeviceError> {
        if self.link.is_closed() {
            return Err(DeviceError::Link(LinkError::Disconnected(format!(
                "{} link closed",
                self.device_name
            ))));
        }
        self.client
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .ok_or_else(|| {
                DeviceError::Link(LinkError::Disconnected(format!(
                    "{} link closed",
                    self.device_name
                )))
            })
    }

    const fn format_audio_volume(vol: AudioVolume) -> &'static str {
        match vol {
            AudioVolume::Mute => "Mute",
            AudioVolume::Soft => "Soft",
            AudioVolume::Medium => "Medium",
            AudioVolume::Loud => "Loud",
        }
    }

    const fn format_clicker_sensitivity(sens: ClickerSensitivity) -> &'static str {
        match sens {
            ClickerSensitivity::Maximum => "Maximum",
            ClickerSensitivity::High => "High",
            ClickerSensitivity::Medium => "Medium",
            ClickerSensitivity::Low => "Low",
        }
    }

    const fn format_gate_mode(mode: GateMode) -> &'static str {
        match mode {
            GateMode::Off => "Off",
            GateMode::Coincident => "Coincident",
            GateMode::Anticoincident => "Anticoincident",
            GateMode::Inhibit => "Inhibit",
        }
    }

    const fn format_polarity(pol: Polarity) -> &'static str {
        match pol {
            Polarity::Positive => "Positive",
            Polarity::Negative => "Negative",
        }
    }

    /// Wraps an already-constructed [`detective_x::DetectiveX`] client (HTTP or USB), deriving
    /// the lifecycle link name from the underlying transport endpoint.
    #[must_use]
    pub fn from_client<S: Into<String>>(
        client: detective_x::DetectiveX,
        device_name: S,
        use_gps: bool,
    ) -> Self {
        let link_name = match &client {
            detective_x::DetectiveX::Http(http) => format!("HTTP:{}", http.base_url()),
            detective_x::DetectiveX::Usb(usb) => {
                let pid = usb.variant().pid();
                usb.serial_number().map_or_else(
                    || format!("USB:{:04x}:{pid:04x}", detective_x::VID_ORTEC),
                    |serial_str| {
                        format!("USB:{:04x}:{pid:04x}:{serial_str}", detective_x::VID_ORTEC)
                    },
                )
            }
        };
        Self::from_client_with_link_name(client, device_name, link_name, use_gps)
    }

    /// Wraps an already-constructed [`detective_x::DetectiveX`] client with an explicit link name.
    #[must_use]
    pub fn from_client_with_link_name<S1: Into<String>, S2: Into<String>>(
        client: detective_x::DetectiveX,
        device_name: S1,
        link_name: S2,
        use_gps: bool,
    ) -> Self {
        let (model, base_url, connection_type, is_usb, initial_channels, policy) = match &client {
            detective_x::DetectiveX::Http(http) => (
                "Detective-X".to_owned(),
                Some(http.base_url().to_owned()),
                ConnectionType::Network,
                false,
                DETECTIVE_X_CHANNELS,
                ReconnectPolicy::network_default(),
            ),
            detective_x::DetectiveX::Usb(usb) => {
                let ch = if matches!(
                    usb.variant(),
                    DetectiveUsbVariant::DetectiveX | DetectiveUsbVariant::DetectiveXBoard
                ) {
                    DETECTIVE_X_CHANNELS
                } else {
                    LEGACY_DETECTIVE_CHANNELS
                };
                (
                    usb.variant().model_name().to_owned(),
                    None,
                    ConnectionType::Usb,
                    true,
                    ch,
                    ReconnectPolicy::never(),
                )
            }
        };

        let shared_client = Arc::new(RwLock::new(Some(Arc::new(client))));
        let close_ref = Arc::downgrade(&shared_client);
        let mut lifecycle = OrtecLifecycleLink::new(link_name, policy).with_on_close(move || {
            if let Some(cell) = close_ref.upgrade() {
                *cell.write().unwrap_or_else(PoisonError::into_inner) = None;
            }
        });

        if !is_usb {
            let reconnect_ref = Arc::downgrade(&shared_client);
            lifecycle = lifecycle.with_reconnect(move |_cancel| {
                let cell_weak = std::sync::Weak::clone(&reconnect_ref);
                async move {
                    let Some(cell) = cell_weak.upgrade() else {
                        return Err(LinkError::Disconnected("Detective-X driver dropped".into()));
                    };
                    let dev = cell.read().unwrap_or_else(PoisonError::into_inner).clone();
                    let Some(dev) = dev else {
                        return Err(LinkError::Disconnected(
                            "Detective-X HTTP link closed".into(),
                        ));
                    };
                    let Some(http) = dev.as_http() else {
                        return Err(LinkError::Disconnected(
                            "Detective-X HTTP link closed".into(),
                        ));
                    };
                    http.probe_health()
                        .await
                        .map(|_| ())
                        .map_err(super::map_detective_x_error_to_link)
                }
            });
        }

        Self {
            base_url,
            channels: AtomicUsize::new(initial_channels),
            client: shared_client,
            connection_type,
            cps_estimator: Mutex::new(CpsEstimator::new()),
            device_name: device_name.into(),
            hv_ramping: AtomicBool::new(false),
            is_usb,
            latest_dead_time: Mutex::new(f64::NAN),
            latest_gps: Mutex::new(None),
            link: Arc::new(lifecycle),
            model,
            risetime_min_us: Mutex::new(0.8),
            use_gps,
        }
    }

    /// Returns the shared [`OrtecLifecycleLink`] owned by this driver for supervision by
    /// [`DeviceRunner`](crate::runner::DeviceRunner).
    #[must_use]
    pub const fn link(&self) -> &Arc<OrtecLifecycleLink> {
        &self.link
    }

    fn optional_usb_err<T>(res: detective_x::Result<T>) -> Result<Option<T>, DeviceError> {
        match res {
            Ok(val) => Ok(Some(val)),
            Err(
                detective_x::DetectiveXError::CommandRejected { .. }
                | detective_x::DetectiveXError::UnsupportedFeature { .. },
            ) => Ok(None),
            Err(err) => Err(map_detective_x_error(err)),
        }
    }

    fn parse_audio_volume(label: &str) -> Result<AudioVolume, DeviceError> {
        match label.trim().to_ascii_lowercase().as_str() {
            "mute" | "0" => Ok(AudioVolume::Mute),
            "soft" | "1" => Ok(AudioVolume::Soft),
            "medium" | "2" => Ok(AudioVolume::Medium),
            "loud" | "3" => Ok(AudioVolume::Loud),
            other => Err(DeviceError::Protocol(format!(
                "invalid Detective-X audio volume {other:?}"
            ))),
        }
    }

    fn parse_clicker_sensitivity(label: &str) -> Result<ClickerSensitivity, DeviceError> {
        match label.trim().to_ascii_lowercase().as_str() {
            "maximum" | "max" | "0" => Ok(ClickerSensitivity::Maximum),
            "high" | "1" => Ok(ClickerSensitivity::High),
            "medium" | "med" | "2" => Ok(ClickerSensitivity::Medium),
            "low" | "3" => Ok(ClickerSensitivity::Low),
            other => Err(DeviceError::Protocol(format!(
                "invalid Detective-X clicker sensitivity {other:?}"
            ))),
        }
    }

    fn parse_cooler_setpoint(value: &SettingValue) -> Result<u32, DeviceError> {
        match value {
            SettingValue::Int(val) => u32::try_from(*val)
                .ok()
                .ok_or_else(|| DeviceError::Protocol(format!("invalid cooler_setpoint_k {val}"))),
            SettingValue::Float(val) => rounded_f64_to_u32(*val).ok_or_else(|| {
                DeviceError::Protocol(
                    "Detective-X cooler_setpoint_k expects an integer value".into(),
                )
            }),
            SettingValue::Bool(_)
            | SettingValue::Choice(_)
            | SettingValue::CalibrationPoly(_)
            | SettingValue::Action => Err(DeviceError::Protocol(
                "Detective-X cooler_setpoint_k expects an integer value".into(),
            )),
        }
    }

    fn parse_gate_mode(label: &str) -> Result<GateMode, DeviceError> {
        match label.trim().to_ascii_lowercase().as_str() {
            "off" | "0" => Ok(GateMode::Off),
            "coincident" | "coincidence" | "coi" | "1" => Ok(GateMode::Coincident),
            "anticoincident" | "anticoincidence" | "ant" | "2" => Ok(GateMode::Anticoincident),
            "inhibit" | "inh" | "3" => Ok(GateMode::Inhibit),
            other => Err(DeviceError::Protocol(format!(
                "invalid Detective-X gate mode {other:?}"
            ))),
        }
    }

    fn parse_polarity(label: &str) -> Result<Polarity, DeviceError> {
        match label.trim().to_ascii_lowercase().as_str() {
            "positive" | "pos" | "+" => Ok(Polarity::Positive),
            "negative" | "neg" | "-" => Ok(Polarity::Negative),
            other => Err(DeviceError::Protocol(format!(
                "invalid Detective-X HV polarity {other:?}"
            ))),
        }
    }

    fn parse_u32_choice_or_int(id: &str, value: &SettingValue) -> Result<u32, DeviceError> {
        match value {
            SettingValue::Choice(choice) => choice.trim().parse::<u32>().ok().ok_or_else(|| {
                DeviceError::Protocol(format!("invalid Detective-X {id} {choice:?}"))
            }),
            SettingValue::Int(val) => u32::try_from(*val)
                .ok()
                .ok_or_else(|| DeviceError::Protocol(format!("invalid Detective-X {id} {val}"))),
            SettingValue::Bool(_)
            | SettingValue::Float(_)
            | SettingValue::CalibrationPoly(_)
            | SettingValue::Action => Err(DeviceError::Protocol(format!(
                "Detective-X {id} expects SettingValue::Choice"
            ))),
        }
    }

    async fn read_usb_optional_settings(
        usb: &detective_x::DetectiveXUsb,
        out: &mut HashMap<String, SettingValue>,
    ) -> Result<(), DeviceError> {
        let gate = Self::optional_usb_err(usb.gate().mode().await)?;
        let stab = Self::optional_usb_err(usb.stabilizer().status().await)?;
        let presets = Self::optional_usb_err(usb.presets().status().await)?;
        let cooler = Self::optional_usb_err(usb.cooler().status().await)?;
        let hp_vol = Self::optional_usb_err(usb.audio().headphone_volume().await)?;
        let spk_vol = Self::optional_usb_err(usb.audio().speaker_volume().await)?;
        let click_sens = Self::optional_usb_err(usb.audio().clicker_sensitivity().await)?;

        if let Some(gate_mode) = gate {
            out.insert(
                "gate_mode".to_owned(),
                SettingValue::Choice(Self::format_gate_mode(gate_mode).to_owned()),
            );
        }
        if let Some(cooler_st) = cooler
            && cooler_st.cooler_set_point > 0.0_f64
            && let Some(kelvin) = rounded_f64_to_u32(cooler_st.cooler_set_point)
        {
            out.insert(
                "cooler_setpoint_k".to_owned(),
                SettingValue::Int(i64::from(kelvin)),
            );
        }
        if let Some(vol) = hp_vol {
            out.insert(
                "headphone_volume".to_owned(),
                SettingValue::Choice(Self::format_audio_volume(vol).to_owned()),
            );
        }
        if let Some(vol) = spk_vol {
            out.insert(
                "speaker_volume".to_owned(),
                SettingValue::Choice(Self::format_audio_volume(vol).to_owned()),
            );
        }
        if let Some(sens) = click_sens {
            out.insert(
                "clicker_sensitivity".to_owned(),
                SettingValue::Choice(Self::format_clicker_sensitivity(sens).to_owned()),
            );
        }
        if let Some(stab_st) = stab {
            out.insert(
                "gain_stabilizer".to_owned(),
                SettingValue::Bool(stab_st.gain.enabled),
            );
            out.insert(
                "zero_stabilizer".to_owned(),
                SettingValue::Bool(stab_st.zero.enabled),
            );
        }
        if let Some(preset_st) = presets {
            out.insert(
                "live_preset".to_owned(),
                SettingValue::Float(preset_st.live_time.map_or(0.0_f64, |dur| dur.as_secs_f64())),
            );
            out.insert(
                "real_preset".to_owned(),
                SettingValue::Float(preset_st.real_time.map_or(0.0_f64, |dur| dur.as_secs_f64())),
            );
        }
        Ok(())
    }

    async fn read_usb_settings(
        &self,
        usb: &detective_x::DetectiveXUsb,
    ) -> Result<HashMap<String, SettingValue>, DeviceError> {
        let hv = usb.hv().status().await.map_err(map_detective_x_error)?;
        let fine_gain = usb.amp().fine_gain().await.map_err(map_detective_x_error)?;
        let coarse_gain = usb
            .amp()
            .coarse_gain()
            .await
            .map_err(map_detective_x_error)?;
        let conv_gain = usb
            .amp()
            .conversion_gain()
            .await
            .map_err(map_detective_x_error)?;
        let lld = usb.amp().lld().await.map_err(map_detective_x_error)?;
        let uld = usb.amp().uld().await.map_err(map_detective_x_error)?;
        let rise = usb
            .shaping()
            .rise_time_us()
            .await
            .map_err(map_detective_x_error)?;
        let flat = usb
            .shaping()
            .flat_top_us()
            .await
            .map_err(map_detective_x_error)?;

        if conv_gain > 0 {
            self.channels.store(conv_gain as usize, Ordering::Relaxed);
        }

        let mut out = HashMap::new();
        out.insert("hv_enabled".to_owned(), SettingValue::Bool(hv.enabled));
        out.insert("hv_volts".to_owned(), SettingValue::Float(hv.target_volts));
        if let Some(pol) = hv.polarity {
            out.insert(
                "hv_polarity".to_owned(),
                SettingValue::Choice(Self::format_polarity(pol).to_owned()),
            );
        }
        out.insert("fine_gain".to_owned(), SettingValue::Float(fine_gain));
        out.insert(
            "coarse_gain".to_owned(),
            SettingValue::Choice(coarse_gain.to_string()),
        );
        out.insert(
            "conversion_gain".to_owned(),
            SettingValue::Choice(conv_gain.to_string()),
        );
        out.insert("lld".to_owned(), SettingValue::Int(i64::from(lld)));
        out.insert("uld".to_owned(), SettingValue::Int(i64::from(uld)));
        out.insert("shaping_risetime_us".to_owned(), SettingValue::Float(rise));
        out.insert("shaping_flattop_us".to_owned(), SettingValue::Float(flat));
        Self::read_usb_optional_settings(usb, &mut out).await?;
        Ok(out)
    }

    fn record_gps(&self, fix: Option<GpsFix>, now_secs: u64) -> GpsData {
        let gps = fix.map_or_else(
            || GpsData {
                source: "DetectiveX".into(),
                latitude: None,
                longitude: None,
                valid: false,
                timestamp: now_secs,
                ..Default::default()
            },
            |gps_fix| GpsData {
                source: "DetectiveX".into(),
                latitude: Some(gps_fix.latitude),
                longitude: Some(gps_fix.longitude),
                valid: true,
                timestamp: now_secs,
                ..Default::default()
            },
        );
        *self
            .latest_gps
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(gps.clone());
        gps
    }

    fn reset_estimators(&self) {
        *self
            .latest_dead_time
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = f64::NAN;
        self.cps_estimator
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .reset();
    }

    fn setting_to_duration(id: &str, value: &SettingValue) -> Result<Duration, DeviceError> {
        let secs = Self::setting_to_f64(id, value)?;
        if !(0.0_f64..=MAX_PRESET_SECS).contains(&secs) {
            return Err(DeviceError::Protocol(format!(
                "Detective-X `{id}` value {secs} s out of range [0, {MAX_PRESET_SECS}]"
            )));
        }
        Ok(Duration::from_secs_f64(secs))
    }

    fn setting_to_f64(id: &str, value: &SettingValue) -> Result<f64, DeviceError> {
        match value {
            SettingValue::Float(val) if val.is_finite() => Ok(*val),
            SettingValue::Int(val) => Ok(i64_to_f64(*val)),
            SettingValue::Float(_)
            | SettingValue::Bool(_)
            | SettingValue::Choice(_)
            | SettingValue::CalibrationPoly(_)
            | SettingValue::Action => Err(DeviceError::Protocol(format!(
                "Detective-X setting `{id}` expects a finite numeric value"
            ))),
        }
    }
}

#[async_trait]
impl DeviceDriver for DetectiveXDriver {
    async fn apply_setting(&self, id: &str, value: SettingValue) -> Result<(), DeviceError> {
        if !self.is_usb {
            return apply_standard_setting(self, id, value).await;
        }
        self.apply_usb_setting(id, value).await
    }

    fn hv_control(&self) -> Option<&dyn HvControl> {
        self.is_usb.then_some(self)
    }

    fn info(&self) -> DeviceInfo {
        let channels = self.channels.load(Ordering::Relaxed);
        if !self.is_usb {
            return DeviceInfo {
                name: self.device_name.clone(),
                model: self.model.clone(),
                kind: DeviceKind::DetectiveX,
                channels,
                connection_type: self.connection_type,
                supported_settings: Vec::new(),
                settings_schema: Vec::new(),
            };
        }

        let rise_min = *self
            .risetime_min_us
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let settings_schema = Self::build_usb_settings_schema(channels, rise_min);

        DeviceInfo {
            name: self.device_name.clone(),
            model: self.model.clone(),
            kind: DeviceKind::DetectiveX,
            channels,
            connection_type: self.connection_type,
            supported_settings: vec![SupportedSetting::HvAndAmp],
            settings_schema,
        }
    }

    async fn on_reconnect(&self) -> Result<(), DeviceError> {
        self.hv_ramping.store(false, Ordering::Release);
        self.reset_estimators();

        let dev = self.client()?;
        match dev.as_ref() {
            detective_x::DetectiveX::Http(http) => {
                let st = http
                    .instrument_status()
                    .await
                    .map_err(map_detective_x_error)?;
                if self.use_gps {
                    drop(self.record_gps(st.gps, unix_timestamp_u64()));
                }
                match http.fetch_calibration().await {
                    Ok(_) => {}
                    Err(
                        detective_x::DetectiveXError::Http {
                            status: Some(404), ..
                        }
                        | detective_x::DetectiveXError::Protocol(_),
                    ) => {
                        tracing::warn!(
                            device = %self.device_name,
                            "Detective-X calibration unavailable; continuing without cached calibration"
                        );
                    }
                    Err(err) => return Err(map_detective_x_error(err)),
                }
                let started = http
                    .start_or_continue()
                    .await
                    .map_err(map_detective_x_error)?;
                tracing::debug!(
                    device = %self.device_name,
                    started_new = started,
                    "Detective-X HTTP attached non-destructively"
                );
            }
            detective_x::DetectiveX::Usb(usb) => {
                let conv = usb
                    .amp()
                    .conversion_gain()
                    .await
                    .map_err(map_detective_x_error)?;
                if conv > 0 {
                    self.channels.store(conv as usize, Ordering::Relaxed);
                }
                if let Ok(min_us) = usb.shaping().rise_time_min_us().await {
                    *self
                        .risetime_min_us
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = min_us;
                }
                let running = usb
                    .acquisition()
                    .is_running()
                    .await
                    .map_err(map_detective_x_error)?;
                if !running {
                    usb.acquisition()
                        .start()
                        .await
                        .map_err(map_detective_x_error)?;
                }
                tracing::debug!(
                    device = %self.device_name,
                    already_running = running,
                    channels = conv,
                    "Detective-X USB attached non-destructively"
                );
            }
        }
        Ok(())
    }

    async fn read_gps(&self) -> Option<GpsData> {
        if !self.use_gps {
            return None;
        }
        if !self.is_usb {
            return self
                .latest_gps
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
        }

        let live_fix = if let Ok(dev) = self.client()
            && let Some(usb) = dev.as_usb()
        {
            usb.cooler().gps().await.ok()
        } else {
            None
        };

        live_fix.map_or_else(
            || {
                self.latest_gps
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone()
            },
            |fix| Some(self.record_gps(fix, unix_timestamp_u64())),
        )
    }

    async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
        if self.hv_ramping.load(Ordering::Acquire) {
            return Ok(WrappedRealTimePackage {
                cps: 0.0,
                dr: f64::NAN,
                timestamp: unix_timestamp_secs(),
                ..Default::default()
            });
        }

        let dev = self.client()?;
        let (cps, dr, dead_time) = match dev.as_ref() {
            detective_x::DetectiveX::Http(http) => {
                let rates = http
                    .read_dose_count_rate()
                    .await
                    .map_err(map_detective_x_error)?;
                let dt = http.latest_dead_time_pct().await.unwrap_or_else(|| {
                    *self
                        .latest_dead_time
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                });
                (rates.gamma.count_rate_cps, rates.gamma.dose_rate_usv_h, dt)
            }
            detective_x::DetectiveX::Usb(usb) => match usb.cooler().hprds().await {
                Ok(hprds) => {
                    let live = f64::from(hprds.live_time_ticks) * 0.020_f64;
                    let real = f64::from(hprds.true_time_ticks) * 0.020_f64;
                    let dt = compute_dead_time_pct(live, real);
                    let dr = if hprds.dose.is_finite() && hprds.dose >= 0.0 {
                        f64::from(hprds.dose)
                    } else {
                        f64::NAN
                    };
                    (f64::from(hprds.crm), dr, dt)
                }
                Err(
                    detective_x::DetectiveXError::CommandRejected { .. }
                    | detective_x::DetectiveXError::UnsupportedFeature { .. },
                ) => {
                    let spec = usb
                        .acquisition()
                        .read_spectrum()
                        .await
                        .map_err(map_detective_x_error)?;
                    let live = spec.live_time.map_or(0.0_f64, |dur| dur.as_secs_f64());
                    let real = spec.real_time.map_or(0.0_f64, |dur| dur.as_secs_f64());
                    let dt = compute_dead_time_pct(live, real);
                    let total_counts: f64 = spec.counts.iter().map(|&count| f64::from(count)).sum();
                    let cps = self
                        .cps_estimator
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .update(total_counts, live)
                        .unwrap_or(0.0_f64);
                    (cps, f64::NAN, dt)
                }
                Err(err) => return Err(map_detective_x_error(err)),
            },
        };

        Ok(WrappedRealTimePackage {
            cps,
            dr,
            dead_time,
            timestamp: unix_timestamp_secs(),
            ..Default::default()
        })
    }

    async fn read_settings(&self) -> Result<HashMap<String, SettingValue>, DeviceError> {
        if !self.is_usb {
            return Ok(HashMap::new());
        }

        let dev = self.client()?;
        let Some(usb) = dev.as_usb() else {
            return Ok(HashMap::new());
        };
        self.read_usb_settings(usb).await
    }

    async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
        let now = unix_timestamp_secs();
        let dev = self.client()?;
        match dev.as_ref() {
            detective_x::DetectiveX::Http(http) => {
                let spec = http.read_spectrum().await.map_err(map_detective_x_error)?;
                if !spec.raw_channel_data.is_empty() {
                    self.channels
                        .store(spec.raw_channel_data.len(), Ordering::Relaxed);
                }
                if let Some(dt) = spec.dead_time_pct {
                    *self
                        .latest_dead_time
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = dt;
                }
                let calib_coeff = spec
                    .calibration
                    .as_ref()
                    .map(detective_x::Calibration::coefficients_descending);
                Ok(WrappedSpectrumPackage {
                    y_axis: Array1::from_vec(spec.raw_channel_data),
                    live_time: spec
                        .spectrum
                        .live_time
                        .map_or(0.0_f64, |dur| dur.as_secs_f64()),
                    real_time: spec.spectrum.real_time.map(|dur| dur.as_secs_f64()),
                    calib_coeff,
                    timestamp: now,
                })
            }
            detective_x::DetectiveX::Usb(usb) => {
                let spec = usb
                    .acquisition()
                    .read_spectrum()
                    .await
                    .map_err(map_detective_x_error)?;
                if !spec.counts.is_empty() {
                    self.channels.store(spec.counts.len(), Ordering::Relaxed);
                }
                let counts: Vec<f64> = spec.counts.into_iter().map(f64::from).collect();
                Ok(WrappedSpectrumPackage {
                    y_axis: Array1::from_vec(counts),
                    live_time: spec.live_time.map_or(0.0_f64, |dur| dur.as_secs_f64()),
                    real_time: spec.real_time.map(|dur| dur.as_secs_f64()),
                    calib_coeff: None,
                    timestamp: now,
                })
            }
        }
    }

    async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
        let now = unix_timestamp_secs();
        let dev = self.client()?;
        match dev.as_ref() {
            detective_x::DetectiveX::Http(http) => {
                let st = http
                    .instrument_status()
                    .await
                    .map_err(map_detective_x_error)?;
                if self.use_gps {
                    drop(self.record_gps(st.gps, unix_timestamp_u64()));
                }
                Ok(WrappedStatusPackage {
                    battery: st.battery_pct,
                    temperature: st.crystal_temp_c.unwrap_or(f64::NAN),
                    connection_type: Some(ConnectionType::Network),
                    timestamp: now,
                    ..Default::default()
                })
            }
            detective_x::DetectiveX::Usb(usb) => {
                let hv = usb.hv().status().await.map_err(map_detective_x_error)?;
                let fine_gain = usb.amp().fine_gain().await.map_err(map_detective_x_error)?;
                let lld = usb.amp().lld().await.map_err(map_detective_x_error)?;
                let uld = usb.amp().uld().await.map_err(map_detective_x_error)?;
                let tel = usb
                    .cooler()
                    .telemetry()
                    .await
                    .map_err(map_detective_x_error)?;
                if self.use_gps {
                    drop(self.record_gps(tel.gps, unix_timestamp_u64()));
                }
                Ok(WrappedStatusPackage {
                    battery: tel.battery_pct,
                    temperature: tel.crystal_temp_c.unwrap_or(f64::NAN),
                    voltage: hv.actual_volts,
                    desired_voltage: hv.target_volts,
                    lower_level_discriminator: f64::from(lld),
                    upper_level_discriminator: f64::from(uld),
                    fine_gain,
                    connection_type: Some(ConnectionType::Usb),
                    timestamp: now,
                    ..Default::default()
                })
            }
        }
    }

    async fn reset_spectrum(&self) -> Result<(), DeviceError> {
        let dev = self.client()?;
        dev.clear().await.map_err(map_detective_x_error)?;
        self.reset_estimators();
        Ok(())
    }

    async fn start_acquisition(&self) -> Result<(), DeviceError> {
        let dev = self.client()?;
        match dev.as_ref() {
            detective_x::DetectiveX::Http(http) => http
                .start_or_continue()
                .await
                .map(|_| ())
                .map_err(map_detective_x_error),
            detective_x::DetectiveX::Usb(usb) => usb
                .acquisition()
                .start()
                .await
                .map_err(map_detective_x_error),
        }
    }

    async fn stop_acquisition(&self) -> Result<(), DeviceError> {
        let dev = self.client()?;
        dev.stop().await.map_err(map_detective_x_error)
    }
}

#[async_trait]
impl HvControl for DetectiveXDriver {
    async fn set_fine_gain(&self, gain: f64) -> Result<(), DeviceError> {
        let dev = self.client()?;
        let Some(usb) = dev.as_usb() else {
            return Err(DeviceError::NotSupported("hv_control requires USB"));
        };
        usb.amp()
            .set_fine_gain(gain)
            .await
            .map(|_| ())
            .map_err(map_detective_x_error)
    }

    async fn set_hv(&self, volts: f64) -> Result<(), DeviceError> {
        if !(0.0_f64..=MAX_HV_VOLTS).contains(&volts) {
            return Err(DeviceError::Protocol(format!(
                "Detective-X HV {volts} V out of range [0, {MAX_HV_VOLTS}]"
            )));
        }
        let target = rounded_f64_to_u32(volts).ok_or_else(|| {
            DeviceError::Protocol(format!(
                "Detective-X HV {volts} V out of range [0, {MAX_HV_VOLTS}]"
            ))
        })?;
        let _ramping = HvRampingGuard::new(&self.hv_ramping);
        let dev = self.client()?;
        let Some(usb) = dev.as_usb() else {
            return Err(DeviceError::NotSupported("hv_control requires USB"));
        };
        usb.hv()
            .set_target(target)
            .await
            .map_err(map_detective_x_error)
    }

    async fn set_hv_enabled(&self, enabled: bool) -> Result<(), DeviceError> {
        let _ramping = HvRampingGuard::new(&self.hv_ramping);
        let dev = self.client()?;
        let Some(usb) = dev.as_usb() else {
            return Err(DeviceError::NotSupported("hv_control requires USB"));
        };
        usb.hv()
            .set_enabled(enabled)
            .await
            .map_err(map_detective_x_error)
    }

    async fn set_lld(&self, lld: f64) -> Result<(), DeviceError> {
        let max_ch_u32 = u32::try_from(self.channels.load(Ordering::Relaxed).saturating_sub(1))
            .unwrap_or(u32::MAX);
        let max_ch = f64::from(max_ch_u32);
        if !(0.0_f64..=max_ch).contains(&lld) {
            return Err(DeviceError::Protocol(format!(
                "Detective-X LLD {lld} out of range [0, {max_ch}]"
            )));
        }
        let ch = rounded_f64_to_u32(lld).ok_or_else(|| {
            DeviceError::Protocol(format!("Detective-X LLD {lld} out of range [0, {max_ch}]"))
        })?;
        let dev = self.client()?;
        let Some(usb) = dev.as_usb() else {
            return Err(DeviceError::NotSupported("hv_control requires USB"));
        };
        usb.amp().set_lld(ch).await.map_err(map_detective_x_error)
    }

    async fn set_uld(&self, uld: f64) -> Result<(), DeviceError> {
        let max_ch_u32 = u32::try_from(self.channels.load(Ordering::Relaxed).saturating_sub(1))
            .unwrap_or(u32::MAX);
        let max_ch = f64::from(max_ch_u32);
        if !(0.0_f64..=max_ch).contains(&uld) {
            return Err(DeviceError::Protocol(format!(
                "Detective-X ULD {uld} out of range [0, {max_ch}]"
            )));
        }
        let ch = rounded_f64_to_u32(uld).ok_or_else(|| {
            DeviceError::Protocol(format!("Detective-X ULD {uld} out of range [0, {max_ch}]"))
        })?;
        let dev = self.client()?;
        let Some(usb) = dev.as_usb() else {
            return Err(DeviceError::NotSupported("hv_control requires USB"));
        };
        usb.amp().set_uld(ch).await.map_err(map_detective_x_error)
    }
}
