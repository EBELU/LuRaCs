mod ble;
mod usb;

use tauri::AppHandle;

pub fn register_bridges(app: &AppHandle) {
    usb::register_usb_bridge(app);
    ble::register_ble_bridge(app);
}
