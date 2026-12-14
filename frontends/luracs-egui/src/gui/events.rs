//! Unified GUI-to-App outbox, separate from core [`luracs_core::AppEvent`]
//! and [`luracs_core::AppCommand`].
//!
//! Widgets only read manager/app state (`&...`) and push [`GuiAction`]s into
//! their [`GuiActionQueue`] during `render()`; `Gui` drains and dispatches
//! them once per frame in `handle_gui_actions`.

use std::collections::BTreeMap;
use std::path::PathBuf;

use luracs_core::theme::ColorScheme;

use crate::gui::workbench::{PanelId, SelectionContext};

/// UI-layer requests and notifications emitted by widgets to `Gui`.
#[derive(Debug)]
pub enum GuiAction {
    OpenImportDialog,
    OpenDataLibrary(Option<DataLibraryTab>),
    OpenUsbConnect,
    OpenDetectorSettings(String),
    SelectSpectrogram(String),
    FocusOrOpenPanel(PanelId),
    SetSelection(SelectionContext),
    EditRoi {
        spectrum: String,
        roi_tag: String,
    },
    Spectrogram(SpectrogramCommand),
    Connection(ConnectionCommand),
    SettingsApplied(SettingsSideEffects),
    ResetBuiltInLayouts,
    ExportLayouts(PathBuf),
    ImportLayouts(PathBuf),
    AutoSetIsotopicEmissions,
    Command(Box<luracs_core::AppCommand>),
}

#[derive(Debug, Default)]
pub struct GuiActionQueue {
    actions: Vec<GuiAction>,
}

impl GuiActionQueue {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            actions: Vec::new(),
        }
    }

    pub fn push(&mut self, action: GuiAction) {
        self.actions.push(action);
    }

    pub fn push_cmd(&mut self, cmd: luracs_core::AppCommand) {
        self.actions.push(GuiAction::Command(Box::new(cmd)));
    }

    pub fn drain(&mut self) -> Vec<GuiAction> {
        std::mem::take(&mut self.actions)
    }

    #[allow(dead_code)]
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.actions.is_empty()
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
    pub keybindings: Option<BTreeMap<String, String>>,
}
