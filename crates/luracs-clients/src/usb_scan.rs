//! Centralized USB device enumeration and VID/PID/name auto-detection.

use crate::devices::{DeviceKind, digibase, digidart, radiacode};

/// Metadata for a discovered USB device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbDeviceInfo {
    /// 16-bit USB vendor identifier (VID).
    pub vendor_id: u16,
    /// 16-bit USB product identifier (PID).
    pub product_id: u16,
    /// Optional USB serial number string.
    pub serial: Option<String>,
    /// Product description string, or a formatted `USB vid:pid` fallback.
    pub product: String,
    /// Platform-specific USB bus identifier.
    pub bus_id: String,
    /// Bus-local USB device address.
    pub device_address: u8,
    /// Recognized detector family, if the VID/PID or product name matched.
    pub detected_kind: Option<DeviceKind>,
    /// Whether this device belongs to a known detector vendor and should be sorted first in UI lists.
    pub is_priority: bool,
}

/// Identifies a BLE radiation detector from its advertised device name.
///
/// # Examples
///
/// ```
/// use luracs_clients::{DeviceKind, identify_ble_device};
///
/// assert_eq!(identify_ble_device("RadiaCode-102"), Some(DeviceKind::Radiacode));
/// assert_eq!(identify_ble_device("RaySID-01"), Some(DeviceKind::Raysid));
/// assert_eq!(identify_ble_device("UnknownSensor"), None);
/// ```
#[must_use]
pub fn identify_ble_device(device_name: &str) -> Option<DeviceKind> {
    let lower = device_name.to_ascii_lowercase();
    if lower.contains("radiacode")
        || lower.starts_with("rc-10")
        || lower.starts_with("rc-11")
        || lower.starts_with("rc-41")
    {
        Some(DeviceKind::Radiacode)
    } else if lower.contains("raysid") {
        Some(DeviceKind::Raysid)
    } else {
        None
    }
}

/// Identifies a USB radiation detector from its USB VID/PID, falling back to the product name.
///
/// # Examples
///
/// ```
/// use luracs_clients::{DeviceKind, identify_usb_device};
///
/// assert_eq!(identify_usb_device(0x0483, 0xF123, ""), Some(DeviceKind::Radiacode));
/// assert_eq!(identify_usb_device(0x0A2D, 0x0005, ""), Some(DeviceKind::DigiDart));
/// assert_eq!(identify_usb_device(0x0A2D, 0x001F, ""), Some(DeviceKind::DigiBase));
/// ```
#[must_use]
pub fn identify_usb_device(
    vendor_id: u16,
    product_id: u16,
    product_name: &str,
) -> Option<DeviceKind> {
    // INVARIANT: ORTEC VID 0x0A2D is shared across ORTEC product lines. Match exact known
    // VID/PIDs first, then inspect `product_name` substrings (so non-digiBase ORTEC PIDs
    // reporting e.g. `"digiDART"` are not hijacked), and finally fall back to legacy ORTEC VID.
    match (vendor_id, product_id) {
        (radiacode::VENDOR_ID, radiacode::PRODUCT_ID) => return Some(DeviceKind::Radiacode),
        (digibase::VENDOR_ID, digibase::PRODUCT_ID_STD | digibase::PRODUCT_ID_RH) => {
            return Some(DeviceKind::DigiBase);
        }
        (digidart::VENDOR_ID, digidart::PRODUCT_ID) => return Some(DeviceKind::DigiDart),
        _ => {}
    }

    let lower = product_name.to_ascii_lowercase();
    if lower.contains("radiacode") {
        Some(DeviceKind::Radiacode)
    } else if lower.contains("digidart") {
        Some(DeviceKind::DigiDart)
    } else if lower.contains("digibase") || vendor_id == digibase::VENDOR_ID {
        Some(DeviceKind::DigiBase)
    } else {
        None
    }
}

/// Enumerates connected USB devices synchronously, returning an empty list on error.
#[must_use]
#[cfg_attr(coverage_nightly, coverage(off))]
pub fn scan_usb_devices() -> Vec<UsbDeviceInfo> {
    match try_scan_usb_devices() {
        Ok(list) => list,
        Err(err) => {
            tracing::warn!(error = %err, "Failed to enumerate USB devices");
            Vec::new()
        }
    }
}

/// Enumerates connected USB devices synchronously.
///
/// # Errors
///
/// Returns an error string if the OS USB bus enumeration fails. Always returns
/// `Ok(Vec::new())` on Android where direct host-bus enumeration is unavailable.
#[cfg_attr(coverage_nightly, coverage(off))]
pub fn try_scan_usb_devices() -> Result<Vec<UsbDeviceInfo>, String> {
    #[cfg(not(target_os = "android"))]
    {
        use nusb::MaybeFuture as _;

        let list = nusb::list_devices()
            .wait()
            .map_err(|e| format!("USB enumeration failed: {e}"))?;

        let mut out = Vec::new();
        for dev in list {
            let vendor_id = dev.vendor_id();
            let product_id = dev.product_id();
            let product = dev.product_string().map_or_else(
                || format!("USB {vendor_id:04x}:{product_id:04x}"),
                str::to_string,
            );
            let serial = dev.serial_number().map(str::to_string);
            let detected_kind = identify_usb_device(vendor_id, product_id, &product);
            let is_priority = detected_kind.is_some()
                || matches!(vendor_id, radiacode::VENDOR_ID | digibase::VENDOR_ID);
            out.push(UsbDeviceInfo {
                vendor_id,
                product_id,
                serial,
                product,
                bus_id: dev.bus_id().to_string(),
                device_address: dev.device_address(),
                detected_kind,
                is_priority,
            });
        }

        tracing::debug!(count = out.len(), "Enumerated USB devices");
        Ok(out)
    }

    #[cfg(target_os = "android")]
    {
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identify_ble_device_matches_known_names_and_rejects_unknown() {
        assert_eq!(
            identify_ble_device("RadiaCode-102"),
            Some(DeviceKind::Radiacode)
        );
        assert_eq!(identify_ble_device("RaySID-01"), Some(DeviceKind::Raysid));
        assert_eq!(identify_ble_device("UnknownBLE"), None);
    }

    #[test]
    fn identify_usb_device_matches_vid_pid_and_name_fallback() {
        assert_eq!(
            identify_usb_device(0x0483, 0xF123, ""),
            Some(DeviceKind::Radiacode)
        );
        assert_eq!(
            identify_usb_device(0x0A2D, 0x001F, ""),
            Some(DeviceKind::DigiBase)
        );
        assert_eq!(
            identify_usb_device(0x0A2D, 0x0005, ""),
            Some(DeviceKind::DigiDart)
        );
        assert_eq!(
            identify_usb_device(0x0A2D, 0x9999, ""),
            Some(DeviceKind::DigiBase)
        );
        assert_eq!(
            identify_usb_device(0x0A2D, 0x9999, "ORTEC digiDART-2"),
            Some(DeviceKind::DigiDart)
        );
        assert_eq!(
            identify_usb_device(0x1234, 0x5678, "RadiaCode-103"),
            Some(DeviceKind::Radiacode)
        );
        assert_eq!(
            identify_usb_device(0x1234, 0x5678, "ORTEC digiBase"),
            Some(DeviceKind::DigiBase)
        );
        assert_eq!(
            identify_usb_device(0x1234, 0x5678, "My digiDART"),
            Some(DeviceKind::DigiDart)
        );
        assert_eq!(identify_usb_device(0x1234, 0x5678, "USB Keyboard"), None);
    }
}
