use serde::de::DeserializeOwned;
use tauri::{AppHandle, Runtime, plugin::PluginApi};

use crate::models::{
    BleDeviceSummary, BleNotificationRead, ConnectBleRequest, ConnectedBleGatt, OpenUsbFdRequest,
    OpenedUsbFd, UsbDeviceSummary,
};

pub fn init<R: Runtime, C: DeserializeOwned>(
    app: &AppHandle<R>,
    _api: PluginApi<R, C>,
) -> crate::Result<LuracsAndroid<R>> {
    Ok(LuracsAndroid(app.clone()))
}

/// Access to the `luracs-android` APIs on desktop targets (stub implementation).
pub struct LuracsAndroid<R: Runtime>(AppHandle<R>);

impl<R: Runtime> LuracsAndroid<R> {
    pub fn ping(&self, value: String) -> crate::Result<String> {
        Ok(format!("desktop-stub: {value}"))
    }

    pub fn list_usb_devices(&self) -> crate::Result<Vec<UsbDeviceSummary>> {
        Ok(Vec::new())
    }

    pub fn open_usb_device_fd(&self, _req: OpenUsbFdRequest) -> crate::Result<OpenedUsbFd> {
        Err(crate::Error::UnsupportedPlatform)
    }

    pub fn close_usb_device_fd(&self, _fd: i32) -> crate::Result<bool> {
        Ok(false)
    }

    pub fn scan_ble_devices(&self, _duration_ms: u64) -> crate::Result<Vec<BleDeviceSummary>> {
        Ok(Vec::new())
    }

    pub fn connect_ble_gatt(&self, _req: ConnectBleRequest) -> crate::Result<ConnectedBleGatt> {
        Err(crate::Error::UnsupportedPlatform)
    }

    pub fn write_ble_characteristic(
        &self,
        _connection_id: i32,
        _data: Vec<u8>,
    ) -> crate::Result<()> {
        Err(crate::Error::UnsupportedPlatform)
    }

    pub fn read_ble_notification(
        &self,
        _connection_id: i32,
        _timeout_ms: u64,
    ) -> crate::Result<BleNotificationRead> {
        Ok(BleNotificationRead {
            data: None,
            disconnected: true,
        })
    }

    pub fn disconnect_ble_gatt(&self, _connection_id: i32) -> crate::Result<bool> {
        Ok(false)
    }
}
