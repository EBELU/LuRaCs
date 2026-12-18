//! Auxiliary tool windows, connection dialogs, data library, and settings dialogs.

pub mod connections;
pub use luracs_egui_tools::deconvolution;
pub mod detector_settings;
mod documentation;
pub mod settings;

pub use connections::{
    BluetoothWindow, DriverLibraryDialog, NetworkWindow, SerialGpsWindow, UsbWindow,
};
pub use documentation::{BibliographyWindow, DocumentationWindow};
pub use luracs_egui_tools::*;
pub use settings::*;
