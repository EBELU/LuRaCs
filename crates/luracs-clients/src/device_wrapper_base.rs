//! Shared detector data types, address/poll configs, and `DummyDevice` template.

use async_trait::async_trait;
use ndarray::Array1;

use crate::clients::driver::{DeviceDriver, DeviceError, DeviceInfo};

// ---------------------------------------------------------------------------
// Connection / state
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionType {
    Usb,
    Ble,
    Network,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum DeviceState {
    Uninitialized = 0,
    Connecting,
    Connected,
    ConnectionFailed,
    ConnectionLost,
    Stopping,
    Stopped,
    Error,
}

impl DeviceState {
    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Connecting,
            2 => Self::Connected,
            3 => Self::ConnectionFailed,
            4 => Self::ConnectionLost,
            5 => Self::Stopping,
            6 => Self::Stopped,
            7 => Self::Error,
            _ => Self::Uninitialized,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupportedSetting {
    Calibration,
    HvAndAmp,
}

// ---------------------------------------------------------------------------
// Data packages
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct WrappedRealTimePackage {
    pub cps: f64,
    pub dr: f64,
    pub dead_time: f64,
    pub cps_error: f64,
    pub dr_error: f64,
    pub timestamp: f64,
}

impl Default for WrappedRealTimePackage {
    fn default() -> Self {
        Self {
            cps: 0.0,
            dr: 0.0,
            dead_time: f64::NAN,
            cps_error: f64::NAN,
            dr_error: f64::NAN,
            timestamp: 0.0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct WrappedStatusPackage {
    /// `None` when the device doesn't report a battery percentage
    /// (Python's `int = np.nan` default collapses to "unknown").
    pub battery: Option<u8>,
    pub temperature: f64,
    pub charging: bool,
    pub total_dose: f64,
    pub total_uptime: f64,
    pub voltage: f64,
    pub desired_voltage: f64,
    pub lower_level_discriminator: f64,
    pub upper_level_discriminator: f64,
    pub fine_gain: f64,
    pub device_state: Option<DeviceState>,
    pub connection_type: Option<ConnectionType>,
    pub timestamp: f64,
}

impl Default for WrappedStatusPackage {
    fn default() -> Self {
        Self {
            battery: None,
            temperature: f64::NAN,
            charging: false,
            total_dose: f64::NAN,
            total_uptime: f64::NAN,
            voltage: f64::NAN,
            desired_voltage: f64::NAN,
            lower_level_discriminator: f64::NAN,
            upper_level_discriminator: f64::NAN,
            fine_gain: f64::NAN,
            device_state: None,
            connection_type: None,
            timestamp: 0.0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct WrappedSpectrumPackage {
    pub y_axis: Array1<f64>,
    pub live_time: f64,
    pub real_time: Option<f64>,
    pub calib_coeff: Option<Vec<f64>>,
    pub timestamp: f64,
}

impl Default for WrappedSpectrumPackage {
    fn default() -> Self {
        Self {
            y_axis: Array1::zeros(0),
            live_time: 1.0,
            real_time: None,
            calib_coeff: None,
            timestamp: 0.0,
        }
    }
}

// ---------------------------------------------------------------------------
// Address (per-connection-type payload)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum DeviceAddress {
    Usb {
        vendor_id: u16,
        product_id: u16,
        serial: Option<String>,
    },
    Ble {
        name: String,
    },
    Network {
        host: String,
        port: u16,
    },
    /// Free-form address for devices that auto-discover or take a
    /// non-standard locator (e.g. a file path, a COM number).
    Other(String),
}

impl DeviceAddress {
    pub fn display_name(&self) -> String {
        match self {
            Self::Usb {
                vendor_id,
                product_id,
                serial,
            } => serial.as_ref().map_or_else(
                || format!("USB:{vendor_id:04x}:{product_id:04x}"),
                |s| format!("USB:{vendor_id:04x}:{product_id:04x}:{s}"),
            ),
            Self::Ble { name } => format!("BLE:{name}"),
            Self::Network { host, port } => format!("NET:{host}:{port}"),
            Self::Other(s) => s.clone(),
        }
    }

    /// Parse an IP, `host:port`, or `http(s)://host:port/path` string into
    /// [`DeviceAddress::Network`] (defaulting to port 80).
    pub fn from_network_str(address: &str) -> Self {
        let trimmed = address.trim();
        let stripped = trimmed
            .strip_prefix("http://")
            .or_else(|| trimmed.strip_prefix("https://"))
            .unwrap_or(trimmed);
        let authority = stripped.split('/').next().unwrap_or(stripped);
        let (host, port) = if let Some((h, p)) = authority.rsplit_once(':')
            && let Ok(parsed) = p.parse::<u16>()
        {
            (h.to_string(), parsed)
        } else {
            (authority.to_string(), 80)
        };
        Self::Network { host, port }
    }
}

// ---------------------------------------------------------------------------
// Poll config (was Settings.Advanced)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct PollConfig {
    pub update_loop_delay: f64,
    pub spectrum_update_delay: f64,
}

impl Default for PollConfig {
    fn default() -> Self {
        Self {
            update_loop_delay: 1.0,
            spectrum_update_delay: 1.0,
        }
    }
}

impl PollConfig {
    /// Number of update iterations between spectrum samples.
    fn spectrum_interval(&self) -> usize {
        ((self.spectrum_update_delay / self.update_loop_delay).ceil() as usize).max(1)
    }
}

// ---------------------------------------------------------------------------
// Example concrete driver (skeleton)
// ---------------------------------------------------------------------------

/// Bare-minimum concrete `DeviceDriver`, useful as a test driver and template.
pub struct DummyDevice {
    name: String,
    connection: ConnectionType,
    connected_timestamp: f64,
}

impl DummyDevice {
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
            channels: 1024,
            connection_type: self.connection,
            supported_settings: Vec::new(),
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

    #[test]
    fn test_device_address_display_name() {
        let usb_with_serial = DeviceAddress::Usb {
            vendor_id: 0x1234,
            product_id: 0x5678,
            serial: Some("SN001".to_string()),
        };
        assert_eq!(usb_with_serial.display_name(), "USB:1234:5678:SN001");

        let usb_no_serial = DeviceAddress::Usb {
            vendor_id: 0x1234,
            product_id: 0x5678,
            serial: None,
        };
        assert_eq!(usb_no_serial.display_name(), "USB:1234:5678");

        let ble = DeviceAddress::Ble {
            name: "RadiaCode-102".to_string(),
        };
        assert_eq!(ble.display_name(), "BLE:RadiaCode-102");

        let net = DeviceAddress::Network {
            host: "127.0.0.1".to_string(),
            port: 5000,
        };
        assert_eq!(net.display_name(), "NET:127.0.0.1:5000");

        let other = DeviceAddress::Other("COM3".to_string());
        assert_eq!(other.display_name(), "COM3");

        assert_eq!(
            DeviceAddress::from_network_str("http://127.0.0.1:9000/api").display_name(),
            "NET:127.0.0.1:9000"
        );
        assert_eq!(
            DeviceAddress::from_network_str("192.168.1.50").display_name(),
            "NET:192.168.1.50:80"
        );
    }

    #[test]
    fn test_device_state_from_u8_and_poll_config() {
        assert_eq!(DeviceState::from_u8(0), DeviceState::Uninitialized);
        assert_eq!(DeviceState::from_u8(1), DeviceState::Connecting);
        assert_eq!(DeviceState::from_u8(2), DeviceState::Connected);
        assert_eq!(DeviceState::from_u8(3), DeviceState::ConnectionFailed);
        assert_eq!(DeviceState::from_u8(4), DeviceState::ConnectionLost);
        assert_eq!(DeviceState::from_u8(5), DeviceState::Stopping);
        assert_eq!(DeviceState::from_u8(6), DeviceState::Stopped);
        assert_eq!(DeviceState::from_u8(7), DeviceState::Error);
        assert_eq!(DeviceState::from_u8(99), DeviceState::Uninitialized);

        let cfg = PollConfig::default();
        assert_eq!(cfg.spectrum_interval(), 1);
        let cfg2 = PollConfig {
            update_loop_delay: 0.25,
            spectrum_update_delay: 1.0,
        };
        assert_eq!(cfg2.spectrum_interval(), 4);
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
