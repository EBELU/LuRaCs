//! Secondary OS viewport dialogs and connection modals (settings, detector
//! settings, USB/BLE/network/serial connections, documentation, and bibliography).

extern crate craft_ui_contract as craft_ui;

pub mod connections;
pub mod detector_settings;
mod documentation;
pub mod settings;

pub use connections::{
    BluetoothWindow, DiscoveredNetworkDevice, DriverLibraryDialog, NetworkWindow,
    SerialDetectorWindow, SerialGpsWindow, UsbWindow,
};
pub use documentation::{BibliographyWindow, DocumentationWindow};
pub use settings::*;
