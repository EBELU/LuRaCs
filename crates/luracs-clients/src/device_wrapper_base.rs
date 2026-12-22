//! Shared detector data packages, addressing, lifecycle states, and polling configuration.

use ndarray::Array1;

/// Physical or logical transport used to communicate with a detector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionType {
    /// Universal Serial Bus (bulk or HID).
    Usb,
    /// Bluetooth Low Energy GATT.
    Ble,
    /// IP network (TCP or HTTP).
    Network,
    /// RS-232 / UART serial port.
    Serial,
}

/// Transport-specific address used to locate and connect to a detector.
///
/// # Examples
///
/// ```
/// use luracs_clients::DeviceAddress;
///
/// let net = DeviceAddress::from_network_str("http://192.168.1.50:8080/api");
/// assert_eq!(net.display_name(), "NET:192.168.1.50:8080");
///
/// let usb = DeviceAddress::Usb {
///     vendor_id: 0x0483,
///     product_id: 0xF123,
///     serial: Some("RC-102".into()),
/// };
/// assert_eq!(usb.display_name(), "USB:0483:f123:RC-102");
/// ```
#[derive(Debug, Clone)]
pub enum DeviceAddress {
    /// USB device identified by vendor/product ID and optional serial string.
    Usb {
        /// 16-bit USB vendor identifier (VID).
        vendor_id: u16,
        /// 16-bit USB product identifier (PID).
        product_id: u16,
        /// Optional USB serial number string to disambiguate identical devices.
        serial: Option<String>,
    },
    /// Bluetooth Low Energy peripheral identified by advertised name and optional MAC/UUID.
    Ble {
        /// Advertised BLE device name (e.g. `"RadiaCode-102"`).
        name: String,
        /// Optional platform BLE address (MAC on Linux/Android/Windows or UUID on macOS).
        address: Option<String>,
    },
    /// Networked detector reachable over IP.
    Network {
        /// Hostname or IPv4/IPv6 literal (without surrounding brackets).
        host: String,
        /// TCP port number.
        port: u16,
    },
    /// Serial port detector reachable over RS-232 / UART.
    Serial {
        /// OS serial port name or path (e.g. `"/dev/ttyUSB0"` or `"COM3"`).
        port: String,
        /// Serial baud rate in bits per second (e.g. `38400`).
        baud_rate: u32,
    },
    /// Free-form locator for auto-discovered or mock devices.
    Other(String),
}

/// Lifecycle state reported by a detector runner or wrapper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum DeviceState {
    /// Driver created but not yet connected.
    Uninitialized = 0,
    /// Connection handshake is in progress.
    Connecting,
    /// Connected and actively polling or ready to acquire.
    Connected,
    /// Initial connection attempt failed.
    ConnectionFailed,
    /// Previously established link dropped unexpectedly.
    ConnectionLost,
    /// Graceful shutdown has been requested.
    Stopping,
    /// Runner has stopped cleanly.
    Stopped,
    /// Unrecoverable driver or hardware error.
    Error,
}

/// Polling intervals (in seconds) for background acquisition loops.
///
/// # Examples
///
/// ```
/// use luracs_clients::PollConfig;
///
/// let cfg = PollConfig {
///     update_loop_delay: 0.001,
///     spectrum_update_delay: f64::NAN,
/// }
/// .sanitized();
/// assert_eq!(cfg.update_loop_delay, PollConfig::MIN_DELAY_SECS);
/// assert_eq!(cfg.spectrum_update_delay, PollConfig::DEFAULT_DELAY_SECS);
/// ```
#[derive(Debug, Clone, Copy)]
pub struct PollConfig {
    /// Delay between real-time and status poll ticks, in seconds.
    pub update_loop_delay: f64,
    /// Delay between spectrum poll ticks, in seconds.
    pub spectrum_update_delay: f64,
}

/// Metadata describing one adjustable hardware parameter for a detector type.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingDescriptor {
    /// Stable machine-readable identifier passed to [`DeviceDriver::apply_setting`](crate::driver::DeviceDriver::apply_setting).
    pub id: &'static str,
    /// Logical UI section name (e.g. `"High Voltage"`, `"Amplifier"`).
    pub group: &'static str,
    /// Human-readable display label.
    pub label: &'static str,
    /// Value domain and presentation hint.
    pub kind: SettingKind,
    /// Default value used before hardware settings are read back.
    pub default_value: SettingValue,
    /// Whether changes apply immediately on interaction without an explicit `Set` click.
    ///
    /// Typically `true` for safe booleans and non-destructive discrete choices, and `false`
    /// for numeric fields, calibration polynomials, actions, and disruptive choices (e.g.
    /// `energy_range`, `hv_polarity`, `conversion_gain`).
    pub live_apply: bool,
}

/// UI-agnostic value domain for a hardware setting exposed by a [`DeviceDriver`](crate::driver::DeviceDriver).
#[derive(Debug, Clone, PartialEq)]
pub enum SettingKind {
    /// Boolean toggle.
    Bool,
    /// Bounded floating-point parameter.
    Float {
        /// Minimum permitted value.
        min: f64,
        /// Maximum permitted value.
        max: f64,
        /// Suggested UI step increment.
        step: f64,
        /// Physical unit label (e.g. `"V"`, `"keV"`), or empty if dimensionless.
        unit: &'static str,
    },
    /// Bounded integer parameter.
    Int {
        /// Minimum permitted value.
        min: i64,
        /// Maximum permitted value.
        max: i64,
        /// Physical unit label (e.g. `"ch"`), or empty if dimensionless.
        unit: &'static str,
    },
    /// Discrete selection from a fixed list of string options.
    Choice {
        /// Allowed option strings.
        options: Vec<String>,
    },
    /// Energy calibration polynomial `E(ch) = a_d*ch^d + ... + a_1*ch + a_0`
    /// stored in descending degree order `[a_d, ..., a_1, a_0]`.
    CalibrationPoly {
        /// Polynomial degree (number of coefficients is `degree + 1`).
        degree: usize,
    },
    /// One-shot hardware action trigger (e.g. locator beep, reset accumulated dose, power off).
    Action,
}

/// Concrete runtime value for a hardware setting.
#[derive(Debug, Clone, PartialEq)]
pub enum SettingValue {
    /// Boolean value.
    Bool(bool),
    /// Floating-point value.
    Float(f64),
    /// Signed integer value.
    Int(i64),
    /// Selected option string.
    Choice(String),
    /// Energy calibration polynomial coefficients in keV in descending order `[a_d, ..., a_1, a_0]`.
    CalibrationPoly(Vec<f64>),
    /// Trigger payload for [`SettingKind::Action`].
    Action,
}

/// High-level hardware setting capability advertised by a detector driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupportedSetting {
    /// Energy calibration polynomial can be written to the device.
    Calibration,
    /// High-voltage bias, fine gain, and LLD/ULD discriminators are adjustable.
    HvAndAmp,
}

/// Real-time count-rate and dose-rate telemetry snapshot from a detector.
#[derive(Debug, Clone)]
pub struct WrappedRealTimePackage {
    /// Instantaneous or windowed count rate in counts per second (`counts/s`).
    pub cps: f64,
    /// Ambient dose equivalent rate in microsieverts per hour (`uSv/h`).
    pub dr: f64,
    /// Fractional or percentage dead time (`%`, `0.0..=100.0`), or `NaN` if unsupported.
    pub dead_time: f64,
    /// Estimated count-rate uncertainty (`counts/s` or relative `%`), or `NaN` if unavailable.
    pub cps_error: f64,
    /// Estimated dose-rate uncertainty, or `NaN` if unavailable.
    pub dr_error: f64,
    /// Unix epoch timestamp of the reading, in seconds.
    pub timestamp: f64,
}

/// Accumulated gamma-ray energy spectrum snapshot from a detector.
#[derive(Debug, Clone)]
pub struct WrappedSpectrumPackage {
    /// Channel count array indexed by MCA channel number.
    pub y_axis: Array1<f64>,
    /// Accumulated acquisition live time, in seconds.
    pub live_time: f64,
    /// Accumulated real (wall-clock) acquisition time, in seconds, if reported by hardware.
    pub real_time: Option<f64>,
    /// Optional energy calibration polynomial coefficients reported by the device.
    pub calib_coeff: Option<Vec<f64>>,
    /// Unix epoch timestamp of the snapshot, in seconds.
    pub timestamp: f64,
}

/// Hardware health and configuration telemetry snapshot from a detector.
#[derive(Debug, Clone)]
pub struct WrappedStatusPackage {
    /// Remaining battery charge percentage (`0..=100`), or `None` when not reported.
    pub battery: Option<u8>,
    /// Internal detector temperature in degrees Celsius (`°C`), or `NaN` if unavailable.
    pub temperature: f64,
    /// Whether the battery is currently charging.
    pub charging: bool,
    /// Cumulative absorbed/ambient dose, or `NaN` if unavailable.
    pub total_dose: f64,
    /// Total device uptime in seconds, or `NaN` if unavailable.
    pub total_uptime: f64,
    /// Measured high-voltage bias in volts (`V`), or `NaN` if unavailable.
    pub voltage: f64,
    /// Target high-voltage bias setpoint in volts (`V`), or `NaN` if unavailable.
    pub desired_voltage: f64,
    /// Lower-level discriminator threshold (channels), or `NaN` if unavailable.
    pub lower_level_discriminator: f64,
    /// Upper-level discriminator threshold (channels), or `NaN` if unavailable.
    pub upper_level_discriminator: f64,
    /// Amplifier fine-gain multiplier, or `NaN` if unavailable.
    pub fine_gain: f64,
    /// Current runner lifecycle state, if populated by the runner.
    pub device_state: Option<DeviceState>,
    /// Transport type used by this detector, if populated.
    pub connection_type: Option<ConnectionType>,
    /// Unix epoch timestamp of the snapshot, in seconds.
    pub timestamp: f64,
}

impl DeviceAddress {
    /// Formats this address into a compact human-readable identifier (e.g. `USB:0483:f123`).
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
            Self::Serial { port, baud_rate } => format!("SER:{port}@{baud_rate}"),
            Self::Other(s) => s.clone(),
        }
    }

    /// Parses an IPv4/IPv6, `NET:host:port`, `host:port`, `[ipv6]:port`, or `http(s)://host:port/path`
    /// string into [`DeviceAddress::Network`], defaulting to port `443` for `https://` and `80` otherwise.
    #[must_use]
    pub fn from_network_str(address: &str) -> Self {
        Self::from_network_str_with_default_port(address, 80)
    }

    /// Parses an IPv4/IPv6, `NET:host:port`, `host:port`, `[ipv6]:port`, or `http(s)://host:port/path`
    /// string into [`DeviceAddress::Network`], using `default_port` when no explicit port or
    /// `https://` scheme is specified.
    #[must_use]
    pub fn from_network_str_with_default_port(address: &str, mut default_port: u16) -> Self {
        let mut s = address.trim();
        if s.len() >= 4 && s[..4].eq_ignore_ascii_case("net:") {
            s = &s[4..];
        }
        if s.len() >= 8 && s[..8].eq_ignore_ascii_case("https://") {
            s = &s[8..];
            default_port = 443;
        } else if s.len() >= 7 && s[..7].eq_ignore_ascii_case("http://") {
            s = &s[7..];
        }
        let authority = s.split(['/', '?', '#']).next().unwrap_or(s);
        let (host, port) = authority.strip_prefix('[').map_or_else(
            || {
                if authority.matches(':').count() > 1 {
                    (authority.to_string(), default_port)
                } else if let Some((h, p)) = authority.rsplit_once(':')
                    && let Ok(parsed) = p.parse::<u16>()
                {
                    (h.to_string(), parsed)
                } else {
                    (authority.to_string(), default_port)
                }
            },
            |rest| {
                rest.split_once(']').map_or_else(
                    || (rest.trim_end_matches(']').to_string(), default_port),
                    |(h, after_bracket)| {
                        let port = after_bracket
                            .strip_prefix(':')
                            .and_then(|p| p.parse::<u16>().ok())
                            .unwrap_or(default_port);
                        (h.to_string(), port)
                    },
                )
            },
        );
        Self::Network { host, port }
    }
}

impl DeviceState {
    /// Converts a wire discriminant into a [`DeviceState`], mapping unknown values to
    /// [`DeviceState::Uninitialized`].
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
    /// Default poll delay in seconds (`1.0 s`).
    pub const DEFAULT_DELAY_SECS: f64 = 1.0;
    /// Maximum allowed poll delay in seconds (`3600.0 s`).
    pub const MAX_DELAY_SECS: f64 = 3600.0;
    /// Minimum allowed poll delay in seconds (`0.05 s`).
    pub const MIN_DELAY_SECS: f64 = 0.05;

    /// Clamps a poll delay in seconds into `0.05..=3600.0`, falling back to `1.0` for NaN or infinite values.
    #[must_use]
    pub const fn sanitize_delay(secs: f64) -> f64 {
        if !secs.is_finite() {
            Self::DEFAULT_DELAY_SECS
        } else {
            secs.clamp(Self::MIN_DELAY_SECS, Self::MAX_DELAY_SECS)
        }
    }

    /// Returns a copy of this configuration with both delays clamped into `0.05..=3600.0` seconds.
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

        let serial = DeviceAddress::Serial {
            port: "/dev/ttyUSB0".to_string(),
            baud_rate: 38_400,
        };
        assert_eq!(serial.display_name(), "SER:/dev/ttyUSB0@38400");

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
        assert_eq!(
            DeviceAddress::from_network_str("NET:192.168.1.50:8080").display_name(),
            "NET:192.168.1.50:8080"
        );
        assert_eq!(
            DeviceAddress::from_network_str("HTTPS://10.0.0.5/api?x=1").display_name(),
            "NET:10.0.0.5:443"
        );
        assert_eq!(
            DeviceAddress::from_network_str("192.168.1.50:8080?token=abc").display_name(),
            "NET:192.168.1.50:8080"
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
