//! Serializable wire models shared between the Rust plugin and Kotlin bridge.

mod ble;
mod events;
mod gps;
mod saf;
mod service;
mod usb;

pub use ble::{BleDeviceSummary, BleNotificationRead, ConnectBleRequest, ConnectedBleGatt};
pub use events::{PendingPlatformEvents, UsbAttachmentEvent};
pub use gps::AndroidGpsFix;
pub use saf::{
    CopiedFileResult, ImportedSafFile, PickedFileInfo, SavedFileResult, ShareFilesResult,
};
pub use usb::{OpenUsbFdRequest, OpenedUsbFd, UsbDeviceSummary};

#[cfg(any(mobile, test))]
pub(crate) use ble::{
    DisconnectBleRequest, DisconnectBleResponse, ReadBleRequest, ScanBleRequest, ScanBleResponse,
    WriteBleRequest,
};
#[cfg(any(mobile, test))]
pub(crate) use gps::{GpsActiveResponse, LatestGpsFixResponse, StartGpsRequest};
#[cfg(any(mobile, test))]
pub(crate) use saf::{
    CopyContentUriRequest, ExportFileToSafRequest, PickFileRequest, PickMultipleFilesRequest,
    PickMultipleFilesResponse, SaveFileWithSafRequest, ShareFilesRequest,
};
#[cfg(any(mobile, test))]
pub(crate) use service::{ForegroundServiceRequest, ForegroundServiceResponse};
#[cfg(any(mobile, test))]
pub(crate) use usb::{CloseUsbFdRequest, CloseUsbFdResponse, ListUsbDevicesResponse};

#[cfg(any(mobile, test))]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct PingRequest {
    pub value: String,
}

#[cfg(any(mobile, test))]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct PingResponse {
    pub value: String,
}
