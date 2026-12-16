//! Shared detector data packages, connection addresses, settings descriptors,
//! and polling configuration types.

use ndarray::Array1;

/// Physical or logical transport used to communicate with a detector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionType {
    /// Universal Serial Bus (bulk or serial).
    Usb,
    /// Bluetooth Low Energy GATT transport.
    Ble,
    /// TCP or HTTP network transport.
    Network,
}

/// Lifecycle state of a detector connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum DeviceState {
    /// Initial state before any connection attempt.
    Uninitialized = 0,
    /// Connection handshake is in progress.
    Connecting,
    /// Transport is open and polling is active.
    Connected,
    /// Initial connection attempt failed.
    ConnectionFailed,
    /// An established connection dropped unexpectedly.
    ConnectionLost,
    /// Graceful shutdown has been requested.
    Stopping,
    /// Device runner has stopped cleanly.
    Stopped,
    /// Device entered an unrecoverable error state.
    Error,
}

impl DeviceState {
    /// Converts a raw `u8` discriminant into a [`DeviceState`], falling back to
    /// [`DeviceState::Uninitialized`] for unrecognized values.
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

/// Coarse capability category advertised by a detector driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupportedSetting {
    /// Energy calibration polynomial coefficients.
    Calibration,
    /// High-voltage bias, discriminator thresholds, and amplifier fine gain.
    HvAndAmp,
}

/// UI-agnostic descriptor for the value type and constraints of a hardware
/// setting exposed by a [`DeviceDriver`](crate::driver::DeviceDriver).
#[derive(Debug, Clone, PartialEq)]
pub enum SettingKind {
    /// Boolean toggle (e.g. high-voltage enable).
    Bool,
    /// Floating-point parameter bounded to `[min, max]`.
    Float {
        /// Minimum allowed value in `unit`.
        min: f64,
        /// Maximum allowed value in `unit`.
        max: f64,
        /// Suggested UI step increment in `unit`.
        step: f64,
        /// Display unit suffix (e.g. `"V"`, `"keV"`, or `""`).
        unit: &'static str,
    },
    /// Integer parameter bounded to `[min, max]`.
    Int {
        /// Minimum allowed value in `unit`.
        min: i64,
        /// Maximum allowed value in `unit`.
        max: i64,
        /// Display unit suffix (e.g. `"ch"` or `""`).
        unit: &'static str,
    },
    /// Discrete selection from a fixed list of option labels.
    Choice {
        /// Allowed option strings.
        options: Vec<String>,
    },
    /// Polynomial energy calibration `[c0, c1, ..., c_degree]` mapping channel
    /// index to energy in `keV`.
    CalibrationPoly {
        /// Polynomial degree (number of coefficients is `degree + 1`).
        degree: usize,
    },
}

/// Concrete runtime value for a hardware setting.
#[derive(Debug, Clone, PartialEq)]
pub enum SettingValue {
    /// Boolean toggle value.
    Bool(bool),
    /// Floating-point setting value.
    Float(f64),
    /// Integer setting value.
    Int(i64),
    /// Selected option label from a [`SettingKind::Choice`] list.
    Choice(String),
    /// Energy calibration polynomial coefficients.
    CalibrationPoly(Vec<f64>),
}

/// Metadata describing one adjustable hardware parameter for a detector type.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingDescriptor {
    /// Stable machine identifier passed to
    /// [`DeviceDriver::apply_setting`](crate::driver::DeviceDriver::apply_setting).
    pub id: &'static str,
    /// Logical UI section name (e.g. `"High Voltage"`, `"Amplifier"`).
    pub group: &'static str,
    /// Human-readable setting label.
    pub label: &'static str,
    /// Value type, range bounds, and unit metadata.
    pub kind: SettingKind,
    /// Default value used before hardware settings are read back.
    pub default_value: SettingValue,
}

/// Real-time count-rate and dose-rate telemetry snapshot from a detector.
#[derive(Debug, Clone)]
pub struct WrappedRealTimePackage {
    /// Count rate in `counts/s` (CPS).
    pub cps: f64,
    /// Ambient dose-equivalent rate in `uSv/h`.
    pub dr: f64,
    /// Fractional dead time in `[0.0, 1.0]`, or `NaN` when not reported.
    pub dead_time: f64,
    /// Relative or absolute count-rate uncertainty, or `NaN` when not reported.
    pub cps_error: f64,
    /// Relative or absolute dose-rate uncertainty, or `NaN` when not reported.
    pub dr_error: f64,
    /// Unix timestamp in seconds when the sample was captured.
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

/// Housekeeping and hardware status snapshot from a detector.
///
/// Unreported floating-point fields default to `f64::NAN`.
#[derive(Debug, Clone)]
pub struct WrappedStatusPackage {
    /// Battery state of charge in percent (`0..=100`), or `None` when not
    /// reported by the hardware.
    pub battery: Option<u8>,
    /// Internal detector temperature in `°C`, or `NaN` when unavailable.
    pub temperature: f64,
    /// Whether external charging power is currently active.
    pub charging: bool,
    /// Accumulated dose in `uSv`, or `NaN` when unavailable.
    pub total_dose: f64,
    /// Cumulative detector uptime in seconds, or `NaN` when unavailable.
    pub total_uptime: f64,
    /// Measured high-voltage bias in `V`, or `NaN` when unavailable.
    pub voltage: f64,
    /// Configured target high-voltage bias in `V`, or `NaN` when unavailable.
    pub desired_voltage: f64,
    /// Lower-level discriminator threshold in channels, or `NaN` when unavailable.
    pub lower_level_discriminator: f64,
    /// Upper-level discriminator threshold in channels, or `NaN` when unavailable.
    pub upper_level_discriminator: f64,
    /// Amplifier fine-gain multiplier, or `NaN` when unavailable.
    pub fine_gain: f64,
    /// Current connection lifecycle state, if known.
    pub device_state: Option<DeviceState>,
    /// Active transport type, if known.
    pub connection_type: Option<ConnectionType>,
    /// Unix timestamp in seconds when the status was captured.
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

/// Gamma-ray spectrum snapshot read from a detector.
#[derive(Debug, Clone)]
pub struct WrappedSpectrumPackage {
    /// Channel counts array (one entry per MCA channel).
    pub y_axis: Array1<f64>,
    /// Acquisition live time in seconds.
    pub live_time: f64,
    /// Acquisition real (elapsed) time in seconds, when reported separately.
    pub real_time: Option<f64>,
    /// Energy calibration polynomial coefficients, when reported by the device.
    pub calib_coeff: Option<Vec<f64>>,
    /// Unix timestamp in seconds when the spectrum was captured.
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

/// Transport-specific locator identifying a target detector.
#[derive(Debug, Clone)]
pub enum DeviceAddress {
    /// USB device identified by vendor ID, product ID, and optional serial string.
    Usb {
        /// USB Vendor ID (VID).
        vendor_id: u16,
        /// USB Product ID (PID).
        product_id: u16,
        /// Optional USB serial number used to disambiguate identical devices.
        serial: Option<String>,
    },
    /// Bluetooth Low Energy peripheral identified by advertised name and/or MAC address.
    Ble {
        /// Advertised BLE device name (or substring).
        name: String,
        /// Optional platform BLE address (e.g. MAC address).
        address: Option<String>,
    },
    /// Network endpoint identified by host/IP and TCP port.
    Network {
        /// Hostname or IPv4/IPv6 literal.
        host: String,
        /// TCP port number.
        port: u16,
    },
    /// Free-form locator for devices that auto-discover or use a custom
    /// identifier (such as a mock name, file path, or COM port).
    Other(String),
}

impl DeviceAddress {
    /// Formats a concise human-readable display string for this address.
    ///
    /// # Examples
    ///
    /// ```
    /// use luracs_clients::DeviceAddress;
    ///
    /// let addr = DeviceAddress::from_network_str("http://192.168.1.50:8080/api");
    /// assert_eq!(addr.display_name(), "NET:192.168.1.50:8080");
    /// ```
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

    /// Parses an IPv4/IPv6 literal, `host:port`, `[ipv6]:port`, or
    /// `http(s)://host:port/path` string into [`DeviceAddress::Network`],
    /// defaulting to port `80` when omitted.
    ///
    /// # Examples
    ///
    /// ```
    /// use luracs_clients::DeviceAddress;
    ///
    /// let addr = DeviceAddress::from_network_str("::1");
    /// assert_eq!(addr.display_name(), "NET:[::1]:80");
    /// ```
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

/// Polling interval configuration for [`DeviceRunner`](crate::runner::DeviceRunner).
#[derive(Debug, Clone, Copy)]
pub struct PollConfig {
    /// Delay between real-time and status polling iterations in seconds.
    pub update_loop_delay: f64,
    /// Delay between spectrum readback iterations in seconds.
    pub spectrum_update_delay: f64,
}

impl Default for PollConfig {
    fn default() -> Self {
        Self {
            update_loop_delay: Self::DEFAULT_DELAY_SECS,
            spectrum_update_delay: Self::DEFAULT_DELAY_SECS,
        }
    }
}

impl PollConfig {
    /// Minimum allowed polling delay in seconds (`50 ms`).
    pub const MIN_DELAY_SECS: f64 = 0.05;
    /// Maximum allowed polling delay in seconds (`1 hour`).
    pub const MAX_DELAY_SECS: f64 = 3600.0;
    /// Default polling delay in seconds (`1 s`).
    pub const DEFAULT_DELAY_SECS: f64 = 1.0;

    /// Clamps a poll delay in seconds into `0.05..=3600.0`, falling back to
    /// `1.0` for `NaN` or infinite inputs.
    #[must_use]
    pub const fn sanitize_delay(secs: f64) -> f64 {
        if !secs.is_finite() {
            Self::DEFAULT_DELAY_SECS
        } else {
            secs.clamp(Self::MIN_DELAY_SECS, Self::MAX_DELAY_SECS)
        }
    }

    /// Returns a copy of this configuration with both delays clamped into
    /// `0.05..=3600.0` seconds.
    ///
    /// # Examples
    ///
    /// ```
    /// use luracs_clients::PollConfig;
    ///
    /// let cfg = PollConfig {
    ///     update_loop_delay: f64::NAN,
    ///     spectrum_update_delay: 0.001,
    /// }
    /// .sanitized();
    /// assert!((cfg.update_loop_delay - 1.0).abs() < f64::EPSILON);
    /// assert!((cfg.spectrum_update_delay - PollConfig::MIN_DELAY_SECS).abs() < f64::EPSILON);
    /// ```
    #[must_use]
    pub const fn sanitized(self) -> Self {
        Self {
            update_loop_delay: Self::sanitize_delay(self.update_loop_delay),
            spectrum_update_delay: Self::sanitize_delay(self.spectrum_update_delay),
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
        assert_eq!(ble_addr.display_name(), "BLE:RadiaCode-102:AA:BB:CC:DD:EE:FF");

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
