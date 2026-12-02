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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BleDeviceSummary {
    pub name: Option<String>,
    pub address: String,
    pub rssi: Option<i16>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectBleRequest {
    pub target_name: String,
    pub write_uuid: String,
    pub notify_uuid: String,
    pub scan_timeout_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectedBleGatt {
    pub connection_id: i32,
    pub address: String,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BleNotificationRead {
    pub data: Option<Vec<u8>>,
    pub disconnected: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AndroidGpsFix {
    pub latitude: f64,
    pub longitude: f64,
    pub altitude: Option<f64>,
    pub speed_mps: Option<f64>,
    pub bearing: Option<f64>,
    pub accuracy_m: Option<f64>,
    pub timestamp_ms: u64,
    pub provider: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PickedFileInfo {
    pub uri: String,
    pub display_name: String,
    pub size_bytes: Option<u64>,
    pub mime_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CopiedFileResult {
    pub dest_path: String,
    pub bytes_copied: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedFileResult {
    pub uri: String,
    pub display_name: String,
    pub bytes_written: u64,
}

#[cfg(mobile)]
#[derive(Debug, Serialize)]
pub(crate) struct PickFileRequest {
    pub mime_type: String,
}

#[cfg(mobile)]
#[derive(Debug, Serialize)]
pub(crate) struct CopyContentUriRequest {
    pub uri: String,
    pub dest_path: String,
}

#[cfg(mobile)]
#[derive(Debug, Serialize)]
pub(crate) struct SaveFileWithSafRequest {
    pub suggested_name: String,
    pub mime_type: String,
    pub content: String,
}

#[cfg(mobile)]
#[derive(Debug, Serialize)]
pub(crate) struct ForegroundServiceRequest {
    pub title: String,
    pub text: String,
}

#[cfg(mobile)]
#[derive(Debug, Deserialize)]
pub(crate) struct ForegroundServiceResponse {
    pub running: bool,
}

#[cfg(mobile)]
#[derive(Debug, Serialize)]
pub(crate) struct StartGpsRequest {
    pub min_time_ms: u64,
    pub min_distance_m: f32,
}

#[cfg(mobile)]
#[derive(Debug, Deserialize)]
pub(crate) struct GpsActiveResponse {
    pub active: bool,
}

#[cfg(mobile)]
#[derive(Debug, Deserialize)]
pub(crate) struct LatestGpsFixResponse {
    pub fix: Option<AndroidGpsFix>,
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

#[cfg(mobile)]
#[derive(Debug, Serialize)]
pub(crate) struct ScanBleRequest {
    pub duration_ms: u64,
}

#[cfg(mobile)]
#[derive(Debug, Deserialize)]
pub(crate) struct ScanBleResponse {
    pub devices: Vec<BleDeviceSummary>,
}

#[cfg(mobile)]
#[derive(Debug, Serialize)]
pub(crate) struct WriteBleRequest {
    pub connection_id: i32,
    pub data: Vec<u8>,
}

#[cfg(mobile)]
#[derive(Debug, Serialize)]
pub(crate) struct ReadBleRequest {
    pub connection_id: i32,
    pub timeout_ms: u64,
}

#[cfg(mobile)]
#[derive(Debug, Serialize)]
pub(crate) struct DisconnectBleRequest {
    pub connection_id: i32,
}

#[cfg(mobile)]
#[derive(Debug, Deserialize)]
pub(crate) struct DisconnectBleResponse {
    pub disconnected: bool,
}
