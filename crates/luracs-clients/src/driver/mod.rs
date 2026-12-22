//! Protocol driver traits, hardware control interfaces, and shared telemetry helpers.
//!
//! Drivers handle packet encoding/decoding and device-specific state only; transport
//! I/O, reconnection, and polling schedules are owned by [`crate::link`] and [`crate::runner`].

pub mod helpers;
pub mod rate_estimator;

use std::collections::HashMap;

use async_trait::async_trait;
use ndarray::Array1;
use thiserror::Error;

use crate::device_wrapper_base::{
    ConnectionType, DeviceAddress, SettingDescriptor, SettingKind, SettingValue, SupportedSetting,
    WrappedRealTimePackage, WrappedSpectrumPackage, WrappedStatusPackage,
};
use crate::devices::DeviceKind;
use crate::gps::GpsData;
use crate::link::LinkError;
pub use helpers::{HvRampingGuard, compute_dead_time_pct, scale_dose_rate_to_micro_sv_per_hour};
pub use rate_estimator::CpsEstimator;

/// Routes standard HV/amplifier (`hv_enabled`, `hv_volts`, `fine_gain`, `lld`, `uld`) and
/// `calibration` settings to [`DeviceDriver::hv_control`] and [`DeviceDriver::set_calibration`].
///
/// # Errors
///
/// Returns [`DeviceError::NotSupported`] if `id`/`value` is unrecognized or unsupported by `driver`,
/// or propagates any hardware/transport error.
pub async fn apply_standard_setting<D: DeviceDriver + ?Sized>(
    driver: &D,
    id: &str,
    value: SettingValue,
) -> Result<(), DeviceError> {
    match (id, value) {
        ("hv_enabled", SettingValue::Bool(enabled)) => match driver.hv_control() {
            Some(hv) => hv.set_hv_enabled(enabled).await,
            None => Err(DeviceError::NotSupported("hv_control")),
        },
        ("hv_volts", SettingValue::Float(v)) => match driver.hv_control() {
            Some(hv) => hv.set_hv(v).await,
            None => Err(DeviceError::NotSupported("hv_control")),
        },
        ("hv_volts", SettingValue::Int(v)) => match driver.hv_control() {
            Some(hv) => hv.set_hv(v as f64).await,
            None => Err(DeviceError::NotSupported("hv_control")),
        },
        ("fine_gain", SettingValue::Float(g)) => match driver.hv_control() {
            Some(hv) => hv.set_fine_gain(g).await,
            None => Err(DeviceError::NotSupported("hv_control")),
        },
        ("fine_gain", SettingValue::Int(g)) => match driver.hv_control() {
            Some(hv) => hv.set_fine_gain(g as f64).await,
            None => Err(DeviceError::NotSupported("hv_control")),
        },
        ("lld", SettingValue::Float(v)) => match driver.hv_control() {
            Some(hv) => hv.set_lld(v).await,
            None => Err(DeviceError::NotSupported("hv_control")),
        },
        ("lld", SettingValue::Int(v)) => match driver.hv_control() {
            Some(hv) => hv.set_lld(v as f64).await,
            None => Err(DeviceError::NotSupported("hv_control")),
        },
        ("uld", SettingValue::Float(v)) => match driver.hv_control() {
            Some(hv) => hv.set_uld(v).await,
            None => Err(DeviceError::NotSupported("hv_control")),
        },
        ("uld", SettingValue::Int(v)) => match driver.hv_control() {
            Some(hv) => hv.set_uld(v as f64).await,
            None => Err(DeviceError::NotSupported("hv_control")),
        },
        ("calibration", SettingValue::CalibrationPoly(coeffs)) => {
            driver.set_calibration(&coeffs).await
        }
        _ => Err(DeviceError::NotSupported("unknown or incompatible setting")),
    }
}

/// Asynchronous protocol interface implemented by every supported detector driver.
#[async_trait]
pub trait DeviceDriver: Send + Sync {
    /// Applies a single hardware setting identified by [`SettingDescriptor::id`].
    ///
    /// The default implementation routes standard HV/amplifier and calibration IDs
    /// to [`Self::hv_control`] and [`Self::set_calibration`].
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::NotSupported`] if the setting ID or value type is
    /// unsupported by this driver, or propagates any underlying transport/hardware error.
    async fn apply_setting(&self, id: &str, value: SettingValue) -> Result<(), DeviceError> {
        apply_standard_setting(self, id, value).await
    }

    /// Returns the optional [`HvControl`] interface if this instrument exposes HV/amplifier controls.
    fn hv_control(&self) -> Option<&dyn HvControl> {
        None
    }

    /// Returns static metadata describing this detector (name, model, channel count, schema).
    fn info(&self) -> DeviceInfo;

    /// Restores protocol state after the underlying [`DeviceLink`](crate::link::DeviceLink) reconnects.
    ///
    /// Called by [`DeviceRunner`](crate::runner::DeviceRunner) to re-sync sequence numbers,
    /// clear stale buffers, or re-enable acquisition.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError`] if re-initialization or handshake fails.
    async fn on_reconnect(&self) -> Result<(), DeviceError> {
        Ok(())
    }

    /// Reads an onboard GNSS fix if this instrument includes an integrated GPS receiver.
    async fn read_gps(&self) -> Option<GpsData> {
        None
    }

    /// Reads the latest real-time count-rate and dose-rate telemetry snapshot.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError`] on transport, timeout, or protocol decoding failures.
    async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError>;

    /// Reads current hardware setting values keyed by [`SettingDescriptor::id`].
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError`] if querying hardware settings fails.
    async fn read_settings(&self) -> Result<HashMap<String, SettingValue>, DeviceError> {
        Ok(HashMap::new())
    }

    /// Reads the current accumulated gamma-ray spectrum snapshot.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError`] on transport, timeout, or protocol decoding failures.
    async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError>;

    /// Reads the latest hardware status telemetry (battery, temperature, HV, discriminators).
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError`] on transport, timeout, or protocol decoding failures.
    async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError>;

    /// Clears the detector's accumulated spectrum and live-time counters.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError`] if the reset command fails on the link or hardware.
    async fn reset_spectrum(&self) -> Result<(), DeviceError> {
        Ok(())
    }

    /// Writes an energy calibration polynomial (`keV` vs channel) to the detector.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::NotSupported`] if the detector does not support writing
    /// calibration coefficients, [`DeviceError::Protocol`] for invalid coefficients,
    /// or [`DeviceError::Link`] on transport failure.
    async fn set_calibration(&self, _coeffs: &[f64]) -> Result<(), DeviceError> {
        Err(DeviceError::NotSupported("calibration write"))
    }

    /// Starts or resumes spectrum acquisition on the detector.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError`] if the start command fails on the link or hardware.
    async fn start_acquisition(&self) -> Result<(), DeviceError> {
        Ok(())
    }

    /// Stops or pauses spectrum acquisition on the detector.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError`] if the stop command fails on the link or hardware.
    async fn stop_acquisition(&self) -> Result<(), DeviceError> {
        Ok(())
    }
}

/// Errors arising during protocol parsing, link I/O, or hardware command processing.
#[derive(Debug, Error)]
pub enum DeviceError {
    /// Underlying transport link error.
    #[error("link I/O failure: {0}")]
    Link(#[from] LinkError),

    /// Malformed frame, CRC mismatch, or invalid parameter value.
    #[error("protocol decoding / CRC error: {0}")]
    Protocol(String),

    /// Requested capability or setting is not implemented by this detector.
    #[error("not supported by this hardware: {0}")]
    NotSupported(&'static str),

    /// Error explicitly reported by detector firmware or remote API.
    #[error("hardware reported error: {0}")]
    Hardware(String),

    /// Driver has not completed initialization or handshake yet.
    #[error("device is not initialized")]
    Uninitialized,
}

/// Static metadata and setting schema describing a connected detector.
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceInfo {
    /// User-facing instance name (often derived from serial number or address).
    pub name: String,
    /// Instrument model string (e.g. `"RadiaCode-102"`, `"digiBase"`).
    pub model: String,
    /// Detector family discriminant.
    pub kind: DeviceKind,
    /// Number of MCA spectrum channels.
    pub channels: usize,
    /// Physical or logical transport used by this connection.
    pub connection_type: ConnectionType,
    /// Coarse capability flags for legacy UI checks.
    pub supported_settings: Vec<SupportedSetting>,
    /// Declarative schema of adjustable hardware settings.
    pub settings_schema: Vec<SettingDescriptor>,
}

/// Minimal concrete [`DeviceDriver`] returning static placeholder telemetry for tests.
pub struct DummyDevice {
    name: String,
    connection: ConnectionType,
    connected_timestamp: f64,
}

/// Control interface for instruments with adjustable high voltage and analog front-end
/// (e.g. `digiBase`, `digiDART`, [`MockDevice`](crate::MockDevice)).
#[async_trait]
pub trait HvControl: Send + Sync {
    /// Sets the amplifier fine-gain multiplier.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError`] if `gain` is out of range or the hardware command fails.
    async fn set_fine_gain(&self, gain: f64) -> Result<(), DeviceError>;

    /// Sets the target high-voltage bias in volts (`V`).
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError`] if `volts` is out of range or the hardware command fails.
    async fn set_hv(&self, volts: f64) -> Result<(), DeviceError>;

    /// Enables or disables the high-voltage power supply.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError`] if the hardware command fails.
    async fn set_hv_enabled(&self, enabled: bool) -> Result<(), DeviceError>;

    /// Sets the lower-level discriminator (LLD) threshold in channels.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError`] if `lld` is out of range or the hardware command fails.
    async fn set_lld(&self, lld: f64) -> Result<(), DeviceError>;

    /// Sets the upper-level discriminator (ULD) threshold in channels.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError`] if `uld` is out of range or the hardware command fails.
    async fn set_uld(&self, uld: f64) -> Result<(), DeviceError>;
}

/// Builds a polynomial energy calibration [`SettingDescriptor`] of the given degree
/// in descending coefficient order `[a_degree, ..., a_1, a_0]`.
#[must_use]
pub fn calibration_poly_schema(degree: usize) -> SettingDescriptor {
    let mut default_coeffs = vec![0.0; degree.saturating_add(1)];
    if degree >= 1 {
        default_coeffs[degree - 1] = 1.0;
    }
    SettingDescriptor {
        id: "calibration",
        group: "Calibration",
        label: "Energy Calibration",
        kind: SettingKind::CalibrationPoly { degree },
        default_value: SettingValue::CalibrationPoly(default_coeffs),
        live_apply: false,
    }
}

/// Builds the standard HV and amplifier [`SettingDescriptor`] list with hardware-specific ranges.
#[must_use]
pub fn hv_and_amp_schema(
    max_hv_volts: f64,
    min_fine_gain: f64,
    max_fine_gain: f64,
    channels: usize,
) -> Vec<SettingDescriptor> {
    let max_ch = channels.max(1) as i64;
    vec![
        SettingDescriptor {
            id: "hv_enabled",
            group: "High Voltage",
            label: "HV Power",
            kind: SettingKind::Bool,
            default_value: SettingValue::Bool(false),
            live_apply: true,
        },
        SettingDescriptor {
            id: "hv_volts",
            group: "High Voltage",
            label: "Target HV",
            kind: SettingKind::Float {
                min: 0.0,
                max: max_hv_volts,
                step: 1.0,
                unit: "V",
            },
            default_value: SettingValue::Float(0.0),
            live_apply: false,
        },
        SettingDescriptor {
            id: "fine_gain",
            group: "Amplifier",
            label: "Fine Gain",
            kind: SettingKind::Float {
                min: min_fine_gain,
                max: max_fine_gain,
                step: 0.01,
                unit: "",
            },
            default_value: SettingValue::Float(1.0),
            live_apply: false,
        },
        SettingDescriptor {
            id: "lld",
            group: "Amplifier",
            label: "LLD",
            kind: SettingKind::Int {
                min: 0,
                max: max_ch,
                unit: "ch",
            },
            default_value: SettingValue::Int(0),
            live_apply: false,
        },
        SettingDescriptor {
            id: "uld",
            group: "Amplifier",
            label: "ULD",
            kind: SettingKind::Int {
                min: 0,
                max: max_ch,
                unit: "ch",
            },
            default_value: SettingValue::Int(max_ch),
            live_apply: false,
        },
    ]
}

impl DummyDevice {
    /// Creates a new [`DummyDevice`] using `address.display_name()` as its instance name.
    #[must_use]
    pub fn new(address: DeviceAddress, connection: ConnectionType) -> Self {
        Self {
            name: address.display_name(),
            connection,
            connected_timestamp: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0.0, |d| d.as_secs_f64()),
        }
    }
}

#[async_trait]
impl DeviceDriver for DummyDevice {
    fn info(&self) -> DeviceInfo {
        DeviceInfo {
            name: self.name.clone(),
            model: "Dummy".to_string(),
            kind: DeviceKind::Mock,
            channels: 1024,
            connection_type: self.connection,
            supported_settings: Vec::new(),
            settings_schema: Vec::new(),
        }
    }

    async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
        Ok(WrappedRealTimePackage {
            cps: 12.3,
            dr: 0.045,
            timestamp: self.connected_timestamp,
            ..Default::default()
        })
    }

    async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
        Ok(WrappedSpectrumPackage {
            y_axis: Array1::zeros(1024),
            timestamp: self.connected_timestamp,
            ..Default::default()
        })
    }

    async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
        Ok(WrappedStatusPackage {
            timestamp: self.connected_timestamp,
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MinimalDriver(DeviceInfo);

    #[tokio::test]
    async fn test_device_driver_default_methods() {
        let drv = MinimalDriver(DeviceInfo {
            name: "min".into(),
            model: "min".into(),
            kind: DeviceKind::Mock,
            channels: 0,
            connection_type: ConnectionType::Network,
            supported_settings: vec![],
            settings_schema: vec![],
        });
        assert!(drv.hv_control().is_none());
        assert!(drv.read_gps().await.is_none());
        assert!(drv.on_reconnect().await.is_ok());
        assert!(drv.start_acquisition().await.is_ok());
        assert!(drv.stop_acquisition().await.is_ok());
        assert!(drv.reset_spectrum().await.is_ok());
        assert!(matches!(
            drv.set_calibration(&[0.0, 1.0]).await,
            Err(DeviceError::NotSupported(_))
        ));
    }

    #[tokio::test]
    async fn test_dummy_device_driver() {
        let dev = DummyDevice::new(
            DeviceAddress::Other("dummy0".to_string()),
            ConnectionType::Network,
        );
        let info = dev.info();
        assert_eq!(info.model, "Dummy");
        assert_eq!(info.name, "dummy0");
        assert_eq!(info.connection_type, ConnectionType::Network);
        assert_eq!(info.channels, 1024);
        assert!(info.supported_settings.is_empty());

        assert!(dev.read_realtime().await.is_ok());
        assert!(dev.read_status().await.is_ok());
        assert!(dev.read_spectrum().await.is_ok());
        assert!(dev.set_calibration(&[0.0, 1.0]).await.is_err());
    }

    #[tokio::test]
    async fn calibration_poly_schema_uses_descending_order_and_apply_setting_accepts_int_hv_gain() {
        assert_eq!(
            calibration_poly_schema(1).default_value,
            SettingValue::CalibrationPoly(vec![1.0, 0.0])
        );
        assert_eq!(
            calibration_poly_schema(2).default_value,
            SettingValue::CalibrationPoly(vec![0.0, 1.0, 0.0])
        );
        assert_eq!(
            calibration_poly_schema(3).default_value,
            SettingValue::CalibrationPoly(vec![0.0, 0.0, 1.0, 0.0])
        );

        let mock = crate::MockDevice::new(
            DeviceAddress::Other("SchemaHv".into()),
            ConnectionType::Usb,
        );
        mock.apply_setting("hv_volts", SettingValue::Int(650))
            .await
            .expect("hv_volts should accept integer JSON numbers");
        mock.apply_setting("fine_gain", SettingValue::Int(1))
            .await
            .expect("fine_gain should accept integer JSON numbers");
    }

    #[async_trait]
    impl DeviceDriver for MinimalDriver {
        fn info(&self) -> DeviceInfo {
            self.0.clone()
        }
        async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
            Err(DeviceError::NotSupported("realtime"))
        }
        async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
            Err(DeviceError::NotSupported("spectrum"))
        }
        async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
            Err(DeviceError::NotSupported("status"))
        }
    }
}
