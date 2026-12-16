//! `RaySID` BLE gamma spectrometer client.

pub mod driver;
pub mod protocol;
#[cfg(test)]
mod tests;

use std::sync::Arc;

pub use driver::RaysidDriver;
#[allow(unused_imports)]
pub use protocol::{EnergyRange, NUM_CHANNELS, RX_UUID, SERVICE_UUID, TX_UUID};

use crate::driver::{DeviceDriver, DeviceError};
use crate::link::{BleLink, DeviceLink};

/// Creates a [`RaysidDriver`] configured for Bluetooth Low Energy using
/// [`ReconnectPolicy::ble_default`](crate::link::ReconnectPolicy::ble_default)
/// without connecting immediately.
#[must_use]
pub fn open_ble(target_name: impl Into<String>) -> RaysidDriver {
    let name = target_name.into();
    let link = Arc::new(BleLink::with_default_policy(&name, TX_UUID, RX_UUID));
    RaysidDriver::new(link, name)
}

/// Connects to a `RaySID` detector over Bluetooth Low Energy and starts
/// background RX/keepalive workers.
///
/// # Errors
///
/// Returns [`DeviceError`] if BLE discovery or connection fails.
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn connect_ble(target_name: impl Into<String>) -> Result<RaysidDriver, DeviceError> {
    connect_ble_with_address(target_name, None).await
}

/// Connects to a `RaySID` detector over Bluetooth Low Energy with an optional
/// BLE address for peripheral disambiguation.
///
/// # Errors
///
/// Returns [`DeviceError`] if BLE discovery or connection fails.
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn connect_ble_with_address(
    target_name: impl Into<String>,
    target_address: Option<String>,
) -> Result<RaysidDriver, DeviceError> {
    let name = target_name.into();
    let driver_name = if name.is_empty() {
        target_address.clone().unwrap_or_default()
    } else {
        name.clone()
    };
    let link = Arc::new(
        BleLink::with_default_policy(&name, TX_UUID, RX_UUID).with_target_address(target_address),
    );
    link.connect().await?;
    let driver = RaysidDriver::new(link, driver_name);
    driver.on_reconnect().await?;
    Ok(driver)
}

/// Constructs a [`RaysidDriver`] from an existing [`DeviceLink`] (such as
/// [`MockLink`](crate::link::MockLink)).
#[must_use]
pub fn from_link(link: Arc<dyn DeviceLink>, name: impl Into<String>) -> RaysidDriver {
    RaysidDriver::new(link, name)
}

#[cfg(test)]
mod mod_tests {
    use super::*;
    use crate::link::MockLink;

    #[test]
    fn test_raysid_from_link_and_open_ble() {
        let link = Arc::new(MockLink::ble_mock("BLE:RaySID"));
        let drv = from_link(link, "RaySID-test");
        assert_eq!(drv.info().name, "RaySID-test");

        let ble_drv = open_ble("RaySID-1");
        assert_eq!(ble_drv.info().name, "RaySID-1");
    }
}
