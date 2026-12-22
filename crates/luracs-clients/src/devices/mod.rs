//! Concrete detector drivers, transport factories, and the [`DeviceKind`] registry.

pub mod detective_x;
pub mod digibase;
pub mod digidart;
pub mod identifinder;
pub(crate) mod ortec_common;
pub mod radiacode;
pub mod raysid;

pub use ortec_common::OrtecLifecycleLink;

use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock, RwLock};

use crate::device_wrapper_base::{ConnectionType, DeviceAddress};
use crate::driver::{DeviceDriver, DeviceError};
use crate::link::{DeviceLink, MockLink, ReconnectPolicy};
use crate::mock_client::MockDevice;

/// Optional connection parameters for [`connect_device_with_options`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConnectOptions {
    /// Optional directory containing ORTEC `digiBase.rbf` / `digiBaseRH.rbf` FPGA bitstreams.
    pub fpga_dir: Option<PathBuf>,
    /// Enables onboard GPS polling when supported by the instrument (e.g. Detective X).
    pub use_gps: bool,
}

/// Connected [`DeviceDriver`] paired with its [`DeviceLink`] for supervision by [`DeviceRunner`](crate::runner::DeviceRunner).
pub struct ConnectedDriver {
    /// Protocol driver owning device state and telemetry parsing.
    pub driver: Box<dyn DeviceDriver>,
    /// Underlying physical or mock link supervised by the runner.
    pub link: Box<dyn DeviceLink>,
}

/// Supported detector hardware families (plus [`DeviceKind::Custom`] for plugins and tests).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceKind {
    /// Custom or test driver registered via [`register_driver`].
    Custom(String),
    /// ORTEC `Detective-X` (HTTP/USB) and legacy `Detective`-family USB `HPGe` spectrometers.
    DetectiveX,
    /// ORTEC/AMETEK `digiBASE` / `digiBASE-RH` (USB) or `digiBASE-E` (Ethernet) MCA tube base.
    DigiBase,
    /// ORTEC `digiDART` / `digiDART-LF` portable USB or RS-232 serial MCA.
    DigiDart,
    /// FLIR `identiFINDER` R400 networked spectrometer.
    Identifinder400,
    /// Built-in synthetic [`MockDevice`] simulator.
    Mock,
    /// `RadiaCode` 101/102/103/110 USB or BLE spectrometer.
    Radiacode,
    /// `RaySID` Bluetooth Low Energy CsI(Tl) spectrometer.
    Raysid,
}

type DriverFactory = dyn Fn(DeviceAddress, ConnectionType) -> Result<ConnectedDriver, DeviceError>
    + Send
    + Sync
    + 'static;

impl fmt::Debug for ConnectedDriver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectedDriver")
            .field("driver", &self.driver.info().name)
            .field("link", &self.link.address_name())
            .finish_non_exhaustive()
    }
}

impl DeviceKind {
    /// Parses a CLI or BLE-advertised device name into a [`DeviceKind`].
    ///
    /// # Examples
    ///
    /// ```
    /// use luracs_clients::DeviceKind;
    ///
    /// assert_eq!(DeviceKind::from_name("RadiaCode-102"), DeviceKind::Radiacode);
    /// assert_eq!(DeviceKind::from_name("identiFINDER R400"), DeviceKind::Identifinder400);
    /// assert_eq!(DeviceKind::from_name("mock"), DeviceKind::Mock);
    /// ```
    #[must_use]
    pub fn from_name(name: &str) -> Self {
        let lower = name.to_ascii_lowercase();
        if lower == "mock" {
            Self::Mock
        } else if lower.contains("detective") {
            Self::DetectiveX
        } else if lower.contains("identifinder") || lower.contains("r400") {
            Self::Identifinder400
        } else if lower.contains("raysid") {
            Self::Raysid
        } else if lower.contains("radiacode")
            || lower.starts_with("rc-10")
            || lower.starts_with("rc-11")
            || lower.starts_with("rc-41")
        {
            Self::Radiacode
        } else if lower.contains("digibase") {
            Self::DigiBase
        } else if lower.contains("digidart") {
            Self::DigiDart
        } else {
            Self::Custom(name.to_owned())
        }
    }
}

impl fmt::Display for DeviceKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DetectiveX => f.write_str("detective_x"),
            Self::Identifinder400 => f.write_str("identifinder_400"),
            Self::Raysid => f.write_str("raysid"),
            Self::Radiacode => f.write_str("radiacode"),
            Self::DigiBase => f.write_str("digibase"),
            Self::DigiDart => f.write_str("digidart"),
            Self::Mock => f.write_str("mock"),
            Self::Custom(name) => f.write_str(name),
        }
    }
}

fn address_string(address: &DeviceAddress) -> String {
    match address {
        DeviceAddress::Network { host, port } => {
            if host.contains(':') && !(host.starts_with('[') && host.ends_with(']')) {
                format!("[{host}]:{port}")
            } else {
                format!("{host}:{port}")
            }
        }
        DeviceAddress::Ble {
            name,
            address: addr,
        } => {
            if name.is_empty() {
                addr.clone().unwrap_or_default()
            } else {
                name.clone()
            }
        }
        DeviceAddress::Usb { serial, .. } => serial.clone().unwrap_or_default(),
        DeviceAddress::Serial { port, .. } => port.clone(),
        DeviceAddress::Other(raw) => raw.clone(),
    }
}

fn ble_target(address: &DeviceAddress) -> Result<(String, Option<String>), DeviceError> {
    let (name, addr) = match address {
        DeviceAddress::Ble {
            name,
            address: ble_addr,
        } => (name.clone(), ble_addr.clone()),
        other @ (DeviceAddress::Usb { .. }
        | DeviceAddress::Network { .. }
        | DeviceAddress::Serial { .. }
        | DeviceAddress::Other(_)) => (address_string(other), None),
    };
    let name_empty = name.trim().is_empty();
    let addr_empty = addr.as_deref().is_none_or(|val| val.trim().is_empty());
    if name_empty && addr_empty {
        return Err(DeviceError::Protocol(
            "BLE target name and address are both empty".into(),
        ));
    }
    Ok((name, addr))
}

fn usb_product_and_serial(address: &DeviceAddress) -> (u16, Option<&str>) {
    match address {
        DeviceAddress::Usb {
            product_id, serial, ..
        } => (*product_id, serial.as_deref()),
        DeviceAddress::Ble { .. }
        | DeviceAddress::Network { .. }
        | DeviceAddress::Serial { .. }
        | DeviceAddress::Other(_) => (0, None),
    }
}

/// Connects to a detector using default [`ConnectOptions`] and returns a [`ConnectedDriver`].
///
/// # Errors
///
/// Returns [`DeviceError::NotSupported`] if `conn_type` is incompatible with `kind` or
/// a [`DeviceKind::Custom`] key is not registered, or propagates any transport/handshake error.
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn connect_device(
    address: DeviceAddress,
    kind: DeviceKind,
    conn_type: ConnectionType,
) -> Result<ConnectedDriver, DeviceError> {
    connect_device_with_options(kind, conn_type, address, ConnectOptions::default()).await
}

/// Connects to a detector with explicit [`ConnectOptions`], validating that `conn_type` is
/// supported by `kind`.
///
/// # Errors
///
/// Returns [`DeviceError::NotSupported`] if `conn_type` is unsupported for `kind` or
/// `kind` is an unregistered [`DeviceKind::Custom`], or propagates any link/protocol error
/// from the chosen driver's connect sequence.
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn connect_device_with_options(
    kind: DeviceKind,
    conn_type: ConnectionType,
    address: DeviceAddress,
    options: ConnectOptions,
) -> Result<ConnectedDriver, DeviceError> {
    tracing::info!(
        address = %address.display_name(),
        kind = %kind,
        ?conn_type,
        use_gps = options.use_gps,
        "Connecting detector"
    );
    match kind {
        DeviceKind::Mock => Ok(connect_mock(address, conn_type)),
        DeviceKind::DetectiveX => connect_detective_x(&address, conn_type, options.use_gps).await,
        DeviceKind::Identifinder400 => connect_identifinder(&address, conn_type).await,
        DeviceKind::Raysid => connect_raysid(&address, conn_type).await,
        DeviceKind::Radiacode => connect_radiacode(&address, conn_type).await,
        DeviceKind::DigiBase => connect_digibase(&address, conn_type, &options).await,
        DeviceKind::DigiDart => connect_digidart(&address, conn_type).await,
        DeviceKind::Custom(name) => {
            let Some(factory) = match_driver_to_str(&name) else {
                return Err(DeviceError::NotSupported("unknown device type"));
            };
            factory(address, conn_type)
        }
    }
}

fn connect_mock(address: DeviceAddress, conn_type: ConnectionType) -> ConnectedDriver {
    let link = match conn_type {
        ConnectionType::Usb => MockLink::usb_mock("USB:MOCK"),
        ConnectionType::Ble => MockLink::ble_mock("BLE:MOCK"),
        ConnectionType::Network => MockLink::new("NET:MOCK", ReconnectPolicy::network_default()),
        ConnectionType::Serial => MockLink::new("SER:MOCK", ReconnectPolicy::never()),
    };
    let driver = MockDevice::new(address, conn_type);
    ConnectedDriver {
        driver: Box::new(driver),
        link: Box::new(link),
    }
}

#[cfg_attr(coverage_nightly, coverage(off))]
async fn connect_detective_x(
    address: &DeviceAddress,
    conn_type: ConnectionType,
    use_gps: bool,
) -> Result<ConnectedDriver, DeviceError> {
    match conn_type {
        ConnectionType::Network => {
            let addr_str = address_string(address);
            let driver = detective_x::connect_network(&addr_str, use_gps).await?;
            let link = Arc::clone(driver.link());
            Ok(ConnectedDriver {
                driver: Box::new(driver),
                link: Box::new(link),
            })
        }
        ConnectionType::Usb => {
            let (product_id, serial) = usb_product_and_serial(address);
            let driver = detective_x::open_usb(product_id, serial, use_gps).await?;
            let link = Arc::clone(driver.link());
            Ok(ConnectedDriver {
                driver: Box::new(driver),
                link: Box::new(link),
            })
        }
        ConnectionType::Ble | ConnectionType::Serial => Err(DeviceError::NotSupported(
            "Detective X requires Network or USB connection",
        )),
    }
}

#[cfg_attr(coverage_nightly, coverage(off))]
async fn connect_identifinder(
    address: &DeviceAddress,
    conn_type: ConnectionType,
) -> Result<ConnectedDriver, DeviceError> {
    if conn_type != ConnectionType::Network {
        return Err(DeviceError::NotSupported(
            "IdentiFINDER R400 requires Network connection",
        ));
    }
    let addr_str = address_string(address);
    let driver = identifinder::connect_network(&addr_str).await?;
    let link = Arc::clone(driver.link());
    Ok(ConnectedDriver {
        driver: Box::new(driver),
        link: Box::new(link),
    })
}

#[cfg_attr(coverage_nightly, coverage(off))]
async fn connect_raysid(
    address: &DeviceAddress,
    conn_type: ConnectionType,
) -> Result<ConnectedDriver, DeviceError> {
    if conn_type != ConnectionType::Ble {
        return Err(DeviceError::NotSupported("RaySID requires BLE connection"));
    }
    let (target_name, target_address) = ble_target(address)?;
    let driver = raysid::connect_ble_with_address(target_name, target_address).await?;
    let link = Arc::clone(driver.link());
    Ok(ConnectedDriver {
        driver: Box::new(driver),
        link: Box::new(link),
    })
}

#[cfg_attr(coverage_nightly, coverage(off))]
async fn connect_digibase(
    address: &DeviceAddress,
    conn_type: ConnectionType,
    options: &ConnectOptions,
) -> Result<ConnectedDriver, DeviceError> {
    match conn_type {
        ConnectionType::Usb => {
            let (product_id, serial) = usb_product_and_serial(address);
            let driver =
                digibase::open_usb(product_id, serial, options.fpga_dir.as_deref()).await?;
            let link = Arc::clone(driver.link());
            Ok(ConnectedDriver {
                driver: Box::new(driver),
                link: Box::new(link),
            })
        }
        ConnectionType::Network => {
            let addr_str = address_string(address);
            let driver = digibase::connect_ethernet(&addr_str).await?;
            let link = Arc::clone(driver.link());
            Ok(ConnectedDriver {
                driver: Box::new(driver),
                link: Box::new(link),
            })
        }
        ConnectionType::Ble | ConnectionType::Serial => Err(DeviceError::NotSupported(
            "digiBASE requires USB or Network (digiBASE-E) connection",
        )),
    }
}

#[cfg_attr(coverage_nightly, coverage(off))]
async fn connect_digidart(
    address: &DeviceAddress,
    conn_type: ConnectionType,
) -> Result<ConnectedDriver, DeviceError> {
    match conn_type {
        ConnectionType::Usb => {
            let (product_id, serial) = usb_product_and_serial(address);
            let driver = digidart::open_usb(product_id, serial).await?;
            let link = Arc::clone(driver.link());
            Ok(ConnectedDriver {
                driver: Box::new(driver),
                link: Box::new(link),
            })
        }
        ConnectionType::Serial => {
            let (port, baud_rate) = match address {
                DeviceAddress::Serial { port, baud_rate } => (port.as_str(), *baud_rate),
                DeviceAddress::Other(port) => (port.as_str(), digidart::DEFAULT_SERIAL_BAUD_RATE),
                DeviceAddress::Usb { .. }
                | DeviceAddress::Ble { .. }
                | DeviceAddress::Network { .. } => {
                    return Err(DeviceError::Protocol(
                        "digiDART Serial connection requires a Serial port address".into(),
                    ));
                }
            };
            let driver = digidart::open_serial(port, baud_rate).await?;
            let link = Arc::clone(driver.link());
            Ok(ConnectedDriver {
                driver: Box::new(driver),
                link: Box::new(link),
            })
        }
        ConnectionType::Ble | ConnectionType::Network => Err(DeviceError::NotSupported(
            "digiDART requires USB or Serial connection",
        )),
    }
}

#[cfg_attr(coverage_nightly, coverage(off))]
async fn connect_radiacode(
    address: &DeviceAddress,
    conn_type: ConnectionType,
) -> Result<ConnectedDriver, DeviceError> {
    match conn_type {
        ConnectionType::Ble => {
            let (target_name, target_address) = ble_target(address)?;
            let driver =
                radiacode::driver::connect_ble_with_address(target_name, target_address).await?;
            let link = Arc::clone(driver.link());
            Ok(ConnectedDriver {
                driver: Box::new(driver),
                link: Box::new(link),
            })
        }
        ConnectionType::Usb => {
            let serial = match address {
                DeviceAddress::Usb { serial, .. } => serial.as_deref(),
                DeviceAddress::Ble { .. }
                | DeviceAddress::Network { .. }
                | DeviceAddress::Serial { .. }
                | DeviceAddress::Other(_) => None,
            };
            let driver = radiacode::open_usb(serial).await?;
            let link = Arc::clone(driver.link());
            Ok(ConnectedDriver {
                driver: Box::new(driver),
                link: Box::new(link),
            })
        }
        ConnectionType::Network => Err(DeviceError::NotSupported("RadiaCode network")),
        ConnectionType::Serial => Err(DeviceError::NotSupported("RadiaCode serial")),
    }
}

fn driver_registry() -> &'static RwLock<HashMap<&'static str, Arc<DriverFactory>>> {
    static REGISTRY: OnceLock<RwLock<HashMap<&'static str, Arc<DriverFactory>>>> = OnceLock::new();
    REGISTRY.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Looks up a registered custom driver factory by exact key.
#[must_use]
pub fn match_driver_to_str(name: &str) -> Option<Arc<DriverFactory>> {
    driver_registry()
        .read()
        .unwrap_or_else(|err| {
            tracing::error!("Driver registry read lock poisoned, recovering");
            err.into_inner()
        })
        .get(name)
        .cloned()
}

/// Registers a custom or test [`DeviceDriver`] factory under `type_key`.
pub fn register_driver<F>(type_key: &'static str, factory: F)
where
    F: Fn(DeviceAddress, ConnectionType) -> Result<ConnectedDriver, DeviceError>
        + Send
        + Sync
        + 'static,
{
    driver_registry()
        .write()
        .unwrap_or_else(|err| {
            tracing::error!("Driver registry write lock poisoned, recovering");
            err.into_inner()
        })
        .insert(type_key, Arc::new(factory));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn connect_device_mock_succeeds_and_unknown_custom_fails() {
        let mock = connect_device(
            DeviceAddress::Other("Mock-1".into()),
            DeviceKind::Mock,
            ConnectionType::Ble,
        )
        .await
        .expect("mock device should connect");
        assert_eq!(mock.driver.info().connection_type, ConnectionType::Ble);

        let err = connect_device(
            DeviceAddress::Other("nope".into()),
            DeviceKind::Custom("unregistered_driver_xyz".into()),
            ConnectionType::Usb,
        )
        .await
        .expect_err("unregistered custom driver should fail");
        assert!(matches!(err, DeviceError::NotSupported(_)));

        let net_rc_err = connect_device(
            DeviceAddress::from_network_str("127.0.0.1"),
            DeviceKind::Radiacode,
            ConnectionType::Network,
        )
        .await
        .expect_err("radiacode over network should fail");
        assert!(matches!(net_rc_err, DeviceError::NotSupported(_)));
    }

    #[tokio::test]
    async fn device_address_handles_ipv6_and_ble_address_and_conn_type_validation() {
        // IPv6 parsing and bracketing
        let bare_v6 = DeviceAddress::from_network_str("::1");
        assert_eq!(address_string(&bare_v6), "[::1]:80");

        let bracketed_v6 = DeviceAddress::from_network_str("http://[2001:db8::1]:8080/api");
        assert_eq!(address_string(&bracketed_v6), "[2001:db8::1]:8080");

        let bracketed_no_port = DeviceAddress::from_network_str("[fe80::1]");
        assert_eq!(address_string(&bracketed_no_port), "[fe80::1]:80");

        // BLE address field
        let ble_with_addr = DeviceAddress::Ble {
            name: "RadiaCode-102".into(),
            address: Some("AA:BB:CC:DD:EE:FF".into()),
        };
        assert_eq!(address_string(&ble_with_addr), "RadiaCode-102");
        assert!(ble_with_addr.display_name().contains("RadiaCode-102"));
        assert!(ble_with_addr.display_name().contains("AA:BB:CC:DD:EE:FF"));

        let ble_addr_only = DeviceAddress::Ble {
            name: String::new(),
            address: Some("11:22:33:44:55:66".into()),
        };
        assert_eq!(address_string(&ble_addr_only), "11:22:33:44:55:66");

        // ConnectionType validation per DeviceKind via connect_device_with_options
        let invalid_cases = [
            (DeviceKind::DetectiveX, ConnectionType::Ble),
            (DeviceKind::DetectiveX, ConnectionType::Serial),
            (DeviceKind::Identifinder400, ConnectionType::Ble),
            (DeviceKind::Identifinder400, ConnectionType::Serial),
            (DeviceKind::Raysid, ConnectionType::Network),
            (DeviceKind::Raysid, ConnectionType::Serial),
            (DeviceKind::DigiBase, ConnectionType::Ble),
            (DeviceKind::DigiBase, ConnectionType::Serial),
            (DeviceKind::DigiDart, ConnectionType::Ble),
            (DeviceKind::DigiDart, ConnectionType::Network),
            (DeviceKind::Radiacode, ConnectionType::Network),
            (DeviceKind::Radiacode, ConnectionType::Serial),
        ];
        for (kind, conn) in invalid_cases {
            let err = connect_device_with_options(
                kind.clone(),
                conn,
                DeviceAddress::Other("test".into()),
                ConnectOptions::default(),
            )
            .await
            .expect_err("expected connection with unsupported ConnectionType to fail");
            assert!(
                matches!(err, DeviceError::NotSupported(_)),
                "expected NotSupported for {kind:?} over {conn:?}, got {err:?}"
            );
        }

        // Valid Mock with explicit ConnectOptions
        let mock = connect_device_with_options(
            DeviceKind::Mock,
            ConnectionType::Network,
            DeviceAddress::from_network_str("[::1]:9000"),
            ConnectOptions {
                use_gps: true,
                fpga_dir: None,
            },
        )
        .await
        .expect("mock with ConnectOptions should succeed");
        assert_eq!(mock.driver.info().connection_type, ConnectionType::Network);
    }

    #[test]
    fn device_kind_display_formats_canonical_keys() {
        assert_eq!(DeviceKind::DetectiveX.to_string(), "detective_x");
        assert_eq!(DeviceKind::Identifinder400.to_string(), "identifinder_400");
        assert_eq!(DeviceKind::Raysid.to_string(), "raysid");
        assert_eq!(DeviceKind::Radiacode.to_string(), "radiacode");
        assert_eq!(DeviceKind::DigiBase.to_string(), "digibase");
        assert_eq!(DeviceKind::DigiDart.to_string(), "digidart");
        assert_eq!(DeviceKind::Mock.to_string(), "mock");
        assert_eq!(DeviceKind::Custom("acme".into()).to_string(), "acme");
    }

    #[test]
    fn device_kind_from_name_maps_all_known_detectors_case_insensitively() {
        let cases = [
            ("mock", DeviceKind::Mock),
            ("MOCK", DeviceKind::Mock),
            ("Detective-X 123", DeviceKind::DetectiveX),
            ("identiFINDER R400", DeviceKind::Identifinder400),
            ("r400-lab", DeviceKind::Identifinder400),
            ("RaySID-10", DeviceKind::Raysid),
            ("RadiaCode-102", DeviceKind::Radiacode),
            ("digiBASE-RH", DeviceKind::DigiBase),
            ("digiDART", DeviceKind::DigiDart),
            ("CustomSensor", DeviceKind::Custom("CustomSensor".into())),
        ];

        for (input, expected) in cases {
            assert_eq!(
                DeviceKind::from_name(input),
                expected,
                "failed for input {input:?}"
            );
        }
    }

    #[tokio::test]
    async fn device_kind_rc_short_names_mock_link_policy_and_empty_ble_target_rejected() {
        assert_eq!(
            DeviceKind::from_name("RC-103-001234"),
            DeviceKind::Radiacode
        );
        assert_eq!(
            DeviceKind::from_name("RC-110-000042"),
            DeviceKind::Radiacode
        );
        assert_eq!(
            DeviceKind::from_name("RC-410-000400"),
            DeviceKind::Radiacode
        );

        let ble_mock = connect_device(
            DeviceAddress::Ble {
                name: "Mock-BLE".into(),
                address: None,
            },
            DeviceKind::Mock,
            ConnectionType::Ble,
        )
        .await
        .unwrap();
        assert!(
            ble_mock.link.reconnect_policy().is_reconnectable(),
            "BLE MockLink must use a reconnectable BLE policy"
        );

        let empty_ble = DeviceAddress::Ble {
            name: "   ".into(),
            address: Some(String::new()),
        };
        let rc_err = connect_device(
            empty_ble.clone(),
            DeviceKind::Radiacode,
            ConnectionType::Ble,
        )
        .await
        .expect_err("empty BLE target must be rejected before scanning");
        assert!(matches!(rc_err, DeviceError::Protocol(_)));

        let raysid_err = connect_device(empty_ble, DeviceKind::Raysid, ConnectionType::Ble)
            .await
            .expect_err("empty BLE target must be rejected for RaySID");
        assert!(matches!(raysid_err, DeviceError::Protocol(_)));
    }

    #[tokio::test]
    async fn register_driver_resolves_custom_kind_and_formats_debug() {
        register_driver("CustomTestDriver", |address, conn_type| {
            Ok(ConnectedDriver {
                driver: Box::new(MockDevice::new(address, conn_type)),
                link: Box::new(MockLink::usb_mock("CUSTOM:TEST")),
            })
        });

        let connected = connect_device(
            DeviceAddress::Other("custom-unit".into()),
            DeviceKind::Custom("CustomTestDriver".into()),
            ConnectionType::Usb,
        )
        .await
        .expect("registered custom driver should connect");
        let debug_str = format!("{connected:?}");
        assert!(debug_str.contains("ConnectedDriver"));
        assert!(debug_str.contains("CUSTOM:TEST"));
    }
}
