//! Connection dialogs for Bluetooth (BLE), USB, Network, and Serial GPS devices.
//!
//! Ported from:
//! - `luracs/gui/windows/connection_window_bluetooth.py`
//! - `luracs/gui/windows/connection_window_usb.py`
//! - `luracs/gui/dialogs/connect_network_device.py`
//! - `luracs/gui/dialogs/connect_serial_gps.py`

mod ble;
mod driver_library;
mod network;
mod serial_gps;
#[cfg(test)]
mod tests;
mod usb;

pub use ble::{BleScannedDevice, BluetoothWindow, sort_ble_devices};
pub use driver_library::DriverLibraryDialog;
pub use network::NetworkWindow;
pub use serial_gps::{SerialGpsWindow, SerialPortEntry};
pub use usb::{UsbScannedDevice, UsbWindow, sort_usb_devices};
