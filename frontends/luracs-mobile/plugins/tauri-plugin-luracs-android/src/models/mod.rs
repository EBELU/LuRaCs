mod ble;
mod gps;
mod saf;
mod service;
mod usb;

pub use ble::{BleDeviceSummary, BleNotificationRead, ConnectBleRequest, ConnectedBleGatt};
pub use gps::AndroidGpsFix;
pub use saf::{CopiedFileResult, PickedFileInfo, SavedFileResult};
pub use usb::{OpenUsbFdRequest, OpenedUsbFd, UsbDeviceSummary};

#[cfg(mobile)]
pub(crate) use ble::{
    DisconnectBleRequest, DisconnectBleResponse, ReadBleRequest, ScanBleRequest, ScanBleResponse,
    WriteBleRequest,
};
#[cfg(mobile)]
pub(crate) use gps::{GpsActiveResponse, LatestGpsFixResponse, StartGpsRequest};
#[cfg(mobile)]
pub(crate) use saf::{CopyContentUriRequest, PickFileRequest, SaveFileWithSafRequest};
#[cfg(mobile)]
pub(crate) use service::{ForegroundServiceRequest, ForegroundServiceResponse};
#[cfg(mobile)]
pub(crate) use usb::{CloseUsbFdRequest, CloseUsbFdResponse, ListUsbDevicesResponse};

#[cfg(mobile)]
#[derive(Debug, serde::Serialize)]
pub(crate) struct PingRequest {
    pub value: String,
}

#[cfg(mobile)]
#[derive(Debug, serde::Deserialize)]
pub(crate) struct PingResponse {
    pub value: String,
}
