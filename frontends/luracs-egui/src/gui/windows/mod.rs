//! Re-exports of promoted analytical/library panels (`luracs-egui-tools`) and
//! secondary dialogs/connections (`luracs-egui-dialogs`).

pub use luracs_egui_dialogs::{
    BibliographyWindow, BluetoothWindow, DiscoveredNetworkDevice, DocumentationWindow,
    DriverLibraryDialog, NetworkWindow, SerialDetectorWindow, SerialGpsWindow, SettingsDialog,
    UsbWindow, connections, detector_settings, settings,
};
pub use luracs_egui_tools::{
    CalibrationWindow, DataLibraryWindow, DeconvolutionWindow, EfficiencyWindow, PeakFeatureRow,
    PeakFeaturesWindow, PhotofractionWindow, ResolutionWindow, SnipWindow, deconvolution,
};
pub use luracs_egui_dialogs::settings::*;
pub use luracs_egui_tools::*;
