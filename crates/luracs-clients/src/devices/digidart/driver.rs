//! [`DeviceDriver`] and [`HvControl`] implementation for ORTEC `digiDART` and `digiDART-LF`
//! over USB and RS-232 serial, backed natively by [`digidart::DigiDart`].

use std::collections::HashMap;
use std::fmt;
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
    OrtecLifecycleLink, i64_to_f64, map_digidart_error, rounded_f64_to_u32, unix_timestamp_secs,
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
    channels: AtomicUsize,
    client: Arc<RwLock<Option<Arc<digidart::DigiDart>>>>,
    connection_type: ConnectionType,
    conversion_gain_options: Mutex<Vec<u32>>,
    device_name: String,
    fine_gain_bounds: Mutex<(f64, f64)>,
    hv_ramping: AtomicBool,
    link: Arc<OrtecLifecycleLink>,
    max_hv_volts: Mutex<f64>,
    model: String,
}

impl fmt::Debug for DigiDartDriver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DigiDartDriver")
            .field("device_name", &self.device_name)
            .field("model", &self.model)
            .field("connection_type", &self.connection_type)
            .field("channels", &self.channels.load(Ordering::Relaxed))
            .field("link", &self.link)
            .finish_non_exhaustive()
    }
}

impl DigiDartDriver {
    async fn apply_adc_or_amp_setting(
        &self,
        id: &str,
        value: SettingValue,
    ) -> Result<(), DeviceError> {
        match id {
            "coarse_gain" => {
                let coarse = Self::parse_u32_choice_or_int(id, &value)?;
                let dev = self.client()?;
                dev.amplifier()
                    .set_coarse_gain(coarse)
                    .await
                    .map(|_| ())
                    .map_err(map_digidart_error)
            }
            "conversion_gain" => {
                let conv = Self::parse_u32_choice_or_int(id, &value)?;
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
                let rise_us = Self::setting_to_f64(id, &value)?;
                let dev = self.client()?;
                dev.amplifier()
                    .set_shaping_risetime(rise_us)
                    .await
                    .map(|_| ())
                    .map_err(map_digidart_error)
            }
            "shaping_flattop_us" => {
                let flat_us = Self::setting_to_f64(id, &value)?;
                let dev = self.client()?;
                dev.amplifier()
                    .set_shaping_flattop(flat_us)
                    .await
                    .map(|_| ())
                    .map_err(map_digidart_error)
            }
            "gate_mode" => {
                let SettingValue::Choice(choice) = value else {
                    return Err(DeviceError::Protocol(
                        "digiDART gate_mode expects SettingValue::Choice".into(),
                    ));
                };
                let mode = Self::parse_gate_mode(&choice)?;
                let dev = self.client()?;
                dev.adc()
                    .set_gate_mode(mode)
                    .await
                    .map(|_| ())
                    .map_err(map_digidart_error)
            }
            _ => Err(DeviceError::NotSupported("unknown or incompatible setting")),
        }
    }

    async fn apply_bool_setting(&self, id: &str, value: SettingValue) -> Result<(), DeviceError> {
        let SettingValue::Bool(enabled) = value else {
            return Err(DeviceError::Protocol(format!(
                "digiDART {id} expects SettingValue::Bool"
            )));
        };
        let dev = self.client()?;
        match id {
            "blr_auto" => dev
                .amplifier()
                .set_blr_auto(enabled)
                .await
                .map(|_| ())
                .map_err(map_digidart_error),
            "pur_enabled" => dev
                .amplifier()
                .set_pur_enabled(enabled)
                .await
                .map(|_| ())
                .map_err(map_digidart_error),
            "gain_stabilizer" => dev
                .stabilizer()
                .set_gain_enabled(enabled)
                .await
                .map(|_| ())
                .map_err(map_digidart_error),
            "zero_stabilizer" => dev
                .stabilizer()
                .set_zero_enabled(enabled)
                .await
                .map(|_| ())
                .map_err(map_digidart_error),
            _ => Err(DeviceError::NotSupported("unknown or incompatible setting")),
        }
    }

    fn build_amp_and_shaping_schema(channels: usize, conv_opts: &[u32]) -> Vec<SettingDescriptor> {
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
                    options: conv_opts.iter().map(u32::to_string).collect(),
                },
                default_value: SettingValue::Choice(channels.to_string()),
                live_apply: false,
            },
            SettingDescriptor {
                id: "shaping_risetime_us",
                group: "Shaping",
                label: "Shaping Rise Time",
                kind: SettingKind::Float {
                    min: 0.8_f64,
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
                id: "blr_auto",
                group: "Shaping",
                label: "Auto Baseline Restorer",
                kind: SettingKind::Bool,
                default_value: SettingValue::Bool(true),
                live_apply: true,
            },
        ]
    }

    fn build_settings_schema(
        connection_type: ConnectionType,
        channels: usize,
        max_hv: f64,
        fg_bounds: (f64, f64),
        conv_opts: &[u32],
    ) -> Vec<SettingDescriptor> {
        let mut settings_schema =
            hv_and_amp_schema(max_hv, fg_bounds.0, fg_bounds.1, channels.saturating_sub(1));
        settings_schema.extend(Self::build_amp_and_shaping_schema(channels, conv_opts));
        settings_schema.extend(Self::build_stabilizer_and_preset_schema());

        if connection_type == ConnectionType::Usb {
            settings_schema.push(SettingDescriptor {
                id: "pur_enabled",
                group: "Shaping",
                label: "Pile-Up Rejection",
                kind: SettingKind::Bool,
                default_value: SettingValue::Bool(true),
                live_apply: true,
            });
        }

        settings_schema
    }

    fn build_stabilizer_and_preset_schema() -> Vec<SettingDescriptor> {
        vec![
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
            SettingDescriptor {
                id: "auto_pz",
                group: "Shaping",
                label: "Start Auto Pole-Zero",
                kind: SettingKind::Action,
                default_value: SettingValue::Action,
                live_apply: false,
            },
        ]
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

    fn format_gate_mode(mode: &GateMode) -> String {
        match mode {
            GateMode::Off => "Off".to_owned(),
            GateMode::Coincidence => "Coincidence".to_owned(),
            GateMode::Anticoincidence => "Anticoincidence".to_owned(),
            GateMode::Inhibit => "Inhibit".to_owned(),
            GateMode::Unknown(raw) => raw.clone(),
        }
    }

    const fn format_polarity(polarity: Polarity) -> &'static str {
        match polarity {
            Polarity::Positive => "Positive",
            Polarity::Negative => "Negative",
        }
    }

    /// Wraps an already-constructed boxed [`digidart::DigiDart`] client.
    #[must_use]
    pub fn from_client<S1: Into<String>, S2: Into<String>>(
        client: digidart::DigiDart,
        device_name: S1,
        link_name: S2,
        connection_type: ConnectionType,
    ) -> Self {
        let (model, default_conv_opts, default_channels) = match client.model() {
            DigiDartModel::DigiDart => (
                "digiDART".to_owned(),
                vec![512, 1024, 2048, 4096, 8192, 0x4000],
                DEFAULT_CHANNELS,
            ),
            DigiDartModel::DigiDartLf => ("digiDART-LF".to_owned(), vec![512, 1024, 2048], 2048),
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
            channels: AtomicUsize::new(default_channels),
            client: shared_client,
            connection_type,
            conversion_gain_options: Mutex::new(default_conv_opts),
            device_name: device_name.into(),
            fine_gain_bounds: Mutex::new((DEFAULT_FINE_GAIN_MIN, DEFAULT_FINE_GAIN_MAX)),
            hv_ramping: AtomicBool::new(false),
            link,
            max_hv_volts: Mutex::new(DEFAULT_MAX_HV_VOLTS),
            model,
        }
    }

    /// Convenience constructor wrapping any concrete [`digidart::Transport`] (including
    /// `digidart::transport::mock::MockTransport` in tests).
    #[must_use]
    pub fn from_transport<T: digidart::Transport + 'static, S1: Into<String>, S2: Into<String>>(
        transport: T,
        device_name: S1,
        link_name: S2,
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

    fn optional_digidart_err<T>(res: Result<T, DigiDartError>) -> Result<Option<T>, DeviceError> {
        match res {
            Ok(val) => Ok(Some(val)),
            Err(DigiDartError::Firmware(_) | DigiDartError::UnsupportedModel(_)) => Ok(None),
            Err(err) => Err(map_digidart_error(err)),
        }
    }

    /// Extracts a best-effort battery charge percentage (`0..=100`) from `SHOW_MONITOR_*` readings.
    pub(crate) fn parse_battery_percent(status: &BatteryStatus) -> Option<u8> {
        let preferred = status.monitors.iter().find(|monitor| {
            let lbl = monitor.label.to_ascii_lowercase();
            monitor.value.contains('%')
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
            .split(|ch: char| !(ch.is_ascii_digit() || ch == '.'))
            .find(|segment| !segment.is_empty())?;
        let parsed = token.parse::<f64>().ok()?;
        (0.0_f64..=100.0_f64)
            .contains(&parsed)
            .then(|| rounded_f64_to_u32(parsed).and_then(|val| u8::try_from(val).ok()))
            .flatten()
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

    fn parse_polarity(label: &str) -> Result<Polarity, DeviceError> {
        match label.trim().to_ascii_lowercase().as_str() {
            "positive" | "pos" | "+" => Ok(Polarity::Positive),
            "negative" | "neg" | "-" => Ok(Polarity::Negative),
            other => Err(DeviceError::Protocol(format!(
                "invalid digiDART HV polarity {other:?}"
            ))),
        }
    }

    fn parse_u32_choice_or_int(id: &str, value: &SettingValue) -> Result<u32, DeviceError> {
        match value {
            SettingValue::Choice(choice) => {
                choice.trim().parse::<u32>().ok().ok_or_else(|| {
                    DeviceError::Protocol(format!("invalid digiDART {id} {choice:?}"))
                })
            }
            SettingValue::Int(val) => u32::try_from(*val)
                .ok()
                .ok_or_else(|| DeviceError::Protocol(format!("invalid digiDART {id} {val}"))),
            SettingValue::Bool(_)
            | SettingValue::Float(_)
            | SettingValue::CalibrationPoly(_)
            | SettingValue::Action => Err(DeviceError::Protocol(format!(
                "digiDART {id} expects SettingValue::Choice"
            ))),
        }
    }

    async fn read_secondary_settings(
        dev: &digidart::DigiDart,
        out: &mut HashMap<String, SettingValue>,
    ) -> Result<(), DeviceError> {
        Self::read_shaping_and_gate_settings(dev, out).await?;
        Self::read_stabilizer_and_preset_settings(dev, out).await
    }

    async fn read_shaping_and_gate_settings(
        dev: &digidart::DigiDart,
        out: &mut HashMap<String, SettingValue>,
    ) -> Result<(), DeviceError> {
        let rise = Self::optional_digidart_err(dev.amplifier().shaping_risetime().await)?;
        let flat = Self::optional_digidart_err(dev.amplifier().shaping_flattop().await)?;
        let gate = Self::optional_digidart_err(dev.adc().gate_mode().await)?;
        let blr_auto = Self::optional_digidart_err(dev.amplifier().blr_auto().await)?;

        if let Some(rise_val) = rise {
            out.insert(
                "shaping_risetime_us".to_owned(),
                SettingValue::Float(rise_val),
            );
        }
        if let Some(flat_val) = flat {
            out.insert(
                "shaping_flattop_us".to_owned(),
                SettingValue::Float(flat_val),
            );
        }
        if let Some(gate_mode) = gate {
            out.insert(
                "gate_mode".to_owned(),
                SettingValue::Choice(Self::format_gate_mode(&gate_mode)),
            );
        }
        if let Some(blr) = blr_auto {
            out.insert("blr_auto".to_owned(), SettingValue::Bool(blr));
        }
        Ok(())
    }

    async fn read_stabilizer_and_preset_settings(
        dev: &digidart::DigiDart,
        out: &mut HashMap<String, SettingValue>,
    ) -> Result<(), DeviceError> {
        let gain_stab = Self::optional_digidart_err(dev.stabilizer().gain_enabled().await)?;
        let zero_stab = Self::optional_digidart_err(dev.stabilizer().zero_enabled().await)?;
        let live_preset = Self::optional_digidart_err(dev.presets().live_preset_duration().await)?;
        let real_preset = Self::optional_digidart_err(dev.presets().true_preset_duration().await)?;
        let pur = Self::optional_digidart_err(dev.amplifier().pur_enabled().await)?;
        let zdt = Self::optional_digidart_err(dev.adc().zdt_enabled().await)?;

        if let Some(gs) = gain_stab {
            out.insert("gain_stabilizer".to_owned(), SettingValue::Bool(gs));
        }
        if let Some(zs) = zero_stab {
            out.insert("zero_stabilizer".to_owned(), SettingValue::Bool(zs));
        }
        if let Some(lp) = live_preset {
            out.insert(
                "live_preset".to_owned(),
                SettingValue::Float(lp.as_secs_f64()),
            );
        }
        if let Some(rp) = real_preset {
            out.insert(
                "real_preset".to_owned(),
                SettingValue::Float(rp.as_secs_f64()),
            );
        }
        if let Some(pur_val) = pur {
            out.insert("pur_enabled".to_owned(), SettingValue::Bool(pur_val));
        }
        if let Some(zdt_val) = zdt {
            out.insert("zdt_enabled".to_owned(), SettingValue::Bool(zdt_val));
        }
        Ok(())
    }

    fn setting_to_duration(id: &str, value: &SettingValue) -> Result<Duration, DeviceError> {
        let secs = Self::setting_to_f64(id, value)?;
        if !(0.0_f64..=MAX_PRESET_SECS).contains(&secs) {
            return Err(DeviceError::Protocol(format!(
                "digiDART `{id}` value {secs} s out of range [0, {MAX_PRESET_SECS}]"
            )));
        }
        if secs > 0.0_f64 && secs < 0.020_f64 {
            return Err(DeviceError::Protocol(format!(
                "digiDART `{id}` non-zero duration must be at least 0.02 s (got {secs} s)"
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
                "digiDART setting `{id}` expects a finite numeric value"
            ))),
        }
    }
}

#[async_trait]
impl DeviceDriver for DigiDartDriver {
    async fn apply_setting(&self, id: &str, value: SettingValue) -> Result<(), DeviceError> {
        match id {
            "hv_polarity" => {
                let SettingValue::Choice(choice) = value else {
                    return Err(DeviceError::Protocol(
                        "digiDART hv_polarity expects SettingValue::Choice".into(),
                    ));
                };
                let polarity = Self::parse_polarity(&choice)?;
                let dev = self.client()?;
                dev.hv()
                    .set_polarity(polarity)
                    .await
                    .map(|_| ())
                    .map_err(map_digidart_error)
            }
            "coarse_gain"
            | "conversion_gain"
            | "shaping_risetime_us"
            | "shaping_flattop_us"
            | "gate_mode" => self.apply_adc_or_amp_setting(id, value).await,
            "blr_auto" | "pur_enabled" | "gain_stabilizer" | "zero_stabilizer" => {
                self.apply_bool_setting(id, value).await
            }
            "zdt_enabled" => Err(DeviceError::NotSupported("digiDART ZDT mode is read-only")),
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
        let fg_bounds = *self
            .fine_gain_bounds
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let conv_opts = self
            .conversion_gain_options
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();

        let settings_schema = Self::build_settings_schema(
            self.connection_type,
            channels,
            max_hv,
            fg_bounds,
            &conv_opts,
        );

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
            cps: f64::from(crm.max(0_i32)),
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
        let hv_pol = Self::optional_digidart_err(dev.hv().polarity().await)?;
        let fine_gain = Self::optional_digidart_err(dev.amplifier().fine_gain().await)?;
        let coarse_gain = Self::optional_digidart_err(dev.amplifier().coarse_gain().await)?;
        let conv_gain = Self::optional_digidart_err(dev.adc().conversion_gain().await)?;
        let lld = Self::optional_digidart_err(dev.adc().lld().await)?;
        let uld = Self::optional_digidart_err(dev.adc().uld().await)?;

        if let Some(conv) = conv_gain
            && conv > 0
        {
            self.channels.store(conv as usize, Ordering::Relaxed);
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
        if let Some(pol) = hv_pol {
            out.insert(
                "hv_polarity".to_owned(),
                SettingValue::Choice(Self::format_polarity(pol).to_owned()),
            );
        }
        if let Some(fg) = fine_gain {
            out.insert("fine_gain".to_owned(), SettingValue::Float(fg));
        }
        if let Some(cg) = coarse_gain {
            out.insert(
                "coarse_gain".to_owned(),
                SettingValue::Choice(cg.to_string()),
            );
        }
        if let Some(conv) = conv_gain {
            out.insert(
                "conversion_gain".to_owned(),
                SettingValue::Choice(conv.to_string()),
            );
        }
        if let Some(lld_val) = lld {
            out.insert("lld".to_owned(), SettingValue::Int(i64::from(lld_val)));
        }
        if let Some(uld_val) = uld {
            out.insert("uld".to_owned(), SettingValue::Int(i64::from(uld_val)));
        }
        Self::read_secondary_settings(&dev, &mut out).await?;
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
        let ch_u32 = u32::try_from(ch).unwrap_or(u32::MAX);
        let spec = dev
            .read_spectrum(0..ch_u32)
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
            Ok(_) | Err(DigiDartError::Firmware(_) | DigiDartError::UnsupportedModel(_)) => {
                f64::NAN
            }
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
        if !(0.0_f64..=max_hv).contains(&volts) {
            return Err(DeviceError::Protocol(format!(
                "digiDART HV {volts} V out of range [0, {max_hv}]"
            )));
        }
        let target = rounded_f64_to_u32(volts).ok_or_else(|| {
            DeviceError::Protocol(format!("digiDART HV {volts} V out of range [0, {max_hv}]"))
        })?;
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
        let max_ch_u32 = u32::try_from(self.channels.load(Ordering::Relaxed).saturating_sub(1))
            .unwrap_or(u32::MAX);
        let max_ch = f64::from(max_ch_u32);
        if !(0.0_f64..=max_ch).contains(&lld) {
            return Err(DeviceError::Protocol(format!(
                "digiDART LLD {lld} out of range [0, {max_ch}]"
            )));
        }
        let val = rounded_f64_to_u32(lld).ok_or_else(|| {
            DeviceError::Protocol(format!("digiDART LLD {lld} out of range [0, {max_ch}]"))
        })?;
        let dev = self.client()?;
        dev.adc()
            .set_lld(val)
            .await
            .map(|_| ())
            .map_err(map_digidart_error)
    }

    async fn set_uld(&self, uld: f64) -> Result<(), DeviceError> {
        let max_ch_u32 = u32::try_from(self.channels.load(Ordering::Relaxed).saturating_sub(1))
            .unwrap_or(u32::MAX);
        let max_ch = f64::from(max_ch_u32);
        if !(0.0_f64..=max_ch).contains(&uld) {
            return Err(DeviceError::Protocol(format!(
                "digiDART ULD {uld} out of range [0, {max_ch}]"
            )));
        }
        let val = rounded_f64_to_u32(uld).ok_or_else(|| {
            DeviceError::Protocol(format!("digiDART ULD {uld} out of range [0, {max_ch}]"))
        })?;
        let dev = self.client()?;
        dev.adc()
            .set_uld(val)
            .await
            .map(|_| ())
            .map_err(map_digidart_error)
    }
}
