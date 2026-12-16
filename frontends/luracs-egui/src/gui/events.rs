//! Unified GUI-to-App outbox, separate from core [`luracs_core::AppEvent`]
//! and [`luracs_core::AppCommand`].
//!
//! Widgets only read manager/app state (`&...`) and push [`GuiAction`]s into
//! their [`GuiActionQueue`] during `render()`; `Gui` drains and dispatches
//! them once per frame in `handle_gui_actions`.

use luracs_core::theme::ColorScheme;

/// UI-layer requests and notifications emitted by widgets to [`crate::Gui`].
#[derive(Debug)]
pub enum GuiAction {
    /// Opens the native file picker to import spectra, spectrograms, or ROIs.
    OpenImportDialog,
    /// Opens the floating data library window, optionally selecting a specific tab.
    OpenDataLibrary(Option<DataLibraryTab>),
    /// Opens the USB detector discovery and connection window.
    OpenUsbConnect,
    /// Opens the settings dialog focused on the named detector.
    OpenDetectorSettings(String),
    /// Selects the named spectrogram and switches the top workspace to the Spectrogram screen.
    SelectSpectrogram(String),
    /// Dispatches a spectrogram lifecycle or ROI command.
    Spectrogram(SpectrogramCommand),
    /// Dispatches a detector or GPS connection request.
    Connection(ConnectionCommand),
    /// Applies UI-only side effects after committing settings changes.
    SettingsApplied(SettingsSideEffects),
    /// Matches nuclide emission lines against current spectrum ROIs and shows a summary modal.
    AutoSetIsotopicEmissions,
    /// Forwards a backend [`luracs_core::AppCommand`] to `AppCore`.
    Command(Box<luracs_core::AppCommand>),
}

/// Per-widget outbox collecting [`GuiAction`]s emitted during `render()`.
#[derive(Debug, Default)]
pub struct GuiActionQueue {
    actions: Vec<GuiAction>,
}

impl GuiActionQueue {
    /// Creates an empty action queue.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            actions: Vec::new(),
        }
    }

    /// Enqueues a [`GuiAction`] to be dispatched at the end of the frame.
    pub fn push(&mut self, action: GuiAction) {
        self.actions.push(action);
    }

    /// Wraps a backend [`luracs_core::AppCommand`] in [`GuiAction::Command`] and enqueues it.
    pub fn push_cmd(&mut self, cmd: luracs_core::AppCommand) {
        self.actions.push(GuiAction::Command(Box::new(cmd)));
    }

    /// Drains all queued actions in insertion order, leaving the queue empty.
    pub fn drain(&mut self) -> Vec<GuiAction> {
        std::mem::take(&mut self.actions)
    }

    /// Returns `true` if no actions are currently queued.
    #[allow(dead_code)]
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.actions.is_empty()
    }
}

/// Spectrogram lifecycle, export, and ROI commands emitted by the spectrogram UI.
#[derive(Debug, Clone)]
pub enum SpectrogramCommand {
    /// Starts a new spectrogram logger writing to `db_name` from `device`.
    Start {
        /// Target SQLite database name for the spectrogram.
        db_name: String,
        /// Source detector name.
        device: String,
        /// Integration interval per spectrogram row in seconds.
        interval: f64,
        /// Maximum channel count retained per row (`0` for full spectrum).
        channel_truncation: usize,
    },
    /// Resumes a paused spectrogram logger.
    Resume {
        /// Database name of the spectrogram to resume.
        db_name: String,
    },
    /// Pauses an active spectrogram logger.
    Pause {
        /// Database name of the spectrogram to pause.
        db_name: String,
    },
    /// Closes and unloads a spectrogram logger.
    Close {
        /// Database name of the spectrogram to close.
        db_name: String,
    },
    /// Exports the accumulated spectrum of a spectrogram to a new spectrum.
    ExportAccumulated {
        /// Source spectrogram database name.
        db_name: String,
        /// Display name for the exported spectrum.
        spectrum_name: String,
        /// Free-form remark stored on the exported spectrum.
        remark: String,
    },
    /// Exports a time slice of a spectrogram bounded by `row_range`.
    ExportSelection {
        /// Source spectrogram database name.
        db_name: String,
        /// Display name for the exported spectrum.
        spectrum_name: String,
        /// Free-form remark stored on the exported spectrum.
        remark: String,
        /// Reversed-row index bounds `(start, end)` where `0` is the newest row.
        row_range: (usize, usize),
    },
    /// Adds a new spectrogram energy ROI.
    AddRoi {
        /// Energy window `(low_kev, high_kev)` in keV.
        e_region: (f64, f64),
        /// Optional human-readable alias for the ROI.
        alias: Option<String>,
    },
    /// Removes all spectrogram ROIs.
    ClearRois,
    /// Opens a file picker to import spectrogram ROIs from XML.
    ImportRois,
}

pub use luracs_core::{BleDeviceKind, ConnectionCommand, NetworkDeviceKind, UsbDeviceKind};

/// Target tab inside the floating data library window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DataLibraryTab {
    /// Saved spectra tab.
    #[default]
    Spectrum,
    /// Saved spectrograms tab.
    Spectrogram,
    /// Saved ROI templates tab.
    Roi,
    /// Serial-numbered instrument profiles tab.
    UniqueInstruments,
    /// Generic detector model profiles tab.
    GenericInstruments,
}

/// UI-level side effects triggered when settings are applied.
#[derive(Debug, Clone, Default)]
pub struct SettingsSideEffects {
    /// Updated color rotator scheme for live plots, if changed.
    pub color_scheme: Option<ColorScheme>,
    /// Updated spectrogram in-memory row history length, if changed.
    pub spectrogram_history_len: Option<usize>,
}
