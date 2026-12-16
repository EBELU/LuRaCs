//! Build script registering the `luracs-android` Tauri plugin commands and Android bindings.

const COMMANDS: &[&str] = &[
    "ping",
    "list_usb_devices",
    "open_usb_device_fd",
    "close_usb_device_fd",
    "scan_ble_devices",
    "connect_ble_gatt",
    "write_ble_characteristic",
    "read_ble_notification",
    "disconnect_ble_gatt",
    "start_foreground_service",
    "update_foreground_notification",
    "stop_foreground_service",
    "start_gps",
    "get_latest_gps_fix",
    "stop_gps",
    "pick_file",
    "pick_multiple_files",
    "copy_content_uri_to_path",
    "save_file_with_saf",
    "export_file_to_saf",
    "share_files",
    "drain_pending_events",
];

fn main() {
    tauri_plugin::Builder::new(COMMANDS)
        .android_path("android")
        .build();
}
