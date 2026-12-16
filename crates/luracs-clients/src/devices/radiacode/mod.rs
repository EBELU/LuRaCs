//! `RadiaCode` radiation detector client (101 / 102 / 103).
//!
//! Provides native async USB and BLE connectivity, protocol framing,
//! spectrum decompression, and fault-isolated driver execution.

pub mod driver;
pub mod protocol;
#[cfg(test)]
mod tests;

use std::sync::Arc;

pub use driver::RadiacodeDriver;
#[allow(unused_imports)]
pub use protocol::{
    BLE_NOTIFY_UUID, BLE_WRITE_UUID, Command, DecodedSpectrum, PRODUCT_ID, USB_IN_ENDPOINT,
    USB_INTERFACE, USB_OUT_ENDPOINT, VENDOR_ID, VirtualString,
};

use crate::driver::{DeviceDriver, DeviceError};
use crate::link::{BleLink, DeviceLink, UsbLink};

/// Connects to a `RadiaCode` device over native async USB and performs the
/// initial handshake and clock sync.
///
/// # Errors
///
/// Returns [`DeviceError`] if opening the USB device fails or the initial
/// protocol handshake fails.
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn open_usb(serial: Option<&str>) -> Result<RadiacodeDriver, DeviceError> {
    let link = UsbLink::open(
        VENDOR_ID,
        PRODUCT_ID,
        serial,
        USB_INTERFACE,
        USB_IN_ENDPOINT,
        USB_OUT_ENDPOINT,
    )
    .await?;

    let name = serial.map_or_else(
        || "RadiaCode USB".to_string(),
        |s| format!("RadiaCode ({s})"),
    );
    let driver = RadiacodeDriver::new(Arc::new(link), name);
    driver.on_reconnect().await?;
    Ok(driver)
}

/// Creates a [`RadiacodeDriver`] configured for BLE communication without
/// connecting immediately.
///
/// Connection and reconnection backoff are managed by the underlying [`BleLink`].
#[must_use]
pub fn open_ble(target_name: impl Into<String>) -> RadiacodeDriver {
    let name_str = target_name.into();
    let link = BleLink::with_default_policy(&name_str, BLE_WRITE_UUID, BLE_NOTIFY_UUID);
    RadiacodeDriver::new(Arc::new(link), name_str)
}

/// Connects to a `RadiaCode` detector over Bluetooth Low Energy and performs
/// the initial handshake and clock sync.
///
/// # Errors
///
/// Returns [`DeviceError`] if BLE discovery/connection or the initial protocol
/// handshake fails.
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn connect_ble(target_name: impl Into<String>) -> Result<RadiacodeDriver, DeviceError> {
    let name_str = target_name.into();
    let link = Arc::new(BleLink::with_default_policy(
        &name_str,
        BLE_WRITE_UUID,
        BLE_NOTIFY_UUID,
    ));
    link.connect().await?;
    let driver = RadiacodeDriver::new(link, name_str);
    driver.on_reconnect().await?;
    Ok(driver)
}

/// Constructs a [`RadiacodeDriver`] from an existing [`DeviceLink`] (such as
/// [`MockLink`](crate::link::MockLink)).
#[must_use]
pub fn from_link(link: Arc<dyn DeviceLink>, name: impl Into<String>) -> RadiacodeDriver {
    RadiacodeDriver::new(link, name)
}

#[cfg(test)]
mod mod_tests {
    use super::*;
    use crate::link::MockLink;

    #[test]
    fn test_radiacode_from_link_and_open_ble() {
        let link = Arc::new(MockLink::usb_mock("USB:RC"));
        let drv = from_link(link, "RC-test");
        assert_eq!(drv.info().name, "RC-test");

        let ble_drv = open_ble("RadiaCode-102");
        assert_eq!(ble_drv.info().name, "RadiaCode-102");
    }
}
