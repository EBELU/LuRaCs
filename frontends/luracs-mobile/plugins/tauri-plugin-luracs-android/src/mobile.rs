//! Android mobile implementation of the `luracs-android` Tauri plugin.
//!
//! Dispatches calls over Tauri's mobile plugin channel to the Kotlin
//! `com.luracs.android.plugin.LuracsAndroidPlugin` class.

use serde::de::DeserializeOwned;
use tauri::{
    AppHandle, Runtime,
    plugin::{PluginApi, PluginHandle},
};

use crate::models::{
    AndroidGpsFix, BleDeviceSummary, BleNotificationRead, CloseUsbFdRequest, CloseUsbFdResponse,
    ConnectBleRequest, ConnectedBleGatt, CopiedFileResult, CopyContentUriRequest,
    DisconnectBleRequest, DisconnectBleResponse, ExportFileToSafRequest, ForegroundServiceRequest,
    ForegroundServiceResponse, GpsActiveResponse, ImportedSafFile, LatestGpsFixResponse,
    ListUsbDevicesResponse, OpenUsbFdRequest, OpenedUsbFd, PendingPlatformEvents, PickFileRequest,
    PickMultipleFilesRequest, PickMultipleFilesResponse, PickedFileInfo, PingRequest, PingResponse,
    ReadBleRequest, SaveFileWithSafRequest, SavedFileResult, ScanBleRequest, ScanBleResponse,
    ShareFilesRequest, ShareFilesResult, StartGpsRequest, UsbDeviceSummary, WriteBleRequest,
};

#[cfg(target_os = "android")]
const PLUGIN_IDENTIFIER: &str = "com.luracs.android.plugin";

/// Registers the Kotlin `LuracsAndroidPlugin` and returns a managed [`LuracsAndroid`] handle.
///
/// # Errors
///
/// Returns [`crate::Error::PluginInvoke`] if Android plugin registration fails.
///
/// # Panics
///
/// Panics if compiled for a non-Android mobile target.
pub(crate) fn init<R: Runtime, C: DeserializeOwned>(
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

/// Native Android handle for invoking `LuracsAndroidPlugin` commands.
pub struct LuracsAndroid<R: Runtime>(PluginHandle<R>);

impl<R: Runtime> std::fmt::Debug for LuracsAndroid<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LuracsAndroid").finish_non_exhaustive()
    }
}

impl<R: Runtime> LuracsAndroid<R> {
    /// Sends a diagnostic ping payload to the Kotlin plugin and returns its response.
    ///
    /// # Errors
    ///
    /// Returns [`crate::Error::PluginInvoke`] if the Kotlin bridge call fails.
    pub fn ping(&self, value: String) -> crate::Result<String> {
        let res: PingResponse = self.0.run_mobile_plugin("ping", PingRequest { value })?;
        Ok(res.value)
    }

    /// Drains buffered cold-start file-open intents and USB attach/detach events from Kotlin.
    ///
    /// # Errors
    ///
    /// Returns [`crate::Error::PluginInvoke`] if the Kotlin bridge call fails.
    pub fn drain_pending_events(&self) -> crate::Result<PendingPlatformEvents> {
        // INVARIANT: Destructively drains Kotlin's cold-start and hot-plug event queues once
        // so re-polling never duplicates intent-opened files or USB attach/detach events.
        let res: PendingPlatformEvents = self
            .0
            .run_mobile_plugin("drainPendingEvents", serde_json::json!({}))?;
        Ok(res)
    }

    /// Lists USB devices currently visible to Android's `UsbManager`.
    ///
    /// # Errors
    ///
    /// Returns [`crate::Error::PluginInvoke`] if USB enumeration fails in Kotlin.
    pub fn list_usb_devices(&self) -> crate::Result<Vec<UsbDeviceSummary>> {
        let res: ListUsbDevicesResponse = self
            .0
            .run_mobile_plugin("listUsbDevices", serde_json::json!({}))?;
        Ok(res.devices)
    }

    /// Requests Android USB Host permission and opens a raw file descriptor for the matching device.
    ///
    /// # Errors
    ///
    /// Returns [`crate::Error::PluginInvoke`] if no matching device exists, permission is denied,
    /// or `UsbManager.openDevice` fails.
    pub fn open_usb_device_fd(&self, req: OpenUsbFdRequest) -> crate::Result<OpenedUsbFd> {
        let res: OpenedUsbFd = self.0.run_mobile_plugin("openUsbDeviceFd", req)?;
        Ok(res)
    }

    /// Closes an Android `UsbDeviceConnection` previously opened via [`Self::open_usb_device_fd`].
    ///
    /// # Errors
    ///
    /// Returns [`crate::Error::PluginInvoke`] if the Kotlin bridge call fails.
    pub fn close_usb_device_fd(&self, fd: i32) -> crate::Result<bool> {
        let res: CloseUsbFdResponse = self
            .0
            .run_mobile_plugin("closeUsbDeviceFd", CloseUsbFdRequest { fd })?;
        Ok(res.closed)
    }

    /// Scans for nearby BLE peripherals for `duration_ms` milliseconds.
    ///
    /// # Errors
    ///
    /// Returns [`crate::Error::PluginInvoke`] if Bluetooth is unavailable, permissions are missing,
    /// or the scan fails.
    pub fn scan_ble_devices(&self, duration_ms: u64) -> crate::Result<Vec<BleDeviceSummary>> {
        let res: ScanBleResponse = self
            .0
            .run_mobile_plugin("scanBleDevices", ScanBleRequest { duration_ms })?;
        Ok(res.devices)
    }

    /// Connects to a BLE GATT peripheral and enables notifications on the requested characteristic.
    ///
    /// # Errors
    ///
    /// Returns [`crate::Error::PluginInvoke`] if the peripheral is not found, connection times out,
    /// or service/characteristic discovery fails.
    pub fn connect_ble_gatt(&self, req: ConnectBleRequest) -> crate::Result<ConnectedBleGatt> {
        let res: ConnectedBleGatt = self.0.run_mobile_plugin("connectBleGatt", req)?;
        Ok(res)
    }

    /// Writes `data` to the GATT write characteristic of `connection_id`.
    ///
    /// # Errors
    ///
    /// Returns [`crate::Error::PluginInvoke`] if the connection is closed or the GATT write fails.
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

    /// Waits up to `timeout_ms` milliseconds for the next BLE GATT notification on `connection_id`.
    ///
    /// # Errors
    ///
    /// Returns [`crate::Error::PluginInvoke`] if the Kotlin bridge call fails.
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

    /// Disconnects and releases the Android BLE GATT connection `connection_id`.
    ///
    /// # Errors
    ///
    /// Returns [`crate::Error::PluginInvoke`] if the Kotlin bridge call fails.
    pub fn disconnect_ble_gatt(&self, connection_id: i32) -> crate::Result<bool> {
        let res: DisconnectBleResponse = self
            .0
            .run_mobile_plugin("disconnectBleGatt", DisconnectBleRequest { connection_id })?;
        Ok(res.disconnected)
    }

    /// Starts the Android foreground service with an ongoing notification displaying `title` and `text`.
    ///
    /// # Errors
    ///
    /// Returns [`crate::Error::PluginInvoke`] if Android refuses to start the foreground service.
    pub fn start_foreground_service(&self, title: String, text: String) -> crate::Result<bool> {
        let res: ForegroundServiceResponse = self.0.run_mobile_plugin(
            "startForegroundService",
            ForegroundServiceRequest { title, text },
        )?;
        Ok(res.running)
    }

    /// Updates the ongoing Android foreground service notification with new `title` and `text`.
    ///
    /// # Errors
    ///
    /// Returns [`crate::Error::PluginInvoke`] if the Kotlin bridge call fails.
    pub fn update_foreground_notification(&self, title: String, text: String) -> crate::Result<()> {
        let _: serde_json::Value = self.0.run_mobile_plugin(
            "updateForegroundNotification",
            ForegroundServiceRequest { title, text },
        )?;
        Ok(())
    }

    /// Stops the Android foreground service and dismisses its notification.
    ///
    /// # Errors
    ///
    /// Returns [`crate::Error::PluginInvoke`] if the Kotlin bridge call fails.
    pub fn stop_foreground_service(&self) -> crate::Result<bool> {
        let res: ForegroundServiceResponse = self
            .0
            .run_mobile_plugin("stopForegroundService", serde_json::json!({}))?;
        Ok(res.running)
    }

    /// Starts Android GPS location updates with `min_time_ms` (ms) and `min_distance_m` (m) intervals.
    ///
    /// # Errors
    ///
    /// Returns [`crate::Error::PluginInvoke`] if location permissions are missing or the provider fails.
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

    /// Returns the most recent cached [`AndroidGpsFix`], or `None` if no fix has been received.
    ///
    /// # Errors
    ///
    /// Returns [`crate::Error::PluginInvoke`] if the Kotlin bridge call fails.
    pub fn get_latest_gps_fix(&self) -> crate::Result<Option<AndroidGpsFix>> {
        let res: LatestGpsFixResponse = self
            .0
            .run_mobile_plugin("getLatestGpsFix", serde_json::json!({}))?;
        Ok(res.fix)
    }

    /// Stops Android GPS location updates.
    ///
    /// # Errors
    ///
    /// Returns [`crate::Error::PluginInvoke`] if the Kotlin bridge call fails.
    pub fn stop_gps(&self) -> crate::Result<bool> {
        let res: GpsActiveResponse = self.0.run_mobile_plugin("stopGps", serde_json::json!({}))?;
        Ok(res.active)
    }

    /// Opens the Android SAF single-file document picker filtered by `mime_type`.
    ///
    /// # Errors
    ///
    /// Returns [`crate::Error::PluginInvoke`] if the user cancels or the activity fails.
    pub fn pick_file(&self, mime_type: String) -> crate::Result<PickedFileInfo> {
        let res: PickedFileInfo = self
            .0
            .run_mobile_plugin("pickFile", PickFileRequest { mime_type })?;
        Ok(res)
    }

    /// Opens the Android SAF multi-file picker and copies selected documents into the app cache.
    ///
    /// # Errors
    ///
    /// Returns [`crate::Error::PluginInvoke`] if the picker fails or staging a selection fails.
    pub fn pick_multiple_files(
        &self,
        mime_types: Vec<String>,
    ) -> crate::Result<Vec<ImportedSafFile>> {
        let res: PickMultipleFilesResponse = self
            .0
            .run_mobile_plugin("pickMultipleFiles", PickMultipleFilesRequest { mime_types })?;
        Ok(res.files)
    }

    /// Copies an Android `content://` document URI to `dest_path` on local storage.
    ///
    /// # Errors
    ///
    /// Returns [`crate::Error::PluginInvoke`] if the URI cannot be opened or the copy fails.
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

    /// Prompts the user via SAF to create a document and writes UTF-8 `content` to it.
    ///
    /// # Errors
    ///
    /// Returns [`crate::Error::PluginInvoke`] if the user cancels or writing fails.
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

    /// Prompts the user via SAF to create a document and streams bytes from local `src_path` into it.
    ///
    /// # Errors
    ///
    /// Returns [`crate::Error::PluginInvoke`] if `src_path` cannot be read, the user cancels,
    /// or writing to the destination URI fails.
    pub fn export_file_to_saf(
        &self,
        src_path: String,
        suggested_name: String,
        mime_type: String,
    ) -> crate::Result<SavedFileResult> {
        let res: SavedFileResult = self.0.run_mobile_plugin(
            "exportFileToSaf",
            ExportFileToSafRequest {
                src_path,
                suggested_name,
                mime_type,
            },
        )?;
        Ok(res)
    }

    /// Launches the Android system share sheet for local files exposed via `FileProvider`.
    ///
    /// # Errors
    ///
    /// Returns [`crate::Error::PluginInvoke`] if any path is invalid or launching the chooser fails.
    pub fn share_files(
        &self,
        paths: Vec<String>,
        mime_type: String,
        title: String,
    ) -> crate::Result<bool> {
        let res: ShareFilesResult = self.0.run_mobile_plugin(
            "shareFiles",
            ShareFilesRequest {
                paths,
                mime_type,
                title,
            },
        )?;
        Ok(res.shared)
    }
}
