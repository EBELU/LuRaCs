//! Secondary OS viewport dialogs and connection modals (settings, detector
//! settings, USB/BLE/network/serial connections, documentation, and bibliography).

#![allow(ambiguous_glob_reexports)]
#![allow(clippy::cargo_common_metadata)]
#![allow(clippy::len_without_is_empty)]
#![allow(clippy::multiple_crate_versions)]
#![allow(clippy::struct_excessive_bools)]
#![allow(clippy::too_long_first_doc_paragraph)]
#![allow(clippy::too_many_lines)]
#![allow(dead_code, reason = "egui dialog API used by workbench and tests")]
#![allow(missing_debug_implementations)]
#![expect(clippy::mod_module_files, reason = "self-imposed: allow mod files")]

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
