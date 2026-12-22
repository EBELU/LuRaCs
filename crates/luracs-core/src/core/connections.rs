//! Frontend connection request types and resolution into [`AppCommand`]s.
//!
//! Resolves auto-detected BLE/USB drivers, maps network and GPS requests to
//! [`AppCommand`] variants, and records recent connection preferences in
//! [`crate::Settings`].

use luracs_clients::usb_scan::{identify_ble_device, identify_usb_device};
use luracs_clients::{ConnectionType, DeviceAddress, DeviceKind};

use super::{AppCommand, AppCore};
use crate::settings::SharedSettingsExt as _;

/// Bluetooth Low Energy detector family selector for connection dialogs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BleDeviceKind {
    /// Infer the detector driver from the advertised BLE device name.
    Auto,
    /// `RadiaCode` BLE gamma spectrometer.
    Radiacode,
    /// `RaySID` BLE gamma spectrometer.
    Raysid,
}

/// High-level device or GPS connection request issued by a frontend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionCommand {
    /// Connects a Bluetooth Low Energy detector.
    Ble {
        /// Optional MAC address or platform peripheral identifier (empty if unknown).
        address: String,
        /// Explicit driver selection or [`BleDeviceKind::Auto`].
        kind: BleDeviceKind,
        /// Advertised BLE device name.
        name: String,
    },
    /// Disconnects any active GPS source.
    DisconnectGps,
    /// Connects the built-in simulated GPS source.
    MockGps,
    /// Connects a network-attached detector.
    Network {
        /// Hostname or `ip[:port]` address string.
        address: String,
        /// Network detector model family.
        kind: NetworkDeviceKind,
        /// Whether to also consume GPS telemetry from the network detector.
        use_gps: bool,
    },
    /// Connects an RS-232 serial detector.
    Serial {
        /// Serial baud rate (e.g. `38400`).
        baud_rate: u32,
        /// Serial detector model family.
        kind: SerialDeviceKind,
        /// Serial port path (e.g. `/dev/ttyUSB0` or `COM3`).
        port: String,
    },
    /// Connects a serial NMEA GPS receiver.
    SerialGps {
        /// Serial baud rate (e.g. `9600`).
        baud_rate: u32,
        /// Serial port path (e.g. `/dev/ttyUSB0` or `COM3`).
        port: String,
    },
    /// Connects a USB detector.
    Usb {
        /// Explicit driver selection or [`UsbDeviceKind::Auto`].
        kind: UsbDeviceKind,
        /// USB product descriptor string used for fallback driver matching.
        product: String,
        /// USB Product ID (PID).
        product_id: u16,
        /// Optional USB serial string.
        serial: Option<String>,
        /// Whether to also consume GPS telemetry from the USB detector (supported on Detective X).
        use_gps: bool,
        /// USB Vendor ID (VID).
        vendor_id: u16,
    },
}

/// Network-attached detector family selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkDeviceKind {
    /// ORTEC Detective X `HPGe` identifier.
    DetectiveX,
    /// ORTEC `digiBase-E` Ethernet MCA tube base.
    DigiBaseE,
    /// FLIR identiFINDER R400 handheld RIID.
    Identifinder400,
}

/// RS-232 serial detector family selector for connection dialogs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SerialDeviceKind {
    /// ORTEC `digiDART` portable MCA over RS-232 serial.
    DigiDart,
}

/// USB detector family selector for connection dialogs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsbDeviceKind {
    /// Infer the detector driver from USB VID/PID and product string.
    Auto,
    /// ORTEC Detective-family USB `HPGe` spectrometer.
    DetectiveX,
    /// ORTEC `digiBase` MCA.
    DigiBase,
    /// ORTEC `digiBase-RH` MCA.
    DigiBaseRh,
    /// ORTEC `digiDART` portable MCA.
    DigiDart,
    /// `RadiaCode` USB spectrometer.
    Radiacode,
}

impl BleDeviceKind {
    /// All BLE device kind options in UI display order.
    pub const ALL: [Self; 3] = [Self::Auto, Self::Radiacode, Self::Raysid];

    /// Returns the human-readable UI label for this BLE device kind.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Radiacode => "RadiaCode",
            Self::Raysid => "RaySID",
        }
    }

    /// Resolves [`Self::Auto`] using the advertised BLE device name.
    #[must_use]
    pub fn resolve(self, device_name: &str) -> Option<Self> {
        match self {
            Self::Auto => match identify_ble_device(device_name)? {
                DeviceKind::Radiacode => Some(Self::Radiacode),
                DeviceKind::Raysid => Some(Self::Raysid),
                DeviceKind::DetectiveX
                | DeviceKind::Identifinder400
                | DeviceKind::DigiBase
                | DeviceKind::DigiDart
                | DeviceKind::Mock
                | DeviceKind::Custom(_) => None,
            },
            other @ (Self::Radiacode | Self::Raysid) => Some(other),
        }
    }
}

impl NetworkDeviceKind {
    /// All supported network detector kinds in UI display order.
    pub const ALL: [Self; 3] = [Self::DetectiveX, Self::Identifinder400, Self::DigiBaseE];

    /// Returns the default TCP port used when the user enters a bare IP or hostname.
    #[must_use]
    pub const fn default_port(self) -> u16 {
        match self {
            Self::DetectiveX | Self::Identifinder400 => 80,
            Self::DigiBaseE => luracs_clients::devices::digibase::DEFAULT_ETHERNET_PORT,
        }
    }

    /// Returns the human-readable UI label for this network detector kind.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::DetectiveX => "Detective X",
            Self::Identifinder400 => "IdentiFINDER R400",
            Self::DigiBaseE => "digiBase-E",
        }
    }

    /// Returns `true` if this network detector family supports embedded GPS telemetry.
    #[must_use]
    pub const fn supports_gps(self) -> bool {
        matches!(self, Self::DetectiveX)
    }
}

impl SerialDeviceKind {
    /// All supported RS-232 serial detector kinds in UI display order.
    pub const ALL: [Self; 1] = [Self::DigiDart];

    /// Returns the default RS-232 baud rate for this serial detector kind.
    #[must_use]
    pub const fn default_baud_rate(self) -> u32 {
        match self {
            Self::DigiDart => luracs_clients::devices::digidart::DEFAULT_SERIAL_BAUD_RATE,
        }
    }

    /// Returns the human-readable UI label for this serial detector kind.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::DigiDart => "digiDART (RS-232)",
        }
    }
}

impl UsbDeviceKind {
    /// All USB device kind options in UI display order.
    pub const ALL: [Self; 6] = [
        Self::Auto,
        Self::Radiacode,
        Self::DigiBase,
        Self::DigiBaseRh,
        Self::DigiDart,
        Self::DetectiveX,
    ];

    /// Returns the human-readable UI label for this USB device kind.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Radiacode => "RadiaCode",
            Self::DigiBase => "digiBase",
            Self::DigiBaseRh => "digiBase-RH",
            Self::DigiDart => "digiDART",
            Self::DetectiveX => "Detective X",
        }
    }

    /// Resolves [`Self::Auto`] using USB VID/PID first, then product name fallback.
    #[must_use]
    pub fn resolve(self, vendor_id: u16, product_id: u16, product_name: &str) -> Option<Self> {
        match self {
            Self::Auto => match identify_usb_device(vendor_id, product_id, product_name)? {
                DeviceKind::Radiacode => Some(Self::Radiacode),
                DeviceKind::DigiBase => {
                    if vendor_id == luracs_clients::devices::digibase::VENDOR_ID
                        && product_id == luracs_clients::devices::digibase::PRODUCT_ID_RH
                    {
                        Some(Self::DigiBaseRh)
                    } else {
                        Some(Self::DigiBase)
                    }
                }
                DeviceKind::DigiDart => Some(Self::DigiDart),
                DeviceKind::DetectiveX => Some(Self::DetectiveX),
                DeviceKind::Identifinder400
                | DeviceKind::Raysid
                | DeviceKind::Mock
                | DeviceKind::Custom(_) => None,
            },
            other @ (Self::Radiacode
            | Self::DigiBase
            | Self::DigiBaseRh
            | Self::DigiDart
            | Self::DetectiveX) => Some(other),
        }
    }

    /// Returns `true` if this USB detector family supports embedded GPS telemetry.
    #[must_use]
    pub const fn supports_gps(self) -> bool {
        matches!(self, Self::DetectiveX)
    }
}

fn resolve_ble(
    core: &AppCore,
    name: String,
    address: String,
    kind: BleDeviceKind,
) -> Result<Option<AppCommand>, (&'static str, String)> {
    let Some(resolved) = kind.resolve(&name) else {
        tracing::warn!(device = %name, "Could not auto-detect BLE device driver");
        return Err((
            "Unknown Bluetooth Device",
            format!("Could not auto-detect driver for {name:?}. Please select a Device Type."),
        ));
    };
    let device_kind = match resolved {
        BleDeviceKind::Radiacode => DeviceKind::Radiacode,
        BleDeviceKind::Raysid => DeviceKind::Raysid,
        BleDeviceKind::Auto => return Ok(None),
    };
    core.settings
        .write_settings()
        .connections
        .push(name.clone());
    let ble_address = (!address.is_empty()).then_some(address);
    Ok(Some(AppCommand::ConnectDevice {
        address: DeviceAddress::Ble {
            name,
            address: ble_address,
        },
        kind: device_kind,
        connection: ConnectionType::Ble,
        use_gps: false,
    }))
}

/// Resolves a frontend [`ConnectionCommand`] into an [`AppCommand`], persisting
/// recent BLE names and network IPs in `core.settings`.
///
/// # Errors
///
/// Returns `Err((title, message))` if [`BleDeviceKind::Auto`] or [`UsbDeviceKind::Auto`]
/// cannot identify a supported detector driver from the advertised metadata.
pub fn resolve_connection_command(
    core: &AppCore,
    req: ConnectionCommand,
) -> Result<Option<AppCommand>, (&'static str, String)> {
    match req {
        ConnectionCommand::Ble {
            name,
            address,
            kind,
        } => resolve_ble(core, name, address, kind),
        ConnectionCommand::Usb {
            vendor_id,
            product_id,
            serial,
            product,
            kind,
            use_gps,
        } => resolve_usb(vendor_id, product_id, serial, &product, kind, use_gps),
        ConnectionCommand::Network {
            address,
            kind,
            use_gps,
        } => Ok(Some(resolve_network(core, &address, kind, use_gps))),
        ConnectionCommand::Serial {
            port,
            baud_rate,
            kind,
        } => {
            let device_kind = match kind {
                SerialDeviceKind::DigiDart => DeviceKind::DigiDart,
            };
            Ok(Some(AppCommand::ConnectDevice {
                address: DeviceAddress::Serial { port, baud_rate },
                kind: device_kind,
                connection: ConnectionType::Serial,
                use_gps: false,
            }))
        }
        ConnectionCommand::SerialGps { port, baud_rate } => {
            Ok(Some(AppCommand::ConnectSerialGps { port, baud_rate }))
        }
        ConnectionCommand::MockGps => Ok(Some(AppCommand::ConnectMockGps)),
        ConnectionCommand::DisconnectGps => Ok(Some(AppCommand::DisconnectGps)),
    }
}

fn resolve_network(
    core: &AppCore,
    address: &str,
    kind: NetworkDeviceKind,
    use_gps: bool,
) -> AppCommand {
    core.settings
        .write_settings()
        .session
        .last_network_ip
        .clone_from(&address.to_owned());
    let effective_use_gps = use_gps && kind.supports_gps();
    let device_kind = match kind {
        NetworkDeviceKind::DetectiveX => DeviceKind::DetectiveX,
        NetworkDeviceKind::Identifinder400 => DeviceKind::Identifinder400,
        NetworkDeviceKind::DigiBaseE => DeviceKind::DigiBase,
    };
    if effective_use_gps {
        tracing::info!(%address, "Network GPS requested for {device_kind}");
    }
    AppCommand::ConnectDevice {
        address: DeviceAddress::from_network_str_with_default_port(address, kind.default_port()),
        kind: device_kind,
        connection: ConnectionType::Network,
        use_gps: effective_use_gps,
    }
}

fn resolve_usb(
    vendor_id: u16,
    product_id: u16,
    serial: Option<String>,
    product: &str,
    kind: UsbDeviceKind,
    use_gps: bool,
) -> Result<Option<AppCommand>, (&'static str, String)> {
    let Some(resolved) = kind.resolve(vendor_id, product_id, product) else {
        tracing::warn!(
            product = %product,
            vendor_id = format_args!("{vendor_id:04x}"),
            product_id = format_args!("{product_id:04x}"),
            "Could not auto-detect USB device driver"
        );
        return Err((
            "Unknown USB Device",
            format!(
                "Could not auto-detect driver for {product:?} ({vendor_id:04x}:{product_id:04x})."
            ),
        ));
    };
    let effective_use_gps = use_gps && resolved.supports_gps();
    let device_kind = match resolved {
        UsbDeviceKind::Radiacode => DeviceKind::Radiacode,
        UsbDeviceKind::DigiBase | UsbDeviceKind::DigiBaseRh => DeviceKind::DigiBase,
        UsbDeviceKind::DigiDart => DeviceKind::DigiDart,
        UsbDeviceKind::DetectiveX => DeviceKind::DetectiveX,
        UsbDeviceKind::Auto => return Ok(None),
    };
    Ok(Some(AppCommand::ConnectDevice {
        address: DeviceAddress::Usb {
            vendor_id,
            product_id,
            serial,
        },
        kind: device_kind,
        connection: ConnectionType::Usb,
        use_gps: effective_use_gps,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{IoManager, RoiManager, RunManager, SpectrogramManager, SpectrumManager};
    use crate::logging::LogBuffer;
    use crate::settings::{PathOverrides, Paths, Settings};
    use crate::theme::ColorScheme;
    use luracs_clients::PollConfig;
    use std::path::PathBuf;
    use std::sync::{Arc, RwLock};

    #[test]
    fn ble_device_kind_resolve_matches_known_names_and_rejects_unknown() {
        assert_eq!(
            BleDeviceKind::Auto.resolve("RadiaCode-102"),
            Some(BleDeviceKind::Radiacode)
        );
        assert_eq!(
            BleDeviceKind::Auto.resolve("RaySID-01"),
            Some(BleDeviceKind::Raysid)
        );
        assert_eq!(BleDeviceKind::Auto.resolve("UnknownBLE"), None);
        assert_eq!(
            BleDeviceKind::Radiacode.resolve("AnyName"),
            Some(BleDeviceKind::Radiacode)
        );
    }

    #[test]
    fn resolve_connection_command_handles_ble_and_gps() {
        let (mut core, dir) = test_app_core("resolve_ble");

        let ble_cmd = resolve_connection_command(
            &core,
            ConnectionCommand::Ble {
                name: "RadiaCode-103".into(),
                address: "AA:BB".into(),
                kind: BleDeviceKind::Auto,
            },
        )
        .unwrap()
        .unwrap();
        assert!(matches!(
            &ble_cmd,
            AppCommand::ConnectDevice {
                address: DeviceAddress::Ble {
                    name,
                    address: Some(mac),
                },
                kind: DeviceKind::Radiacode,
                connection: ConnectionType::Ble,
                use_gps: false,
            } if name == "RadiaCode-103" && mac == "AA:BB"
        ));

        let ble_empty_addr = resolve_connection_command(
            &core,
            ConnectionCommand::Ble {
                name: "RaySID-02".into(),
                address: String::new(),
                kind: BleDeviceKind::Auto,
            },
        )
        .unwrap()
        .unwrap();
        assert!(matches!(
            &ble_empty_addr,
            AppCommand::ConnectDevice {
                address: DeviceAddress::Ble {
                    name,
                    address: None,
                },
                kind: DeviceKind::Raysid,
                connection: ConnectionType::Ble,
                use_gps: false,
            } if name == "RaySID-02"
        ));
        assert!(
            core.settings
                .read_settings()
                .connections
                .recent
                .iter()
                .any(|conn| conn == "RadiaCode-103")
        );

        drop(
            resolve_connection_command(
                &core,
                ConnectionCommand::Ble {
                    name: "Mystery".into(),
                    address: "00:11".into(),
                    kind: BleDeviceKind::Auto,
                },
            )
            .unwrap_err(),
        );

        assert!(matches!(
            resolve_connection_command(&core, ConnectionCommand::MockGps),
            Ok(Some(AppCommand::ConnectMockGps))
        ));
        assert!(matches!(
            resolve_connection_command(&core, ConnectionCommand::DisconnectGps),
            Ok(Some(AppCommand::DisconnectGps))
        ));

        core.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn resolve_connection_command_handles_network_transports() {
        let (mut core, dir) = test_app_core("resolve_net");

        let net_cmd = resolve_connection_command(
            &core,
            ConnectionCommand::Network {
                address: "10.0.0.42".into(),
                kind: NetworkDeviceKind::DetectiveX,
                use_gps: true,
            },
        )
        .unwrap()
        .unwrap();
        assert!(matches!(
            net_cmd,
            AppCommand::ConnectDevice {
                kind: DeviceKind::DetectiveX,
                connection: ConnectionType::Network,
                use_gps: true,
                ..
            }
        ));
        assert_eq!(
            core.settings.read_settings().session.last_network_ip,
            "10.0.0.42"
        );

        assert_eq!(NetworkDeviceKind::DigiBaseE.default_port(), 41_598);
        let dbe_bare_cmd = resolve_connection_command(
            &core,
            ConnectionCommand::Network {
                address: "192.168.1.42".into(),
                kind: NetworkDeviceKind::DigiBaseE,
                use_gps: true,
            },
        )
        .unwrap()
        .unwrap();
        assert!(matches!(
            &dbe_bare_cmd,
            AppCommand::ConnectDevice {
                address: DeviceAddress::Network { host, port: 41_598 },
                kind: DeviceKind::DigiBase,
                connection: ConnectionType::Network,
                use_gps: false,
            } if host == "192.168.1.42"
        ));

        assert!(!NetworkDeviceKind::DigiBaseE.supports_gps());
        assert!(NetworkDeviceKind::DetectiveX.supports_gps());
        let dbe_cmd = resolve_connection_command(
            &core,
            ConnectionCommand::Network {
                address: "192.168.1.42:41598".into(),
                kind: NetworkDeviceKind::DigiBaseE,
                use_gps: true,
            },
        )
        .unwrap()
        .unwrap();
        assert!(matches!(
            &dbe_cmd,
            AppCommand::ConnectDevice {
                address: DeviceAddress::Network { host, port: 41_598 },
                kind: DeviceKind::DigiBase,
                connection: ConnectionType::Network,
                use_gps: false,
            } if host == "192.168.1.42"
        ));
        assert_eq!(
            core.settings.read_settings().session.last_network_ip,
            "192.168.1.42:41598"
        );

        core.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn resolve_connection_command_handles_serial_transports() {
        let (mut core, dir) = test_app_core("resolve_ser");

        assert_eq!(SerialDeviceKind::DigiDart.default_baud_rate(), 38_400);
        assert_eq!(SerialDeviceKind::DigiDart.label(), "digiDART (RS-232)");
        let ser_cmd = resolve_connection_command(
            &core,
            ConnectionCommand::Serial {
                port: "/dev/ttyUSB0".into(),
                baud_rate: SerialDeviceKind::DigiDart.default_baud_rate(),
                kind: SerialDeviceKind::DigiDart,
            },
        )
        .unwrap()
        .unwrap();
        assert!(matches!(
            &ser_cmd,
            AppCommand::ConnectDevice {
                address: DeviceAddress::Serial {
                    port,
                    baud_rate: 38_400,
                },
                kind: DeviceKind::DigiDart,
                connection: ConnectionType::Serial,
                use_gps: false,
            } if port == "/dev/ttyUSB0"
        ));

        core.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn resolve_connection_command_handles_usb_transports() {
        let (mut core, dir) = test_app_core("resolve_usb");

        drop(
            resolve_connection_command(
                &core,
                ConnectionCommand::Usb {
                    vendor_id: 0x0001,
                    product_id: 0x0002,
                    serial: None,
                    product: "Keyboard".into(),
                    kind: UsbDeviceKind::Auto,
                    use_gps: false,
                },
            )
            .unwrap_err(),
        );

        assert!(UsbDeviceKind::DetectiveX.supports_gps());
        assert!(!UsbDeviceKind::Auto.supports_gps());
        assert!(!UsbDeviceKind::Radiacode.supports_gps());
        assert!(!UsbDeviceKind::DigiBase.supports_gps());
        assert!(!UsbDeviceKind::DigiBaseRh.supports_gps());
        assert!(!UsbDeviceKind::DigiDart.supports_gps());

        let det_usb = resolve_connection_command(
            &core,
            ConnectionCommand::Usb {
                vendor_id: 0x0A2D,
                product_id: 0x003F,
                serial: Some("DX-42".into()),
                product: "ORTEC Detective X".into(),
                kind: UsbDeviceKind::Auto,
                use_gps: true,
            },
        )
        .unwrap()
        .unwrap();
        assert!(matches!(
            &det_usb,
            AppCommand::ConnectDevice {
                address: DeviceAddress::Usb {
                    vendor_id: 0x0A2D,
                    product_id: 0x003F,
                    serial: Some(serial),
                },
                kind: DeviceKind::DetectiveX,
                connection: ConnectionType::Usb,
                use_gps: true,
            } if serial == "DX-42"
        ));

        let rc_usb_gps = resolve_connection_command(
            &core,
            ConnectionCommand::Usb {
                vendor_id: 0x0483,
                product_id: 0xF123,
                serial: Some("RC-102".into()),
                product: "RadiaCode".into(),
                kind: UsbDeviceKind::Auto,
                use_gps: true,
            },
        )
        .unwrap()
        .unwrap();
        assert!(matches!(
            rc_usb_gps,
            AppCommand::ConnectDevice {
                kind: DeviceKind::Radiacode,
                connection: ConnectionType::Usb,
                use_gps: false,
                ..
            }
        ));

        core.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }

    fn test_app_core(tag: &str) -> (AppCore, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("luracs_test_conn_{tag}_{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::with_overrides(
            PathOverrides::new()
                .base(dir.clone())
                .config(dir.join("cfg.json"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.clone()),
        )
        .unwrap();
        let settings = Arc::new(RwLock::new(
            Settings::builder()
                .headless(true)
                .paths(paths)
                .load_from_disk(false)
                .build()
                .unwrap(),
        ));
        let run_mgr = RunManager::new(8, PollConfig::default()).unwrap();
        let spec_mgr = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            std::path::Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        let io_mgr = IoManager::from_settings(&settings.read_settings());
        let core = AppCore::new(
            settings,
            run_mgr,
            spec_mgr,
            RoiManager::new(),
            SpectrogramManager::new(),
            io_mgr,
            None,
            Arc::new(LogBuffer::new(16)),
        );
        (core, dir)
    }

    #[test]
    fn usb_device_kind_resolve_matches_vid_pid_and_name_fallback() {
        assert_eq!(
            UsbDeviceKind::Auto.resolve(0x0483, 0xF123, ""),
            Some(UsbDeviceKind::Radiacode)
        );
        assert_eq!(
            UsbDeviceKind::Auto.resolve(0x0A2D, 0x001F, ""),
            Some(UsbDeviceKind::DigiBaseRh)
        );
        assert_eq!(
            UsbDeviceKind::Auto.resolve(0x0A2D, 0x0005, ""),
            Some(UsbDeviceKind::DigiDart)
        );
        assert_eq!(
            UsbDeviceKind::Auto.resolve(0x0A2D, 0x9999, ""),
            Some(UsbDeviceKind::DigiBase)
        );
        // Non-ORTEC VID with RH PID must not misclassify as DigiBaseRh
        assert_eq!(
            UsbDeviceKind::Auto.resolve(0x1234, 0x001F, "digiBase"),
            Some(UsbDeviceKind::DigiBase)
        );
        assert_eq!(
            UsbDeviceKind::Auto.resolve(0x1234, 0x5678, "My digiDART"),
            Some(UsbDeviceKind::DigiDart)
        );
        assert_eq!(
            UsbDeviceKind::Auto.resolve(0x0A2D, 0x003F, ""),
            Some(UsbDeviceKind::DetectiveX)
        );
        assert_eq!(
            UsbDeviceKind::Auto.resolve(0x0A2D, 0x0021, ""),
            Some(UsbDeviceKind::DigiDart)
        );
        assert_eq!(UsbDeviceKind::Auto.resolve(0x1234, 0x5678, "Mouse"), None);
    }
}
