//! Shared detector data types and address/poll configs.

use ndarray::Array1;

// ---------------------------------------------------------------------------
// Connection / state
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionType {
    Usb,
    Ble,
    Network,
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
        address: Option<String>,
    },
    Network {
        host: String,
        port: u16,
    },
    /// Free-form address for devices that auto-discover or take a
    /// non-standard locator (e.g. a file path, a COM number).
    Other(String),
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

// ---------------------------------------------------------------------------
// Poll config (was Settings.Advanced)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct PollConfig {
    pub update_loop_delay: f64,
    pub spectrum_update_delay: f64,
}

/// Metadata describing one adjustable hardware parameter for a detector type.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingDescriptor {
    pub id: &'static str,
    pub group: &'static str,
    pub label: &'static str,
    pub kind: SettingKind,
    pub default_value: SettingValue,
}

/// UI-agnostic descriptor for a single hardware setting exposed by a [`DeviceDriver`](crate::driver::DeviceDriver).
#[derive(Debug, Clone, PartialEq)]
pub enum SettingKind {
    Bool,
    Float {
        min: f64,
        max: f64,
        step: f64,
        unit: &'static str,
    },
    Int {
        min: i64,
        max: i64,
        unit: &'static str,
    },
    Choice {
        options: Vec<String>,
    },
    CalibrationPoly {
        degree: usize,
    },
}

/// Concrete runtime value for a hardware setting.
#[derive(Debug, Clone, PartialEq)]
pub enum SettingValue {
    Bool(bool),
    Float(f64),
    Int(i64),
    Choice(String),
    CalibrationPoly(Vec<f64>),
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

#[derive(Debug, Clone)]
pub struct WrappedSpectrumPackage {
    pub y_axis: Array1<f64>,
    pub live_time: f64,
    pub real_time: Option<f64>,
    pub calib_coeff: Option<Vec<f64>>,
    pub timestamp: f64,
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
            Self::Ble { name, address } => match address.as_deref().filter(|a| !a.is_empty()) {
                Some(addr) if name.is_empty() => format!("BLE:{addr}"),
                Some(addr) => format!("BLE:{name}:{addr}"),
                None => format!("BLE:{name}"),
            },
            Self::Network { host, port } => {
                if host.contains(':') && !(host.starts_with('[') && host.ends_with(']')) {
                    format!("NET:[{host}]:{port}")
                } else {
                    format!("NET:{host}:{port}")
                }
            }
            Self::Other(s) => s.clone(),
        }
    }

    /// Parse an IPv4/IPv6, `host:port`, `[ipv6]:port`, or `http(s)://host:port/path` string into
    /// [`DeviceAddress::Network`] (defaulting to port 80).
    pub fn from_network_str(address: &str) -> Self {
        let trimmed = address.trim();
        let stripped = trimmed
            .strip_prefix("http://")
            .or_else(|| trimmed.strip_prefix("https://"))
            .unwrap_or(trimmed);
        let authority = stripped.split('/').next().unwrap_or(stripped);
        let (host, port) = authority.strip_prefix('[').map_or_else(
            || {
                if authority.matches(':').count() > 1 {
                    (authority.to_string(), 80)
                } else if let Some((h, p)) = authority.rsplit_once(':')
                    && let Ok(parsed) = p.parse::<u16>()
                {
                    (h.to_string(), parsed)
                } else {
                    (authority.to_string(), 80)
                }
            },
            |rest| {
                rest.split_once(']').map_or_else(
                    || (authority.to_string(), 80),
                    |(h, after_bracket)| {
                        let port = after_bracket
                            .strip_prefix(':')
                            .and_then(|p| p.parse::<u16>().ok())
                            .unwrap_or(80);
                        (h.to_string(), port)
                    },
                )
            },
        );
        Self::Network { host, port }
    }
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

impl PollConfig {
    pub const DEFAULT_DELAY_SECS: f64 = 1.0;
    pub const MAX_DELAY_SECS: f64 = 3600.0;

    pub const MIN_DELAY_SECS: f64 = 0.05;

    /// Clamp a poll delay in seconds into `0.05..=3600.0`, falling back to `1.0` for NaN/infinite.
    #[must_use]
    pub const fn sanitize_delay(secs: f64) -> f64 {
        if !secs.is_finite() {
            Self::DEFAULT_DELAY_SECS
        } else {
            secs.clamp(Self::MIN_DELAY_SECS, Self::MAX_DELAY_SECS)
        }
    }

    /// Return a copy of this configuration with both delays sanitized into `0.05..=3600.0`.
    #[must_use]
    pub const fn sanitized(self) -> Self {
        Self {
            update_loop_delay: Self::sanitize_delay(self.update_loop_delay),
            spectrum_update_delay: Self::sanitize_delay(self.spectrum_update_delay),
        }
    }
}

impl Default for PollConfig {
    fn default() -> Self {
        Self {
            update_loop_delay: Self::DEFAULT_DELAY_SECS,
            spectrum_update_delay: Self::DEFAULT_DELAY_SECS,
        }
    }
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
            address: None,
        };
        assert_eq!(ble.display_name(), "BLE:RadiaCode-102");

        let ble_addr = DeviceAddress::Ble {
            name: "RadiaCode-102".to_string(),
            address: Some("AA:BB:CC:DD:EE:FF".to_string()),
        };
        assert_eq!(
            ble_addr.display_name(),
            "BLE:RadiaCode-102:AA:BB:CC:DD:EE:FF"
        );

        let ble_empty_name = DeviceAddress::Ble {
            name: String::new(),
            address: Some("AA:BB".to_string()),
        };
        assert_eq!(ble_empty_name.display_name(), "BLE:AA:BB");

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
        assert_eq!(
            DeviceAddress::from_network_str("::1").display_name(),
            "NET:[::1]:80"
        );
        assert_eq!(
            DeviceAddress::from_network_str("http://[2001:db8::1]:8443/remote").display_name(),
            "NET:[2001:db8::1]:8443"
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

        let cfg = PollConfig::default().sanitized();
        assert!((cfg.update_loop_delay - 1.0).abs() < f64::EPSILON);
        assert!((cfg.spectrum_update_delay - 1.0).abs() < f64::EPSILON);

        let extreme = PollConfig {
            update_loop_delay: f64::INFINITY,
            spectrum_update_delay: f64::NAN,
        }
        .sanitized();
        assert!((extreme.update_loop_delay - 1.0).abs() < f64::EPSILON);
        assert!((extreme.spectrum_update_delay - 1.0).abs() < f64::EPSILON);

        let bounds = PollConfig {
            update_loop_delay: -5.0,
            spectrum_update_delay: 99_999.0,
        }
        .sanitized();
        assert!((bounds.update_loop_delay - 0.05).abs() < f64::EPSILON);
        assert!((bounds.spectrum_update_delay - 3600.0).abs() < f64::EPSILON);
    }
}
