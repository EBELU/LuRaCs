//! Pure device protocol driver abstraction.
//!
//! Drivers only handle packet encoding/decoding and device-specific state.
//! Transport I/O, timers, reconnection, and polling are owned by the Link and Runner.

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
pub use helpers::{
    HvRampingGuard, compute_dead_time_pct, scale_dose_rate_to_micro_sv_per_hour,
};
pub use rate_estimator::CpsEstimator;

/// Errors arising during protocol parsing, transport I/O, or command processing.
#[derive(Debug, Error)]
pub enum DeviceError {
    /// Underlying transport link I/O or connection failure.
    #[error("link I/O failure: {0}")]
    Link(#[from] LinkError),

    /// Malformed response frame, checksum mismatch, or invalid parameter value.
    #[error("protocol decoding / CRC error: {0}")]
    Protocol(String),

    /// Requested operation is not supported by this detector model.
    #[error("not supported by this hardware: {0}")]
    NotSupported(&'static str),

    /// Detector firmware explicitly rejected a command or reported a fault.
    #[error("hardware reported error: {0}")]
    Hardware(String),

    /// Driver was accessed before completing initialization.
    #[error("device is not initialized")]
    Uninitialized,
}

/// Metadata describing a connected detector.
#[derive(Debug, Clone)]
pub struct DeviceInfo {
    /// Display name uniquely identifying this detector instance.
    pub name: String,
    /// Hardware model string reported by the driver or firmware.
    pub model: String,
    /// Canonical detector family enum.
    pub kind: DeviceKind,
    /// Number of MCA spectrum channels.
    pub channels: usize,
    /// Active transport connection type.
    pub connection_type: ConnectionType,
    /// Coarse capability categories supported by this detector.
    pub supported_settings: Vec<SupportedSetting>,
    /// Detailed per-setting descriptors for dynamic UI generation.
    pub settings_schema: Vec<SettingDescriptor>,
}

/// Builds the standard HV and amplifier [`SettingDescriptor`] list with
/// hardware-specific bounds.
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
        },
    ]
}

/// Builds a polynomial energy calibration [`SettingDescriptor`] of the given
/// `degree`.
#[must_use]
pub fn calibration_poly_schema(degree: usize) -> SettingDescriptor {
    let mut default_coeffs = vec![0.0; degree + 1];
    if default_coeffs.len() > 1 {
        default_coeffs[1] = 1.0;
    }
    SettingDescriptor {
        id: "calibration",
        group: "Calibration",
        label: "Energy Calibration",
        kind: SettingKind::CalibrationPoly { degree },
        default_value: SettingValue::CalibrationPoly(default_coeffs),
    }
}

/// Control interface for instruments with adjustable high voltage and analog
/// front-end settings (such as `digiBase` and `digiDART`).
#[async_trait]
pub trait HvControl: Send + Sync {
    /// Enables or disables the detector high-voltage bias supply.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError`] on transport failure or hardware rejection.
    async fn set_hv_enabled(&self, enabled: bool) -> Result<(), DeviceError>;

    /// Sets the target high-voltage bias in volts (`V`).
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::Protocol`] if `volts` is out of range or
    /// non-finite, or [`DeviceError::Link`]/[`DeviceError::Hardware`] on I/O
    /// or hardware failure.
    async fn set_hv(&self, volts: f64) -> Result<(), DeviceError>;

    /// Sets the lower-level discriminator (LLD) threshold in channels.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError`] if `lld` is out of range or the hardware write fails.
    async fn set_lld(&self, lld: f64) -> Result<(), DeviceError>;

    /// Sets the upper-level discriminator (ULD) threshold in channels.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError`] if `uld` is out of range or the hardware write fails.
    async fn set_uld(&self, uld: f64) -> Result<(), DeviceError>;

    /// Sets the amplifier fine-gain multiplier.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError`] if `gain` is out of range or the hardware write fails.
    async fn set_fine_gain(&self, gain: f64) -> Result<(), DeviceError>;
}

/// Protocol driver contract implemented by all radiation detector backends.
#[async_trait]
pub trait DeviceDriver: Send + Sync {
    /// Returns static device metadata (name, model, channel count, and schema).
    fn info(&self) -> DeviceInfo;

    /// Reads the latest real-time count-rate (`counts/s`) and dose-rate (`uSv/h`)
    /// measurements.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError`] on transport, protocol, or hardware failure.
    async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError>;

    /// Reads the latest housekeeping status snapshot (battery, temperature, HV).
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError`] on transport, protocol, or hardware failure.
    async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError>;

    /// Reads the current gamma-ray spectrum snapshot.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError`] on transport, protocol, or hardware failure.
    async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError>;

    /// Reads onboard GPS fix data if the instrument includes a GNSS receiver
    /// (such as Detective X or `identiFINDER`).
    async fn read_gps(&self) -> Option<GpsData> {
        None
    }

    /// Restores driver protocol state after [`DeviceRunner`](crate::runner::DeviceRunner)
    /// reconnects the underlying [`DeviceLink`](crate::link::DeviceLink).
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError`] if re-synchronizing the device fails.
    async fn on_reconnect(&self) -> Result<(), DeviceError> {
        Ok(())
    }

    /// Starts or resumes spectrum acquisition on the detector.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError`] on transport or hardware command failure.
    async fn start_acquisition(&self) -> Result<(), DeviceError> {
        Ok(())
    }

    /// Pauses or stops spectrum acquisition on the detector.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError`] on transport or hardware command failure.
    async fn stop_acquisition(&self) -> Result<(), DeviceError> {
        Ok(())
    }

    /// Clears the accumulated spectrum and live-time counters on the detector.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError`] on transport or hardware command failure.
    async fn reset_spectrum(&self) -> Result<(), DeviceError> {
        Ok(())
    }

    /// Writes energy calibration polynomial coefficients to the detector.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::NotSupported`] by default, or [`DeviceError`] if
    /// writing calibration coefficients fails.
    async fn set_calibration(&self, _coeffs: &[f64]) -> Result<(), DeviceError> {
        Err(DeviceError::NotSupported("calibration write"))
    }

    /// Returns the [`HvControl`] interface if supported by this instrument.
    fn hv_control(&self) -> Option<&dyn HvControl> {
        None
    }

    /// Reads current hardware setting values keyed by [`SettingDescriptor::id`].
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError`] if querying hardware settings fails.
    async fn read_settings(&self) -> Result<HashMap<String, SettingValue>, DeviceError> {
        Ok(HashMap::new())
    }

    /// Applies a single hardware setting identified by [`SettingDescriptor::id`].
    ///
    /// The default implementation routes standard HV/amplifier and calibration
    /// IDs to [`Self::hv_control`] and [`Self::set_calibration`].
    ///
    /// # Errors
    ///
    /// Returns [`DeviceError::NotSupported`] for unknown or unsupported
    /// settings, or propagates any [`DeviceError`] from the underlying setter.
    async fn apply_setting(&self, id: &str, value: SettingValue) -> Result<(), DeviceError> {
        match (id, value) {
            ("hv_enabled", SettingValue::Bool(enabled)) => match self.hv_control() {
                Some(hv) => hv.set_hv_enabled(enabled).await,
                None => Err(DeviceError::NotSupported("hv_control")),
            },
            ("hv_volts", SettingValue::Float(v)) => match self.hv_control() {
                Some(hv) => hv.set_hv(v).await,
                None => Err(DeviceError::NotSupported("hv_control")),
            },
            ("fine_gain", SettingValue::Float(g)) => match self.hv_control() {
                Some(hv) => hv.set_fine_gain(g).await,
                None => Err(DeviceError::NotSupported("hv_control")),
            },
            ("lld", SettingValue::Float(v)) => match self.hv_control() {
                Some(hv) => hv.set_lld(v).await,
                None => Err(DeviceError::NotSupported("hv_control")),
            },
            ("lld", SettingValue::Int(v)) => match self.hv_control() {
                Some(hv) => hv.set_lld(v as f64).await,
                None => Err(DeviceError::NotSupported("hv_control")),
            },
            ("uld", SettingValue::Float(v)) => match self.hv_control() {
                Some(hv) => hv.set_uld(v).await,
                None => Err(DeviceError::NotSupported("hv_control")),
            },
            ("uld", SettingValue::Int(v)) => match self.hv_control() {
                Some(hv) => hv.set_uld(v as f64).await,
                None => Err(DeviceError::NotSupported("hv_control")),
            },
            ("calibration", SettingValue::CalibrationPoly(coeffs)) => {
                self.set_calibration(&coeffs).await
            }
            _ => Err(DeviceError::NotSupported("unknown or incompatible setting")),
        }
    }
}

/// Minimal concrete [`DeviceDriver`] returning static placeholder telemetry,
/// useful as a test fixture or driver template.
pub struct DummyDevice {
    name: String,
    connection: ConnectionType,
    connected_timestamp: f64,
}

impl DummyDevice {
    /// Creates a new [`DummyDevice`] labeled with `address.display_name()`.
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

    async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
        Ok(WrappedStatusPackage {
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
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MinimalDriver(DeviceInfo);

    #[async_trait]
    impl DeviceDriver for MinimalDriver {
        fn info(&self) -> DeviceInfo {
            self.0.clone()
        }
        async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
            Err(DeviceError::NotSupported("realtime"))
        }
        async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
            Err(DeviceError::NotSupported("status"))
        }
        async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
            Err(DeviceError::NotSupported("spectrum"))
        }
    }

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
}
