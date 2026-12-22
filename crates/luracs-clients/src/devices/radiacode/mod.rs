//! `RadiaCode` 101/102/103/110 USB and BLE radiation detector client.

pub mod driver;
pub mod protocol;
#[cfg(test)]
mod tests;

use std::sync::Arc;

pub use driver::RadiacodeDriver;
pub use protocol::{
    BLE_NOTIFY_UUID, BLE_WRITE_UUID, Command, DecodedSpectrum, PRODUCT_ID, USB_IN_ENDPOINT,
    USB_INTERFACE, USB_OUT_ENDPOINT, VENDOR_ID, VirtualString,
};

use crate::driver::{DeviceDriver as _, DeviceError};
use crate::link::{BleLink, DeviceLink, UsbLink};

/// Connects to a `RadiaCode` detector over Bluetooth Low Energy and runs the initial handshake.
///
/// # Errors
///
/// Returns [`DeviceError`] if BLE connection or the `SetExchange`/`SetTime` handshake fails.
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn connect_ble<S: Into<String>>(target_name: S) -> Result<RadiacodeDriver, DeviceError> {
    driver::connect_ble_with_address(target_name, None).await
}

/// Constructs a [`RadiacodeDriver`] backed by an existing [`DeviceLink`] (such as [`MockLink`](crate::link::MockLink)).
#[must_use]
pub fn from_link<S: Into<String>>(link: Arc<dyn DeviceLink>, name: S) -> RadiacodeDriver {
    RadiacodeDriver::new(link, name)
}

/// Creates an unconnected [`RadiacodeDriver`] configured with [`BleLink::with_default_policy`].
#[must_use]
pub fn open_ble<S: Into<String>>(target_name: S) -> RadiacodeDriver {
    let name_str = target_name.into();
    let link = BleLink::with_default_policy(&name_str, BLE_WRITE_UUID, BLE_NOTIFY_UUID);
    RadiacodeDriver::new(Arc::new(link), name_str)
}

/// Connects to a `RadiaCode` detector over USB and runs the initial handshake.
///
/// # Errors
///
/// Returns [`DeviceError`] if opening the USB bulk endpoints or running the initial
/// handshake fails.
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
        || "RadiaCode USB".to_owned(),
        |serial_str| format!("RadiaCode ({serial_str})"),
    );
    let driver = RadiacodeDriver::new(Arc::new(link), name);
    driver.on_reconnect().await?;
    Ok(driver)
}

#[cfg(test)]
mod mod_tests {
    use super::*;
    use crate::link::MockLink;

    #[test]
    fn radiacode_from_link_and_open_ble() {
        let link = Arc::new(MockLink::usb_mock("USB:RC"));
        let drv = from_link(link, "RC-test");
        assert_eq!(drv.info().name, "RC-test");

        let ble_drv = open_ble("RadiaCode-102");
        assert_eq!(ble_drv.info().name, "RadiaCode-102");
        assert_eq!(size_of_val(&connect_ble::<&str>), 0);
    }
}
