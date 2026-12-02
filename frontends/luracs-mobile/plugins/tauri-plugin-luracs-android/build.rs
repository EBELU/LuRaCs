const COMMANDS: &[&str] = &[
    "ping",
    "list_usb_devices",
    "open_usb_device_fd",
    "close_usb_device_fd",
];

fn main() {
    tauri_plugin::Builder::new(COMMANDS)
        .android_path("android")
        .build();
}
