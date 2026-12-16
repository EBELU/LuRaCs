//! Pending Android platform event models (USB hot-plug and intent-opened files).

use serde::{Deserialize, Serialize};

use crate::models::saf::ImportedSafFile;

/// USB device attach or detach notification queued by the Android plugin.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsbAttachmentEvent {
    /// `true` when the device was attached, `false` when detached.
    pub attached: bool,
    /// USB Vendor ID (VID).
    #[serde(alias = "vendor_id")]
    pub vendor_id: u16,
    /// USB Product ID (PID).
    #[serde(alias = "product_id")]
    pub product_id: u16,
    /// Android `UsbDevice.getDeviceName()` path (e.g. `"/dev/bus/usb/001/002"`).
    #[serde(alias = "device_name")]
    pub device_name: String,
    /// USB product descriptor string, if exposed by the device.
    #[serde(default, alias = "product_name")]
    pub product_name: Option<String>,
    /// Whether the VID/PID matches a detector family supported by `LuRaCs`.
    #[serde(alias = "is_supported_detector")]
    pub is_supported_detector: bool,
}

// NOTE: Dual camelCase/snake_case aliases keep deserialization compatible with Kotlin `JSObject` payloads.
/// Batch of buffered Android platform events drained on startup or resume.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingPlatformEvents {
    /// Files opened via Android `ACTION_VIEW` / `ACTION_SEND` intents and staged to cache.
    #[serde(default, alias = "opened_files")]
    pub opened_files: Vec<ImportedSafFile>,
    /// USB attach/detach notifications received since the last drain.
    #[serde(default, alias = "usb_events")]
    pub usb_events: Vec<UsbAttachmentEvent>,
}
