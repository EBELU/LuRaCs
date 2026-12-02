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
];

fn main() {
    tauri_plugin::Builder::new(COMMANDS)
        .android_path("android")
        .build();
}
