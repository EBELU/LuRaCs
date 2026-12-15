//! Centralized event and command types.
//!
//! Replaces direct cross-manager mutable borrows with an asynchronous
//! inbox/outbox event-driven architecture (EDA). Both Headless mode
//! and the GUI share this exact same event pipeline.
//!
//! This module is a pure leaf module with zero imports from manager modules.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Map, Value};

use crate::core::instrument_library::{Instrument, InstrumentLibraryEvent};
use crate::core::nuclide_library::NuclideLibraryEvent;
use crate::core::roi_manager::RoiSettingsPatch;
use crate::settings::SettingsEvent;
use crate::spectrogram::{Spectrogram, SpectrogramConfig, WrappedSpectrogramData};
use crate::theme::ThemeManagerEvent;
use luracs_clients::{
    ConnectionType, DeviceAddress, DeviceCommand, DeviceKind, DeviceState, GpsData, SettingValue,
    WrappedRealTimePackage, WrappedSpectrumPackage, WrappedStatusPackage,
};
use luracs_domain::{Emission, Roi, SpectrumData, UniqueInstrument};
use luracs_io::{InstrumentData, ParsedData};
use luracs_numerics::{BkgType, FitType};

// ===========================================================================
// Shared Event Payloads & Supporting Types
// ===========================================================================

pub use luracs_clients::link::ble::BleDeviceInfo;
pub use luracs_clients::usb_scan::UsbDeviceInfo;

// ===========================================================================
// Application Commands
// ===========================================================================

/// Commands requesting state changes across managers or from UI/CLI.
#[derive(Debug)]
pub enum AppCommand {
    CreateSpectrum {
        name: String,
        channels: usize,
        connection: Option<String>,
        load_calibration: bool,
    },
    RemoveSpectrum {
        name: String,
    },
    UpdateForeground {
        name: String,
        package: WrappedSpectrumPackage,
    },
    AddSpectrogram {
        name: String,
        spectrogram: std::sync::Arc<std::sync::Mutex<Option<Spectrogram>>>,
    },
    CloseSpectrogram {
        name: String,
    },
    ResizeSpectrogramDeque(usize),
    SetSpectrogramPaused {
        name: String,
        paused: bool,
    },
    AddSpectrogramRoi {
        e_region: (f64, f64),
        alias: Option<String>,
        emission: Option<Emission>,
    },
    RemoveSpectrogramRoi {
        tag: String,
    },
    ClearSpectrogramRois,
    SetSpectrogramRoiEditMode(bool),
    UpdateSpectrogramRoiBounds {
        tag: String,
        e_region: (f64, f64),
        recompute: bool,
    },
    UpdateSpectrogramRoiAlias {
        tag: String,
        alias: String,
    },
    StartAcquisitionAll,
    StopAcquisitionAll,
    ResetAllSpectra,
    DisconnectAllDevices,
    FitRoi {
        tag: String,
        update_all: bool,
    },
    SetRoiEmission {
        tag: String,
        emission: Option<Emission>,
    },
    RefitRois {
        spectrum_name: Option<String>,
        roi_tag: Option<String>,
        use_chi2: bool,
    },
    SetRoiOwner {
        tag: String,
        owner: Option<String>,
    },
    AddRoi(Box<NewRoi>),
    RemoveRoi {
        tag: String,
    },
    CalibrateSpectrum {
        name: String,
        coefficients: Vec<f64>,
    },
    ImportSpectrumBundle(Box<SpectrumImportBundle>),
    SetTheme {
        name: String,
    },
    SetSpectrumVisibility {
        name: String,
        visible: bool,
    },
    SetSpectrumColor {
        name: String,
        role: String,
        color: luracs_domain::Color,
    },
    ClearSpectrumBackground {
        name: String,
    },
    DisconnectDevice {
        name: String,
        remove_spectrum: bool,
    },
    SetRoiCps(bool),
    TrackSelectedNuclide {
        id: iridium::NuclideId,
        show: bool,
        color: luracs_domain::Color,
    },
    AddAndSelectRoi(Box<NewRoi>),
    AddAndFitRoi(Box<NewRoi>),
    AddRois(Vec<NewRoi>),
    AddAndFitRois(Vec<NewRoi>),
    PasteRoiAt {
        center_x: f64,
        owner_spectrum: Option<String>,
        width: f64,
    },
    ClearAllRois,
    SelectRoi(Option<String>),
    SetRoiBoundRaw {
        tag: String,
        bounds: (f64, f64),
        refit: bool,
    },
    SetRoiBkgSub(bool),
    SetInstrumentCalibration {
        instrument_name: String,
        degree: u32,
        coefficients: Vec<f64>,
        ref_channels: Vec<f64>,
        ref_energies: Vec<f64>,
    },
    SetInstrumentResolution {
        instrument_name: String,
        include_all_of_model: bool,
        params: Vec<f64>,
        energies: Vec<f64>,
        fwhms: Vec<(f64, f64)>,
    },
    SetInstrumentEfficiency {
        instrument_name: String,
        include_all_of_model: bool,
        params: Vec<(f64, f64)>,
        energies: Vec<f64>,
        efficiencies: Vec<(f64, f64)>,
    },
    CreateDeconvolvedSpectrum {
        name: String,
        source_name: Option<String>,
        channels: usize,
        x_axis: ndarray::Array1<f64>,
        data: luracs_domain::SpectrumData,
    },
    RunFileIndex,
    LoadLibrarySpectrum {
        bundle: Box<SpectrumImportBundle>,
        options: ImportOptions,
    },
    LoadLibrarySpectrogram {
        name: String,
        library_dir: std::path::PathBuf,
        config: SpectrogramConfig,
    },
    LoadRoisToSpectrum(Vec<luracs_domain::Roi>),
    LoadRoisToSpectrogram(Vec<luracs_domain::Roi>),
    DeleteLibraryFile {
        kind: IndexKind,
        path: std::path::PathBuf,
        instrument_key: Option<String>,
    },
    UpdateLibrarySpectrum {
        old_path: std::path::PathBuf,
        spectrum: Box<luracs_domain::Spectrum>,
    },
    RenameLibrarySpectrogram {
        old_path: std::path::PathBuf,
        new_path: std::path::PathBuf,
    },
    UpdateLibraryRois {
        old_path: std::path::PathBuf,
        name: String,
        rois: Vec<luracs_domain::Roi>,
    },
    SaveLibraryInstrument {
        old_key: Option<String>,
        instrument: Box<Instrument>,
    },
    SetTabbedSpectrumView(bool),
    ConnectDevice {
        address: DeviceAddress,
        kind: DeviceKind,
        connection: ConnectionType,
        use_gps: bool,
    },
    /// Attach a simulated mock detector device.
    AddMockDevice,
    RetryBluetooth {
        name: String,
    },
    ConnectSerialGps {
        port: String,
        baud_rate: u32,
    },
    ConnectMockGps,
    DisconnectGps,
    /// Inject a GPS reading obtained from an external platform source.
    PushExternalGpsData(GpsData),
    StartSpectrogram {
        db_name: String,
        device: String,
        interval: f64,
        channel_truncation: usize,
    },
    ExportDataLibrary {
        zip_path: PathBuf,
    },
    ImportDataLibrary {
        zip_path: PathBuf,
    },
    ImportDriverFiles {
        files: Vec<PathBuf>,
    },
    ImportPaths {
        paths: Vec<PathBuf>,
    },
    UpdateRoiSettings {
        tag: String,
        patch: RoiSettingsPatch,
    },
    SendDeviceCommand {
        name: String,
        command: DeviceCommand,
    },
    SaveSpectrumToLibrary {
        name: String,
    },
    SaveRoisToLibrary {
        name: String,
        owner_spectrum: Option<String>,
    },
    SetSpectrumBackground {
        target_spectrum: String,
        background: SpectrumData,
    },
    ExportSpectrogramToSpectrum {
        db_name: String,
        spectrum_name: String,
        remark: String,
        row_range: Option<(usize, usize)>,
    },
}

// ===========================================================================
// Unified Application Event
// ===========================================================================

/// Unified event envelope (past-tense notifications emitted by managers).
#[derive(Debug)]
pub enum AppEvent {
    Run(RunManagerEvent),
    Spectrum(SpectrumManagerEvent),
    Roi(RoiManagerEvent),
    Spectrogram(Box<SpectrogramManagerEvent>),
    FileIndex(FileIndexEvent),
    Io(IoManagerEvent),
    Theme(ThemeManagerEvent),
    Instrument(Box<InstrumentLibraryEvent>),
    Nuclide(NuclideLibraryEvent),
    Settings(SettingsEvent),
}

#[derive(Debug, Clone)]
pub enum FileIndexEvent {
    ItemAdded { which: IndexKind, path: PathBuf },
    IndexUpdated { which: IndexKind },
}

#[derive(Debug, Clone, Copy)]
pub struct ImportOptions {
    pub external_import: bool,
    pub load_rois_on_import: bool,
    pub load_instrument_on_import: bool,
    pub tabbed_spectrum_view: bool,
    pub load_calibration_from_instrument: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IndexKind {
    Spectrum,
    Spectrogram,
    Roi,
    UniqueInstrument,
    GenericInstrument,
}

#[derive(Debug, Clone)]
pub enum IoManagerEvent {
    StatusMessage(String),
    Error { title: String, message: String },
}

#[derive(Debug, Clone)]
pub struct MappingBuffer {
    pub timestamps: Vec<f64>,
    pub gps: Vec<Option<GpsData>>,
    pub count_rate: Vec<f64>,
    pub dose_rate: Vec<f64>,
    /// Per-ROI count rate history, keyed by `SpectrogramRoi::tag`.
    /// Shared via `Arc` with the paired `RoiCountsUpdated` event so the
    /// same arrays aren't duplicated.
    pub roi_counts: Arc<HashMap<String, Vec<f64>>>,
}

/// New ROI specification.
#[derive(Debug, Clone)]
pub struct NewRoi {
    pub x_low: f64,
    pub x_high: f64,
    pub alias: Option<String>,
    pub owner_spectrum: Option<String>,
    pub fit_type: FitType,
    pub bkg_type: BkgType,
    pub bkg_est_channels: usize,
    pub merge: bool,
    pub movable: bool,
    pub weighting: luracs_numerics::RoiWeighting,
    pub emission: Option<Emission>,
    pub meta: Map<String, Value>,
}

#[derive(Debug, Clone)]
pub enum RoiManagerEvent {
    /// A new ROI was added to the registry.
    Created { tag: String },
    /// An ROI's computed data was updated for a specific spectrum.
    Updated {
        tag: String,
        spectrum: String,
        data: Box<Roi>,
    },
    /// An ROI was removed from the registry.
    Deleted { tag: String },
    /// "Show spectrum as CPS" toggle changed.
    CpsChanged(bool),
    /// "Subtract background" toggle changed.
    BkgSubChanged(bool),
}

// ===========================================================================
// Manager Events (past-tense notifications emitted by managers)
// ===========================================================================

#[derive(Debug, Clone)]
pub enum RunManagerEvent {
    // ---- Device data ---------------------------------------------------
    RealTimeUpdated {
        name: String,
        data: WrappedRealTimePackage,
    },
    StatusUpdated {
        name: String,
        data: WrappedStatusPackage,
    },
    SpectrumUpdated {
        name: String,
        data: WrappedSpectrumPackage,
    },
    RealTimeBuffersUpdated {
        name: String,
        cps: Vec<f64>,
        dr: Vec<f64>,
    },

    // ---- Device lifecycle ---------------------------------------------
    /// A new device wrapper was constructed (before connecting).
    DeviceWrapped {
        name: String,
    },
    DeviceStateUpdated {
        name: String,
        state: DeviceState,
    },
    DeviceConnected {
        name: String,
    },
    DeviceRemoved {
        name: String,
    },
    DeviceError {
        name: String,
        error: String,
    },
    DeviceSettingsUpdated {
        name: String,
        values: HashMap<String, SettingValue>,
    },
    DeviceSettingApplied {
        name: String,
        id: String,
        result: Result<(), String>,
    },

    /// Emitted after a device connects so `SpectrumManager` can create the
    /// matching live spectrum.
    DeviceSpectrumRequested {
        device_name: String,
        channels: usize,
        connection: String,
    },
    /// Emitted on device removal so `SpectrumManager` can drop the matching spectrum.
    DeviceSpectrumRemovalRequested {
        name: String,
    },

    // ---- GPS -----------------------------------------------------------
    GpsConnection(bool),
    GpsUpdated(GpsData),
    DeviceGpsUpdated {
        name: String,
        data: GpsData,
    },
    GpsError {
        title: String,
        message: String,
    },

    // ---- Shutdown ------------------------------------------------------
    ShutdownStarted,
    ShutdownFinished,

    // ---- Bluetooth -----------------------------------------------------
    BluetoothFound(Vec<BleDeviceInfo>),
    BluetoothError(String),

    // ---- USB -----------------------------------------------------------
    UsbFound(Vec<UsbDeviceInfo>),
}

#[derive(Debug, Clone)]
pub enum SpectrogramManagerEvent {
    Started {
        name: String,
    },
    Closed {
        name: String,
    },
    DequeResized,
    /// Forwarded snapshot from a `Spectrogram`.
    DataUpdated {
        name: String,
        data: Arc<WrappedSpectrogramData>,
    },
    RoiAdded {
        roi: SpectrogramRoi,
    },
    RoiUpdated {
        roi: SpectrogramRoi,
    },
    RoiRemoved {
        roi: SpectrogramRoi,
    },
    RoiCountsUpdated {
        logger_name: String,
        counts: Arc<HashMap<String, Vec<f64>>>,
    },
    MapBufferUpdated {
        logger_name: String,
        buffer: MappingBuffer,
    },
}

#[derive(Debug, Clone)]
pub struct SpectrogramRoi {
    pub tag: String,
    pub alias: String,
    /// Energy bounds in keV.
    pub e_region: (f64, f64),
    /// Captured from `roi_edit_mode` at add time (Python parity).
    /// View code should consult `SpectrogramManager::roi_edit_mode` for the
    /// live toggle rather than this field.
    pub movable: bool,
    pub emission: Option<Emission>,
}

/// Parameter bundle for `import_spectrum`, replacing Python's loosely-typed
/// `data_dict`.
#[derive(Debug, Clone, Default)]
pub struct SpectrumImportBundle {
    pub name: String,
    pub foreground: Option<SpectrumData>,
    pub background: Option<SpectrumData>,
    pub calibration: Option<Vec<f64>>,
    pub peaks: Vec<Roi>,
    pub instrument: Option<UniqueInstrument>,
    pub remark: Option<String>,
    pub instrument_model: Option<String>,
    pub instrument_id: Option<String>,
}

#[derive(Debug, Clone)]
pub enum SpectrumManagerEvent {
    SpectrumCreated(String),
    SpectrumUpdated(String),
    SpectrumRemoved(String),
    /// Emitted after a rename with both old and new spectrum names.
    SpectrumRenamed {
        old_name: String,
        new_name: String,
    },
    /// `(spectrum_name, "bkg")` — the second field is a Python quirk preserved
    /// for parity with the original signal signature.
    BackgroundRemoved(String, String),
    VisibilityChanged(String, bool),
    /// Emitted when an unknown-instrument import had to be saved to disk.
    NewInstrumentLoaded(PathBuf),
    ColorUpdated(String),
    /// Emitted when imported spectrum peaks should be registered as ROIs.
    PeaksImported(Vec<NewRoi>),
    /// Emitted when an imported spectrum carries an instrument for IoManager to persist/register.
    InstrumentDiscovered(Box<UniqueInstrument>),
}

impl From<FileIndexEvent> for AppEvent {
    fn from(ev: FileIndexEvent) -> Self {
        Self::FileIndex(ev)
    }
}

impl From<InstrumentLibraryEvent> for AppEvent {
    fn from(ev: InstrumentLibraryEvent) -> Self {
        Self::Instrument(Box::new(ev))
    }
}

impl From<IoManagerEvent> for AppEvent {
    fn from(ev: IoManagerEvent) -> Self {
        Self::Io(ev)
    }
}

impl From<NuclideLibraryEvent> for AppEvent {
    fn from(ev: NuclideLibraryEvent) -> Self {
        Self::Nuclide(ev)
    }
}

impl From<RoiManagerEvent> for AppEvent {
    fn from(ev: RoiManagerEvent) -> Self {
        Self::Roi(ev)
    }
}

impl From<RunManagerEvent> for AppEvent {
    fn from(ev: RunManagerEvent) -> Self {
        Self::Run(ev)
    }
}

impl From<SettingsEvent> for AppEvent {
    fn from(ev: SettingsEvent) -> Self {
        Self::Settings(ev)
    }
}

impl From<SpectrogramManagerEvent> for AppEvent {
    fn from(ev: SpectrogramManagerEvent) -> Self {
        Self::Spectrogram(Box::new(ev))
    }
}

impl From<SpectrumManagerEvent> for AppEvent {
    fn from(ev: SpectrumManagerEvent) -> Self {
        Self::Spectrum(ev)
    }
}

impl From<ThemeManagerEvent> for AppEvent {
    fn from(ev: ThemeManagerEvent) -> Self {
        Self::Theme(ev)
    }
}

impl Default for ImportOptions {
    fn default() -> Self {
        Self {
            external_import: false,
            load_rois_on_import: true,
            load_instrument_on_import: true,
            tabbed_spectrum_view: false,
            load_calibration_from_instrument: true,
        }
    }
}

impl NewRoi {
    pub fn new(x_low: f64, x_high: f64) -> Self {
        Self {
            x_low,
            x_high,
            alias: None,
            owner_spectrum: None,
            fit_type: FitType::Gaussian,
            bkg_type: BkgType::Linear,
            bkg_est_channels: 3,
            merge: true,
            movable: true,
            weighting: luracs_numerics::RoiWeighting::Unweighted,
            emission: None,
            meta: Map::new(),
        }
    }
}

impl From<ParsedData> for SpectrumImportBundle {
    fn from(p: ParsedData) -> Self {
        let instrument = match p.instrument {
            Some(InstrumentData::Unique(u)) => Some(u),
            _ => None,
        };
        Self {
            name: p.name,
            foreground: p.foreground,
            background: p.background,
            calibration: p.calibration,
            peaks: p.peaks,
            instrument,
            remark: p.remark,
            instrument_model: p.instrument_model,
            instrument_id: p.instrument_id,
        }
    }
}
