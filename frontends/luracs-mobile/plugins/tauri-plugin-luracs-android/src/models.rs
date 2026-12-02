use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsbDeviceSummary {
    pub device_name: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub product_name: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OpenUsbFdRequest {
    pub device_name: Option<String>,
    pub vendor_id: Option<u16>,
    pub product_id: Option<u16>,
    pub serial: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenedUsbFd {
    pub fd: i32,
    pub device_name: String,
    pub vendor_id: u16,
    pub product_id: u16,
}

#[cfg(mobile)]
#[derive(Debug, Serialize)]
pub(crate) struct PingRequest {
    pub value: String,
}

#[cfg(mobile)]
#[derive(Debug, Deserialize)]
pub(crate) struct PingResponse {
    pub value: String,
}

#[cfg(mobile)]
#[derive(Debug, Deserialize)]
pub(crate) struct ListUsbDevicesResponse {
    pub devices: Vec<UsbDeviceSummary>,
}

#[cfg(mobile)]
#[derive(Debug, Serialize)]
pub(crate) struct CloseUsbFdRequest {
    pub fd: i32,
}

#[cfg(mobile)]
#[derive(Debug, Deserialize)]
pub(crate) struct CloseUsbFdResponse {
    pub closed: bool,
}
