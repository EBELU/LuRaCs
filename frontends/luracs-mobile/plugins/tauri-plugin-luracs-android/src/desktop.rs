use serde::de::DeserializeOwned;
use tauri::{AppHandle, Runtime, plugin::PluginApi};

use crate::models::{
    AndroidGpsFix, BleDeviceSummary, BleNotificationRead, ConnectBleRequest, ConnectedBleGatt,
    CopiedFileResult, OpenUsbFdRequest, OpenedUsbFd, PickedFileInfo, SavedFileResult,
    UsbDeviceSummary,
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

    pub fn start_foreground_service(&self, _title: String, _text: String) -> crate::Result<bool> {
        Ok(false)
    }

    pub fn update_foreground_notification(
        &self,
        _title: String,
        _text: String,
    ) -> crate::Result<()> {
        Ok(())
    }

    pub fn stop_foreground_service(&self) -> crate::Result<bool> {
        Ok(false)
    }

    pub fn start_gps(&self, _min_time_ms: u64, _min_distance_m: f32) -> crate::Result<bool> {
        Ok(false)
    }

    pub fn get_latest_gps_fix(&self) -> crate::Result<Option<AndroidGpsFix>> {
        Ok(None)
    }

    pub fn stop_gps(&self) -> crate::Result<bool> {
        Ok(false)
    }

    pub fn pick_file(&self, _mime_type: String) -> crate::Result<PickedFileInfo> {
        Err(crate::Error::UnsupportedPlatform)
    }

    pub fn copy_content_uri_to_path(
        &self,
        _uri: String,
        _dest_path: String,
    ) -> crate::Result<CopiedFileResult> {
        Err(crate::Error::UnsupportedPlatform)
    }

    pub fn save_file_with_saf(
        &self,
        _suggested_name: String,
        _mime_type: String,
        _content: String,
    ) -> crate::Result<SavedFileResult> {
        Err(crate::Error::UnsupportedPlatform)
    }
}
