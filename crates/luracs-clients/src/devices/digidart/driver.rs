//! [`DeviceDriver`] and [`HvControl`] implementation for ORTEC `digiDART` and `digiDART-LF`
//! over USB and RS-232 serial, backed natively by [`digidart::DigiDart`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use digidart::{BatteryStatus, DigiDartError, DigiDartModel, GateMode, Polarity};
use ndarray::Array1;

use crate::device_wrapper_base::{
    ConnectionType, SettingDescriptor, SettingKind, SettingValue, SupportedSetting,
    WrappedRealTimePackage, WrappedSpectrumPackage, WrappedStatusPackage,
};
use crate::devices::DeviceKind;
use crate::devices::ortec_common::{
    OrtecLifecycleLink, map_digidart_error, unix_timestamp_secs,
};
use crate::driver::{
    DeviceDriver, DeviceError, DeviceInfo, HvControl, HvRampingGuard, apply_standard_setting,
    hv_and_amp_schema,
};
use crate::link::{LinkError, ReconnectPolicy};

const DEFAULT_CHANNELS: usize = 8_192;
const DEFAULT_MAX_HV_VOLTS: f64 = 5_000.0;
const DEFAULT_FINE_GAIN_MIN: f64 = 0.45;
const DEFAULT_FINE_GAIN_MAX: f64 = 1.0;
const MAX_PRESET_SECS: f64 = 86_400.0;

const COARSE_GAIN_OPTIONS: &[&str] = &["1", "2", "4", "8", "16", "32"];
const GATE_MODE_OPTIONS: &[&str] = &["Off", "Coincidence", "Anticoincidence", "Inhibit"];
const POLARITY_OPTIONS: &[&str] = &["Positive", "Negative"];

/// ORTEC `digiDART` / `digiDART-LF` protocol driver backed by [`digidart::DigiDart`].
pub struct DigiDartDriver {
    client: Arc<RwLock<Option<Arc<digidart::DigiDart>>>>,
    link: Arc<OrtecLifecycleLink>,
    device_name: String,
    model: String,
    connection_type: ConnectionType,
    channels: AtomicUsize,
    max_hv_volts: Mutex<f64>,
    fine_gain_bounds: Mutex<(f64, f64)>,
    conversion_gain_options: Mutex<Vec<u32>>,
    hv_ramping: AtomicBool,
}

impl DigiDartDriver {
    /// Wraps an already-constructed boxed [`digidart::DigiDart`] client.
    #[must_use]
    pub fn from_client(
        client: digidart::DigiDart,
        device_name: impl Into<String>,
        link_name: impl Into<String>,
        connection_type: ConnectionType,
    ) -> Self {
        let (model, default_conv_opts, default_channels) = match client.model() {
            DigiDartModel::DigiDart => (
                "digiDART".to_owned(),
                vec![512, 1024, 2048, 4096, 8192, 16384],
                DEFAULT_CHANNELS,
            ),
            DigiDartModel::DigiDartLf => (
                "digiDART-LF".to_owned(),
                vec![512, 1024, 2048],
                2048,
            ),
        };

        let shared_client = Arc::new(RwLock::new(Some(Arc::new(client))));
        let close_ref = Arc::downgrade(&shared_client);
        let link = Arc::new(
            OrtecLifecycleLink::new(link_name, ReconnectPolicy::never()).with_on_close(move || {
                if let Some(cell) = close_ref.upgrade() {
                    *cell.write().unwrap_or_else(PoisonError::into_inner) = None;
                }
            }),
        );

        Self {
            client: shared_client,
            link,
            device_name: device_name.into(),
            model,
            connection_type,
            channels: AtomicUsize::new(default_channels),
            max_hv_volts: Mutex::new(DEFAULT_MAX_HV_VOLTS),
            fine_gain_bounds: Mutex::new((DEFAULT_FINE_GAIN_MIN, DEFAULT_FINE_GAIN_MAX)),
            conversion_gain_options: Mutex::new(default_conv_opts),
            hv_ramping: AtomicBool::new(false),
        }
    }

    /// Convenience constructor wrapping any concrete [`digidart::Transport`] (including
    /// `digidart::transport::mock::MockTransport` in tests).
    #[must_use]
    pub fn from_transport<T: digidart::Transport + 'static>(
        transport: T,
        device_name: impl Into<String>,
        link_name: impl Into<String>,
        connection_type: ConnectionType,
    ) -> Self {
        let boxed: Box<dyn digidart::Transport> = Box::new(transport);
        Self::from_client(
            digidart::DigiDart::from_transport(boxed),
            device_name,
            link_name,
            connection_type,
        )
    }

    /// Returns the shared [`OrtecLifecycleLink`] owned by this driver for supervision by
    /// [`DeviceRunner`](crate::runner::DeviceRunner).
    #[must_use]
    pub const fn link(&self) -> &Arc<OrtecLifecycleLink> {
        &self.link
    }

    fn client(&self) -> Result<Arc<digidart::DigiDart>, DeviceError> {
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

    fn setting_to_f64(id: &str, value: &SettingValue) -> Result<f64, DeviceError> {
        match value {
            SettingValue::Float(v) if v.is_finite() => Ok(*v),
            SettingValue::Int(v) => Ok(*v as f64),
            _ => Err(DeviceError::Protocol(format!(
                "digiDART setting `{id}` expects a finite numeric value"
            ))),
        }
    }

    fn setting_to_duration(id: &str, value: &SettingValue) -> Result<Duration, DeviceError> {
        let secs = Self::setting_to_f64(id, value)?;
        if !(0.0..=MAX_PRESET_SECS).contains(&secs) {
            return Err(DeviceError::Protocol(format!(
                "digiDART `{id}` value {secs} s out of range [0, {MAX_PRESET_SECS}]"
            )));
        }
        if secs > 0.0 && secs < 0.020 {
            return Err(DeviceError::Protocol(format!(
                "digiDART `{id}` non-zero duration must be at least 0.02 s (got {secs} s)"
            )));
        }
        Ok(Duration::from_secs_f64(secs))
    }

    fn parse_polarity(label: &str) -> Result<Polarity, DeviceError> {
        match label.trim().to_ascii_lowercase().as_str() {
            "positive" | "pos" | "+" => Ok(Polarity::Positive),
            "negative" | "neg" | "-" => Ok(Polarity::Negative),
            other => Err(DeviceError::Protocol(format!(
                "invalid digiDART HV polarity {other:?}"
            ))),
        }
    }

    const fn format_polarity(polarity: Polarity) -> &'static str {
        match polarity {
            Polarity::Positive => "Positive",
            Polarity::Negative => "Negative",
        }
    }

    fn parse_gate_mode(label: &str) -> Result<GateMode, DeviceError> {
        match label.trim().to_ascii_lowercase().as_str() {
            "off" | "0" => Ok(GateMode::Off),
            "coincidence" | "coincident" | "coi" | "1" => Ok(GateMode::Coincidence),
            "anticoincidence" | "anticoincident" | "ant" | "2" => Ok(GateMode::Anticoincidence),
            "inhibit" | "inh" | "3" => Ok(GateMode::Inhibit),
            other => Err(DeviceError::Protocol(format!(
                "invalid digiDART gate mode {other:?}"
            ))),
        }
    }

    fn format_gate_mode(mode: &GateMode) -> String {
        match mode {
            GateMode::Off => "Off".to_owned(),
            GateMode::Coincidence => "Coincidence".to_owned(),
            GateMode::Anticoincidence => "Anticoincidence".to_owned(),
            GateMode::Inhibit => "Inhibit".to_owned(),
            GateMode::Unknown(raw) => raw.clone(),
        }
    }

    /// Extracts a best-effort battery charge percentage (`0..=100`) from `SHOW_MONITOR_*` readings.
    pub(crate) fn parse_battery_percent(status: &BatteryStatus) -> Option<u8> {
        let preferred = status.monitors.iter().find(|m| {
            let lbl = m.label.to_ascii_lowercase();
            m.value.contains('%')
                || lbl.contains("cap")
                || lbl.contains("charge")
                || lbl.contains("level")
                || lbl.contains("life")
                || lbl.contains("pct")
                || lbl.contains('%')
        });
        let candidate = preferred.or_else(|| status.monitors.first())?;
        let token = candidate
            .value
            .split(|c: char| !(c.is_ascii_digit() || c == '.'))
            .find(|s| !s.is_empty())?;
        let parsed = token.parse::<f64>().ok()?;
        if parsed.is_finite() && (0.0..=100.0).contains(&parsed) {
            Some(parsed.round() as u8)
        } else {
            None
        }
    }
}

#[async_trait]
impl DeviceDriver for DigiDartDriver {
    async fn apply_setting(&self, id: &str, value: SettingValue) -> Result<(), DeviceError> {
        match id {
            "hv_polarity" => {
                let SettingValue::Choice(s) = value else {
                    return Err(DeviceError::Protocol(
                        "digiDART hv_polarity expects SettingValue::Choice".into(),
                    ));
                };
                let polarity = Self::parse_polarity(&s)?;
                let dev = self.client()?;
                dev.hv()
                    .set_polarity(polarity)
                    .await
                    .map(|_| ())
                    .map_err(map_digidart_error)
            }
            "coarse_gain" => {
                let coarse = match value {
                    SettingValue::Choice(s) => s.trim().parse::<u32>().map_err(|_| {
                        DeviceError::Protocol(format!("invalid digiDART coarse_gain {s:?}"))
                    })?,
                    SettingValue::Int(v) => u32::try_from(v).map_err(|_| {
                        DeviceError::Protocol(format!("invalid digiDART coarse_gain {v}"))
                    })?,
                    _ => {
                        return Err(DeviceError::Protocol(
                            "digiDART coarse_gain expects SettingValue::Choice".into(),
                        ));
                    }
                };
                let dev = self.client()?;
                dev.amplifier()
                    .set_coarse_gain(coarse)
                    .await
                    .map(|_| ())
                    .map_err(map_digidart_error)
            }
            "conversion_gain" => {
                let conv = match value {
                    SettingValue::Choice(s) => s.trim().parse::<u32>().map_err(|_| {
                        DeviceError::Protocol(format!("invalid digiDART conversion_gain {s:?}"))
                    })?,
                    SettingValue::Int(v) => u32::try_from(v).map_err(|_| {
                        DeviceError::Protocol(format!("invalid digiDART conversion_gain {v}"))
                    })?,
                    _ => {
                        return Err(DeviceError::Protocol(
                            "digiDART conversion_gain expects SettingValue::Choice".into(),
                        ));
                    }
                };
                let dev = self.client()?;
                dev.adc()
                    .set_conversion_gain(conv)
                    .await
                    .map(|_| ())
                    .map_err(map_digidart_error)?;
                self.channels.store(conv as usize, Ordering::Relaxed);
                Ok(())
            }
            "shaping_risetime_us" => {
                let us = Self::setting_to_f64(id, &value)?;
                let dev = self.client()?;
                dev.amplifier()
                    .set_shaping_risetime(us)
                    .await
                    .map(|_| ())
                    .map_err(map_digidart_error)
            }
            "shaping_flattop_us" => {
                let us = Self::setting_to_f64(id, &value)?;
                let dev = self.client()?;
                dev.amplifier()
                    .set_shaping_flattop(us)
                    .await
                    .map(|_| ())
                    .map_err(map_digidart_error)
            }
            "gate_mode" => {
                let SettingValue::Choice(s) = value else {
                    return Err(DeviceError::Protocol(
                        "digiDART gate_mode expects SettingValue::Choice".into(),
                    ));
                };
                let mode = Self::parse_gate_mode(&s)?;
                let dev = self.client()?;
                dev.adc()
                    .set_gate_mode(mode)
                    .await
                    .map(|_| ())
                    .map_err(map_digidart_error)
            }
            "blr_auto" => {
                let SettingValue::Bool(enabled) = value else {
                    return Err(DeviceError::Protocol(
                        "digiDART blr_auto expects SettingValue::Bool".into(),
                    ));
                };
                let dev = self.client()?;
                dev.amplifier()
                    .set_blr_auto(enabled)
                    .await
                    .map(|_| ())
                    .map_err(map_digidart_error)
            }
            "pur_enabled" => {
                let SettingValue::Bool(enabled) = value else {
                    return Err(DeviceError::Protocol(
                        "digiDART pur_enabled expects SettingValue::Bool".into(),
                    ));
                };
                let dev = self.client()?;
                dev.amplifier()
                    .set_pur_enabled(enabled)
                    .await
                    .map(|_| ())
                    .map_err(map_digidart_error)
            }
            "zdt_enabled" => Err(DeviceError::NotSupported(
                "digiDART ZDT mode is read-only",
            )),
            "gain_stabilizer" => {
                let SettingValue::Bool(enabled) = value else {
                    return Err(DeviceError::Protocol(
                        "digiDART gain_stabilizer expects SettingValue::Bool".into(),
                    ));
                };
                let dev = self.client()?;
                dev.stabilizer()
                    .set_gain_enabled(enabled)
                    .await
                    .map(|_| ())
                    .map_err(map_digidart_error)
            }
            "zero_stabilizer" => {
                let SettingValue::Bool(enabled) = value else {
                    return Err(DeviceError::Protocol(
                        "digiDART zero_stabilizer expects SettingValue::Bool".into(),
                    ));
                };
                let dev = self.client()?;
                dev.stabilizer()
                    .set_zero_enabled(enabled)
                    .await
                    .map(|_| ())
                    .map_err(map_digidart_error)
            }
            "live_preset" => {
                let dur = Self::setting_to_duration(id, &value)?;
                let dev = self.client()?;
                dev.presets()
                    .set_live_preset_duration(dur)
                    .await
                    .map(|_| ())
                    .map_err(map_digidart_error)
            }
            "real_preset" => {
                let dur = Self::setting_to_duration(id, &value)?;
                let dev = self.client()?;
                dev.presets()
                    .set_true_preset_duration(dur)
                    .await
                    .map(|_| ())
                    .map_err(map_digidart_error)
            }
            "auto_pz" => {
                let dev = self.client()?;
                dev.amplifier()
                    .start_auto_pz()
                    .await
                    .map(|_| ())
                    .map_err(map_digidart_error)
            }
            _ => apply_standard_setting(self, id, value).await,
        }
    }

    fn hv_control(&self) -> Option<&dyn HvControl> {
        Some(self)
    }

    fn info(&self) -> DeviceInfo {
        let channels = self.channels.load(Ordering::Relaxed);
        let max_hv = *self
            .max_hv_volts
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (fg_min, fg_max) = *self
            .fine_gain_bounds
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let conv_opts: Vec<String> = self
            .conversion_gain_options
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(u32::to_string)
            .collect();

        let mut settings_schema =
            hv_and_amp_schema(max_hv, fg_min, fg_max, channels.saturating_sub(1));

        settings_schema.extend([
            SettingDescriptor {
                id: "hv_polarity",
                group: "High Voltage",
                label: "HV Polarity",
                kind: SettingKind::Choice {
                    options: POLARITY_OPTIONS.iter().map(|&s| s.to_owned()).collect(),
                },
                default_value: SettingValue::Choice("Positive".to_owned()),
                live_apply: false,
            },
            SettingDescriptor {
                id: "coarse_gain",
                group: "Amplifier",
                label: "Coarse Gain",
                kind: SettingKind::Choice {
                    options: COARSE_GAIN_OPTIONS.iter().map(|&s| s.to_owned()).collect(),
                },
                default_value: SettingValue::Choice("1".to_owned()),
                live_apply: false,
            },
            SettingDescriptor {
                id: "conversion_gain",
                group: "Amplifier",
                label: "Conversion Gain (Channels)",
                kind: SettingKind::Choice { options: conv_opts },
                default_value: SettingValue::Choice(channels.to_string()),
                live_apply: false,
            },
            SettingDescriptor {
                id: "shaping_risetime_us",
                group: "Shaping",
                label: "Shaping Rise Time",
                kind: SettingKind::Float {
                    min: 0.8,
                    max: 23.0,
                    step: 0.2,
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
                    min: 0.3,
                    max: 2.4,
                    step: 0.1,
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
                    options: GATE_MODE_OPTIONS.iter().map(|&s| s.to_owned()).collect(),
                },
                default_value: SettingValue::Choice("Off".to_owned()),
                live_apply: false,
            },
            SettingDescriptor {
                id: "blr_auto",
                group: "Shaping",
                label: "Auto Baseline Restorer",
                kind: SettingKind::Bool,
                default_value: SettingValue::Bool(true),
                live_apply: true,
            },
            // NOTE: `zdt_enabled` (SHOW_ZDT 0x00C0) is read-only on digiDART and intentionally
            // omitted from `settings_schema` so UIs do not render an unwritable toggle.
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
                    min: 0.0,
                    max: MAX_PRESET_SECS,
                    step: 1.0,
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
                    min: 0.0,
                    max: MAX_PRESET_SECS,
                    step: 1.0,
                    unit: "s",
                },
                default_value: SettingValue::Float(0.0),
                live_apply: false,
            },
            SettingDescriptor {
                id: "auto_pz",
                group: "Shaping",
                label: "Start Auto Pole-Zero",
                kind: SettingKind::Action,
                default_value: SettingValue::Action,
                live_apply: false,
            },
        ]);

        if self.connection_type == ConnectionType::Usb {
            settings_schema.push(SettingDescriptor {
                id: "pur_enabled",
                group: "Shaping",
                label: "Pile-Up Rejection",
                kind: SettingKind::Bool,
                default_value: SettingValue::Bool(true),
                live_apply: true,
            });
        }

        DeviceInfo {
            name: self.device_name.clone(),
            model: self.model.clone(),
            kind: DeviceKind::DigiDart,
            channels,
            connection_type: self.connection_type,
            supported_settings: vec![SupportedSetting::HvAndAmp],
            settings_schema,
        }
    }

    async fn on_reconnect(&self) -> Result<(), DeviceError> {
        self.hv_ramping.store(false, Ordering::Release);

        let dev = self.client()?;
        let conv_gain = dev
            .adc()
            .conversion_gain()
            .await
            .map_err(map_digidart_error)?;
        let hv_max = match dev.hv().voltage_limits().await {
            Ok(limits) => Some(f64::from(limits.max_volts)),
            Err(DigiDartError::Firmware(_) | DigiDartError::UnsupportedModel(_)) => None,
            Err(err) => return Err(map_digidart_error(err)),
        };
        let conv_opts = match dev.adc().list_conversion_gains().await {
            Ok(slice) => Some(slice.to_vec()),
            Err(DigiDartError::Firmware(_) | DigiDartError::UnsupportedModel(_)) => None,
            Err(err) => return Err(map_digidart_error(err)),
        };
        let fg_range = dev.amplifier().list_fine_gain_range().await;
        if let Ok(ver) = dev.device().version().await {
            tracing::debug!(
                device = %self.device_name,
                firmware = %ver,
                "Connected ORTEC digiDART"
            );
        }

        let status = dev.status().await.map_err(map_digidart_error)?;
        if !status.is_active() {
            let _ = dev.start().await.map_err(map_digidart_error)?;
        }

        if conv_gain > 0 {
            self.channels.store(conv_gain as usize, Ordering::Relaxed);
        }
        if let Some(max_v) = hv_max {
            *self
                .max_hv_volts
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = max_v;
        }
        if let Some(opts) = conv_opts {
            *self
                .conversion_gain_options
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = opts;
        }
        *self
            .fine_gain_bounds
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = (fg_range.min_value, fg_range.max_value);

        tracing::debug!(
            device = %self.device_name,
            already_active = status.is_active(),
            channels = conv_gain,
            "digiDART attached non-destructively"
        );
        Ok(())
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
        let crm = dev.adc().count_rate().await.map_err(map_digidart_error)?;
        let dead_time = dev
            .adc()
            .dead_time_percent()
            .await
            .map_err(map_digidart_error)?;

        Ok(WrappedRealTimePackage {
            cps: f64::from(crm.max(0)),
            dr: f64::NAN,
            dead_time,
            timestamp: unix_timestamp_secs(),
            ..Default::default()
        })
    }

    async fn read_settings(&self) -> Result<HashMap<String, SettingValue>, DeviceError> {
        let dev = self.client()?;
        let hv_target = dev
            .hv()
            .target_voltage()
            .await
            .map_err(map_digidart_error)?;
        let hv_pol = dev.hv().polarity().await.map_err(map_digidart_error)?;
        let fine_gain = dev
            .amplifier()
            .fine_gain()
            .await
            .map_err(map_digidart_error)?;
        let coarse_gain = dev
            .amplifier()
            .coarse_gain()
            .await
            .map_err(map_digidart_error)?;
        let conv_gain = dev
            .adc()
            .conversion_gain()
            .await
            .map_err(map_digidart_error)?;
        let lld = dev.adc().lld().await.map_err(map_digidart_error)?;
        let uld = dev.adc().uld().await.map_err(map_digidart_error)?;
        let rise = dev
            .amplifier()
            .shaping_risetime()
            .await
            .map_err(map_digidart_error)?;
        let flat = dev
            .amplifier()
            .shaping_flattop()
            .await
            .map_err(map_digidart_error)?;
        let gate = dev.adc().gate_mode().await.map_err(map_digidart_error)?;
        let blr_auto = dev
            .amplifier()
            .blr_auto()
            .await
            .map_err(map_digidart_error)?;
        let gain_stab = dev
            .stabilizer()
            .gain_enabled()
            .await
            .map_err(map_digidart_error)?;
        let zero_stab = dev
            .stabilizer()
            .zero_enabled()
            .await
            .map_err(map_digidart_error)?;
        let live_preset = dev
            .presets()
            .live_preset_duration()
            .await
            .map_err(map_digidart_error)?;
        let real_preset = dev
            .presets()
            .true_preset_duration()
            .await
            .map_err(map_digidart_error)?;

        let pur = match dev.amplifier().pur_enabled().await {
            Ok(v) => Some(v),
            Err(DigiDartError::Firmware(_) | DigiDartError::UnsupportedModel(_)) => None,
            Err(err) => return Err(map_digidart_error(err)),
        };
        let zdt = match dev.adc().zdt_enabled().await {
            Ok(v) => Some(v),
            Err(DigiDartError::Firmware(_) | DigiDartError::UnsupportedModel(_)) => None,
            Err(err) => return Err(map_digidart_error(err)),
        };

        if conv_gain > 0 {
            self.channels.store(conv_gain as usize, Ordering::Relaxed);
        }

        let mut out = HashMap::new();
        out.insert(
            "hv_enabled".to_owned(),
            SettingValue::Bool(hv_target.enabled()),
        );
        out.insert(
            "hv_volts".to_owned(),
            SettingValue::Float(f64::from(hv_target.voltage)),
        );
        out.insert(
            "hv_polarity".to_owned(),
            SettingValue::Choice(Self::format_polarity(hv_pol).to_owned()),
        );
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
        out.insert(
            "gate_mode".to_owned(),
            SettingValue::Choice(Self::format_gate_mode(&gate)),
        );
        out.insert("blr_auto".to_owned(), SettingValue::Bool(blr_auto));
        if let Some(p) = pur {
            out.insert("pur_enabled".to_owned(), SettingValue::Bool(p));
        }
        if let Some(z) = zdt {
            out.insert("zdt_enabled".to_owned(), SettingValue::Bool(z));
        }
        out.insert("gain_stabilizer".to_owned(), SettingValue::Bool(gain_stab));
        out.insert("zero_stabilizer".to_owned(), SettingValue::Bool(zero_stab));
        out.insert(
            "live_preset".to_owned(),
            SettingValue::Float(live_preset.as_secs_f64()),
        );
        out.insert(
            "real_preset".to_owned(),
            SettingValue::Float(real_preset.as_secs_f64()),
        );
        Ok(out)
    }

    async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
        let ch = self.channels.load(Ordering::Relaxed);
        if self.hv_ramping.load(Ordering::Acquire) {
            return Ok(WrappedSpectrumPackage {
                y_axis: Array1::zeros(ch),
                live_time: 0.0,
                real_time: Some(0.0),
                calib_coeff: None,
                timestamp: unix_timestamp_secs(),
            });
        }

        let dev = self.client()?;
        let status = dev.status().await.map_err(map_digidart_error)?;
        let spec = dev
            .read_spectrum(0..(ch as u32))
            .await
            .map_err(map_digidart_error)?;

        let counts: Vec<f64> = spec.counts.into_iter().map(f64::from).collect();
        Ok(WrappedSpectrumPackage {
            y_axis: Array1::from_vec(counts),
            live_time: status.live_time().as_secs_f64(),
            real_time: Some(status.true_time().as_secs_f64()),
            calib_coeff: None,
            timestamp: unix_timestamp_secs(),
        })
    }

    async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
        let dev = self.client()?;
        let hv_actual = dev
            .hv()
            .actual_voltage()
            .await
            .map_err(map_digidart_error)?;
        let hv_target = dev
            .hv()
            .target_voltage()
            .await
            .map_err(map_digidart_error)?;
        let lld = dev.adc().lld().await.map_err(map_digidart_error)?;
        let uld = dev.adc().uld().await.map_err(map_digidart_error)?;
        let fine_gain = dev
            .amplifier()
            .fine_gain()
            .await
            .map_err(map_digidart_error)?;

        let temperature = match dev.hv().detector_temperature().await {
            Ok(temp_c) if temp_c.is_finite() => f64::from(temp_c),
            Ok(_)
            | Err(DigiDartError::Firmware(_) | DigiDartError::UnsupportedModel(_)) => f64::NAN,
            Err(err) => return Err(map_digidart_error(err)),
        };

        let battery = match dev.device().battery_status().await {
            Ok(bat) => Self::parse_battery_percent(&bat),
            Err(DigiDartError::Firmware(_) | DigiDartError::UnsupportedModel(_)) => None,
            Err(err) => return Err(map_digidart_error(err)),
        };

        Ok(WrappedStatusPackage {
            battery,
            temperature,
            voltage: f64::from(hv_actual.voltage),
            desired_voltage: f64::from(hv_target.voltage),
            lower_level_discriminator: f64::from(lld),
            upper_level_discriminator: f64::from(uld),
            fine_gain,
            connection_type: Some(self.connection_type),
            timestamp: unix_timestamp_secs(),
            ..Default::default()
        })
    }

    async fn reset_spectrum(&self) -> Result<(), DeviceError> {
        let dev = self.client()?;
        dev.clear().await.map(|_| ()).map_err(map_digidart_error)
    }

    async fn start_acquisition(&self) -> Result<(), DeviceError> {
        let dev = self.client()?;
        dev.start().await.map(|_| ()).map_err(map_digidart_error)
    }

    async fn stop_acquisition(&self) -> Result<(), DeviceError> {
        let dev = self.client()?;
        dev.stop().await.map(|_| ()).map_err(map_digidart_error)
    }
}

#[async_trait]
impl HvControl for DigiDartDriver {
    async fn set_fine_gain(&self, gain: f64) -> Result<(), DeviceError> {
        let dev = self.client()?;
        dev.amplifier()
            .set_fine_gain(gain)
            .await
            .map(|_| ())
            .map_err(map_digidart_error)
    }

    async fn set_hv(&self, volts: f64) -> Result<(), DeviceError> {
        let max_hv = *self
            .max_hv_volts
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !volts.is_finite() || !(0.0..=max_hv).contains(&volts) {
            return Err(DeviceError::Protocol(format!(
                "digiDART HV {volts} V out of range [0, {max_hv}]"
            )));
        }
        let target = volts.round() as u32;
        let _ramping = HvRampingGuard::new(&self.hv_ramping);
        let dev = self.client()?;
        dev.hv()
            .set_target_voltage(target)
            .await
            .map(|_| ())
            .map_err(map_digidart_error)
    }

    async fn set_hv_enabled(&self, enabled: bool) -> Result<(), DeviceError> {
        let _ramping = HvRampingGuard::new(&self.hv_ramping);
        let dev = self.client()?;
        if enabled {
            dev.hv().enable().await
        } else {
            dev.hv().disable().await
        }
        .map(|_| ())
        .map_err(map_digidart_error)
    }

    async fn set_lld(&self, lld: f64) -> Result<(), DeviceError> {
        let max_ch = self.channels.load(Ordering::Relaxed).saturating_sub(1) as f64;
        if !lld.is_finite() || !(0.0..=max_ch).contains(&lld) {
            return Err(DeviceError::Protocol(format!(
                "digiDART LLD {lld} out of range [0, {max_ch}]"
            )));
        }
        let val = lld.round() as u32;
        let dev = self.client()?;
        dev.adc()
            .set_lld(val)
            .await
            .map(|_| ())
            .map_err(map_digidart_error)
    }

    async fn set_uld(&self, uld: f64) -> Result<(), DeviceError> {
        let max_ch = self.channels.load(Ordering::Relaxed).saturating_sub(1) as f64;
        if !uld.is_finite() || !(0.0..=max_ch).contains(&uld) {
            return Err(DeviceError::Protocol(format!(
                "digiDART ULD {uld} out of range [0, {max_ch}]"
            )));
        }
        let val = uld.round() as u32;
        let dev = self.client()?;
        dev.adc()
            .set_uld(val)
            .await
            .map(|_| ())
            .map_err(map_digidart_error)
    }
}
