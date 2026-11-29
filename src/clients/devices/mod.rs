//! Concrete detector client implementations and modern driver factory.

pub mod detective_x;
pub mod digibase;
pub mod digidart;
pub mod identifinder;
pub mod radiacode;
pub mod raysid;

use std::collections::HashMap;
use std::sync::{Arc, OnceLock, RwLock};

use crate::clients::device_wrapper_base::{ConnectionType, DeviceAddress};
use crate::clients::driver::{DeviceDriver, DeviceError};
use crate::clients::link::{BleLink, DeviceLink, MockLink, UsbLink};
use crate::clients::mock_client::MockDevice;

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

/// Look up a registered custom driver factory by exact key or case-insensitive substring.
#[must_use]
pub fn match_driver_to_str(name: &str) -> Option<Arc<DriverFactory>> {
    let reg = driver_registry().read().unwrap();
    if let Some(f) = reg.get(name) {
        return Some(Arc::clone(f));
    }
    let lower = name.to_ascii_lowercase();
    for (k, f) in reg.iter() {
        if lower.contains(&k.to_ascii_lowercase()) {
            return Some(Arc::clone(f));
        }
    }
    drop(reg);
    None
}

fn address_string(address: &DeviceAddress) -> String {
    match address {
        DeviceAddress::Network { host, port } => format!("{host}:{port}"),
        DeviceAddress::Ble { name } => name.clone(),
        DeviceAddress::Usb { serial, .. } => serial.clone().unwrap_or_default(),
        DeviceAddress::Other(s) => s.clone(),
    }
}

/// Connect to a detector (real hardware or mock) and return a `(DeviceDriver, DeviceLink)` pair
/// ready for `DeviceRunner::spawn`.
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn connect_device(
    address: DeviceAddress,
    device_type: &str,
    conn_type: ConnectionType,
) -> Result<ConnectedDriver, DeviceError> {
    if let Some(factory) = match_driver_to_str(device_type) {
        return factory(address, conn_type);
    }

    let lower = device_type.to_ascii_lowercase();
    if lower.contains("mock") {
        let link = MockLink::usb_mock("MOCK");
        let driver = MockDevice::new(address, conn_type);
        return Ok(ConnectedDriver {
            driver: Box::new(driver),
            link: Box::new(link),
        });
    }

    if lower.contains("detective") {
        let addr_str = address_string(&address);
        let base_url = detective_x::normalize_base_url(&addr_str);
        let link = detective_x::HttpLink::new(&base_url);
        let driver = detective_x::connect_network(&addr_str, false).await?;
        return Ok(ConnectedDriver {
            driver: Box::new(driver),
            link: Box::new(link),
        });
    }

    if lower.contains("identifinder") || lower.contains("r400") {
        let addr_str = address_string(&address);
        let base_url = detective_x::normalize_base_url(&addr_str);
        let link = detective_x::HttpLink::new(&base_url);
        let driver = identifinder::connect_network(&addr_str).await?;
        return Ok(ConnectedDriver {
            driver: Box::new(driver),
            link: Box::new(link),
        });
    }

    if lower.contains("raysid") {
        let target = address_string(&address);
        let link = Arc::new(BleLink::with_default_policy(
            &target,
            raysid::TX_UUID,
            raysid::RX_UUID,
        ));
        link.connect().await?;
        let link: Arc<dyn DeviceLink> = link;
        let driver = raysid::RaysidDriver::new(Arc::clone(&link), target);
        return Ok(ConnectedDriver {
            driver: Box::new(driver),
            link: Box::new(link),
        });
    }

    if lower.contains("radiacode") {
        return connect_radiacode(address, conn_type).await;
    }

    if lower.contains("digibase") {
        let (product_id, serial) = match &address {
            DeviceAddress::Usb {
                product_id, serial, ..
            } => (*product_id, serial.as_deref()),
            _ => (0x0013, None),
        };
        let (out_ep, in_ep) = if product_id == digibase::PRODUCT_ID_RH {
            (digibase::RH_OUT_ENDPOINT, digibase::RH_IN_ENDPOINT)
        } else {
            (digibase::STD_OUT_ENDPOINT, digibase::STD_IN_ENDPOINT)
        };
        let link: Arc<dyn DeviceLink> = Arc::new(
            UsbLink::open(digibase::VENDOR_ID, product_id, serial, 0, in_ep, out_ep).await?,
        );
        let name = serial.map_or_else(|| "digiBase".to_string(), |s| format!("digiBase-{s}"));
        let driver = digibase::DigiBaseDriver::new(Arc::clone(&link), name);
        driver.on_reconnect().await?;
        return Ok(ConnectedDriver {
            driver: Box::new(driver),
            link: Box::new(link),
        });
    }

    if lower.contains("digidart") {
        let serial = match &address {
            DeviceAddress::Usb { serial, .. } => serial.as_deref(),
            _ => None,
        };
        let link: Arc<dyn DeviceLink> = Arc::new(
            UsbLink::open(
                digidart::VENDOR_ID,
                digidart::PRODUCT_ID,
                serial,
                0,
                digidart::EP_IN,
                digidart::EP_OUT,
            )
            .await?,
        );
        let name = serial.map_or_else(|| "digiDART".to_string(), |s| format!("digiDART-{s}"));
        let driver = digidart::DigiDartDriver::new(Arc::clone(&link), name);
        driver.on_reconnect().await?;
        return Ok(ConnectedDriver {
            driver: Box::new(driver),
            link: Box::new(link),
        });
    }

    Err(DeviceError::NotSupported("unknown device type"))
}

#[cfg_attr(coverage_nightly, coverage(off))]
async fn connect_radiacode(
    address: DeviceAddress,
    conn_type: ConnectionType,
) -> Result<ConnectedDriver, DeviceError> {
    match conn_type {
        ConnectionType::Ble => {
            let target = address_string(&address);
            let link = Arc::new(BleLink::with_default_policy(
                &target,
                radiacode::BLE_WRITE_UUID,
                radiacode::BLE_NOTIFY_UUID,
            ));
            link.connect().await?;
            let link: Arc<dyn DeviceLink> = link;
            let driver = radiacode::RadiacodeDriver::new(Arc::clone(&link), target);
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
            let link: Arc<dyn DeviceLink> = Arc::new(
                UsbLink::open(
                    radiacode::VENDOR_ID,
                    radiacode::PRODUCT_ID,
                    serial,
                    radiacode::USB_INTERFACE,
                    radiacode::USB_IN_ENDPOINT,
                    radiacode::USB_OUT_ENDPOINT,
                )
                .await?,
            );
            let name = serial.map_or_else(
                || "RadiaCode USB".to_string(),
                |s| format!("RadiaCode ({s})"),
            );
            let driver = radiacode::RadiacodeDriver::new(Arc::clone(&link), name);
            driver.on_reconnect().await?;
            Ok(ConnectedDriver {
                driver: Box::new(driver),
                link: Box::new(link),
            })
        }
        ConnectionType::Network => Err(DeviceError::NotSupported("RadiaCode network")),
    }
}
