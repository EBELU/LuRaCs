use serde::{Deserialize, Serialize};

use crate::models::saf::ImportedSafFile;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsbAttachmentEvent {
    pub attached: bool,
    #[serde(alias = "vendor_id")]
    pub vendor_id: u16,
    #[serde(alias = "product_id")]
    pub product_id: u16,
    #[serde(alias = "device_name")]
    pub device_name: String,
    #[serde(default, alias = "product_name")]
    pub product_name: Option<String>,
    #[serde(alias = "is_supported_detector")]
    pub is_supported_detector: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingPlatformEvents {
    #[serde(default, alias = "opened_files")]
    pub opened_files: Vec<ImportedSafFile>,
    #[serde(default, alias = "usb_events")]
    pub usb_events: Vec<UsbAttachmentEvent>,
}
