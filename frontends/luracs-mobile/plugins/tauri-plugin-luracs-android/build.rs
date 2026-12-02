const COMMANDS: &[&str] = &["ping", "list_usb_devices"];

fn main() {
    tauri_plugin::Builder::new(COMMANDS)
        .android_path("android")
        .build();
}
