//! Unified GUI-to-App outbox, separate from core [`luracs_core::AppEvent`]
//! and [`luracs_core::AppCommand`].
//!
//! Widgets only read manager/app state (`&...`) and push [`GuiEvent`]s into
//! their [`GuiEventQueue`] during `render()`; `EguiApp` drains and dispatches
//! them once per frame in `handle_gui_events`.

use crate::gui::{ConfirmAction, MenuBarCommand};
use luracs_core::theme::ColorScheme;

/// UI-layer requests and notifications emitted by widgets to `EguiApp`.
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

pub use luracs_core::{BleDeviceKind, ConnectionCommand, NetworkDeviceKind, UsbDeviceKind};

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
