//! ORTEC/AMETEK `digiBase` and `digiBase-RH` USB radiation detector client.

pub mod driver;
pub mod protocol;
#[cfg(test)]
mod tests;

use std::sync::Arc;

pub use driver::DigiBaseDriver;
#[allow(unused_imports)]
pub use protocol::{
    ExtGateMode, PRODUCT_ID_RH, PRODUCT_ID_STD, RH_IN_ENDPOINT, RH_OUT_ENDPOINT, STD_IN_ENDPOINT,
    STD_OUT_ENDPOINT, StatusRegister, VENDOR_ID,
};

use crate::driver::{DeviceDriver, DeviceError};
use crate::link::{DeviceLink, UsbLink};

/// Constructs a [`DigiBaseDriver`] backed by an existing [`DeviceLink`] (such as [`MockLink`](crate::link::MockLink)).
#[must_use]
pub fn from_link(link: Arc<dyn DeviceLink>, name: impl Into<String>) -> DigiBaseDriver {
    DigiBaseDriver::new(link, name)
}

/// Connects to an ORTEC `digiBase` or `digiBase-RH` over USB and initializes acquisition.
///
/// # Errors
///
/// Returns [`DeviceError`] if opening the USB bulk endpoints fails or the initial
/// status read / spectrum clear / start sequence fails.
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn open_usb(
    product_id: u16,
    serial: Option<&str>,
) -> Result<DigiBaseDriver, DeviceError> {
    let (out_ep, in_ep) = if product_id == PRODUCT_ID_RH {
        (RH_OUT_ENDPOINT, RH_IN_ENDPOINT)
    } else {
        (STD_OUT_ENDPOINT, STD_IN_ENDPOINT)
    };

    let link = UsbLink::open(VENDOR_ID, product_id, serial, 0, in_ep, out_ep).await?;
    let name = serial.map_or_else(|| "digiBase".to_string(), |s| format!("digiBase-{s}"));
    let driver = DigiBaseDriver::new(Arc::new(link), name);
    driver.on_reconnect().await?;
    Ok(driver)
}

#[cfg(test)]
mod mod_tests {
    use super::*;
    use crate::link::MockLink;

    #[test]
    fn test_digibase_from_link() {
        let link = Arc::new(MockLink::usb_mock("USB:digiBase"));
        let drv = from_link(link, "digiBase-test");
        assert_eq!(drv.info().name, "digiBase-test");
    }
}
