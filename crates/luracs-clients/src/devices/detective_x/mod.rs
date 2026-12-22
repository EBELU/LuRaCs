//! ORTEC `Detective-X` (HTTP `/remote/v1/...` + USB `0x003F`) and legacy `Detective`-family
//! USB `HPGe` spectrometer client.

pub mod driver;
#[cfg(test)]
mod tests;

pub use crate::link::http::{HttpLink, normalize_base_url};
pub use driver::DetectiveXDriver;

use crate::devices::ortec_common::{map_detective_x_error, usb_hardware_serial};
use crate::driver::{DeviceDriver as _, DeviceError};
use crate::link::LinkError;

/// Default HTTP TCP port for network `Detective-X` (`80`).
pub const DEFAULT_PORT: u16 = detective_x::DEFAULT_HTTP_PORT;
/// ORTEC USB Vendor ID (`0x0A2D`).
pub const VENDOR_ID: u16 = detective_x::VID_ORTEC;
/// USB Product ID for ORTEC `Detective-X` (`0x003F`).
pub const PRODUCT_ID_DETECTIVE_X: u16 = detective_x::PID_DETECTIVE_X;
/// All 7 supported ORTEC `Detective`-family USB Product IDs (legacy `Detective` family + `Detective-X`).
pub const USB_PRODUCT_IDS: &[u16] = &[
    detective_x::PID_DETECTIVE,
    detective_x::PID_MICRO_DETECTIVE,
    detective_x::PID_DETECTIVE_200,
    detective_x::PID_LDM,
    detective_x::PID_IDM_200,
    detective_x::PID_DETECTIVE_X_BOARD,
    detective_x::PID_DETECTIVE_X,
];

/// Connects non-destructively to an ORTEC `Detective-X` instrument over HTTP (`/remote/v1/...`)
/// and starts acquisition if idle without clearing an active spectrum.
///
/// # Errors
///
/// Returns [`DeviceError`] if the address is invalid, health probing fails, or initial
/// non-destructive start fails.
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn connect_network(
    address: &str,
    use_gps: bool,
) -> Result<DetectiveXDriver, DeviceError> {
    let client = detective_x::DetectiveX::connect_http(address, detective_x::HttpConfig::default())
        .await
        .map_err(map_detective_x_error)?;

    let name = format!("DetectiveX_{address}");
    let driver = DetectiveXDriver::from_client(client, name, use_gps);
    driver.on_reconnect().await?;
    Ok(driver)
}

/// Connects non-destructively to an ORTEC `Detective-X` (`0x003F`) or legacy `Detective`-family
/// USB `HPGe` spectrometer (`0x0010`, `0x001A`, `0x0022`, `0x0023`, `0x0031`, `0x003E`).
///
/// If `product_id == 0`, probes `Detective-X` (`0x003F`) first and falls back across the
/// remaining [`USB_PRODUCT_IDS`] on [`LinkError::NotFound`]. Uses the shared USB opener in
/// [`crate::link::usb`] so both desktop and Android USB FD opening work
/// identically.
///
/// # Errors
///
/// Returns [`DeviceError`] if the product ID is unsupported, opening the USB device fails,
/// or non-destructive initialization fails.
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn open_usb(
    product_id: u16,
    serial: Option<&str>,
    use_gps: bool,
) -> Result<DetectiveXDriver, DeviceError> {
    if product_id == 0 {
        let mut last_not_found = None;
        for &pid in USB_PRODUCT_IDS.iter().rev() {
            match open_usb_pid(pid, serial, use_gps).await {
                Err(DeviceError::Link(LinkError::NotFound(msg))) => {
                    last_not_found = Some(msg);
                }
                other => return other,
            }
        }
        return Err(DeviceError::Link(LinkError::NotFound(
            last_not_found.unwrap_or_else(|| "no ORTEC Detective USB device found".into()),
        )));
    }

    open_usb_pid(product_id, serial, use_gps).await
}

#[cfg_attr(coverage_nightly, coverage(off))]
async fn open_usb_pid(
    product_id: u16,
    serial: Option<&str>,
    use_gps: bool,
) -> Result<DetectiveXDriver, DeviceError> {
    let variant = detective_x::DetectiveUsbVariant::from_pid(product_id).ok_or_else(|| {
        DeviceError::Protocol(format!(
            "unsupported Detective USB product ID 0x{product_id:04x}"
        ))
    })?;

    let link_name = serial.map_or_else(
        || format!("USB:{VENDOR_ID:04x}:{product_id:04x}"),
        |serial_str| format!("USB:{VENDOR_ID:04x}:{product_id:04x}:{serial_str}"),
    );

    let (raw_device, raw_close_guard) =
        crate::link::usb::open_usb_device(VENDOR_ID, product_id, serial, &link_name).await?;
    // Bind `close_guard` before `device` so LIFO drops release `device` first on any early error.
    let close_guard = raw_close_guard;
    let device = raw_device;

    let hw_serial = usb_hardware_serial(serial);
    let transport = detective_x::NusbTransport::from_device(
        device,
        variant,
        hw_serial.map(str::to_owned),
        detective_x::DEFAULT_USB_TIMEOUT,
        close_guard,
    )
    .await
    .map_err(map_detective_x_error)?;

    let usb = detective_x::DetectiveXUsb::connect_transport(transport)
        .await
        .map_err(map_detective_x_error)?;

    let effective_serial = hw_serial.or_else(|| usb.serial_number());
    let name = effective_serial.map_or_else(
        || variant.model_name().to_owned(),
        |serial_str| format!("{}-{serial_str}", variant.model_name()),
    );

    let driver = DetectiveXDriver::from_client_with_link_name(
        detective_x::DetectiveX::from(usb),
        name,
        link_name,
        use_gps,
    );
    driver.on_reconnect().await?;
    Ok(driver)
}

pub(crate) fn map_detective_x_error_to_link(err: detective_x::DetectiveXError) -> LinkError {
    match map_detective_x_error(err) {
        DeviceError::Link(link_err) => link_err,
        other @ (DeviceError::Protocol(_)
        | DeviceError::NotSupported(_)
        | DeviceError::Hardware(_)
        | DeviceError::Uninitialized) => LinkError::Disconnected(other.to_string()),
    }
}
