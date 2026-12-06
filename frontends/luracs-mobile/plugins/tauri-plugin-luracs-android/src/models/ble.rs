use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BleDeviceSummary {
    pub name: Option<String>,
    pub address: String,
    pub rssi: Option<i16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectBleRequest {
    pub target_name: String,
    pub write_uuid: String,
    pub notify_uuid: String,
    pub scan_timeout_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectedBleGatt {
    pub connection_id: i32,
    pub address: String,
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BleNotificationRead {
    pub data: Option<Vec<u8>>,
    pub disconnected: bool,
}

#[cfg(any(mobile, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ScanBleRequest {
    pub duration_ms: u64,
}

#[cfg(any(mobile, test))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ScanBleResponse {
    pub devices: Vec<BleDeviceSummary>,
}

#[cfg(any(mobile, test))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct WriteBleRequest {
    pub connection_id: i32,
    pub data: Vec<u8>,
}

#[cfg(any(mobile, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ReadBleRequest {
    pub connection_id: i32,
    pub timeout_ms: u64,
}

#[cfg(any(mobile, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DisconnectBleRequest {
    pub connection_id: i32,
}

#[cfg(any(mobile, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DisconnectBleResponse {
    pub disconnected: bool,
}
