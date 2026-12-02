use tauri::AppHandle;
use tauri_plugin_luracs_android::{
    BleDeviceSummary, LuracsAndroidExt, OpenUsbFdRequest, UsbDeviceSummary,
};

#[tauri::command]
pub fn list_usb_devices(app: AppHandle) -> Result<Vec<UsbDeviceSummary>, String> {
    app.luracs_android()
        .list_usb_devices()
        .map_err(|e| e.to_string())
}

/// Tests the Kotlin `UsbManager` permission + FD handoff for a specific USB-OTG device.
#[tauri::command]
pub async fn test_usb_fd_handoff(app: AppHandle, device_name: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let opened = app
            .luracs_android()
            .open_usb_device_fd(OpenUsbFdRequest {
                device_name: Some(device_name),
                ..Default::default()
            })
            .map_err(|e| e.to_string())?;

        let msg = format!(
            "Opened {} ({:04x}:{:04x}) -> fd={}",
            opened.device_name, opened.vendor_id, opened.product_id, opened.fd
        );

        let _ = app.luracs_android().close_usb_device_fd(opened.fd);
        Ok(msg)
    })
    .await
    .map_err(|e| format!("USB FD task failed: {e}"))?
}

/// Scans for nearby BLE peripherals via Kotlin `BluetoothLeScanner` (requests runtime
/// Bluetooth permissions on Android 12+ if not yet granted).
#[tauri::command]
pub async fn scan_ble_devices(
    app: AppHandle,
    duration_ms: Option<u64>,
) -> Result<Vec<BleDeviceSummary>, String> {
    let ms = duration_ms.unwrap_or(3000);
    tauri::async_runtime::spawn_blocking(move || {
        app.luracs_android()
            .scan_ble_devices(ms)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("BLE scan task failed: {e}"))?
}
