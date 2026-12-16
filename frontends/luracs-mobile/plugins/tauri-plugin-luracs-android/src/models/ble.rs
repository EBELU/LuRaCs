//! Bluetooth Low Energy (BLE) scan and GATT wire models.

use serde::{Deserialize, Serialize};

/// Summary of a discovered BLE peripheral returned from an Android scan.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BleDeviceSummary {
    /// Advertised device name, if present in the scan record.
    pub name: Option<String>,
    /// Bluetooth MAC address (e.g. `"AA:BB:CC:DD:EE:FF"`).
    pub address: String,
    /// Received signal strength indicator in dBm, if reported by the stack.
    pub rssi: Option<i16>,
}

/// Request payload to scan for and connect to a BLE GATT peripheral.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectBleRequest {
    /// Substring or exact name used to match the target BLE peripheral.
    pub target_name: String,
    /// UUID string of the GATT characteristic used for host-to-device writes.
    pub write_uuid: String,
    /// UUID string of the GATT characteristic used for device-to-host notifications.
    pub notify_uuid: String,
    /// Maximum scan duration in milliseconds before timing out.
    pub scan_timeout_ms: u64,
}

/// Handle metadata for an active Android BLE GATT connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectedBleGatt {
    /// Plugin-assigned connection identifier used for subsequent read/write/disconnect calls.
    pub connection_id: i32,
    /// Bluetooth MAC address of the connected peripheral.
    pub address: String,
    /// Advertised device name, if known.
    pub name: Option<String>,
}

/// Result of polling the Android BLE notification queue for one packet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BleNotificationRead {
    /// Raw notification payload bytes, or `None` if the read timed out or disconnected.
    pub data: Option<Vec<u8>>,
    /// Whether the underlying GATT link has disconnected.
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
