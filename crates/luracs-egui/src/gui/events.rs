//! Unified GUI-to-App outbox, separate from core [`luracs_core::AppEvent`]
//! and [`luracs_core::AppCommand`].
//!
//! Widgets only read manager/app state (`&...`) and push [`GuiEvent`]s into
//! their [`GuiEventQueue`] during `render()`; `LuRaCsApp` drains and dispatches
//! them once per frame in `handle_gui_events`.

use crate::gui::{ConfirmAction, MenuBarCommand};
use luracs_core::theme::ColorScheme;

/// UI-layer requests and notifications emitted by widgets to `LuRaCsApp`.
#[derive(Debug)]
pub enum GuiEvent {
    OpenImportDialog,
    OpenDataLibrary(Option<DataLibraryTab>),
    OpenUsbConnect,
    SwitchToSpectrumTab,
    SelectSpectrogram(String),
    Spectrogram(SpectrogramCommand),
    Connection(ConnectionCommand),
    Menu(MenuBarCommand),
    Confirm(ConfirmAction),
    SettingsApplied(SettingsSideEffects),
    AutoSetIsotopicEmissions,
    Command(luracs_core::AppCommand),
}

#[derive(Debug, Default)]
pub struct GuiEventQueue {
    events: Vec<GuiEvent>,
}

impl GuiEventQueue {
    #[must_use]
    pub const fn new() -> Self {
        Self { events: Vec::new() }
    }

    pub fn push(&mut self, event: GuiEvent) {
        self.events.push(event);
    }

    pub fn push_cmd(&mut self, cmd: luracs_core::AppCommand) {
        self.events.push(GuiEvent::Command(cmd));
    }

    pub fn drain(&mut self) -> Vec<GuiEvent> {
        std::mem::take(&mut self.events)
    }

    #[allow(dead_code)]
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
}

#[derive(Debug, Clone)]
pub enum SpectrogramCommand {
    Start {
        db_name: String,
        device: String,
        interval: f64,
        channel_truncation: usize,
    },
    Resume {
        db_name: String,
    },
    Pause {
        db_name: String,
    },
    Close {
        db_name: String,
    },
    /// Export the accumulated spectrum of a spectrogram to a new spectrum.
    ExportAccumulated {
        db_name: String,
        spectrum_name: String,
        remark: String,
    },
    /// Export a slice of a spectrogram (bounded by `selector_range`).
    ExportSelection {
        db_name: String,
        spectrum_name: String,
        remark: String,
        /// Reversed-row indices: `0` = newest row.
        row_range: (usize, usize),
    },
    /// Open the Data Library on the given tab (1 = Spectrograms, 2 = ROI data).
    ShowDataStore {
        tab: usize,
    },
    AddRoi {
        e_region: (f64, f64),
        alias: Option<String>,
    },
    ClearRois,
    ImportRois,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BleDeviceKind {
    Auto,
    Radiacode,
    Raysid,
}

impl BleDeviceKind {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Radiacode, Self::Raysid];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Radiacode => "RadiaCode",
            Self::Raysid => "RaySID",
        }
    }

    /// Resolve `Auto` using the advertised BLE device name.
    #[must_use]
    pub fn resolve(self, device_name: &str) -> Option<Self> {
        match self {
            Self::Auto => {
                let lower = device_name.to_ascii_lowercase();
                if lower.contains("radiacode") {
                    Some(Self::Radiacode)
                } else if lower.contains("raysid") {
                    Some(Self::Raysid)
                } else {
                    None
                }
            }
            other => Some(other),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsbDeviceKind {
    Auto,
    Radiacode,
    DigiBase,
    DigiBaseRh,
    DigiDart,
}

impl UsbDeviceKind {
    pub const ALL: [Self; 5] = [
        Self::Auto,
        Self::Radiacode,
        Self::DigiBase,
        Self::DigiBaseRh,
        Self::DigiDart,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Radiacode => "RadiaCode",
            Self::DigiBase => "digiBase",
            Self::DigiBaseRh => "digiBase-RH",
            Self::DigiDart => "digiDART",
        }
    }

    /// Resolve `Auto` using USB VID/PID first, then product name fallback.
    #[must_use]
    pub fn resolve(self, vendor_id: u16, product_id: u16, product_name: &str) -> Option<Self> {
        match self {
            Self::Auto => match (vendor_id, product_id) {
                (0x0483, 0xF123) => Some(Self::Radiacode),
                (0x0A2D, 0x001F) => Some(Self::DigiBaseRh),
                (0x0A2D, 0x0005) => Some(Self::DigiDart),
                (0x0A2D, _) => Some(Self::DigiBase),
                _ => {
                    let lower = product_name.to_ascii_lowercase();
                    if lower.contains("radiacode") {
                        Some(Self::Radiacode)
                    } else if lower.contains("digibase") {
                        Some(Self::DigiBase)
                    } else if lower.contains("digidart") {
                        Some(Self::DigiDart)
                    } else {
                        None
                    }
                }
            },
            other => Some(other),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkDeviceKind {
    DetectiveX,
    Identifinder400,
}

impl NetworkDeviceKind {
    pub const ALL: [Self; 2] = [Self::DetectiveX, Self::Identifinder400];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::DetectiveX => "Detective X",
            Self::Identifinder400 => "IdentiFINDER R400",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionCommand {
    Ble {
        name: String,
        address: String,
        kind: BleDeviceKind,
    },
    Usb {
        vendor_id: u16,
        product_id: u16,
        serial: Option<String>,
        product: String,
        kind: UsbDeviceKind,
    },
    Network {
        address: String,
        kind: NetworkDeviceKind,
        use_gps: bool,
    },
    SerialGps {
        port: String,
        baud_rate: u32,
    },
    MockGps,
    DisconnectGps,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DataLibraryTab {
    #[default]
    Spectrum,
    Spectrogram,
    Roi,
    UniqueInstruments,
    GenericInstruments,
}

#[derive(Debug, Clone, Default)]
pub struct SettingsSideEffects {
    pub color_scheme: Option<ColorScheme>,
    pub spectrogram_history_len: Option<usize>,
}
