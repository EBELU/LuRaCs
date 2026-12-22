//! ORTEC `digiDART` and `digiDART-LF` USB and desktop RS-232 serial detector client.

pub mod driver;
#[cfg(test)]
mod tests;

pub use driver::DigiDartDriver;

use digidart::Transport as _;

use crate::device_wrapper_base::ConnectionType;
use crate::devices::ortec_common::{map_digidart_error, usb_hardware_serial};
use crate::driver::{DeviceDriver as _, DeviceError};
use crate::link::LinkError;

/// ORTEC USB Vendor ID (`0x0A2D`).
pub const VENDOR_ID: u16 = digidart::ORTEC_VID;
/// USB Product ID for classic ORTEC `digiDART` (`0x0005`).
pub const PRODUCT_ID: u16 = digidart::DIGIDART_PID;
/// USB Product ID for ORTEC `digiDART-LF` (`0x0021`).
pub const PRODUCT_ID_LF: u16 = digidart::DIGIDART_LF_PID;
/// Default RS-232 baud rate for ORTEC `digiDART` (`38400` 8N1).
pub const DEFAULT_SERIAL_BAUD_RATE: u32 = 38_400;

/// Connects to an ORTEC `digiDART` (`0x0005`) or `digiDART-LF` (`0x0021`) over USB.
///
/// If `product_id == 0`, attempts classic `digiDART` (`0x0005`) first and falls back to
/// `digiDART-LF` (`0x0021`) on [`LinkError::NotFound`]. Uses the shared USB opener in [`crate::link::usb`]
/// so both desktop and Android USB FD opening work identically. Attaches non-destructively
/// without wiping an active spectrum.
///
/// # Errors
///
/// Returns [`DeviceError`] if the product ID is unsupported, opening the USB device fails,
/// or initial non-destructive synchronization fails.
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn open_usb(
    product_id: u16,
    serial: Option<&str>,
) -> Result<DigiDartDriver, DeviceError> {
    if product_id == 0 {
        return match open_usb_pid(PRODUCT_ID, digidart::DigiDartModel::DigiDart, serial).await {
            Err(DeviceError::Link(LinkError::NotFound(_))) => {
                open_usb_pid(PRODUCT_ID_LF, digidart::DigiDartModel::DigiDartLf, serial).await
            }
            other => other,
        };
    }

    let model = match product_id {
        PRODUCT_ID => digidart::DigiDartModel::DigiDart,
        PRODUCT_ID_LF => digidart::DigiDartModel::DigiDartLf,
        other => {
            return Err(DeviceError::Protocol(format!(
                "unsupported digiDART USB product ID 0x{other:04x}"
            )));
        }
    };
    open_usb_pid(product_id, model, serial).await
}

#[cfg_attr(coverage_nightly, coverage(off))]
async fn open_usb_pid(
    product_id: u16,
    model: digidart::DigiDartModel,
    serial: Option<&str>,
) -> Result<DigiDartDriver, DeviceError> {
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
    let transport = digidart::UsbTransport::from_device(
        device,
        model,
        hw_serial.map(str::to_owned),
        digidart::UsbConfig::default(),
        close_guard,
    )
    .await
    .map_err(map_digidart_error)?;

    let model_label = match model {
        digidart::DigiDartModel::DigiDart => "digiDART",
        digidart::DigiDartModel::DigiDartLf => "digiDART-LF",
    };
    let effective_serial = hw_serial.or_else(|| transport.transport_serial_number());
    let name = effective_serial.map_or_else(
        || model_label.to_owned(),
        |serial_str| format!("{model_label}-{serial_str}"),
    );

    let driver = DigiDartDriver::from_transport(transport, name, link_name, ConnectionType::Usb);
    driver.on_reconnect().await?;
    Ok(driver)
}

/// Connects to an ORTEC `digiDART` over desktop RS-232 serial (`tokio-serial`, 8N1).
///
/// Defaults to [`DEFAULT_SERIAL_BAUD_RATE`] (`38400`) when `baud_rate == 0`. Attaches
/// non-destructively without clearing an active spectrum. Returns [`DeviceError::NotSupported`]
/// on Android where direct RS-232 serial ports are unavailable.
///
/// # Errors
///
/// Returns [`DeviceError::NotSupported`] on Android, [`DeviceError::Protocol`] if `port` is
/// empty, or propagates any serial transport / protocol failure.
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn open_serial(port: &str, baud_rate: u32) -> Result<DigiDartDriver, DeviceError> {
    #[cfg(target_os = "android")]
    {
        let _ = (port, baud_rate);
        std::future::ready(Err(DeviceError::NotSupported(
            "RS-232 serial is not supported on Android",
        )))
        .await
    }

    #[cfg(not(target_os = "android"))]
    {
        let port_trimmed = port.trim();
        if port_trimmed.is_empty() {
            return Err(DeviceError::Protocol(
                "digiDART serial port path is empty".into(),
            ));
        }
        let effective_baud = if baud_rate == 0 {
            DEFAULT_SERIAL_BAUD_RATE
        } else {
            baud_rate
        };
        let config = digidart::SerialConfig {
            baud_rate: effective_baud,
            ..digidart::SerialConfig::default()
        };
        let transport =
            digidart::SerialTransport::open(port_trimmed, config).map_err(map_digidart_error)?;
        let name = format!("digiDART-{port_trimmed}");
        let link_name = format!("SER:{port_trimmed}@{effective_baud}");
        let driver =
            DigiDartDriver::from_transport(transport, name, link_name, ConnectionType::Serial);
        driver.on_reconnect().await?;
        Ok(driver)
    }
}
