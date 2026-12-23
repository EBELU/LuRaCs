//! Desktop stub implementation of the `luracs-android` Tauri plugin.
//!
//! Returns empty collections or [`crate::Error::UnsupportedPlatform`] so host
//! builds and unit tests compile without Android bindings.

use std::marker::PhantomData;

use serde::de::DeserializeOwned;
use tauri::{AppHandle, Runtime, plugin::PluginApi};

use crate::models::{
    AndroidGpsFix, BleDeviceSummary, BleNotificationRead, ConnectBleRequest, ConnectedBleGatt,
    CopiedFileResult, ImportedSafFile, OpenUsbFdRequest, OpenedUsbFd, PendingPlatformEvents,
    PickedFileInfo, SavedFileResult, UsbDeviceSummary,
};

/// Initializes the desktop stub [`LuracsAndroid`] handle.
///
/// # Errors
///
/// Never returns an error on desktop targets.
pub(crate) fn init<R: Runtime, C: DeserializeOwned>(
    _app: &AppHandle<R>,
    _api: PluginApi<R, C>,
) -> crate::Result<LuracsAndroid<R>> {
    Ok(LuracsAndroid(PhantomData))
}

// NOTE: `fn() -> R` avoids requiring `R: Send + Sync` on the phantom marker; desktop stubs
// exist so host builds and unit tests compile without Android JNI bindings.
/// Desktop stub handle for the `luracs-android` native bridge APIs.
pub struct LuracsAndroid<R: Runtime>(PhantomData<fn() -> R>);

impl<R: Runtime> std::fmt::Debug for LuracsAndroid<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LuracsAndroid").finish_non_exhaustive()
    }
}

impl<R: Runtime> LuracsAndroid<R> {
    #[cfg(test)]
    pub(crate) const fn stub_for_test() -> Self {
        Self(PhantomData)
    }

    /// Echoes `value` with a `"desktop-stub: "` prefix to verify plugin wiring.
    ///
    /// # Errors
    ///
    /// Never returns an error on desktop targets.
    pub fn ping(&self, value: String) -> crate::Result<String> {
        Ok(format!("desktop-stub: {value}"))
    }

    /// Drains queued platform events, always returning an empty [`PendingPlatformEvents`] on desktop.
    ///
    /// # Errors
    ///
    /// Never returns an error on desktop targets.
    pub fn drain_pending_events(&self) -> crate::Result<PendingPlatformEvents> {
        Ok(PendingPlatformEvents::default())
    }

    /// Lists attached USB devices, always returning an empty list on desktop.
    ///
    /// # Errors
    ///
    /// Never returns an error on desktop targets.
    pub fn list_usb_devices(&self) -> crate::Result<Vec<UsbDeviceSummary>> {
        Ok(Vec::new())
    }

    /// Requests a raw USB file descriptor (unsupported on desktop).
    ///
    /// # Errors
    ///
    /// Always returns [`crate::Error::UnsupportedPlatform`].
    pub fn open_usb_device_fd(&self, _req: OpenUsbFdRequest) -> crate::Result<OpenedUsbFd> {
        Err(crate::Error::UnsupportedPlatform)
    }

    /// Closes an Android-owned USB file descriptor, returning `false` on desktop.
    ///
    /// # Errors
    ///
    /// Never returns an error on desktop targets.
    pub fn close_usb_device_fd(&self, _fd: i32) -> crate::Result<bool> {
        Ok(false)
    }

    /// Scans for nearby BLE peripherals for `duration_ms` milliseconds, returning an empty list on desktop.
    ///
    /// # Errors
    ///
    /// Never returns an error on desktop targets.
    pub fn scan_ble_devices(&self, _duration_ms: u64) -> crate::Result<Vec<BleDeviceSummary>> {
        Ok(Vec::new())
    }

    /// Connects to a BLE GATT peripheral (unsupported on desktop).
    ///
    /// # Errors
    ///
    /// Always returns [`crate::Error::UnsupportedPlatform`].
    pub fn connect_ble_gatt(&self, _req: ConnectBleRequest) -> crate::Result<ConnectedBleGatt> {
        Err(crate::Error::UnsupportedPlatform)
    }

    /// Writes `data` to the connected BLE GATT write characteristic (unsupported on desktop).
    ///
    /// # Errors
    ///
    /// Always returns [`crate::Error::UnsupportedPlatform`].
    pub fn write_ble_characteristic(
        &self,
        _connection_id: i32,
        _data: Vec<u8>,
    ) -> crate::Result<()> {
        Err(crate::Error::UnsupportedPlatform)
    }

    /// Polls for a BLE GATT notification up to `timeout_ms` milliseconds, reporting disconnected on desktop.
    ///
    /// # Errors
    ///
    /// Never returns an error on desktop targets.
    pub fn read_ble_notification(
        &self,
        _connection_id: i32,
        _timeout_ms: u64,
    ) -> crate::Result<BleNotificationRead> {
        // NOTE: Report `disconnected: true` so desktop polling loops exit immediately instead of spinning.
        Ok(BleNotificationRead {
            data: None,
            disconnected: true,
        })
    }

    /// Disconnects a BLE GATT connection, returning `false` on desktop.
    ///
    /// # Errors
    ///
    /// Never returns an error on desktop targets.
    pub fn disconnect_ble_gatt(&self, _connection_id: i32) -> crate::Result<bool> {
        Ok(false)
    }

    /// Starts the Android foreground service notification, returning `false` on desktop.
    ///
    /// # Errors
    ///
    /// Never returns an error on desktop targets.
    pub fn start_foreground_service(&self, _title: String, _text: String) -> crate::Result<bool> {
        Ok(false)
    }

    /// Updates the Android foreground service notification text (no-op on desktop).
    ///
    /// # Errors
    ///
    /// Never returns an error on desktop targets.
    pub fn update_foreground_notification(
        &self,
        _title: String,
        _text: String,
    ) -> crate::Result<()> {
        Ok(())
    }

    /// Stops the Android foreground service, returning `false` on desktop.
    ///
    /// # Errors
    ///
    /// Never returns an error on desktop targets.
    pub fn stop_foreground_service(&self) -> crate::Result<bool> {
        Ok(false)
    }

    /// Starts Android GPS updates with `min_time_ms` (ms) and `min_distance_m` (m), returning `false` on desktop.
    ///
    /// # Errors
    ///
    /// Never returns an error on desktop targets.
    pub fn start_gps(&self, _min_time_ms: u64, _min_distance_m: f32) -> crate::Result<bool> {
        Ok(false)
    }

    /// Returns the most recent Android GPS fix, always `None` on desktop.
    ///
    /// # Errors
    ///
    /// Never returns an error on desktop targets.
    pub fn get_latest_gps_fix(&self) -> crate::Result<Option<AndroidGpsFix>> {
        Ok(None)
    }

    /// Stops Android GPS updates, returning `false` on desktop.
    ///
    /// # Errors
    ///
    /// Never returns an error on desktop targets.
    pub fn stop_gps(&self) -> crate::Result<bool> {
        Ok(false)
    }

    /// Opens the Android SAF single-file picker (unsupported on desktop).
    ///
    /// # Errors
    ///
    /// Always returns [`crate::Error::UnsupportedPlatform`].
    pub fn pick_file(&self, _mime_type: String) -> crate::Result<PickedFileInfo> {
        Err(crate::Error::UnsupportedPlatform)
    }

    /// Opens the Android SAF multi-file picker and stages selections to cache (unsupported on desktop).
    ///
    /// # Errors
    ///
    /// Always returns [`crate::Error::UnsupportedPlatform`].
    pub fn pick_multiple_files(
        &self,
        _mime_types: Vec<String>,
    ) -> crate::Result<Vec<ImportedSafFile>> {
        Err(crate::Error::UnsupportedPlatform)
    }

    /// Copies an Android `content://` URI to a local destination path (unsupported on desktop).
    ///
    /// # Errors
    ///
    /// Always returns [`crate::Error::UnsupportedPlatform`].
    pub fn copy_content_uri_to_path(
        &self,
        _uri: String,
        _dest_path: String,
    ) -> crate::Result<CopiedFileResult> {
        Err(crate::Error::UnsupportedPlatform)
    }

    /// Prompts the user to save UTF-8 `content` via SAF (unsupported on desktop).
    ///
    /// # Errors
    ///
    /// Always returns [`crate::Error::UnsupportedPlatform`].
    pub fn save_file_with_saf(
        &self,
        _suggested_name: String,
        _mime_type: String,
        _content: String,
    ) -> crate::Result<SavedFileResult> {
        Err(crate::Error::UnsupportedPlatform)
    }

    /// Exports a local file at `src_path` via the Android SAF create-document picker (unsupported on desktop).
    ///
    /// # Errors
    ///
    /// Always returns [`crate::Error::UnsupportedPlatform`].
    pub fn export_file_to_saf(
        &self,
        _src_path: String,
        _suggested_name: String,
        _mime_type: String,
    ) -> crate::Result<SavedFileResult> {
        Err(crate::Error::UnsupportedPlatform)
    }

    /// Shares local files via the Android system share sheet (unsupported on desktop).
    ///
    /// # Errors
    ///
    /// Always returns [`crate::Error::UnsupportedPlatform`].
    pub fn share_files(
        &self,
        _paths: Vec<String>,
        _mime_type: String,
        _title: String,
    ) -> crate::Result<bool> {
        Err(crate::Error::UnsupportedPlatform)
    }
}
