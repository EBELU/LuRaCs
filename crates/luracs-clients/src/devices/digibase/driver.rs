//! [`DeviceDriver`] and [`HvControl`] implementation for ORTEC/AMETEK `digiBASE`,
//! `digiBASE-RH` (USB), and `digiBASE-E` (Ethernet), backed natively by [`digibase::DigiBase`].

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use digibase::EthernetGateMode;
use ndarray::Array1;

use crate::device_wrapper_base::{
    ConnectionType, SettingDescriptor, SettingKind, SettingValue, SupportedSetting,
    WrappedRealTimePackage, WrappedSpectrumPackage, WrappedStatusPackage,
};
use crate::devices::DeviceKind;
use crate::devices::ortec_common::{
    OrtecLifecycleLink, i64_to_f64, map_digibase_error, rounded_f64_to_i16, rounded_f64_to_u16,
    unix_timestamp_secs,
};
use crate::driver::{
    CpsEstimator, DeviceDriver, DeviceError, DeviceInfo, HvControl, HvRampingGuard,
    apply_standard_setting, compute_dead_time_pct, hv_and_amp_schema,
};
use crate::link::{LinkError, ReconnectPolicy};

const MAX_HV_VOLTS: f64 = 1200.0;
const USB_CHANNELS: usize = 1024;
const ETH_DEFAULT_CHANNELS: usize = 2048;
const USB_FINE_GAIN_MIN: f64 = 0.4;
const USB_FINE_GAIN_MAX: f64 = 1.2;
const ETH_FINE_GAIN_MIN: f64 = 0.3333;
const ETH_FINE_GAIN_MAX: f64 = 1.0;
const MAX_PRESET_SECS: f64 = 86_400.0;

const USB_GATE_OPTIONS: &[&str] = &["Off", "Coincidence", "Enabled", "Event", "Tag"];
const ETH_GATE_OPTIONS: &[&str] = &[
    "Off",
    "AcqControl",
    "AcqTrigger",
    "Coincidence",
    "EventCounter",
    "Routing",
    "Sync",
    "SyncMaster",
];
const ETH_CONV_GAIN_OPTIONS: &[&str] = &["256", "512", "1024", "2048", "4096"];

enum ClientSlot {
    Closed,
    Open(Arc<digibase::DigiBase>),
}

impl ClientSlot {
    fn get(&self) -> Option<Arc<digibase::DigiBase>> {
        match self {
            Self::Open(client) => Some(Arc::clone(client)),
            Self::Closed => None,
        }
    }

    fn replace_if_open(&mut self, new_client: Arc<digibase::DigiBase>) -> Result<(), LinkError> {
        match self {
            Self::Closed => Err(LinkError::Disconnected(
                "digiBASE-E link closed during reconnect".into(),
            )),
            Self::Open(slot) => {
                *slot = new_client;
                Ok(())
            }
        }
    }

    fn seal(&mut self) {
        *self = Self::Closed;
    }
}

/// ORTEC/AMETEK `digiBASE` / `digiBASE-RH` / `digiBASE-E` protocol driver.
pub struct DigiBaseDriver {
    channels: AtomicUsize,
    client: Arc<RwLock<ClientSlot>>,
    connection_type: ConnectionType,
    cps_estimator: Mutex<CpsEstimator>,
    device_name: String,
    hv_ramping: AtomicBool,
    is_ethernet: bool,
    link: Arc<OrtecLifecycleLink>,
    model: String,
}

impl fmt::Debug for DigiBaseDriver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DigiBaseDriver")
            .field("device_name", &self.device_name)
            .field("model", &self.model)
            .field("connection_type", &self.connection_type)
            .field("channels", &self.channels.load(Ordering::Relaxed))
            .field("link", &self.link)
            .finish_non_exhaustive()
    }
}

impl DigiBaseDriver {
    async fn apply_bool_setting(
        dev: &digibase::DigiBase,
        id: &str,
        enabled: bool,
    ) -> Result<(), DeviceError> {
        match (id, dev) {
            ("pur_enabled", digibase::DigiBase::Usb(usb)) => usb
                .pur()
                .set_enabled(enabled)
                .await
                .map_err(map_digibase_error),
            ("pur_enabled", digibase::DigiBase::Ethernet(eth)) => eth
                .shaping()
                .set_pur_enabled(enabled)
                .await
                .map_err(map_digibase_error),
            ("gain_stabilizer", digibase::DigiBase::Usb(usb)) => usb
                .stabilizer()
                .set_gain_enabled(enabled)
                .await
                .map_err(map_digibase_error),
            ("gain_stabilizer", digibase::DigiBase::Ethernet(eth)) => eth
                .stabilizer()
                .set_gain_enabled(enabled)
                .await
                .map_err(map_digibase_error),
            ("zero_stabilizer", digibase::DigiBase::Usb(usb)) => usb
                .stabilizer()
                .set_zero_enabled(enabled)
                .await
                .map_err(map_digibase_error),
            ("zero_stabilizer", digibase::DigiBase::Ethernet(eth)) => eth
                .stabilizer()
                .set_zero_enabled(enabled)
                .await
                .map_err(map_digibase_error),
            _ => Err(DeviceError::NotSupported("unknown or incompatible setting")),
        }
    }

    async fn apply_conversion_gain(&self, value: SettingValue) -> Result<(), DeviceError> {
        let ch = match value {
            SettingValue::Choice(choice) => choice.trim().parse::<u16>().ok().ok_or_else(|| {
                DeviceError::Protocol(format!("invalid digiBASE-E conversion_gain {choice:?}"))
            })?,
            SettingValue::Int(val) => u16::try_from(val).ok().ok_or_else(|| {
                DeviceError::Protocol(format!("invalid digiBASE-E conversion_gain {val}"))
            })?,
            SettingValue::Bool(_)
            | SettingValue::Float(_)
            | SettingValue::CalibrationPoly(_)
            | SettingValue::Action => {
                return Err(DeviceError::Protocol(
                    "digiBASE-E conversion_gain expects SettingValue::Choice".into(),
                ));
            }
        };
        let dev = self.client()?;
        let Some(eth) = dev.as_ethernet() else {
            return Err(DeviceError::NotSupported(
                "conversion_gain is Ethernet digiBASE-E only",
            ));
        };
        eth.amp()
            .set_conversion_gain(ch)
            .await
            .map_err(map_digibase_error)?;
        self.channels.store(usize::from(ch), Ordering::Relaxed);
        self.reset_cps_estimator();
        Ok(())
    }

    async fn apply_ext_gate_mode(&self, value: SettingValue) -> Result<(), DeviceError> {
        let SettingValue::Choice(mode_str) = value else {
            return Err(DeviceError::Protocol(
                "digiBASE ext_gate_mode expects SettingValue::Choice".into(),
            ));
        };
        let dev = self.client()?;
        match dev.as_ref() {
            digibase::DigiBase::Usb(usb) => {
                let bits = Self::parse_usb_gate_mode(&mode_str)?;
                usb.aux_io()
                    .set_aux_ctl(bits)
                    .await
                    .map_err(map_digibase_error)
            }
            digibase::DigiBase::Ethernet(eth) => {
                let mode = Self::parse_eth_gate_mode(&mode_str)?;
                eth.gate().set_mode(mode).await.map_err(map_digibase_error)
            }
        }
    }

    fn build_common_tail_schema() -> Vec<SettingDescriptor> {
        vec![
            SettingDescriptor {
                id: "zero_offset",
                group: "Amplifier",
                label: "Zero Offset",
                kind: SettingKind::Int {
                    min: -0x4000,
                    max: 16_383,
                    unit: "",
                },
                default_value: SettingValue::Int(0),
                live_apply: false,
            },
            SettingDescriptor {
                id: "pur_enabled",
                group: "Shaping",
                label: "Pile-Up Rejection",
                kind: SettingKind::Bool,
                default_value: SettingValue::Bool(false),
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

    fn build_settings_schema(is_ethernet: bool, channels: usize) -> Vec<SettingDescriptor> {
        let (fg_min, fg_max) = if is_ethernet {
            (ETH_FINE_GAIN_MIN, ETH_FINE_GAIN_MAX)
        } else {
            (USB_FINE_GAIN_MIN, USB_FINE_GAIN_MAX)
        };
        let mut settings_schema =
            hv_and_amp_schema(MAX_HV_VOLTS, fg_min, fg_max, channels.saturating_sub(1));

        let gate_options = if is_ethernet {
            ETH_GATE_OPTIONS
        } else {
            USB_GATE_OPTIONS
        };
        settings_schema.push(SettingDescriptor {
            id: "ext_gate_mode",
            group: "Gating",
            label: "External Gate Mode",
            kind: SettingKind::Choice {
                options: gate_options.iter().map(|&opt| opt.to_owned()).collect(),
            },
            default_value: SettingValue::Choice("Off".to_owned()),
            live_apply: false,
        });
        settings_schema.extend(Self::build_transport_schema(is_ethernet, channels));
        settings_schema.extend(Self::build_common_tail_schema());
        settings_schema
    }

    fn build_transport_schema(is_ethernet: bool, channels: usize) -> Vec<SettingDescriptor> {
        if is_ethernet {
            vec![
                SettingDescriptor {
                    id: "conversion_gain",
                    group: "Amplifier",
                    label: "Conversion Gain (Channels)",
                    kind: SettingKind::Choice {
                        options: ETH_CONV_GAIN_OPTIONS
                            .iter()
                            .map(|&opt| opt.to_owned())
                            .collect(),
                    },
                    default_value: SettingValue::Choice(channels.to_string()),
                    live_apply: false,
                },
                SettingDescriptor {
                    id: "shaping_risetime_us",
                    group: "Shaping",
                    label: "Shaping Rise Time",
                    kind: SettingKind::Float {
                        min: 0.60_f64,
                        max: 2.00_f64,
                        step: 0.04_f64,
                        unit: "us",
                    },
                    default_value: SettingValue::Float(1.00),
                    live_apply: false,
                },
                SettingDescriptor {
                    id: "shaping_flattop_us",
                    group: "Shaping",
                    label: "Shaping Flat Top",
                    kind: SettingKind::Float {
                        min: 0.04_f64,
                        max: 2.00_f64,
                        step: 0.04_f64,
                        unit: "us",
                    },
                    default_value: SettingValue::Float(0.60),
                    live_apply: false,
                },
            ]
        } else {
            vec![SettingDescriptor {
                id: "pulse_width_us",
                group: "Shaping",
                label: "Pulse Width",
                kind: SettingKind::Float {
                    min: 0.42_f64,
                    max: 2.58_f64,
                    step: 0.08_f64,
                    unit: "us",
                },
                default_value: SettingValue::Float(1.0),
                live_apply: false,
            }]
        }
    }

    fn client(&self) -> Result<Arc<digibase::DigiBase>, DeviceError> {
        if self.link.is_closed() {
            return Err(DeviceError::Link(LinkError::Disconnected(format!(
                "{} link closed",
                self.device_name
            ))));
        }
        self.client
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get()
            .ok_or_else(|| {
                DeviceError::Link(LinkError::Disconnected(format!(
                    "{} link closed",
                    self.device_name
                )))
            })
    }

    const fn format_eth_gate_mode(mode: EthernetGateMode) -> &'static str {
        match mode {
            EthernetGateMode::None => "Off",
            EthernetGateMode::AcqControl => "AcqControl",
            EthernetGateMode::AcqTrigger => "AcqTrigger",
            EthernetGateMode::CoincGate => "Coincidence",
            EthernetGateMode::EventCounter => "EventCounter",
            EthernetGateMode::Routing => "Routing",
            EthernetGateMode::Sync => "Sync",
            EthernetGateMode::SyncMaster => "SyncMaster",
        }
    }

    const fn format_usb_gate_mode(aux_ctl: u8) -> &'static str {
        match aux_ctl & 0x0F {
            1 => "Coincidence",
            3 => "Enabled",
            4 => "Event",
            8 => "Tag",
            _ => "Off",
        }
    }

    /// Wraps an already-constructed [`digibase::DigiBase`] client (USB, Ethernet, or mock).
    #[must_use]
    pub fn from_client<S1: Into<String>, S2: Into<String>>(
        client: digibase::DigiBase,
        device_name: S1,
        link_name: S2,
        policy: ReconnectPolicy,
    ) -> Self {
        let (model, connection_type, is_ethernet, initial_channels) = match &client {
            digibase::DigiBase::Usb(usb) => (
                usb.variant().model_name().to_owned(),
                ConnectionType::Usb,
                false,
                USB_CHANNELS,
            ),
            digibase::DigiBase::Ethernet(_) => (
                "digiBASE-E".to_owned(),
                ConnectionType::Network,
                true,
                ETH_DEFAULT_CHANNELS,
            ),
        };

        let shared_client = Arc::new(RwLock::new(ClientSlot::Open(Arc::new(client))));
        let close_ref = Arc::downgrade(&shared_client);
        let link = Arc::new(
            OrtecLifecycleLink::new(link_name, policy).with_on_close(move || {
                if let Some(cell) = close_ref.upgrade() {
                    cell.write().unwrap_or_else(PoisonError::into_inner).seal();
                }
            }),
        );

        Self {
            channels: AtomicUsize::new(initial_channels),
            client: shared_client,
            connection_type,
            cps_estimator: Mutex::new(CpsEstimator::new()),
            device_name: device_name.into(),
            hv_ramping: AtomicBool::new(false),
            is_ethernet,
            link,
            model,
        }
    }

    /// Wraps a live TCP Ethernet `digiBASE-E` client with automatic policy-driven TCP reconnection.
    #[cfg_attr(coverage_nightly, coverage(off))]
    pub(crate) fn from_ethernet_client_with_reconnect<S1: Into<String>, S2: Into<String>>(
        client: digibase::DigiBase,
        device_name: S1,
        link_name: S2,
        target: String,
    ) -> Self {
        let shared_client = Arc::new(RwLock::new(ClientSlot::Open(Arc::new(client))));
        let close_ref = Arc::downgrade(&shared_client);
        let reconnect_ref = Arc::downgrade(&shared_client);

        let link = Arc::new(
            OrtecLifecycleLink::new(link_name, ReconnectPolicy::network_default())
                .with_on_close(move || {
                    if let Some(cell) = close_ref.upgrade() {
                        cell.write().unwrap_or_else(PoisonError::into_inner).seal();
                    }
                })
                .with_reconnect(move |_cancel| {
                    let cell_weak = std::sync::Weak::clone(&reconnect_ref);
                    let addr = target.clone();
                    async move {
                        let Some(cell) = cell_weak.upgrade() else {
                            return Err(LinkError::Disconnected(
                                "digiBASE-E driver dropped".into(),
                            ));
                        };
                        if cell
                            .read()
                            .unwrap_or_else(PoisonError::into_inner)
                            .get()
                            .is_none()
                        {
                            return Err(LinkError::Disconnected("digiBASE-E link closed".into()));
                        }
                        let eth = digibase::DigiBaseE::connect(
                            &addr,
                            digibase::EthernetConfig::default(),
                        )
                        .await
                        .map_err(super::map_digibase_error_to_link)?;
                        let new_client = Arc::new(digibase::DigiBase::from(eth));
                        cell.write()
                            .unwrap_or_else(PoisonError::into_inner)
                            .replace_if_open(new_client)?;
                        Ok(())
                    }
                }),
        );

        Self {
            channels: AtomicUsize::new(ETH_DEFAULT_CHANNELS),
            client: shared_client,
            connection_type: ConnectionType::Network,
            cps_estimator: Mutex::new(CpsEstimator::new()),
            device_name: device_name.into(),
            hv_ramping: AtomicBool::new(false),
            is_ethernet: true,
            link,
            model: "digiBASE-E".to_owned(),
        }
    }

    /// Returns the shared [`OrtecLifecycleLink`] owned by this driver for supervision by
    /// [`DeviceRunner`](crate::runner::DeviceRunner).
    #[must_use]
    pub const fn link(&self) -> &Arc<OrtecLifecycleLink> {
        &self.link
    }

    fn optional_digibase_err<T>(
        res: Result<T, digibase::DigiBaseError>,
    ) -> Result<Option<T>, DeviceError> {
        match res {
            Ok(val) => Ok(Some(val)),
            Err(
                digibase::DigiBaseError::CommandRejected { .. }
                | digibase::DigiBaseError::UnsupportedFeature { .. },
            ) => Ok(None),
            Err(err) => Err(map_digibase_error(err)),
        }
    }

    fn parse_eth_gate_mode(label: &str) -> Result<EthernetGateMode, DeviceError> {
        match label.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "0none" | "0" => Ok(EthernetGateMode::None),
            "acqcontrol" | "1acqcntrol" | "1" => Ok(EthernetGateMode::AcqControl),
            "acqtrigger" | "2acqtrigger" | "2" => Ok(EthernetGateMode::AcqTrigger),
            "coincidence" | "coincgate" | "3coingate" | "3" => Ok(EthernetGateMode::CoincGate),
            "eventcounter" | "4eventcounter" | "4" => Ok(EthernetGateMode::EventCounter),
            "routing" | "5routing" | "5" => Ok(EthernetGateMode::Routing),
            "sync" | "6sync" | "6" => Ok(EthernetGateMode::Sync),
            "syncmaster" | "7syncmaster" | "7" => Ok(EthernetGateMode::SyncMaster),
            other => Err(DeviceError::Protocol(format!(
                "invalid Ethernet digiBASE-E gate mode {other:?}"
            ))),
        }
    }

    fn parse_usb_gate_mode(label: &str) -> Result<u8, DeviceError> {
        match label.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "0" => Ok(0),
            "coincidence" | "coinc" | "1" => Ok(1),
            "enabled" | "enable" | "3" => Ok(3),
            "event" | "4" => Ok(4),
            "tag" | "8" => Ok(8),
            other => Err(DeviceError::Protocol(format!(
                "invalid USB digiBASE gate mode {other:?}"
            ))),
        }
    }

    async fn read_ethernet_settings(
        &self,
        eth: &digibase::DigiBaseE,
        out: &mut HashMap<String, SettingValue>,
    ) -> Result<(), DeviceError> {
        if let Some(uld) = Self::optional_digibase_err(eth.amp().uld().await)? {
            out.insert("uld".to_owned(), SettingValue::Int(i64::from(uld)));
        }
        if let Some(conv) = Self::optional_digibase_err(eth.amp().conversion_gain().await)? {
            self.channels.store(usize::from(conv), Ordering::Relaxed);
            out.insert(
                "conversion_gain".to_owned(),
                SettingValue::Choice(conv.to_string()),
            );
        }
        if let Some(offset) = Self::optional_digibase_err(eth.amp().zero_offset().await)? {
            out.insert(
                "zero_offset".to_owned(),
                SettingValue::Int(i64::from(offset)),
            );
        }
        if let Some(rise) = Self::optional_digibase_err(eth.shaping().rise_time_us().await)? {
            out.insert("shaping_risetime_us".to_owned(), SettingValue::Float(rise));
        }
        if let Some(flat) = Self::optional_digibase_err(eth.shaping().flat_top_us().await)? {
            out.insert("shaping_flattop_us".to_owned(), SettingValue::Float(flat));
        }
        if let Some(pur) = Self::optional_digibase_err(eth.shaping().pur_enabled().await)? {
            out.insert("pur_enabled".to_owned(), SettingValue::Bool(pur));
        }
        if let Some(gate) = Self::optional_digibase_err(eth.gate().mode().await)? {
            out.insert(
                "ext_gate_mode".to_owned(),
                SettingValue::Choice(Self::format_eth_gate_mode(gate).to_owned()),
            );
        }
        Ok(())
    }

    async fn read_usb_settings(
        usb: &digibase::DigiBaseUsb,
        out: &mut HashMap<String, SettingValue>,
    ) -> Result<(), DeviceError> {
        if let Some(uld) = Self::optional_digibase_err(usb.amp().uld().await)? {
            out.insert("uld".to_owned(), SettingValue::Int(i64::from(uld)));
        }
        if let Some(pw) = Self::optional_digibase_err(usb.amp().pulse_width_us().await)? {
            out.insert("pulse_width_us".to_owned(), SettingValue::Float(pw));
        }
        if let Some(offset) = Self::optional_digibase_err(usb.amp().zero_offset().await)? {
            out.insert(
                "zero_offset".to_owned(),
                SettingValue::Int(i64::from(offset)),
            );
        }
        if let Some(pur) = Self::optional_digibase_err(usb.pur().enabled().await)? {
            out.insert("pur_enabled".to_owned(), SettingValue::Bool(pur));
        }
        if let Some(aux_ctl) = Self::optional_digibase_err(usb.aux_io().aux_ctl().await)? {
            out.insert(
                "ext_gate_mode".to_owned(),
                SettingValue::Choice(Self::format_usb_gate_mode(aux_ctl).to_owned()),
            );
        }
        Ok(())
    }

    fn reset_cps_estimator(&self) {
        self.cps_estimator
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .reset();
    }

    fn setting_to_duration(id: &str, value: &SettingValue) -> Result<Duration, DeviceError> {
        let secs = Self::setting_to_f64(id, value)?;
        if !(0.0_f64..=MAX_PRESET_SECS).contains(&secs) {
            return Err(DeviceError::Protocol(format!(
                "digiBASE `{id}` value {secs} s out of range [0, {MAX_PRESET_SECS}]"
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
                "digiBASE setting `{id}` expects a finite numeric value"
            ))),
        }
    }

    fn setting_to_i16(id: &str, value: &SettingValue) -> Result<i16, DeviceError> {
        match value {
            SettingValue::Int(val) => i16::try_from(*val).ok().ok_or_else(|| {
                DeviceError::Protocol(format!("digiBASE `{id}` value {val} out of i16 range"))
            }),
            SettingValue::Float(val) => rounded_f64_to_i16(*val).ok_or_else(|| {
                DeviceError::Protocol(format!("digiBASE `{id}` value {val} out of i16 range"))
            }),
            SettingValue::Bool(_)
            | SettingValue::Choice(_)
            | SettingValue::CalibrationPoly(_)
            | SettingValue::Action => Err(DeviceError::Protocol(format!(
                "digiBASE `{id}` expects an integer value"
            ))),
        }
    }

    #[cfg(test)]
    pub(super) fn try_replace_client(
        &self,
        new_client: Arc<digibase::DigiBase>,
    ) -> Result<(), LinkError> {
        self.client
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .replace_if_open(new_client)
    }
}

#[async_trait]
impl DeviceDriver for DigiBaseDriver {
    async fn apply_setting(&self, id: &str, value: SettingValue) -> Result<(), DeviceError> {
        match id {
            "ext_gate_mode" => self.apply_ext_gate_mode(value).await,
            "pulse_width_us" => {
                let width_us = Self::setting_to_f64(id, &value)?;
                let dev = self.client()?;
                let Some(usb) = dev.as_usb() else {
                    return Err(DeviceError::NotSupported(
                        "pulse_width_us is USB digiBASE only",
                    ));
                };
                usb.amp()
                    .set_pulse_width_us(width_us)
                    .await
                    .map(|_| ())
                    .map_err(map_digibase_error)
            }
            "zero_offset" => {
                let offset = Self::setting_to_i16(id, &value)?;
                let dev = self.client()?;
                match dev.as_ref() {
                    digibase::DigiBase::Usb(usb) => usb
                        .amp()
                        .set_zero_offset(offset)
                        .await
                        .map_err(map_digibase_error),
                    digibase::DigiBase::Ethernet(eth) => eth
                        .amp()
                        .set_zero_offset(offset)
                        .await
                        .map_err(map_digibase_error),
                }
            }
            "pur_enabled" | "gain_stabilizer" | "zero_stabilizer" => {
                let SettingValue::Bool(enabled) = value else {
                    return Err(DeviceError::Protocol(format!(
                        "digiBASE {id} expects SettingValue::Bool"
                    )));
                };
                let dev = self.client()?;
                Self::apply_bool_setting(dev.as_ref(), id, enabled).await
            }
            "live_preset" => {
                let dur = Self::setting_to_duration(id, &value)?;
                let dev = self.client()?;
                dev.set_live_preset(dur)
                    .await
                    .map(|_| ())
                    .map_err(map_digibase_error)
            }
            "real_preset" => {
                let dur = Self::setting_to_duration(id, &value)?;
                let dev = self.client()?;
                dev.set_real_preset(dur)
                    .await
                    .map(|_| ())
                    .map_err(map_digibase_error)
            }
            "conversion_gain" => self.apply_conversion_gain(value).await,
            "shaping_risetime_us" => {
                let rise_us = Self::setting_to_f64(id, &value)?;
                let dev = self.client()?;
                let Some(eth) = dev.as_ethernet() else {
                    return Err(DeviceError::NotSupported(
                        "shaping_risetime_us is Ethernet digiBASE-E only",
                    ));
                };
                eth.shaping()
                    .set_rise_time_us(rise_us)
                    .await
                    .map(|_| ())
                    .map_err(map_digibase_error)
            }
            "shaping_flattop_us" => {
                let flat_us = Self::setting_to_f64(id, &value)?;
                let dev = self.client()?;
                let Some(eth) = dev.as_ethernet() else {
                    return Err(DeviceError::NotSupported(
                        "shaping_flattop_us is Ethernet digiBASE-E only",
                    ));
                };
                eth.shaping()
                    .set_flat_top_us(flat_us)
                    .await
                    .map(|_| ())
                    .map_err(map_digibase_error)
            }
            _ => apply_standard_setting(self, id, value).await,
        }
    }

    fn hv_control(&self) -> Option<&dyn HvControl> {
        Some(self)
    }

    fn info(&self) -> DeviceInfo {
        let channels = self.channels.load(Ordering::Relaxed);
        let settings_schema = Self::build_settings_schema(self.is_ethernet, channels);

        DeviceInfo {
            name: self.device_name.clone(),
            model: self.model.clone(),
            kind: DeviceKind::DigiBase,
            channels,
            connection_type: self.connection_type,
            supported_settings: vec![SupportedSetting::HvAndAmp],
            settings_schema,
        }
    }

    async fn on_reconnect(&self) -> Result<(), DeviceError> {
        self.hv_ramping.store(false, Ordering::Release);
        self.reset_cps_estimator();

        let dev = self.client()?;
        let status = dev.status().await.map_err(map_digibase_error)?;
        if let Some(eth) = dev.as_ethernet() {
            let ch = eth
                .amp()
                .conversion_gain()
                .await
                .map_err(map_digibase_error)?;
            if ch > 0 {
                self.channels.store(usize::from(ch), Ordering::Relaxed);
            }
        }
        if !status.is_running() {
            dev.start().await.map_err(map_digibase_error)?;
        }
        tracing::debug!(
            device = %self.device_name,
            already_running = status.is_running(),
            "digiBASE attached non-destructively"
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
        let (cps, dead_time) = match dev.as_ref() {
            digibase::DigiBase::Ethernet(eth) => {
                let crm = eth
                    .telemetry()
                    .count_rate_monitor()
                    .await
                    .map_err(map_digibase_error)?;
                let st = dev.status().await.map_err(map_digibase_error)?;
                let dt =
                    compute_dead_time_pct(st.live_time.as_secs_f64(), st.real_time.as_secs_f64());
                (f64::from(crm), dt)
            }
            digibase::DigiBase::Usb(_) => {
                let spec = dev.read_spectrum().await.map_err(map_digibase_error)?;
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
                (cps, dt)
            }
        };

        Ok(WrappedRealTimePackage {
            cps,
            dr: f64::NAN,
            dead_time,
            timestamp: unix_timestamp_secs(),
            ..Default::default()
        })
    }

    async fn read_settings(&self) -> Result<HashMap<String, SettingValue>, DeviceError> {
        let dev = self.client()?;
        let hv = dev.hv_status().await.map_err(map_digibase_error)?;
        let fine_gain = Self::optional_digibase_err(dev.fine_gain().await)?;
        let lld = Self::optional_digibase_err(dev.lld().await)?;
        let presets = Self::optional_digibase_err(dev.presets().await)?;
        let stab = Self::optional_digibase_err(dev.stabilizer().await)?;

        let mut out = HashMap::new();
        out.insert("hv_enabled".to_owned(), SettingValue::Bool(hv.enabled));
        out.insert("hv_volts".to_owned(), SettingValue::Float(hv.target_volts));
        if let Some(fg) = fine_gain {
            out.insert("fine_gain".to_owned(), SettingValue::Float(fg));
        }
        if let Some(lld_val) = lld {
            out.insert("lld".to_owned(), SettingValue::Int(i64::from(lld_val)));
        }
        if let Some(st) = stab {
            out.insert(
                "gain_stabilizer".to_owned(),
                SettingValue::Bool(st.gain.enabled),
            );
            out.insert(
                "zero_stabilizer".to_owned(),
                SettingValue::Bool(st.zero.enabled),
            );
        }
        if let Some(pr) = presets {
            out.insert(
                "live_preset".to_owned(),
                SettingValue::Float(pr.live_time.map_or(0.0_f64, |dur| dur.as_secs_f64())),
            );
            out.insert(
                "real_preset".to_owned(),
                SettingValue::Float(pr.real_time.map_or(0.0_f64, |dur| dur.as_secs_f64())),
            );
        }

        match dev.as_ref() {
            digibase::DigiBase::Usb(usb) => Self::read_usb_settings(usb, &mut out).await?,
            digibase::DigiBase::Ethernet(eth) => self.read_ethernet_settings(eth, &mut out).await?,
        }

        Ok(out)
    }

    async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
        let dev = self.client()?;
        let spec = dev.read_spectrum().await.map_err(map_digibase_error)?;

        if !spec.counts.is_empty() {
            self.channels.store(spec.counts.len(), Ordering::Relaxed);
        }
        let counts: Vec<f64> = spec.counts.into_iter().map(f64::from).collect();

        Ok(WrappedSpectrumPackage {
            y_axis: Array1::from_vec(counts),
            live_time: spec.live_time.map_or(0.0_f64, |dur| dur.as_secs_f64()),
            real_time: spec.real_time.map(|dur| dur.as_secs_f64()),
            calib_coeff: None,
            timestamp: unix_timestamp_secs(),
        })
    }

    async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
        let dev = self.client()?;
        let hv = dev.hv_status().await.map_err(map_digibase_error)?;
        let fine_gain = dev.fine_gain().await.map_err(map_digibase_error)?;
        let lld = dev.lld().await.map_err(map_digibase_error)?;
        let (uld, temperature) = match dev.as_ref() {
            digibase::DigiBase::Usb(usb) => {
                let uld = usb.amp().uld().await.map_err(map_digibase_error)?;
                (uld, f64::NAN)
            }
            digibase::DigiBase::Ethernet(eth) => {
                let uld = eth.amp().uld().await.map_err(map_digibase_error)?;
                let temp = match eth.telemetry().detector_temperature_c().await {
                    Ok(temp_c) if temp_c.is_finite() => temp_c,
                    Ok(_)
                    | Err(
                        digibase::DigiBaseError::CommandRejected { .. }
                        | digibase::DigiBaseError::UnsupportedFeature { .. },
                    ) => f64::NAN,
                    Err(err) => return Err(map_digibase_error(err)),
                };
                (uld, temp)
            }
        };

        Ok(WrappedStatusPackage {
            temperature,
            voltage: hv.actual_volts,
            desired_voltage: hv.target_volts,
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
        dev.clear().await.map_err(map_digibase_error)?;
        self.reset_cps_estimator();
        Ok(())
    }

    async fn start_acquisition(&self) -> Result<(), DeviceError> {
        let dev = self.client()?;
        dev.start().await.map_err(map_digibase_error)
    }

    async fn stop_acquisition(&self) -> Result<(), DeviceError> {
        let dev = self.client()?;
        dev.stop().await.map_err(map_digibase_error)
    }
}

#[async_trait]
impl HvControl for DigiBaseDriver {
    async fn set_fine_gain(&self, gain: f64) -> Result<(), DeviceError> {
        let dev = self.client()?;
        dev.set_fine_gain(gain)
            .await
            .map(|_| ())
            .map_err(map_digibase_error)
    }

    async fn set_hv(&self, volts: f64) -> Result<(), DeviceError> {
        let _ramping = HvRampingGuard::new(&self.hv_ramping);
        let dev = self.client()?;
        dev.set_hv_target(volts)
            .await
            .map(|_| ())
            .map_err(map_digibase_error)
    }

    async fn set_hv_enabled(&self, enabled: bool) -> Result<(), DeviceError> {
        let _ramping = HvRampingGuard::new(&self.hv_ramping);
        let dev = self.client()?;
        dev.set_hv_enabled(enabled)
            .await
            .map_err(map_digibase_error)?;
        if !enabled {
            self.reset_cps_estimator();
        }
        Ok(())
    }

    async fn set_lld(&self, lld: f64) -> Result<(), DeviceError> {
        let max_ch_u32 = u32::try_from(self.channels.load(Ordering::Relaxed).saturating_sub(1))
            .unwrap_or(u32::MAX);
        let max_ch = f64::from(max_ch_u32);
        if !(0.0_f64..=max_ch).contains(&lld) {
            return Err(DeviceError::Protocol(format!(
                "digiBASE LLD {lld} out of range [0, {max_ch}]"
            )));
        }
        let ch = rounded_f64_to_u16(lld).ok_or_else(|| {
            DeviceError::Protocol(format!("digiBASE LLD {lld} out of range [0, {max_ch}]"))
        })?;
        let dev = self.client()?;
        dev.set_lld(ch).await.map_err(map_digibase_error)
    }

    async fn set_uld(&self, uld: f64) -> Result<(), DeviceError> {
        let max_ch_u32 = u32::try_from(self.channels.load(Ordering::Relaxed).saturating_sub(1))
            .unwrap_or(u32::MAX);
        let max_ch = f64::from(max_ch_u32);
        if !(0.0_f64..=max_ch).contains(&uld) {
            return Err(DeviceError::Protocol(format!(
                "digiBASE ULD {uld} out of range [0, {max_ch}]"
            )));
        }
        let ch = rounded_f64_to_u16(uld).ok_or_else(|| {
            DeviceError::Protocol(format!("digiBASE ULD {uld} out of range [0, {max_ch}]"))
        })?;
        let dev = self.client()?;
        match dev.as_ref() {
            digibase::DigiBase::Usb(usb) => usb.amp().set_uld(ch).await.map_err(map_digibase_error),
            digibase::DigiBase::Ethernet(eth) => {
                eth.amp().set_uld(ch).await.map_err(map_digibase_error)
            }
        }
    }
}
