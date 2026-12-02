use serde::de::DeserializeOwned;
use tauri::{
    AppHandle, Runtime,
    plugin::{PluginApi, PluginHandle},
};

use crate::models::{
    AndroidGpsFix, BleDeviceSummary, BleNotificationRead, CloseUsbFdRequest, CloseUsbFdResponse,
    ConnectBleRequest, ConnectedBleGatt, CopiedFileResult, CopyContentUriRequest,
    DisconnectBleRequest, DisconnectBleResponse, ForegroundServiceRequest,
    ForegroundServiceResponse, GpsActiveResponse, LatestGpsFixResponse, ListUsbDevicesResponse,
    OpenUsbFdRequest, OpenedUsbFd, PickFileRequest, PickedFileInfo, PingRequest, PingResponse,
    ReadBleRequest, SaveFileWithSafRequest, SavedFileResult, ScanBleRequest, ScanBleResponse,
    StartGpsRequest, UsbDeviceSummary, WriteBleRequest,
};

#[cfg(target_os = "android")]
const PLUGIN_IDENTIFIER: &str = "com.luracs.android.plugin";

pub fn init<R: Runtime, C: DeserializeOwned>(
    _app: &AppHandle<R>,
    api: PluginApi<R, C>,
) -> crate::Result<LuracsAndroid<R>> {
    #[cfg(target_os = "android")]
    let handle = api.register_android_plugin(PLUGIN_IDENTIFIER, "LuracsAndroidPlugin")?;
    #[cfg(not(target_os = "android"))]
    let handle = {
        let _ = api;
        unreachable!("tauri-plugin-luracs-android mobile module is only supported on Android")
    };
    Ok(LuracsAndroid(handle))
}

/// Access to the `luracs-android` native Android plugin APIs.
pub struct LuracsAndroid<R: Runtime>(PluginHandle<R>);

impl<R: Runtime> LuracsAndroid<R> {
    pub fn ping(&self, value: String) -> crate::Result<String> {
        let res: PingResponse = self
            .0
            .run_mobile_plugin("ping", PingRequest { value })?;
        Ok(res.value)
    }

    pub fn list_usb_devices(&self) -> crate::Result<Vec<UsbDeviceSummary>> {
        let res: ListUsbDevicesResponse = self
            .0
            .run_mobile_plugin("listUsbDevices", serde_json::json!({}))?;
        Ok(res.devices)
    }

    pub fn open_usb_device_fd(&self, req: OpenUsbFdRequest) -> crate::Result<OpenedUsbFd> {
        let res: OpenedUsbFd = self.0.run_mobile_plugin("openUsbDeviceFd", req)?;
        Ok(res)
    }

    pub fn close_usb_device_fd(&self, fd: i32) -> crate::Result<bool> {
        let res: CloseUsbFdResponse = self
            .0
            .run_mobile_plugin("closeUsbDeviceFd", CloseUsbFdRequest { fd })?;
        Ok(res.closed)
    }

    pub fn scan_ble_devices(&self, duration_ms: u64) -> crate::Result<Vec<BleDeviceSummary>> {
        let res: ScanBleResponse = self
            .0
            .run_mobile_plugin("scanBleDevices", ScanBleRequest { duration_ms })?;
        Ok(res.devices)
    }

    pub fn connect_ble_gatt(&self, req: ConnectBleRequest) -> crate::Result<ConnectedBleGatt> {
        let res: ConnectedBleGatt = self.0.run_mobile_plugin("connectBleGatt", req)?;
        Ok(res)
    }

    pub fn write_ble_characteristic(&self, connection_id: i32, data: Vec<u8>) -> crate::Result<()> {
        let _: serde_json::Value = self.0.run_mobile_plugin(
            "writeBleCharacteristic",
            WriteBleRequest {
                connection_id,
                data,
            },
        )?;
        Ok(())
    }

    pub fn read_ble_notification(
        &self,
        connection_id: i32,
        timeout_ms: u64,
    ) -> crate::Result<BleNotificationRead> {
        let res: BleNotificationRead = self.0.run_mobile_plugin(
            "readBleNotification",
            ReadBleRequest {
                connection_id,
                timeout_ms,
            },
        )?;
        Ok(res)
    }

    pub fn disconnect_ble_gatt(&self, connection_id: i32) -> crate::Result<bool> {
        let res: DisconnectBleResponse = self
            .0
            .run_mobile_plugin("disconnectBleGatt", DisconnectBleRequest { connection_id })?;
        Ok(res.disconnected)
    }

    pub fn start_foreground_service(&self, title: String, text: String) -> crate::Result<bool> {
        let res: ForegroundServiceResponse = self.0.run_mobile_plugin(
            "startForegroundService",
            ForegroundServiceRequest { title, text },
        )?;
        Ok(res.running)
    }

    pub fn update_foreground_notification(&self, title: String, text: String) -> crate::Result<()> {
        let _: serde_json::Value = self.0.run_mobile_plugin(
            "updateForegroundNotification",
            ForegroundServiceRequest { title, text },
        )?;
        Ok(())
    }

    pub fn stop_foreground_service(&self) -> crate::Result<bool> {
        let res: ForegroundServiceResponse = self
            .0
            .run_mobile_plugin("stopForegroundService", serde_json::json!({}))?;
        Ok(res.running)
    }

    pub fn start_gps(&self, min_time_ms: u64, min_distance_m: f32) -> crate::Result<bool> {
        let res: GpsActiveResponse = self.0.run_mobile_plugin(
            "startGps",
            StartGpsRequest {
                min_time_ms,
                min_distance_m,
            },
        )?;
        Ok(res.active)
    }

    pub fn get_latest_gps_fix(&self) -> crate::Result<Option<AndroidGpsFix>> {
        let res: LatestGpsFixResponse = self
            .0
            .run_mobile_plugin("getLatestGpsFix", serde_json::json!({}))?;
        Ok(res.fix)
    }

    pub fn stop_gps(&self) -> crate::Result<bool> {
        let res: GpsActiveResponse = self
            .0
            .run_mobile_plugin("stopGps", serde_json::json!({}))?;
        Ok(res.active)
    }

    pub fn pick_file(&self, mime_type: String) -> crate::Result<PickedFileInfo> {
        let res: PickedFileInfo = self
            .0
            .run_mobile_plugin("pickFile", PickFileRequest { mime_type })?;
        Ok(res)
    }

    pub fn copy_content_uri_to_path(
        &self,
        uri: String,
        dest_path: String,
    ) -> crate::Result<CopiedFileResult> {
        let res: CopiedFileResult = self.0.run_mobile_plugin(
            "copyContentUriToPath",
            CopyContentUriRequest { uri, dest_path },
        )?;
        Ok(res)
    }

    pub fn save_file_with_saf(
        &self,
        suggested_name: String,
        mime_type: String,
        content: String,
    ) -> crate::Result<SavedFileResult> {
        let res: SavedFileResult = self.0.run_mobile_plugin(
            "saveFileWithSaf",
            SaveFileWithSafRequest {
                suggested_name,
                mime_type,
                content,
            },
        )?;
        Ok(res)
    }
}
