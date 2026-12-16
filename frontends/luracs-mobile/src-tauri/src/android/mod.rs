//! Android-only hardware transport bridge registration for `luracs_clients`.

mod ble;
mod usb;

use tauri::AppHandle;

/// Registers the Android USB Host and BLE GATT backends with `luracs_clients`.
pub fn register_bridges(app: &AppHandle) {
    usb::register_usb_bridge(app);
    ble::register_ble_bridge(app);
}
