//! Connection dialogs for Bluetooth (BLE), USB, Network, RS-232 Serial,
//! Serial GPS, and third-party driver management.

mod ble;
mod driver_library;
mod network;
mod serial_detector;
mod serial_gps;
#[cfg(test)]
mod tests;
mod usb;

pub use ble::{BleScannedDevice, BluetoothWindow, sort_ble_devices};
pub use driver_library::DriverLibraryDialog;
pub use network::{DiscoveredNetworkDevice, NetworkWindow};
pub use serial_detector::SerialDetectorWindow;
pub use serial_gps::{SerialGpsWindow, SerialPortEntry};
pub use usb::{UsbScannedDevice, UsbWindow, sort_usb_devices};
