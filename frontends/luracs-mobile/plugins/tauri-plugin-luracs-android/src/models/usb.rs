//! Android USB Host device enumeration and file-descriptor handoff wire models.

use serde::{Deserialize, Serialize};

/// Summary of an attached USB device reported by Android's `UsbManager`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsbDeviceSummary {
    /// Android `UsbDevice.getDeviceName()` path (e.g. `"/dev/bus/usb/001/002"`).
    pub device_name: String,
    /// USB Vendor ID (VID).
    pub vendor_id: u16,
    /// USB Product ID (PID).
    pub product_id: u16,
    /// USB product descriptor string, if exposed by the device.
    pub product_name: Option<String>,
}

/// Filter criteria for requesting Android USB permission and opening a raw file descriptor.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenUsbFdRequest {
    /// Exact Android USB device path to match, if known.
    pub device_name: Option<String>,
    /// USB Vendor ID (VID) filter.
    pub vendor_id: Option<u16>,
    /// USB Product ID (PID) filter.
    pub product_id: Option<u16>,
    /// USB serial number filter.
    pub serial: Option<String>,
}

/// Opened Android USB device file descriptor and identifying metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenedUsbFd {
    /// Raw Unix file descriptor owned by the Android `UsbDeviceConnection` until closed.
    pub fd: i32,
    /// Android `UsbDevice.getDeviceName()` path of the opened device.
    pub device_name: String,
    /// USB Vendor ID (VID).
    pub vendor_id: u16,
    /// USB Product ID (PID).
    pub product_id: u16,
}

#[cfg(any(mobile, test))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ListUsbDevicesResponse {
    pub devices: Vec<UsbDeviceSummary>,
}

#[cfg(any(mobile, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CloseUsbFdRequest {
    pub fd: i32,
}

#[cfg(any(mobile, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CloseUsbFdResponse {
    pub closed: bool,
}
