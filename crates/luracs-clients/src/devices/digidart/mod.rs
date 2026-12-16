//! ORTEC `digiDART` portable USB radiation detector client.

pub mod driver;
pub mod protocol;
#[cfg(test)]
mod tests;

use std::sync::Arc;

pub use driver::DigiDartDriver;
pub use protocol::{EP_IN, EP_OUT, PRODUCT_ID, VENDOR_ID};

use crate::driver::{DeviceDriver, DeviceError};
use crate::link::{DeviceLink, UsbLink};

/// Constructs a [`DigiDartDriver`] backed by an existing [`DeviceLink`] (such as [`MockLink`](crate::link::MockLink)).
#[must_use]
pub fn from_link(link: Arc<dyn DeviceLink>, name: impl Into<String>) -> DigiDartDriver {
    DigiDartDriver::new(link, name)
}

/// Connects to an ORTEC `digiDART` over USB, queries conversion gain, and starts acquisition.
///
/// # Errors
///
/// Returns [`DeviceError`] if opening the USB bulk endpoints fails or the initial
/// conversion-gain query, clear, or start command fails.
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn open_usb(serial: Option<&str>) -> Result<DigiDartDriver, DeviceError> {
    let link = UsbLink::open(VENDOR_ID, PRODUCT_ID, serial, 0, EP_IN, EP_OUT).await?;
    let name = serial.map_or_else(|| "digiDART".to_string(), |s| format!("digiDART-{s}"));
    let driver = DigiDartDriver::new(Arc::new(link), name);
    driver.on_reconnect().await?;
    Ok(driver)
}

#[cfg(test)]
mod mod_tests {
    use super::*;
    use crate::link::MockLink;

    #[test]
    fn test_digidart_from_link() {
        let link = Arc::new(MockLink::usb_mock("USB:digiDART"));
        let drv = from_link(link, "digiDART-test");
        assert_eq!(drv.info().name, "digiDART-test");
    }
}
