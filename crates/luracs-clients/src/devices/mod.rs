//! Concrete detector client implementations and modern driver factory.

pub mod detective_x;
pub mod digibase;
pub mod digidart;
pub mod identifinder;
pub mod radiacode;
pub mod raysid;

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, OnceLock, RwLock};

use crate::device_wrapper_base::{ConnectionType, DeviceAddress};
use crate::driver::{DeviceDriver, DeviceError};
use crate::link::{DeviceLink, MockLink};
use crate::mock_client::MockDevice;

/// Supported detector hardware kinds (plus `Custom` for test/plugin drivers).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceKind {
    DetectiveX,
    Identifinder400,
    Raysid,
    Radiacode,
    DigiBase,
    DigiDart,
    Mock,
    Custom(String),
}

impl DeviceKind {
    /// Parse a CLI or BLE-advertised device name into a `DeviceKind`.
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
        } else if lower.contains("radiacode") {
            Self::Radiacode
        } else if lower.contains("digibase") {
            Self::DigiBase
        } else if lower.contains("digidart") {
            Self::DigiDart
        } else {
            Self::Custom(name.to_string())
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
            Self::Custom(s) => f.write_str(s),
        }
    }
}

/// A connected `DeviceDriver` paired with its `DeviceLink` for supervision by `DeviceRunner`.
pub struct ConnectedDriver {
    pub driver: Box<dyn DeviceDriver>,
    pub link: Box<dyn DeviceLink>,
}

type DriverFactory = dyn Fn(DeviceAddress, ConnectionType) -> Result<ConnectedDriver, DeviceError>
    + Send
    + Sync
    + 'static;

fn driver_registry() -> &'static RwLock<HashMap<&'static str, Arc<DriverFactory>>> {
    static REGISTRY: OnceLock<RwLock<HashMap<&'static str, Arc<DriverFactory>>>> = OnceLock::new();
    REGISTRY.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Register a custom or test `DeviceDriver` factory under `type_key`.
pub fn register_driver<F>(type_key: &'static str, factory: F)
where
    F: Fn(DeviceAddress, ConnectionType) -> Result<ConnectedDriver, DeviceError>
        + Send
        + Sync
        + 'static,
{
    driver_registry()
        .write()
        .unwrap()
        .insert(type_key, Arc::new(factory));
}

/// Look up a registered custom driver factory by exact key.
#[must_use]
pub fn match_driver_to_str(name: &str) -> Option<Arc<DriverFactory>> {
    driver_registry().read().unwrap().get(name).cloned()
}

fn address_string(address: &DeviceAddress) -> String {
    match address {
        DeviceAddress::Network { host, port } => format!("{host}:{port}"),
        DeviceAddress::Ble { name } => name.clone(),
        DeviceAddress::Usb { serial, .. } => serial.clone().unwrap_or_default(),
        DeviceAddress::Other(s) => s.clone(),
    }
}

/// Connect to a detector (real hardware, mock, or registered custom driver) and return a
/// `(DeviceDriver, DeviceLink)` pair ready for `DeviceRunner::spawn`.
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn connect_device(
    address: DeviceAddress,
    kind: DeviceKind,
    conn_type: ConnectionType,
) -> Result<ConnectedDriver, DeviceError> {
    tracing::info!(
        address = %address.display_name(),
        kind = %kind,
        ?conn_type,
        "Connecting detector"
    );
    match kind {
        DeviceKind::Mock => {
            let link = MockLink::usb_mock("MOCK");
            let driver = MockDevice::new(address, conn_type);
            Ok(ConnectedDriver {
                driver: Box::new(driver),
                link: Box::new(link),
            })
        }
        DeviceKind::DetectiveX => {
            let addr_str = address_string(&address);
            let base_url = detective_x::normalize_base_url(&addr_str);
            let link = detective_x::HttpLink::new(&base_url);
            let driver = detective_x::connect_network(&addr_str, false).await?;
            Ok(ConnectedDriver {
                driver: Box::new(driver),
                link: Box::new(link),
            })
        }
        DeviceKind::Identifinder400 => {
            let addr_str = address_string(&address);
            let base_url = detective_x::normalize_base_url(&addr_str);
            let link = detective_x::HttpLink::new(&base_url);
            let driver = identifinder::connect_network(&addr_str).await?;
            Ok(ConnectedDriver {
                driver: Box::new(driver),
                link: Box::new(link),
            })
        }
        DeviceKind::Raysid => {
            let target = address_string(&address);
            let driver = raysid::connect_ble(&target).await?;
            let link = Arc::clone(driver.link());
            Ok(ConnectedDriver {
                driver: Box::new(driver),
                link: Box::new(link),
            })
        }
        DeviceKind::Radiacode => connect_radiacode(address, conn_type).await,
        DeviceKind::DigiBase => {
            let (product_id, serial) = match &address {
                DeviceAddress::Usb {
                    product_id, serial, ..
                } => (*product_id, serial.as_deref()),
                _ => (digibase::PRODUCT_ID_STD, None),
            };
            let driver = digibase::open_usb(product_id, serial).await?;
            let link = Arc::clone(driver.link());
            Ok(ConnectedDriver {
                driver: Box::new(driver),
                link: Box::new(link),
            })
        }
        DeviceKind::DigiDart => {
            let serial = match &address {
                DeviceAddress::Usb { serial, .. } => serial.as_deref(),
                _ => None,
            };
            let driver = digidart::open_usb(serial).await?;
            let link = Arc::clone(driver.link());
            Ok(ConnectedDriver {
                driver: Box::new(driver),
                link: Box::new(link),
            })
        }
        DeviceKind::Custom(name) => {
            let Some(factory) = match_driver_to_str(&name) else {
                return Err(DeviceError::NotSupported("unknown device type"));
            };
            factory(address, conn_type)
        }
    }
}

#[cfg_attr(coverage_nightly, coverage(off))]
async fn connect_radiacode(
    address: DeviceAddress,
    conn_type: ConnectionType,
) -> Result<ConnectedDriver, DeviceError> {
    match conn_type {
        ConnectionType::Ble => {
            let target = address_string(&address);
            let driver = radiacode::connect_ble(&target).await?;
            let link = Arc::clone(driver.link());
            Ok(ConnectedDriver {
                driver: Box::new(driver),
                link: Box::new(link),
            })
        }
        ConnectionType::Usb => {
            let serial = match &address {
                DeviceAddress::Usb { serial, .. } => serial.as_deref(),
                _ => None,
            };
            let driver = radiacode::open_usb(serial).await?;
            let link = Arc::clone(driver.link());
            Ok(ConnectedDriver {
                driver: Box::new(driver),
                link: Box::new(link),
            })
        }
        ConnectionType::Network => Err(DeviceError::NotSupported("RadiaCode network")),
    }
}
