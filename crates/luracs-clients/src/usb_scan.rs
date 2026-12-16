//! Centralized USB device enumeration and VID/PID/name auto-detection.

use crate::devices::{DeviceKind, digibase, digidart, radiacode};

/// Metadata for a discovered USB device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbDeviceInfo {
    /// USB Vendor ID (VID).
    pub vendor_id: u16,
    /// USB Product ID (PID).
    pub product_id: u16,
    /// Optional USB serial number string.
    pub serial: Option<String>,
    /// USB product description string (or `"USB <vid>:<pid>"` fallback).
    pub product: String,
    /// Platform USB bus identifier.
    pub bus_id: String,
    /// Device address on the USB bus.
    pub device_address: u8,
    /// Automatically recognized detector kind, if matched by VID/PID or name.
    pub detected_kind: Option<DeviceKind>,
    /// `true` when the device matches a known radiation detector vendor/model.
    pub is_priority: bool,
}

/// Identifies a USB radiation detector from its USB VID/PID, falling back to
/// case-insensitive substring matching on `product_name`.
///
/// # Examples
///
/// ```
/// use luracs_clients::{DeviceKind, identify_usb_device};
///
/// assert_eq!(identify_usb_device(0x0483, 0xF123, ""), Some(DeviceKind::Radiacode));
/// assert_eq!(identify_usb_device(0x1234, 0x5678, "ORTEC digiBase"), Some(DeviceKind::DigiBase));
/// ```
#[must_use]
pub fn identify_usb_device(
    vendor_id: u16,
    product_id: u16,
    product_name: &str,
) -> Option<DeviceKind> {
    match (vendor_id, product_id) {
        (radiacode::VENDOR_ID, radiacode::PRODUCT_ID) => Some(DeviceKind::Radiacode),
        // NOTE: `digibase` and `digidart` share ORTEC VID 0x0A2D; match `digidart`'s exact
        // PID before the `digibase` wildcard fallback that catches variant digiBase PIDs.
        (digibase::VENDOR_ID, digibase::PRODUCT_ID_RH) => Some(DeviceKind::DigiBase),
        (digidart::VENDOR_ID, digidart::PRODUCT_ID) => Some(DeviceKind::DigiDart),
        (digibase::VENDOR_ID, _) => Some(DeviceKind::DigiBase),
        _ => {
            let lower = product_name.to_ascii_lowercase();
            if lower.contains("radiacode") {
                Some(DeviceKind::Radiacode)
            } else if lower.contains("digibase") {
                Some(DeviceKind::DigiBase)
            } else if lower.contains("digidart") {
                Some(DeviceKind::DigiDart)
            } else {
                None
            }
        }
    }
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
/// ```
#[must_use]
pub fn identify_ble_device(device_name: &str) -> Option<DeviceKind> {
    let lower = device_name.to_ascii_lowercase();
    if lower.contains("radiacode") {
        Some(DeviceKind::Radiacode)
    } else if lower.contains("raysid") {
        Some(DeviceKind::Raysid)
    } else {
        None
    }
}

/// Enumerates connected USB devices synchronously.
///
/// On Android, returns an empty list because USB enumeration is handled by the
/// platform bridge.
///
/// # Errors
///
/// Returns `Err(String)` if the underlying `nusb` bus enumeration fails.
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
            let product = dev
                .product_string()
                .map_or_else(|| format!("USB {vendor_id:04x}:{product_id:04x}"), str::to_string);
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

/// Enumerates connected USB devices synchronously, logging and returning an
/// empty list if bus enumeration fails.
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

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn identify_ble_device_matches_known_names_and_rejects_unknown() {
        assert_eq!(
            identify_ble_device("RadiaCode-102"),
            Some(DeviceKind::Radiacode)
        );
        assert_eq!(identify_ble_device("RaySID-01"), Some(DeviceKind::Raysid));
        assert_eq!(identify_ble_device("UnknownBLE"), None);
    }
}
