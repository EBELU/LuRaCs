use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsbDeviceSummary {
    pub device_name: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub product_name: Option<String>,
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
