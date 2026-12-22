//! ORTEC/AMETEK `digiBASE`, `digiBASE-RH` (USB), and `digiBASE-E` (Ethernet) detector client.

pub mod driver;
#[cfg(test)]
mod tests;

use std::path::Path;
use std::time::Duration;

pub use digibase::DiscoveredDevice as DiscoveredDigiBaseE;
pub use driver::DigiBaseDriver;

use crate::devices::ortec_common::{
    map_digibase_error, resolve_digibase_rbf_dir, usb_hardware_serial,
};
use crate::driver::{DeviceDriver as _, DeviceError};
use crate::link::{LinkError, ReconnectPolicy};

/// ORTEC USB Vendor ID (`0x0A2D`).
pub const VENDOR_ID: u16 = digibase::VID_ORTEC;
/// USB Product ID for standard ORTEC `digiBASE` (`0x000F`).
pub const PRODUCT_ID_STD: u16 = digibase::PID_DIGIBASE;
/// USB Product ID for radiation-hardened ORTEC `digiBASE-RH` (`0x001F`).
pub const PRODUCT_ID_RH: u16 = digibase::PID_DIGIBASE_RH;
/// Default TCP control/data port for Ethernet `digiBASE-E` (`41598`).
pub const DEFAULT_ETHERNET_PORT: u16 = digibase::DEFAULT_TCP_PORT;

/// Broadcasts a UDP discovery probe on the local network for Ethernet `digiBASE-E` units.
///
/// # Errors
///
/// Returns [`DeviceError`] if creating, broadcasting, or receiving on the UDP socket fails.
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn discover_ethernet(timeout: Duration) -> Result<Vec<DiscoveredDigiBaseE>, DeviceError> {
    digibase::discover_udp(timeout)
        .await
        .map_err(map_digibase_error)
}

fn strip_ascii_prefix_ignore_case<'input>(input: &'input str, prefix: &str) -> Option<&'input str> {
    let head = input.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        input.get(prefix.len()..)
    } else {
        None
    }
}

/// Parses an address string (`host`, `host:port`, `NET:host:port`, `[ipv6]:port`, or `ipv6`)
/// into a `host:port` TCP target for Ethernet `digiBASE-E`, defaulting to [`DEFAULT_ETHERNET_PORT`].
///
/// # Errors
///
/// Returns [`DeviceError::Protocol`] if the host component is empty.
pub(crate) fn parse_ethernet_target(address: &str) -> Result<String, DeviceError> {
    let mut trimmed = address.trim();
    if let Some(rest) = strip_ascii_prefix_ignore_case(trimmed, "net:") {
        trimmed = rest;
    }
    if let Some(rest) = strip_ascii_prefix_ignore_case(trimmed, "https://") {
        trimmed = rest;
    } else if let Some(rest) = strip_ascii_prefix_ignore_case(trimmed, "http://") {
        trimmed = rest;
    }
    let authority = trimmed
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(trimmed)
        .trim();
    if authority.is_empty() {
        return Err(DeviceError::Protocol(
            "digiBASE-E network address is empty".into(),
        ));
    }

    let (host, port) = authority.strip_prefix('[').map_or_else(
        || {
            if authority.matches(':').count() > 1 {
                (authority, DEFAULT_ETHERNET_PORT)
            } else if let Some((host_part, port_part)) = authority.rsplit_once(':')
                && let Ok(parsed) = port_part.parse::<u16>()
            {
                let port = if parsed == 0 {
                    DEFAULT_ETHERNET_PORT
                } else {
                    parsed
                };
                (host_part, port)
            } else {
                (authority, DEFAULT_ETHERNET_PORT)
            }
        },
        |rest| {
            rest.split_once(']').map_or_else(
                || (rest.trim_end_matches(']'), DEFAULT_ETHERNET_PORT),
                |(host_part, after)| {
                    let parsed = after
                        .strip_prefix(':')
                        .and_then(|port_str| port_str.parse::<u16>().ok())
                        .unwrap_or(DEFAULT_ETHERNET_PORT);
                    let port = if parsed == 0 {
                        DEFAULT_ETHERNET_PORT
                    } else {
                        parsed
                    };
                    (host_part, port)
                },
            )
        },
    );

    if host.is_empty() {
        return Err(DeviceError::Protocol(
            "digiBASE-E network host is empty".into(),
        ));
    }

    if host.contains(':') {
        Ok(format!("[{host}]:{port}"))
    } else {
        Ok(format!("{host}:{port}"))
    }
}

/// Connects to an ORTEC `digiBASE` (`0x000F`) or `digiBASE-RH` (`0x001F`) over USB.
///
/// If `product_id == 0`, probes standard `digiBASE` (`0x000F`) first and falls back to
/// `digiBASE-RH` (`0x001F`) on [`LinkError::NotFound`], preserving `serial` and `fpga_dir`.
/// Uses the shared USB device opener in [`crate::link::usb`] so both desktop (`nusb` bus enumeration) and
/// Android (registered USB FD opener with RAII close guard) work identically. Attaches
/// non-destructively when the volatile SRAM FPGA is already configured; if unconfigured,
/// loads `digiBase.rbf` / `digiBaseRH.rbf` from `fpga_dir` or `LURACS_ORTEC_RBF_DIR` when
/// available, or returns an actionable [`DeviceError::Hardware`] error.
///
/// # Errors
///
/// Returns [`DeviceError`] if the product ID is unsupported, opening the USB device fails,
/// FPGA configuration is missing or fails, or initial status/start fails.
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn open_usb(
    product_id: u16,
    serial: Option<&str>,
    fpga_dir: Option<&Path>,
) -> Result<DigiBaseDriver, DeviceError> {
    if product_id == 0 {
        return match open_usb_pid(
            PRODUCT_ID_STD,
            digibase::DigiBaseUsbVariant::Standard,
            serial,
            fpga_dir,
        )
        .await
        {
            Err(DeviceError::Link(LinkError::NotFound(_))) => {
                open_usb_pid(
                    PRODUCT_ID_RH,
                    digibase::DigiBaseUsbVariant::RadiationHardened,
                    serial,
                    fpga_dir,
                )
                .await
            }
            other => other,
        };
    }

    let variant = digibase::DigiBaseUsbVariant::from_pid(product_id).ok_or_else(|| {
        DeviceError::Protocol(format!(
            "unsupported digiBASE USB product ID 0x{product_id:04x}"
        ))
    })?;
    open_usb_pid(product_id, variant, serial, fpga_dir).await
}

#[cfg_attr(coverage_nightly, coverage(off))]
async fn open_usb_pid(
    product_id: u16,
    variant: digibase::DigiBaseUsbVariant,
    serial: Option<&str>,
    fpga_dir: Option<&Path>,
) -> Result<DigiBaseDriver, DeviceError> {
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
    let transport = digibase::NusbTransport::from_device(
        device,
        variant,
        hw_serial.map(str::to_owned),
        digibase::DEFAULT_USB_TIMEOUT,
        close_guard,
    )
    .await
    .map_err(map_digibase_error)?;

    let fpga_source = resolve_digibase_rbf_dir(fpga_dir).map(digibase::FpgaSource::Directory);
    let usb = digibase::DigiBaseUsb::connect_transport(transport, fpga_source.as_ref())
        .await
        .map_err(map_digibase_error)?;

    let effective_serial = hw_serial.or_else(|| usb.serial_number());
    let name = effective_serial.map_or_else(
        || variant.model_name().to_owned(),
        |serial_str| format!("{}-{serial_str}", variant.model_name()),
    );

    let driver = DigiBaseDriver::from_client(
        digibase::DigiBase::from(usb),
        name,
        link_name,
        ReconnectPolicy::never(),
    );
    driver.on_reconnect().await?;
    Ok(driver)
}

/// Connects non-destructively to an Ethernet ORTEC `digiBASE-E` unit over TCP (`MMCmd`).
///
/// Defaults to TCP port [`DEFAULT_ETHERNET_PORT`] (`41598`) when no port is specified in
/// `address`. Uses [`ReconnectPolicy::network_default`] so transient network drops recover
/// automatically via [`DeviceRunner`](crate::runner::DeviceRunner).
///
/// # Errors
///
/// Returns [`DeviceError`] if `address` is invalid, TCP connection fails, or initial status /
/// non-destructive acquisition start fails.
#[cfg_attr(coverage_nightly, coverage(off))]
pub async fn connect_ethernet(address: &str) -> Result<DigiBaseDriver, DeviceError> {
    let target = parse_ethernet_target(address)?;
    let eth = digibase::DigiBaseE::connect(&target, digibase::EthernetConfig::default())
        .await
        .map_err(map_digibase_error)?;

    let name = format!("digiBASE-E-{target}");
    let link_name = format!("NET:{target}");
    let driver = DigiBaseDriver::from_ethernet_client_with_reconnect(
        digibase::DigiBase::from(eth),
        name,
        link_name,
        target,
    );
    driver.on_reconnect().await?;
    Ok(driver)
}

pub(crate) fn map_digibase_error_to_link(err: digibase::DigiBaseError) -> LinkError {
    match map_digibase_error(err) {
        DeviceError::Link(link_err) => link_err,
        other @ (DeviceError::Protocol(_)
        | DeviceError::NotSupported(_)
        | DeviceError::Hardware(_)
        | DeviceError::Uninitialized) => LinkError::Disconnected(other.to_string()),
    }
}
