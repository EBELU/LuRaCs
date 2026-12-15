//! Connection command types and pure resolution into [`AppCommand`]s.

use luracs_clients::usb_scan::{identify_ble_device, identify_usb_device};
use luracs_clients::{ConnectionType, DeviceAddress, DeviceKind};

use super::{AppCommand, AppCore};
use crate::settings::SharedSettingsExt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BleDeviceKind {
    Auto,
    Radiacode,
    Raysid,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionCommand {
    Ble {
        name: String,
        address: String,
        kind: BleDeviceKind,
    },
    Usb {
        vendor_id: u16,
        product_id: u16,
        serial: Option<String>,
        product: String,
        kind: UsbDeviceKind,
    },
    Network {
        address: String,
        kind: NetworkDeviceKind,
        use_gps: bool,
    },
    SerialGps {
        port: String,
        baud_rate: u32,
    },
    MockGps,
    DisconnectGps,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkDeviceKind {
    DetectiveX,
    Identifinder400,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsbDeviceKind {
    Auto,
    Radiacode,
    DigiBase,
    DigiBaseRh,
    DigiDart,
}

/// Resolve a frontend [`ConnectionCommand`] into an [`AppCommand`], persisting
/// connection preferences in `core.settings` and returning `(title, message)`
/// if auto-detection failed.
pub fn resolve_connection_command(
    core: &AppCore,
    req: ConnectionCommand,
) -> Result<Option<AppCommand>, (&'static str, String)> {
    let (address, kind, connection, use_gps) = match req {
        ConnectionCommand::Ble {
            name,
            address,
            kind,
        } => {
            let Some(resolved) = kind.resolve(&name) else {
                tracing::warn!(device = %name, "Could not auto-detect BLE device driver");
                return Err((
                    "Unknown Bluetooth Device",
                    format!(
                        "Could not auto-detect driver for {name:?}. Please select a Device Type."
                    ),
                ));
            };
            let kind = match resolved {
                BleDeviceKind::Radiacode => DeviceKind::Radiacode,
                BleDeviceKind::Raysid => DeviceKind::Raysid,
                BleDeviceKind::Auto => return Ok(None),
            };
            core.settings
                .write_settings()
                .connections
                .push(name.clone());
            let ble_address = (!address.is_empty()).then_some(address);
            (
                DeviceAddress::Ble {
                    name,
                    address: ble_address,
                },
                kind,
                ConnectionType::Ble,
                false,
            )
        }
        ConnectionCommand::Usb {
            vendor_id,
            product_id,
            serial,
            product,
            kind,
        } => {
            let Some(resolved) = kind.resolve(vendor_id, product_id, &product) else {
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
            let kind = match resolved {
                UsbDeviceKind::Radiacode => DeviceKind::Radiacode,
                UsbDeviceKind::DigiBase | UsbDeviceKind::DigiBaseRh => DeviceKind::DigiBase,
                UsbDeviceKind::DigiDart => DeviceKind::DigiDart,
                UsbDeviceKind::Auto => return Ok(None),
            };
            (
                DeviceAddress::Usb {
                    vendor_id,
                    product_id,
                    serial,
                },
                kind,
                ConnectionType::Usb,
                false,
            )
        }
        ConnectionCommand::Network {
            address,
            kind,
            use_gps,
        } => {
            core.settings.write_settings().session.last_network_ip = address.clone();
            let kind = match kind {
                NetworkDeviceKind::DetectiveX => DeviceKind::DetectiveX,
                NetworkDeviceKind::Identifinder400 => DeviceKind::Identifinder400,
            };
            if use_gps {
                tracing::info!(%address, "Network GPS requested for {kind}");
            }
            (
                DeviceAddress::from_network_str(&address),
                kind,
                ConnectionType::Network,
                use_gps,
            )
        }
        ConnectionCommand::SerialGps { port, baud_rate } => {
            return Ok(Some(AppCommand::ConnectSerialGps { port, baud_rate }));
        }
        ConnectionCommand::MockGps => return Ok(Some(AppCommand::ConnectMockGps)),
        ConnectionCommand::DisconnectGps => return Ok(Some(AppCommand::DisconnectGps)),
    };

    Ok(Some(AppCommand::ConnectDevice {
        address,
        kind,
        connection,
        use_gps,
    }))
}

impl BleDeviceKind {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Radiacode, Self::Raysid];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Radiacode => "RadiaCode",
            Self::Raysid => "RaySID",
        }
    }

    /// Resolve `Auto` using the advertised BLE device name.
    #[must_use]
    pub fn resolve(self, device_name: &str) -> Option<Self> {
        match self {
            Self::Auto => match identify_ble_device(device_name)? {
                DeviceKind::Radiacode => Some(Self::Radiacode),
                DeviceKind::Raysid => Some(Self::Raysid),
                _ => None,
            },
            other => Some(other),
        }
    }
}

impl NetworkDeviceKind {
    pub const ALL: [Self; 2] = [Self::DetectiveX, Self::Identifinder400];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::DetectiveX => "Detective X",
            Self::Identifinder400 => "IdentiFINDER R400",
        }
    }
}

impl UsbDeviceKind {
    pub const ALL: [Self; 5] = [
        Self::Auto,
        Self::Radiacode,
        Self::DigiBase,
        Self::DigiBaseRh,
        Self::DigiDart,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Radiacode => "RadiaCode",
            Self::DigiBase => "digiBase",
            Self::DigiBaseRh => "digiBase-RH",
            Self::DigiDart => "digiDART",
        }
    }

    /// Resolve `Auto` using USB VID/PID first, then product name fallback.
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
                _ => None,
            },
            other => Some(other),
        }
    }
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
    fn resolve_connection_command_handles_ble_usb_network_and_gps() {
        let (mut core, dir) = test_app_core("resolve");

        // BLE auto-detect success persists recent connection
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
            ble_cmd,
            AppCommand::ConnectDevice {
                address: DeviceAddress::Ble {
                    ref name,
                    address: Some(ref mac),
                },
                kind: DeviceKind::Radiacode,
                connection: ConnectionType::Ble,
                use_gps: false,
            } if name == "RadiaCode-103" && mac == "AA:BB"
        ));

        // BLE with empty address string maps to `address: None`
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
            ble_empty_addr,
            AppCommand::ConnectDevice {
                address: DeviceAddress::Ble {
                    ref name,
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
                .any(|c| c == "RadiaCode-103")
        );

        // BLE unknown auto-detect returns error tuple
        assert!(
            resolve_connection_command(
                &core,
                ConnectionCommand::Ble {
                    name: "Mystery".into(),
                    address: "00:11".into(),
                    kind: BleDeviceKind::Auto,
                },
            )
            .is_err()
        );

        // USB unknown auto-detect returns error tuple
        assert!(
            resolve_connection_command(
                &core,
                ConnectionCommand::Usb {
                    vendor_id: 0x0001,
                    product_id: 0x0002,
                    serial: None,
                    product: "Keyboard".into(),
                    kind: UsbDeviceKind::Auto,
                },
            )
            .is_err()
        );

        // Network persists last_network_ip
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

        // GPS commands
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
        assert_eq!(UsbDeviceKind::Auto.resolve(0x1234, 0x5678, "Mouse"), None);
    }
}
