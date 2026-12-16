//! Centralized event and command types for the application core.
//!
//! [`AppCommand`] models imperative requests sent into [`crate::AppCore`] /
//! [`crate::EventDispatcher`], while [`AppEvent`] wraps past-tense manager
//! notifications emitted back to frontends (GUI, headless, or tests).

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

/// Specification for creating a new Region of Interest (ROI) via [`AppCommand`].
#[derive(Debug, Clone)]
pub struct NewRoi {
    /// Lower ROI boundary in spectrum x-axis units (channel index or `keV`).
    pub x_low: f64,
    /// Upper ROI boundary in spectrum x-axis units (channel index or `keV`).
    pub x_high: f64,
    /// Optional human-readable display label (defaults to the assigned tag when `None`).
    pub alias: Option<String>,
    /// Optional spectrum name restricting this ROI to a single spectrum (`None` applies to all).
    pub owner_spectrum: Option<String>,
    /// Peak profile model used when fitting the ROI.
    pub fit_type: FitType,
    /// Continuum background model subtracted during fitting.
    pub bkg_type: BkgType,
    /// Number of edge channels on each side used to estimate the background.
    pub bkg_est_channels: usize,
    /// Whether overlapping ROIs are merged into a joint multi-peak fit.
    pub merge: bool,
    /// Whether the ROI boundaries can be dragged interactively in the plot.
    pub movable: bool,
    /// Residual weighting scheme passed to the peak fitter.
    pub weighting: luracs_numerics::RoiWeighting,
    /// Optional nuclide emission line associated with this ROI.
    pub emission: Option<Emission>,
    /// Arbitrary JSON metadata attached to the ROI.
    pub meta: Map<String, Value>,
}

impl NewRoi {
    /// Creates a [`NewRoi`] spanning `[x_low, x_high]` with default Gaussian/Linear fitting options.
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

/// Typed bundle of parsed spectrum data, calibration, ROIs, and instrument metadata for import.
#[derive(Debug, Clone, Default)]
pub struct SpectrumImportBundle {
    /// Target spectrum name.
    pub name: String,
    /// Primary foreground spectrum counts and timing metadata.
    pub foreground: Option<SpectrumData>,
    /// Optional paired background spectrum.
    pub background: Option<SpectrumData>,
    /// Optional energy calibration polynomial coefficients (`keV`).
    pub calibration: Option<Vec<f64>>,
    /// Embedded or sidecar ROIs discovered alongside the spectrum.
    pub peaks: Vec<Roi>,
    /// Optional full unique-instrument profile embedded in the file.
    pub instrument: Option<UniqueInstrument>,
    /// Optional free-text remark or measurement note.
    pub remark: Option<String>,
    /// Optional detector model name when a full instrument profile is absent.
    pub instrument_model: Option<String>,
    /// Optional detector serial/unique identifier when a full instrument profile is absent.
    pub instrument_id: Option<String>,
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

pub use luracs_clients::link::ble::BleDeviceInfo;
pub use luracs_clients::usb_scan::UsbDeviceInfo;

/// Options controlling sidecar loading and visibility during spectrum import.
#[derive(Debug, Clone, Copy)]
pub struct ImportOptions {
    /// Whether the spectrum originated from an external user file rather than the internal library.
    pub external_import: bool,
    /// Whether embedded/sidecar ROIs should be forwarded to [`crate::RoiManager`].
    pub load_rois_on_import: bool,
    /// Whether embedded instrument metadata should be attached and registered.
    pub load_instrument_on_import: bool,
    /// Whether the UI is in tabbed spectrum view (hides previously visible spectra when `true`).
    pub tabbed_spectrum_view: bool,
    /// Whether calibration coefficients from an attached instrument should be applied.
    pub load_calibration_from_instrument: bool,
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

/// Energy-domain Region of Interest tracked across spectrogram rows.
#[derive(Debug, Clone)]
pub struct SpectrogramRoi {
    /// Unique identifier assigned by [`crate::SpectrogramManager`].
    pub tag: String,
    /// Display label shown in legends and map selectors.
    pub alias: String,
    /// Energy bounds `(e_low, e_high)` in `keV`.
    pub e_region: (f64, f64),
    /// Snapshot of `roi_edit_mode` at creation time; UI should consult `SpectrogramManager::roi_edit_mode`.
    pub movable: bool,
    /// Optional nuclide emission line associated with this spectrogram ROI.
    pub emission: Option<Emission>,
}

/// Synchronized time-series buffers exported to the map view for a spectrogram logger.
#[derive(Debug, Clone)]
pub struct MappingBuffer {
    /// Row Unix timestamps in seconds.
    pub timestamps: Vec<f64>,
    /// GPS fixes aligned with [`Self::timestamps`].
    pub gps: Vec<Option<GpsData>>,
    /// Total count rate history (`counts/s`).
    pub count_rate: Vec<f64>,
    /// Ambient dose rate history (`uSv/h`).
    pub dose_rate: Vec<f64>,
    /// Per-ROI count rate history (`counts/s`), keyed by [`SpectrogramRoi::tag`] and shared via `Arc`.
    pub roi_counts: Arc<HashMap<String, Vec<f64>>>,
}

/// Identifies one of the five on-disk data library indexes managed by [`crate::FileIndex`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IndexKind {
    /// Saved spectrum files.
    Spectrum,
    /// SQLite spectrogram databases.
    Spectrogram,
    /// Saved ROI definition files.
    Roi,
    /// Per-serial-number unique instrument profiles.
    UniqueInstrument,
    /// Generic instrument model profiles.
    GenericInstrument,
}

/// Past-tense notifications emitted by [`crate::RunManager`] for devices, GPS, and scans.
#[derive(Debug, Clone)]
pub enum RunManagerEvent {
    /// New real-time count-rate and dose-rate reading from a connected device.
    RealTimeUpdated {
        /// Connected device key.
        name: String,
        /// Real-time measurement package.
        data: WrappedRealTimePackage,
    },
    /// New status telemetry (battery, temperature, flags) from a connected device.
    StatusUpdated {
        /// Connected device key.
        name: String,
        /// Status telemetry package.
        data: WrappedStatusPackage,
    },
    /// New cumulative spectrum readout from a connected device.
    SpectrumUpdated {
        /// Connected device key.
        name: String,
        /// Spectrum data package.
        data: WrappedSpectrumPackage,
    },
    /// Updated rolling CPS (`counts/s`) and dose-rate (`uSv/h`) history buffers for a device.
    RealTimeBuffersUpdated {
        /// Connected device key.
        name: String,
        /// Rolling count-rate history (`counts/s`).
        cps: Vec<f64>,
        /// Rolling dose-rate history (`uSv/h`).
        dr: Vec<f64>,
    },

    /// A new device wrapper was registered prior to connection completion.
    DeviceWrapped {
        /// Device key.
        name: String,
    },
    /// Device connection/acquisition state changed.
    DeviceStateUpdated {
        /// Device key.
        name: String,
        /// New device state.
        state: DeviceState,
    },
    /// Device completed its initial connection handshake.
    DeviceConnected {
        /// Device key.
        name: String,
    },
    /// Device was disconnected and removed from [`crate::RunManager`].
    DeviceRemoved {
        /// Device key.
        name: String,
    },
    /// Device reported a connection, polling, or command error.
    DeviceError {
        /// Device key.
        name: String,
        /// Human-readable error description.
        error: String,
    },
    /// Device settings snapshot was fetched from hardware.
    DeviceSettingsUpdated {
        /// Device key.
        name: String,
        /// Map of setting identifier to current value.
        values: HashMap<String, SettingValue>,
    },
    /// Result of applying a single device setting on hardware.
    DeviceSettingApplied {
        /// Device key.
        name: String,
        /// Setting identifier.
        id: String,
        /// `Ok(())` on success or an error description on failure.
        result: Result<(), String>,
    },

    /// Emitted after a device connects so [`crate::SpectrumManager`] creates its live spectrum.
    DeviceSpectrumRequested {
        /// Live spectrum name to create.
        device_name: String,
        /// Number of detector channels.
        channels: usize,
        /// Device connection key.
        connection: String,
    },
    /// Emitted on device removal so [`crate::SpectrumManager`] removes the matching spectrum.
    DeviceSpectrumRemovalRequested {
        /// Name of the spectrum to remove.
        name: String,
    },

    /// GPS connection status changed (`true` = connected, `false` = disconnected).
    GpsConnection(bool),
    /// New GPS fix received from the primary GPS source.
    GpsUpdated(GpsData),
    /// New GPS fix received from a detector's integrated GPS feed.
    DeviceGpsUpdated {
        /// Device key providing the GPS fix.
        name: String,
        /// GPS fix payload.
        data: GpsData,
    },
    /// GPS subsystem error suitable for UI notification.
    GpsError {
        /// Short error dialog title.
        title: String,
        /// Detailed error message.
        message: String,
    },

    /// Async runtime shutdown has begun.
    ShutdownStarted,
    /// Async runtime shutdown has finished.
    ShutdownFinished,

    /// Completed Bluetooth Low Energy discovery scan results.
    BluetoothFound(Vec<BleDeviceInfo>),
    /// Bluetooth adapter or discovery scan error.
    BluetoothError(String),

    /// Completed USB device enumeration results.
    UsbFound(Vec<UsbDeviceInfo>),
}

/// Past-tense notifications emitted by [`crate::SpectrumManager`].
#[derive(Debug, Clone)]
pub enum SpectrumManagerEvent {
    /// A new spectrum with the given name was added to the registry.
    SpectrumCreated(String),
    /// Existing spectrum data, calibration, or metadata changed.
    SpectrumUpdated(String),
    /// The named spectrum was removed from the registry.
    SpectrumRemoved(String),
    /// A spectrum was renamed from `old_name` to `new_name`.
    SpectrumRenamed {
        /// Previous spectrum key.
        old_name: String,
        /// New spectrum key.
        new_name: String,
    },
    /// Background spectrum was cleared; payload is `(spectrum_name, "bkg")`.
    BackgroundRemoved(String, String),
    /// Plot visibility changed for `(spectrum_name, visible)`.
    VisibilityChanged(String, bool),
    /// An unknown instrument from an import was saved to the given library path.
    NewInstrumentLoaded(PathBuf),
    /// Stroke or fill color changed for the named spectrum.
    ColorUpdated(String),
    /// Imported spectrum peaks to be registered as ROIs by [`crate::RoiManager`].
    PeaksImported(Vec<NewRoi>),
    /// Imported spectrum carried an instrument profile for [`crate::IoManager`] to persist/register.
    InstrumentDiscovered(Box<UniqueInstrument>),
}

/// Past-tense notifications emitted by [`crate::RoiManager`].
#[derive(Debug, Clone)]
pub enum RoiManagerEvent {
    /// A new ROI was added to the registry.
    Created {
        /// Assigned ROI tag.
        tag: String,
    },
    /// An ROI's fit or count data was recomputed for a specific spectrum.
    Updated {
        /// ROI tag.
        tag: String,
        /// Name of the spectrum the ROI was evaluated against.
        spectrum: String,
        /// Updated ROI snapshot including fit results.
        data: Box<Roi>,
    },
    /// An ROI was removed from the registry.
    Deleted {
        /// Tag of the removed ROI.
        tag: String,
    },
    /// Display-as-CPS toggle changed (`true` = counts per second, `false` = raw counts).
    CpsChanged(bool),
    /// Background-subtraction toggle changed.
    BkgSubChanged(bool),
}

/// Past-tense notifications emitted by [`crate::SpectrogramManager`].
#[derive(Debug, Clone)]
pub enum SpectrogramManagerEvent {
    /// A spectrogram logger was added and started.
    Started {
        /// Spectrogram database stem name.
        name: String,
    },
    /// A spectrogram logger was closed and removed.
    Closed {
        /// Spectrogram database stem name.
        name: String,
    },
    /// Rolling history deque capacity was resized across open spectrograms.
    DequeResized,
    /// Forwarded immutable data snapshot from a [`Spectrogram`].
    DataUpdated {
        /// Spectrogram database stem name.
        name: String,
        /// Updated spectrogram snapshot.
        data: Arc<WrappedSpectrogramData>,
    },
    /// A spectrogram energy ROI was added.
    RoiAdded {
        /// Newly created spectrogram ROI.
        roi: SpectrogramRoi,
    },
    /// A spectrogram energy ROI's bounds or alias changed.
    RoiUpdated {
        /// Updated spectrogram ROI.
        roi: SpectrogramRoi,
    },
    /// A spectrogram energy ROI was removed.
    RoiRemoved {
        /// Removed spectrogram ROI.
        roi: SpectrogramRoi,
    },
    /// Per-ROI count-rate histories were recomputed for a logger.
    RoiCountsUpdated {
        /// Spectrogram logger name.
        logger_name: String,
        /// Map from [`SpectrogramRoi::tag`] to count-rate history (`counts/s`).
        counts: Arc<HashMap<String, Vec<f64>>>,
    },
    /// Combined GPS/rate/ROI mapping buffer was updated for a logger.
    MapBufferUpdated {
        /// Spectrogram logger name.
        logger_name: String,
        /// Synchronized mapping buffer snapshot.
        buffer: MappingBuffer,
    },
}

/// Past-tense notifications emitted by [`crate::FileIndex`] when library files are discovered or saved.
#[derive(Debug, Clone)]
pub enum FileIndexEvent {
    /// A single file was indexed or saved into the library.
    ItemAdded {
        /// Target library index.
        which: IndexKind,
        /// Filesystem path of the added item.
        path: PathBuf,
    },
    /// A library index completed a refresh or mutation.
    IndexUpdated {
        /// Library index that changed.
        which: IndexKind,
    },
}

/// User-facing status and error notifications emitted by [`crate::IoManager`].
#[derive(Debug, Clone)]
pub enum IoManagerEvent {
    /// Transient informational toast/status bar message.
    StatusMessage(String),
    /// Error notification with a title and detailed body.
    Error {
        /// Short error heading.
        title: String,
        /// Detailed error message.
        message: String,
    },
}

/// Imperative commands requesting state changes across managers from UI, CLI, or tests.
#[derive(Debug)]
pub enum AppCommand {
    /// Creates a new empty spectrum in [`crate::SpectrumManager`].
    CreateSpectrum {
        /// Unique spectrum name.
        name: String,
        /// Number of channels.
        channels: usize,
        /// Optional live device connection key.
        connection: Option<String>,
        /// Whether to apply calibration from a matching library instrument.
        load_calibration: bool,
    },
    /// Removes a spectrum from [`crate::SpectrumManager`].
    RemoveSpectrum {
        /// Name of the spectrum to remove.
        name: String,
    },
    /// Replaces a live spectrum's foreground counts from a device readout package.
    UpdateForeground {
        /// Target spectrum name.
        name: String,
        /// Incoming device spectrum package.
        package: WrappedSpectrumPackage,
    },
    /// Registers an already-opened [`Spectrogram`] instance with [`crate::SpectrogramManager`].
    AddSpectrogram {
        /// Spectrogram database stem name.
        name: String,
        /// Shared slot holding the [`Spectrogram`] to take ownership of.
        spectrogram: std::sync::Arc<std::sync::Mutex<Option<Spectrogram>>>,
    },
    /// Closes and removes an open spectrogram logger.
    CloseSpectrogram {
        /// Spectrogram database stem name.
        name: String,
    },
    /// Resizes the rolling history buffer capacity of all open spectrograms.
    ResizeSpectrogramDeque(usize),
    /// Pauses or resumes live packet recording on a spectrogram logger.
    SetSpectrogramPaused {
        /// Spectrogram database stem name.
        name: String,
        /// `true` to pause recording, `false` to resume.
        paused: bool,
    },
    /// Adds a new energy-domain ROI to [`crate::SpectrogramManager`].
    AddSpectrogramRoi {
        /// Energy bounds `(e_low, e_high)` in `keV`.
        e_region: (f64, f64),
        /// Optional display alias.
        alias: Option<String>,
        /// Optional associated nuclide emission line.
        emission: Option<Emission>,
    },
    /// Removes a spectrogram ROI by tag.
    RemoveSpectrogramRoi {
        /// Tag of the spectrogram ROI to remove.
        tag: String,
    },
    /// Removes all spectrogram ROIs.
    ClearSpectrogramRois,
    /// Toggles interactive spectrogram ROI editing mode.
    SetSpectrogramRoiEditMode(bool),
    /// Updates a spectrogram ROI's energy bounds, optionally recomputing count histories immediately.
    UpdateSpectrogramRoiBounds {
        /// Tag of the spectrogram ROI to modify.
        tag: String,
        /// New energy bounds `(e_low, e_high)` in `keV`.
        e_region: (f64, f64),
        /// Whether to recompute ROI count histories right away.
        recompute: bool,
    },
    /// Renames a spectrogram ROI's display alias.
    UpdateSpectrogramRoiAlias {
        /// Tag of the spectrogram ROI to rename.
        tag: String,
        /// New display alias.
        alias: String,
    },
    /// Starts acquisition on all connected devices.
    StartAcquisitionAll,
    /// Stops acquisition on all connected devices.
    StopAcquisitionAll,
    /// Resets accumulated spectra on all connected devices.
    ResetAllSpectra,
    /// Disconnects all connected devices.
    DisconnectAllDevices,
    /// Fits a single ROI (or all ROIs when `update_all` is `true`).
    FitRoi {
        /// Tag of the ROI to fit.
        tag: String,
        /// When `true`, refits all ROIs instead of only `tag`.
        update_all: bool,
    },
    /// Associates or clears a nuclide emission line on an ROI.
    SetRoiEmission {
        /// Tag of the target ROI.
        tag: String,
        /// Emission line to assign, or `None` to clear.
        emission: Option<Emission>,
    },
    /// Refits ROIs optionally filtered by spectrum name and/or ROI tag.
    RefitRois {
        /// Optional spectrum name filter (`None` fits across all spectra).
        spectrum_name: Option<String>,
        /// Optional ROI tag filter (`None` fits all ROIs).
        roi_tag: Option<String>,
        /// Whether to weight fit errors by reduced chi-squared.
        use_chi2: bool,
    },
    /// Reassigns an ROI's owning spectrum (`None` makes it apply to all spectra).
    SetRoiOwner {
        /// Tag of the target ROI.
        tag: String,
        /// New owning spectrum name, or `None` for global.
        owner: Option<String>,
    },
    /// Adds a new ROI without immediately fitting it.
    AddRoi(Box<NewRoi>),
    /// Removes an ROI by tag.
    RemoveRoi {
        /// Tag of the ROI to remove.
        tag: String,
    },
    /// Applies polynomial energy calibration coefficients (`keV`) to a spectrum and remaps its ROIs.
    CalibrateSpectrum {
        /// Target spectrum name.
        name: String,
        /// Polynomial coefficients (highest-degree or linear convention matching `SpectrumManager`).
        coefficients: Vec<f64>,
    },
    /// Imports a pre-parsed [`SpectrumImportBundle`] into [`crate::SpectrumManager`].
    ImportSpectrumBundle(Box<SpectrumImportBundle>),
    /// Switches the active application theme by name.
    SetTheme {
        /// Registered theme identifier.
        name: String,
    },
    /// Shows or hides a spectrum in the main plot.
    SetSpectrumVisibility {
        /// Target spectrum name.
        name: String,
        /// Whether the spectrum should be visible.
        visible: bool,
    },
    /// Sets a spectrum's stroke or fill color for the given `role`.
    SetSpectrumColor {
        /// Target spectrum name.
        name: String,
        /// Color role identifier (for example `"fg"`, `"fg_fill"`, `"bg"`, `"bg_fill"`).
        role: String,
        /// New RGBA color.
        color: luracs_domain::Color,
    },
    /// Clears the attached background spectrum from `name`.
    ClearSpectrumBackground {
        /// Target spectrum name.
        name: String,
    },
    /// Disconnects a named device, optionally removing its live spectrum.
    DisconnectDevice {
        /// Connected device key.
        name: String,
        /// When `true`, also removes the device's spectrum from [`crate::SpectrumManager`].
        remove_spectrum: bool,
    },
    /// Toggles counts-per-second display mode in [`crate::RoiManager`].
    SetRoiCps(bool),
    /// Adds or removes a nuclide from the active emission-line overlay selection.
    TrackSelectedNuclide {
        /// Nuclide identifier.
        id: iridium::NuclideId,
        /// `true` to show emission lines, `false` to hide.
        show: bool,
        /// Display color for the nuclide's emission lines.
        color: luracs_domain::Color,
    },
    /// Adds a new ROI and makes it the active selection.
    AddAndSelectRoi(Box<NewRoi>),
    /// Adds a new ROI and immediately fits it across applicable spectra.
    AddAndFitRoi(Box<NewRoi>),
    /// Adds a batch of ROIs without immediately fitting them.
    AddRois(Vec<NewRoi>),
    /// Adds a batch of ROIs and fits them across applicable spectra.
    AddAndFitRois(Vec<NewRoi>),
    /// Pastes a new ROI of `width` centered on `center_x` and fits it.
    PasteRoiAt {
        /// Center x-coordinate (channel or `keV`).
        center_x: f64,
        /// Optional owning spectrum name.
        owner_spectrum: Option<String>,
        /// Full width of the pasted ROI in x-axis units.
        width: f64,
    },
    /// Deletes all ROIs from [`crate::RoiManager`].
    ClearAllRois,
    /// Selects an ROI by tag, or clears selection when `None`.
    SelectRoi(Option<String>),
    /// Updates an ROI's raw x-axis bounds, optionally triggering an immediate refit.
    SetRoiBoundRaw {
        /// Tag of the target ROI.
        tag: String,
        /// New `(x_low, x_high)` bounds.
        bounds: (f64, f64),
        /// Whether to refit immediately after updating bounds.
        refit: bool,
    },
    /// Toggles background subtraction for ROI evaluation and fitting.
    SetRoiBkgSub(bool),
    /// Persists an energy calibration curve onto an instrument profile.
    SetInstrumentCalibration {
        /// Target instrument identifier.
        instrument_name: String,
        /// Polynomial degree.
        degree: u32,
        /// Fitted polynomial coefficients (`keV`).
        coefficients: Vec<f64>,
        /// Reference peak channel positions used in the fit.
        ref_channels: Vec<f64>,
        /// Reference peak energies (`keV`) used in the fit.
        ref_energies: Vec<f64>,
    },
    /// Persists a resolution (FWHM vs. energy) calibration curve onto an instrument profile.
    SetInstrumentResolution {
        /// Target instrument identifier.
        instrument_name: String,
        /// Whether to also update the generic model profile.
        include_all_of_model: bool,
        /// Fitted resolution curve parameters.
        params: Vec<f64>,
        /// Reference peak energies (`keV`).
        energies: Vec<f64>,
        /// Reference `(fwhm, fwhm_err)` pairs (`keV`).
        fwhms: Vec<(f64, f64)>,
    },
    /// Persists a full-energy peak efficiency curve onto an instrument profile.
    SetInstrumentEfficiency {
        /// Target instrument identifier.
        instrument_name: String,
        /// Whether to also update the generic model profile.
        include_all_of_model: bool,
        /// Fitted `(param, param_err)` curve parameters.
        params: Vec<(f64, f64)>,
        /// Reference peak energies (`keV`).
        energies: Vec<f64>,
        /// Reference `(efficiency, efficiency_err)` pairs.
        efficiencies: Vec<(f64, f64)>,
    },
    /// Registers a deconvolved spectrum derived from an existing source spectrum.
    CreateDeconvolvedSpectrum {
        /// Name for the new deconvolved spectrum.
        name: String,
        /// Optional source spectrum name to copy metadata from.
        source_name: Option<String>,
        /// Number of channels.
        channels: usize,
        /// Energy or channel x-axis values.
        x_axis: ndarray::Array1<f64>,
        /// Deconvolved foreground spectrum counts.
        data: luracs_domain::SpectrumData,
    },
    /// Triggers a full rescan of all on-disk data library directories.
    RunFileIndex,
    /// Loads a library spectrum bundle with explicit [`ImportOptions`].
    LoadLibrarySpectrum {
        /// Parsed spectrum bundle.
        bundle: Box<SpectrumImportBundle>,
        /// Import behavior options.
        options: ImportOptions,
    },
    /// Reopens a saved spectrogram database from the library.
    LoadLibrarySpectrogram {
        /// Database file stem.
        name: String,
        /// Directory containing `<name>.db`.
        library_dir: std::path::PathBuf,
        /// Rolling buffer and metadata configuration.
        config: SpectrogramConfig,
    },
    /// Loads saved ROIs into [`crate::RoiManager`] for the spectrum view.
    LoadRoisToSpectrum(Vec<luracs_domain::Roi>),
    /// Loads saved ROIs into [`crate::SpectrogramManager`] for the spectrogram view.
    LoadRoisToSpectrogram(Vec<luracs_domain::Roi>),
    /// Deletes a file from a data library and refreshes its index.
    DeleteLibraryFile {
        /// Target library index.
        kind: IndexKind,
        /// Filesystem path to delete.
        path: std::path::PathBuf,
        /// Optional instrument key to evict from the in-memory instrument library.
        instrument_key: Option<String>,
    },
    /// Saves an edited library spectrum, replacing `old_path`.
    UpdateLibrarySpectrum {
        /// Original spectrum file path to replace.
        old_path: std::path::PathBuf,
        /// Updated spectrum contents.
        spectrum: Box<luracs_domain::Spectrum>,
    },
    /// Renames a spectrogram database file on disk.
    RenameLibrarySpectrogram {
        /// Current `.db` path.
        old_path: std::path::PathBuf,
        /// Destination `.db` path.
        new_path: std::path::PathBuf,
    },
    /// Saves an edited ROI collection to the library, replacing `old_path`.
    UpdateLibraryRois {
        /// Original ROI file path to replace.
        old_path: std::path::PathBuf,
        /// New ROI file stem name.
        name: String,
        /// Updated ROI list.
        rois: Vec<luracs_domain::Roi>,
    },
    /// Saves or updates an instrument profile in the appropriate instrument library.
    SaveLibraryInstrument {
        /// Previous instrument key when renaming/updating an existing entry.
        old_key: Option<String>,
        /// Instrument profile to persist.
        instrument: Box<Instrument>,
    },
    /// Switches between tabbed and stacked spectrum view visibility semantics.
    SetTabbedSpectrumView(bool),
    /// Initiates an asynchronous connection to a hardware or mock detector.
    ConnectDevice {
        /// Transport address of the detector.
        address: DeviceAddress,
        /// Detector driver kind.
        kind: DeviceKind,
        /// Physical transport type.
        connection: ConnectionType,
        /// Whether to also attach the device's integrated GPS feed.
        use_gps: bool,
    },
    /// Attaches a simulated mock detector device.
    AddMockDevice,
    /// Retries connecting to a previously configured Bluetooth device by name.
    RetryBluetooth {
        /// Device key to reconnect.
        name: String,
    },
    /// Connects to an NMEA serial GPS receiver.
    ConnectSerialGps {
        /// OS serial port path or name.
        port: String,
        /// Serial baud rate.
        baud_rate: u32,
    },
    /// Connects to a simulated mock GPS source.
    ConnectMockGps,
    /// Disconnects the currently active GPS source.
    DisconnectGps,
    /// Injects a GPS reading obtained from an external platform source.
    PushExternalGpsData(GpsData),
    /// Starts recording a new SQLite spectrogram for a connected device.
    StartSpectrogram {
        /// Database file stem.
        db_name: String,
        /// Connected device key in [`crate::RunManager`].
        device: String,
        /// Minimum save interval between persisted rows in seconds.
        interval: f64,
        /// Channel rebinning factor (`1`, `2`, `4`, or `8`).
        channel_truncation: usize,
    },
    /// Exports the entire application data library directory into a ZIP archive.
    ExportDataLibrary {
        /// Destination `.zip` file path.
        zip_path: PathBuf,
    },
    /// Imports a ZIP archive into the application data library directory and re-indexes.
    ImportDataLibrary {
        /// Source `.zip` file path.
        zip_path: PathBuf,
    },
    /// Copies third-party detector driver files into the drivers library directory.
    ImportDriverFiles {
        /// Driver file paths to copy.
        files: Vec<PathBuf>,
    },
    /// Imports one or more user-selected spectrum, spectrogram, ROI, or instrument files.
    ImportPaths {
        /// Filesystem paths to import.
        paths: Vec<PathBuf>,
    },
    /// Applies a partial settings patch to an ROI, propagating group-shared fields and refitting.
    UpdateRoiSettings {
        /// Tag of the target ROI.
        tag: String,
        /// Partial settings update to apply.
        patch: RoiSettingsPatch,
    },
    /// Dispatches a hardware [`DeviceCommand`] to a connected device.
    SendDeviceCommand {
        /// Connected device key.
        name: String,
        /// Command to send to the device driver.
        command: DeviceCommand,
    },
    /// Saves a loaded spectrum from [`crate::SpectrumManager`] into the on-disk spectrum library.
    SaveSpectrumToLibrary {
        /// Name of the loaded spectrum to save.
        name: String,
    },
    /// Saves ROIs from [`crate::RoiManager`] into the on-disk ROI library.
    SaveRoisToLibrary {
        /// Destination ROI file stem name.
        name: String,
        /// Optional owning spectrum filter (`None` saves all ROIs).
        owner_spectrum: Option<String>,
    },
    /// Attaches a background [`SpectrumData`] to an existing loaded spectrum.
    SetSpectrumBackground {
        /// Name of the target foreground spectrum.
        target_spectrum: String,
        /// Background spectrum data to attach.
        background: SpectrumData,
    },
    /// Sums rows from an open spectrogram into a new spectrum in [`crate::SpectrumManager`].
    ExportSpectrogramToSpectrum {
        /// Open spectrogram database stem name.
        db_name: String,
        /// Name for the exported spectrum.
        spectrum_name: String,
        /// Free-text remark attached to the exported spectrum.
        remark: String,
        /// Optional inclusive `(start_row, end_row)` slice (`None` sums all buffered rows).
        row_range: Option<(usize, usize)>,
    },
}

/// Unified event envelope wrapping past-tense notifications emitted by all managers.
#[derive(Debug)]
pub enum AppEvent {
    /// Device, GPS, and hardware scan notification from [`crate::RunManager`].
    Run(RunManagerEvent),
    /// Spectrum lifecycle and update notification from [`crate::SpectrumManager`].
    Spectrum(SpectrumManagerEvent),
    /// ROI lifecycle and fit notification from [`crate::RoiManager`].
    Roi(RoiManagerEvent),
    /// Spectrogram and mapping notification from [`crate::SpectrogramManager`].
    Spectrogram(Box<SpectrogramManagerEvent>),
    /// Library file index notification from [`crate::FileIndex`].
    FileIndex(FileIndexEvent),
    /// User-facing status/error notification from [`crate::IoManager`].
    Io(IoManagerEvent),
    /// Active theme change notification from [`crate::theme::ThemeManager`].
    Theme(ThemeManagerEvent),
    /// Instrument library mutation notification from [`crate::InstrumentLibrary`].
    Instrument(Box<InstrumentLibraryEvent>),
    /// Nuclide library selection notification from [`crate::NuclideLibrary`].
    Nuclide(NuclideLibraryEvent),
    /// Configuration change notification from [`crate::Settings`].
    Settings(SettingsEvent),
}

impl From<RunManagerEvent> for AppEvent {
    fn from(ev: RunManagerEvent) -> Self {
        Self::Run(ev)
    }
}

impl From<SpectrumManagerEvent> for AppEvent {
    fn from(ev: SpectrumManagerEvent) -> Self {
        Self::Spectrum(ev)
    }
}

impl From<RoiManagerEvent> for AppEvent {
    fn from(ev: RoiManagerEvent) -> Self {
        Self::Roi(ev)
    }
}

impl From<SpectrogramManagerEvent> for AppEvent {
    fn from(ev: SpectrogramManagerEvent) -> Self {
        Self::Spectrogram(Box::new(ev))
    }
}

impl From<FileIndexEvent> for AppEvent {
    fn from(ev: FileIndexEvent) -> Self {
        Self::FileIndex(ev)
    }
}

impl From<IoManagerEvent> for AppEvent {
    fn from(ev: IoManagerEvent) -> Self {
        Self::Io(ev)
    }
}

impl From<ThemeManagerEvent> for AppEvent {
    fn from(ev: ThemeManagerEvent) -> Self {
        Self::Theme(ev)
    }
}

impl From<InstrumentLibraryEvent> for AppEvent {
    fn from(ev: InstrumentLibraryEvent) -> Self {
        Self::Instrument(Box::new(ev))
    }
}

impl From<NuclideLibraryEvent> for AppEvent {
    fn from(ev: NuclideLibraryEvent) -> Self {
        Self::Nuclide(ev)
    }
}

impl From<SettingsEvent> for AppEvent {
    fn from(ev: SettingsEvent) -> Self {
        Self::Settings(ev)
    }
}
