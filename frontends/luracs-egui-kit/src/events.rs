//! Unified GUI-to-App outbox, separate from core [`luracs_core::AppEvent`]
//! and [`luracs_core::AppCommand`].
//!
//! Widgets only read manager/app state (`&...`) and push [`GuiAction`]s into
//! their [`GuiActionQueue`] during `render()`; `Gui` drains and dispatches
//! them once per frame in `handle_gui_actions`.

use std::collections::BTreeMap;
use std::path::PathBuf;

use luracs_core::theme::ColorScheme;

use crate::layouts::PanelId;

pub use luracs_core::{
    BleDeviceKind, ConnectionCommand, NetworkDeviceKind, SerialDeviceKind, UsbDeviceKind,
};

/// Currently inspected entity driving the contextual Inspector panel.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum SelectionContext {
    /// Multiple 1D spectra overlaid in Combined mode with no single spectrum selected.
    CombinedSpectra,
    /// Connected detector identified by its device name.
    Detector(String),
    /// Geospatial map panel is active.
    Map,
    /// No workbench entity is currently selected.
    #[default]
    None,
    /// Specific ROI belonging to a spectrum.
    Roi {
        /// Unique ROI tag in `RoiManager`.
        roi_tag: String,
        /// Owning spectrum name in `SpectrumManager`.
        spectrum: String,
    },
    /// Active 2D spectrogram logger identified by name.
    Spectrogram(String),
    /// Active 1D spectrum identified by its name in `SpectrumManager`.
    Spectrum(String),
}

/// Tab selector for [`GuiAction::OpenDataLibrary`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DataLibraryTab {
    /// Generic detector model profiles tab.
    GenericInstruments,
    /// Saved regions of interest tab.
    Roi,
    /// Saved 2D spectrograms tab.
    Spectrogram,
    /// Saved 1D spectra tab.
    #[default]
    Spectrum,
    /// Specific calibrated detector instances tab.
    UniqueInstruments,
}

/// UI-layer requests and notifications emitted by widgets to `Gui`.
#[derive(Debug)]
pub enum GuiAction {
    /// Automatically matches nuclide emission lines to active spectrum ROIs.
    AutoSetIsotopicEmissions,
    /// Enqueues a core [`luracs_core::AppCommand`] for `AppCore::tick`.
    Command(Box<luracs_core::AppCommand>),
    /// Forwards a device/GPS connection request.
    Connection(ConnectionCommand),
    /// Opens the ROI edit modal for a specific ROI on the Spectrum screen.
    EditRoi {
        /// Tag of the ROI to edit.
        roi_tag: String,
        /// Owning spectrum name in `SpectrumManager`.
        spectrum: String,
    },
    /// Exports the current workbench layout store to a JSON file.
    ExportLayouts(PathBuf),
    /// Focuses or opens a dockable workbench panel.
    FocusOrOpenPanel(PanelId),
    /// Imports and activates a workbench layout store from a JSON file.
    ImportLayouts(PathBuf),
    /// Focuses or opens the Data Library panel, optionally activating a specific tab.
    OpenDataLibrary(Option<DataLibraryTab>),
    /// Opens the Settings dialog directly on the configuration section for a named detector.
    OpenDetectorSettings(String),
    /// Opens the OS file picker to import a background spectrum file for a target spectrum.
    OpenImportBackgroundDialog(String),
    /// Opens the OS file picker to import spectra, spectrograms, or ROIs.
    OpenImportDialog,
    /// Opens the dockable Spectrum Edit panel targeting a specific loaded spectrum.
    OpenSpectrumEdit(String),
    /// Opens the Connections Hub on the USB tab.
    OpenUsbConnect,
    /// Resets all built-in workbench layout presets to factory defaults.
    ResetBuiltInLayouts,
    /// Selects a named spectrogram and focuses the Spectrogram panel.
    SelectSpectrogram(String),
    /// Updates the contextual Inspector selection.
    SetSelection(SelectionContext),
    /// Applies non-persistent UI side effects produced when Settings are committed.
    SettingsApplied(SettingsSideEffects),
    /// Forwards a spectrogram-specific UI command.
    Spectrogram(SpectrogramCommand),
}

/// Per-widget outbox accumulating [`GuiAction`]s during a single render pass.
#[derive(Debug, Default)]
pub struct GuiActionQueue {
    actions: Vec<GuiAction>,
}

/// Side effects emitted when Settings changes are committed and require live UI synchronization.
#[derive(Debug, Clone, Default)]
pub struct SettingsSideEffects {
    /// Updated color rotator scheme for real-time and spectrogram ROI plots, if changed.
    pub color_scheme: Option<ColorScheme>,
    /// Updated user keybinding override map (`command_id -> chord`), if changed.
    pub keybindings: Option<BTreeMap<String, String>>,
    /// Updated maximum spectrogram history ring-buffer length, if changed.
    pub spectrogram_history_len: Option<usize>,
}

/// Spectrogram lifecycle, export, and ROI actions emitted by spectrogram widgets.
#[derive(Debug, Clone)]
pub enum SpectrogramCommand {
    /// Adds an energy-bounded ROI (`keV`) to the spectrogram view.
    AddRoi {
        /// Optional human-readable ROI alias.
        alias: Option<String>,
        /// `(low_kev, high_kev)` energy bounds.
        e_region: (f64, f64),
    },
    /// Clears all spectrogram ROIs.
    ClearRois,
    /// Closes and removes a spectrogram logger from memory.
    Close {
        /// Spectrogram logger name.
        db_name: String,
    },
    /// Exports the full accumulated spectrum of a spectrogram to a new spectrum.
    ExportAccumulated {
        /// Source spectrogram logger name.
        db_name: String,
        /// User remark stored in the exported spectrum metadata.
        remark: String,
        /// Target spectrum name.
        spectrum_name: String,
    },
    /// Exports a time-slice of a spectrogram (bounded by `row_range`) to a new spectrum.
    ExportSelection {
        /// Source spectrogram logger name.
        db_name: String,
        /// User remark stored in the exported spectrum metadata.
        remark: String,
        /// Reversed-row indices (`0` = newest row).
        row_range: (usize, usize),
        /// Target spectrum name.
        spectrum_name: String,
    },
    /// Opens a file picker to import spectrogram ROIs from an XML file.
    ImportRois,
    /// Pauses an active spectrogram logger.
    Pause {
        /// Spectrogram logger name.
        db_name: String,
    },
    /// Resumes a paused spectrogram logger.
    Resume {
        /// Spectrogram logger name.
        db_name: String,
    },
    /// Starts a new live spectrogram logger attached to a connected detector.
    Start {
        /// Number of leading/trailing channels to keep (`0` keeps all).
        channel_truncation: usize,
        /// Source detector name.
        db_name: String,
        /// Source detector name.
        device: String,
        /// Sampling interval in seconds (`s`).
        interval: f64,
    },
}

impl GuiActionQueue {
    /// Drains and returns all queued [`GuiAction`]s, leaving the queue empty.
    pub fn drain(&mut self) -> Vec<GuiAction> {
        std::mem::take(&mut self.actions)
    }

    /// Returns `true` if no actions are currently queued.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.actions.is_empty()
    }

    /// Creates an empty [`GuiActionQueue`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            actions: Vec::new(),
        }
    }

    /// Enqueues a single [`GuiAction`].
    pub fn push(&mut self, action: GuiAction) {
        self.actions.push(action);
    }

    /// Wraps a core [`luracs_core::AppCommand`] in [`GuiAction::Command`] and enqueues it.
    pub fn push_cmd(&mut self, cmd: luracs_core::AppCommand) {
        self.actions.push(GuiAction::Command(Box::new(cmd)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gui_action_queue_push_drain_and_is_empty() {
        let mut queue = GuiActionQueue::new();
        assert!(queue.is_empty());

        queue.push(GuiAction::OpenImportDialog);
        queue.push(GuiAction::OpenDataLibrary(Some(DataLibraryTab::Spectrum)));
        queue.push(GuiAction::SetSelection(SelectionContext::Map));
        queue.push(GuiAction::SettingsApplied(SettingsSideEffects::default()));
        queue.push(GuiAction::Spectrogram(SpectrogramCommand::ClearRois));
        queue.push_cmd(luracs_core::AppCommand::RemoveSpectrum {
            name: "s1".to_owned(),
        });

        assert!(!queue.is_empty());
        let drained = queue.drain();
        assert_eq!(drained.len(), 6);
        assert!(queue.is_empty());
    }
}
