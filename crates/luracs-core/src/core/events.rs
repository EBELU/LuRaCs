//! Centralized imperative [`AppCommand`] and past-tense [`AppEvent`] types.
//!
//! Shared by the desktop GUI, headless CLI, and [`crate::EventDispatcher`] so
//! frontends mutate state through commands and observe updates through events.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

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
use luracs_domain::{Emission, Roi, Spectrum, SpectrumData, UniqueInstrument};
use luracs_io::{InstrumentData, ParsedData};
use luracs_numerics::{BkgType, ContinuumBaselineConfig, ContinuumMethod, FitType};

pub use luracs_clients::link::ble::BleDeviceInfo;
pub use luracs_clients::usb_scan::UsbDeviceInfo;

/// Imperative commands requesting state mutations across domain managers.
#[derive(Debug)]
pub enum AppCommand {
    /// Adds a new spectrum ROI and immediately fits it.
    AddAndFitRoi(Box<NewRoi>),
    /// Adds multiple spectrum ROIs and fits them.
    AddAndFitRois(Vec<NewRoi>),
    /// Adds a new spectrum ROI and selects it.
    AddAndSelectRoi(Box<NewRoi>),
    /// Attaches a simulated mock detector device.
    AddMockDevice,
    /// Adds a new spectrum ROI without immediately fitting it.
    AddRoi(Box<NewRoi>),
    /// Adds multiple spectrum ROIs in a single batch without fitting.
    AddRois(Vec<NewRoi>),
    /// Registers an already-opened [`Spectrogram`] session with [`crate::SpectrogramManager`].
    AddSpectrogram {
        /// Logical database stem name.
        name: String,
        /// Transfer slot carrying the opened [`Spectrogram`] into the manager.
        spectrogram: Arc<Mutex<Option<Spectrogram>>>,
    },
    /// Adds a new energy ROI to [`crate::SpectrogramManager`].
    AddSpectrogramRoi {
        /// Energy window `(low_keV, high_keV)`.
        e_region: (f64, f64),
        /// Optional display label for the ROI.
        alias: Option<String>,
        /// Optional associated nuclide emission line.
        emission: Option<Emission>,
    },
    /// Applies energy calibration polynomial coefficients to a spectrum and remaps its ROIs.
    CalibrateSpectrum {
        /// Target spectrum name.
        name: String,
        /// Polynomial coefficients ordered highest-degree first.
        coefficients: Vec<f64>,
    },
    /// Removes all spectrum ROIs.
    ClearAllRois,
    /// Removes all spectrogram ROIs.
    ClearSpectrogramRois,
    /// Clears the attached background spectrum from a spectrum.
    ClearSpectrumBackground {
        /// Target spectrum name.
        name: String,
    },
    /// Closes and drops an active or resumed spectrogram session.
    CloseSpectrogram {
        /// Logical database stem name to close.
        name: String,
    },
    /// Connects a physical or mock detector via [`crate::RunManager`].
    ConnectDevice {
        /// Transport-specific device address.
        address: DeviceAddress,
        /// Driver family to instantiate.
        kind: DeviceKind,
        /// Transport type (USB, BLE, Network, Mock).
        connection: ConnectionType,
        /// Whether to enable integrated device GPS telemetry.
        use_gps: bool,
    },
    /// Connects the simulated mock GPS source.
    ConnectMockGps,
    /// Connects a serial NMEA GPS receiver.
    ConnectSerialGps {
        /// Serial port path.
        port: String,
        /// Serial baud rate.
        baud_rate: u32,
    },
    /// Creates a new spectrum containing deconvolved counts and x-axis.
    CreateDeconvolvedSpectrum {
        /// Target spectrum name.
        name: String,
        /// Optional source spectrum name to copy instrument/calibration metadata from.
        source_name: Option<String>,
        /// Channel count.
        channels: usize,
        /// Energy or channel x-axis values.
        x_axis: ndarray::Array1<f64>,
        /// Deconvolved foreground spectrum data.
        data: SpectrumData,
    },
    /// Creates a new empty spectrum entry in [`crate::SpectrumManager`].
    CreateSpectrum {
        /// Unique spectrum display name.
        name: String,
        /// Number of detector channels.
        channels: usize,
        /// Optional live `RunManager` device connection key.
        connection: Option<String>,
        /// Whether to apply calibration from an associated library instrument.
        load_calibration: bool,
    },
    /// Deletes a file from one of the indexed data libraries.
    DeleteLibraryFile {
        /// Target library kind.
        kind: IndexKind,
        /// Path of the file to delete.
        path: PathBuf,
        /// Optional instrument registry key to remove alongside the file.
        instrument_key: Option<String>,
    },
    /// Disconnects every connected detector.
    DisconnectAllDevices,
    /// Disconnects a named detector and optionally removes its live spectrum.
    DisconnectDevice {
        /// Connected device key in [`crate::RunManager`].
        name: String,
        /// Whether to also remove the device's live spectrum.
        remove_spectrum: bool,
    },
    /// Disconnects the active GPS source.
    DisconnectGps,
    /// Estimates a non-parametric `SNIP`, `Adaptive SNIP`, or `arPLS` continuum from
    /// `target_spectrum`'s foreground and attaches it as the spectrum's background.
    EstimateContinuumBackground {
        /// Name of the target spectrum.
        target_spectrum: String,
        /// Continuum estimation algorithm (`SNIP`, `Adaptive SNIP`, or `arPLS`).
        method: ContinuumMethod,
        /// Baseline configuration parameters (half-window, LLS transform, decreasing window, FWHM multiplier, etc.).
        config: ContinuumBaselineConfig,
    },
    /// Exports the user data library directory tree to a zip archive.
    ExportDataLibrary {
        /// Destination `.zip` file path.
        zip_path: PathBuf,
    },
    /// Sums rows from an open spectrogram into a new or updated spectrum and saves it to the library.
    ExportSpectrogramToSpectrum {
        /// Logical name of the open source spectrogram.
        db_name: String,
        /// Target spectrum name to create or overwrite.
        spectrum_name: String,
        /// Remark text attached to the exported spectrum.
        remark: String,
        /// Optional inclusive `(start_row, end_row)` slice (`None` sums all rows).
        row_range: Option<(usize, usize)>,
    },
    /// Fits a single spectrum ROI by tag, optionally updating all spectra.
    FitRoi {
        /// Tag of the ROI to fit.
        tag: String,
        /// Whether to refit across all spectra rather than only the ROI's owner.
        update_all: bool,
    },
    /// Imports a zip archive into the user data library directory tree.
    ImportDataLibrary {
        /// Source `.zip` file path.
        zip_path: PathBuf,
    },
    /// Copies third-party driver files into the user's driver library directory.
    ImportDriverFiles {
        /// Source driver file paths to copy.
        files: Vec<PathBuf>,
    },
    /// Imports one or more spectrum, spectrogram, ROI, or instrument files by path.
    ImportPaths {
        /// Filesystem paths selected for import.
        paths: Vec<PathBuf>,
    },
    /// Imports a spectrum file from disk and attaches it as the background of `target_name`.
    ImportSpectrumBackgroundFile {
        /// Spectrum receiving the imported background.
        target_name: String,
        /// Path to the background spectrum file.
        path: PathBuf,
    },
    /// Imports a pre-parsed [`SpectrumImportBundle`] into [`crate::SpectrumManager`].
    ImportSpectrumBundle(Box<SpectrumImportBundle>),
    /// Resumes an existing SQLite spectrogram from the data library.
    LoadLibrarySpectrogram {
        /// Logical database stem name.
        name: String,
        /// Directory containing `<name>.db`.
        library_dir: PathBuf,
        /// Rolling buffer and metadata configuration.
        config: SpectrogramConfig,
    },
    /// Loads a spectrum bundle from the data library with explicit [`ImportOptions`].
    LoadLibrarySpectrum {
        /// Parsed spectrum bundle to load.
        bundle: Box<SpectrumImportBundle>,
        /// Import flags controlling ROI, instrument, and calibration loading.
        options: ImportOptions,
    },
    /// Loads saved ROIs into [`crate::SpectrogramManager`].
    LoadRoisToSpectrogram(Vec<Roi>),
    /// Loads saved ROIs into [`crate::RoiManager`].
    LoadRoisToSpectrum(Vec<Roi>),
    /// Creates and fits a pasted ROI centered at `center_x` with the given `width`.
    PasteRoiAt {
        /// Center energy or channel coordinate.
        center_x: f64,
        /// Optional owning spectrum name.
        owner_spectrum: Option<String>,
        /// Full ROI width in axis units.
        width: f64,
    },
    /// Injects a GPS reading obtained from an external platform source.
    PushExternalGpsData(GpsData),
    /// Refits one or all ROIs across one or all loaded spectra.
    RefitRois {
        /// Optional target spectrum name (`None` fits all spectra).
        spectrum_name: Option<String>,
        /// Optional target ROI tag (`None` fits all ROIs).
        roi_tag: Option<String>,
        /// Whether to use chi-squared variance weighting.
        use_chi2: bool,
    },
    /// Removes a spectrum ROI by tag.
    RemoveRoi {
        /// Tag of the ROI to remove.
        tag: String,
    },
    /// Removes a spectrogram ROI by its generated tag.
    RemoveSpectrogramRoi {
        /// Tag of the spectrogram ROI to remove.
        tag: String,
    },
    /// Removes a spectrum by name from [`crate::SpectrumManager`].
    RemoveSpectrum {
        /// Spectrum name to remove.
        name: String,
    },
    /// Renames a spectrogram database file in the spectrogram library.
    RenameLibrarySpectrogram {
        /// Existing `.db` path.
        old_path: PathBuf,
        /// Destination `.db` path.
        new_path: PathBuf,
    },
    /// Renames a loaded spectrum in [`crate::SpectrumManager`].
    RenameSpectrum {
        /// Current spectrum name.
        current_name: String,
        /// New spectrum name.
        new_name: String,
    },
    /// Resets accumulated spectra on all connected detectors.
    ResetAllSpectra,
    /// Resizes the rolling history deque length on all open spectrograms.
    ResizeSpectrogramDeque(usize),
    /// Retries a disconnected or stalled Bluetooth detector connection.
    RetryBluetooth {
        /// Connected device key in [`crate::RunManager`].
        name: String,
    },
    /// Triggers a full rescan of all library directories in [`crate::FileIndex`].
    RunFileIndex,
    /// Saves or renames a unique or generic instrument in the instrument library.
    SaveLibraryInstrument {
        /// Existing instrument key when renaming, or `None` when adding/updating in place.
        old_key: Option<String>,
        /// Instrument payload to persist.
        instrument: Box<Instrument>,
    },
    /// Saves loaded ROIs (all or filtered by `owner_spectrum`) into the ROI library.
    SaveRoisToLibrary {
        /// Output ROI set name.
        name: String,
        /// Optional spectrum name filter (`None` saves all ROIs).
        owner_spectrum: Option<String>,
    },
    /// Saves a loaded spectrum by name into the spectrum library.
    SaveSpectrumToLibrary {
        /// Name of the loaded spectrum to persist.
        name: String,
    },
    /// Selects a spectrum ROI by tag, or clears selection when `None`.
    SelectRoi(Option<String>),
    /// Dispatches a driver-level [`DeviceCommand`] to a connected detector.
    SendDeviceCommand {
        /// Connected device key in [`crate::RunManager`].
        name: String,
        /// Driver command payload.
        command: DeviceCommand,
    },
    /// Persists an energy calibration fit onto a unique library instrument.
    SetInstrumentCalibration {
        /// Target unique instrument key.
        instrument_name: String,
        /// Polynomial degree.
        degree: u32,
        /// Fitted polynomial coefficients.
        coefficients: Vec<f64>,
        /// Calibration reference channel positions.
        ref_channels: Vec<f64>,
        /// Calibration reference energies in `keV`.
        ref_energies: Vec<f64>,
    },
    /// Persists a full-energy peak efficiency curve fit onto a unique library instrument.
    SetInstrumentEfficiency {
        /// Target unique instrument key.
        instrument_name: String,
        /// Whether to also update all instruments sharing the same model.
        include_all_of_model: bool,
        /// Fitted efficiency model `(param, sigma)` pairs.
        params: Vec<(f64, f64)>,
        /// Reference peak energies in `keV`.
        energies: Vec<f64>,
        /// Measured `(efficiency, sigma)` pairs.
        efficiencies: Vec<(f64, f64)>,
    },
    /// Persists a FWHM resolution curve fit onto a unique library instrument.
    SetInstrumentResolution {
        /// Target unique instrument key.
        instrument_name: String,
        /// Whether to also update all instruments sharing the same model.
        include_all_of_model: bool,
        /// Fitted resolution model parameters.
        params: Vec<f64>,
        /// Reference peak energies in `keV`.
        energies: Vec<f64>,
        /// Measured `(fwhm, sigma)` pairs in `keV`.
        fwhms: Vec<(f64, f64)>,
    },
    /// Toggles background subtraction for ROI calculations.
    SetRoiBkgSub(bool),
    /// Updates a spectrum ROI's raw bounds and optionally refits it.
    SetRoiBoundRaw {
        /// Tag of the target ROI.
        tag: String,
        /// New `(low, high)` bounds in axis units.
        bounds: (f64, f64),
        /// Whether to refit immediately after updating bounds.
        refit: bool,
    },
    /// Toggles counts-per-second normalization for ROI calculations.
    SetRoiCps(bool),
    /// Associates or clears a nuclide emission line on a spectrum ROI.
    SetRoiEmission {
        /// Tag of the target ROI.
        tag: String,
        /// Emission line to attach, or `None` to clear.
        emission: Option<Emission>,
    },
    /// Reassigns or clears a spectrum ROI's owning spectrum.
    SetRoiOwner {
        /// Tag of the target ROI.
        tag: String,
        /// Owning spectrum name, or `None` for a global ROI.
        owner: Option<String>,
    },
    /// Pauses or resumes live packet ingestion for a spectrogram session.
    SetSpectrogramPaused {
        /// Logical database stem name.
        name: String,
        /// `true` to pause recording, `false` to resume.
        paused: bool,
    },
    /// Toggles whether spectrogram ROIs are interactively draggable.
    SetSpectrogramRoiEditMode(bool),
    /// Attaches a background [`SpectrumData`] to a loaded spectrum and refits if needed.
    SetSpectrumBackground {
        /// Name of the target spectrum.
        target_spectrum: String,
        /// Background spectrum data to attach.
        background: SpectrumData,
    },
    /// Copies a loaded spectrum's foreground as the background of `target_name`.
    SetSpectrumBackgroundFromLoaded {
        /// Spectrum receiving the background.
        target_name: String,
        /// Loaded spectrum whose foreground is attached as background.
        source_name: String,
    },
    /// Updates a spectrum's foreground or background plot color.
    SetSpectrumColor {
        /// Target spectrum name.
        name: String,
        /// Color role (`"fg"` or `"bkg"`).
        role: String,
        /// New RGBA color.
        color: luracs_domain::Color,
    },
    /// Assigns a unique library instrument (or clears it when `None`) on a spectrum.
    SetSpectrumInstrumentFromLibrary {
        /// Target spectrum name.
        spectrum_name: String,
        /// Library instrument key, or `None` to clear.
        instrument_key: Option<String>,
    },
    /// Updates a spectrum's operator remark text.
    SetSpectrumRemark {
        /// Target spectrum name.
        name: String,
        /// New remark text.
        remark: String,
    },
    /// Toggles whether a spectrum is plotted.
    SetSpectrumVisibility {
        /// Target spectrum name.
        name: String,
        /// `true` to show in plot, `false` to hide.
        visible: bool,
    },
    /// Toggles tabbed vs. combined spectrum plot mode.
    SetTabbedSpectrumView(bool),
    /// Switches the active UI theme by canonical theme name.
    SetTheme {
        /// Registered theme identifier.
        name: String,
    },
    /// Starts acquisition on all connected detectors.
    StartAcquisitionAll,
    /// Starts a new live SQLite spectrogram recording for a connected detector.
    StartSpectrogram {
        /// Logical database stem name.
        db_name: String,
        /// Connected device key in [`crate::RunManager`].
        device: String,
        /// Save interval in seconds.
        interval: f64,
        /// Channel rebinning factor (`1`, `2`, `4`, or `8`).
        channel_truncation: usize,
    },
    /// Stops acquisition on all connected detectors.
    StopAcquisitionAll,
    /// Tracks or untracks a nuclide's emission overlay in [`crate::NuclideLibrary`].
    TrackSelectedNuclide {
        /// Nuclide identifier.
        id: iridium::NuclideId,
        /// `true` to display emission lines, `false` to hide.
        show: bool,
        /// Display color for the nuclide's emission markers.
        color: luracs_domain::Color,
    },
    /// Replaces a live spectrum's foreground data with a new detector package.
    UpdateForeground {
        /// Target spectrum name.
        name: String,
        /// Incoming detector spectrum package.
        package: WrappedSpectrumPackage,
    },
    /// Overwrites or renames an ROI set file in the ROI library.
    UpdateLibraryRois {
        /// Previous file path in the library.
        old_path: PathBuf,
        /// New ROI set name.
        name: String,
        /// Updated ROI entries to persist.
        rois: Vec<Roi>,
    },
    /// Overwrites or renames a spectrum file in the spectrum library.
    UpdateLibrarySpectrum {
        /// Previous file path in the library.
        old_path: PathBuf,
        /// Updated spectrum payload to save.
        spectrum: Box<Spectrum>,
    },
    /// Applies a partial settings patch to an existing spectrum ROI and refits it.
    UpdateRoiSettings {
        /// Tag of the target ROI.
        tag: String,
        /// Partial settings update to apply.
        patch: RoiSettingsPatch,
    },
    /// Renames a spectrogram ROI's display alias.
    UpdateSpectrogramRoiAlias {
        /// Tag of the spectrogram ROI to rename.
        tag: String,
        /// New display alias.
        alias: String,
    },
    /// Updates a spectrogram ROI's energy bounds and optionally recomputes its rate history.
    UpdateSpectrogramRoiBounds {
        /// Tag of the spectrogram ROI to update.
        tag: String,
        /// New energy window `(low_keV, high_keV)`.
        e_region: (f64, f64),
        /// Whether to immediately recompute count-rate series across open spectrograms.
        recompute: bool,
    },
}

/// Unified past-tense event envelope emitted by domain managers and returned by [`crate::EventDispatcher`].
#[derive(Debug)]
pub enum AppEvent {
    /// Library directory index event from [`crate::FileIndex`].
    FileIndex(FileIndexEvent),
    /// Instrument library mutation event from [`crate::InstrumentLibrary`].
    Instrument(Box<InstrumentLibraryEvent>),
    /// User-facing status or error notification from [`crate::IoManager`].
    Io(IoManagerEvent),
    /// Nuclide selection or overlay event from [`crate::NuclideLibrary`].
    Nuclide(NuclideLibraryEvent),
    /// ROI lifecycle or fit event from [`crate::RoiManager`].
    Roi(RoiManagerEvent),
    /// Device, GPS, scan, or shutdown event from [`crate::RunManager`].
    Run(RunManagerEvent),
    /// Preference or recent-connection update from [`crate::Settings`].
    Settings(SettingsEvent),
    /// Spectrogram session or ROI event from [`crate::SpectrogramManager`].
    Spectrogram(Box<SpectrogramManagerEvent>),
    /// Spectrum lifecycle or metadata event from [`crate::SpectrumManager`].
    Spectrum(SpectrumManagerEvent),
    /// Theme change notification from [`crate::theme::ThemeManager`].
    Theme(ThemeManagerEvent),
}

/// Events emitted by [`crate::FileIndex`] when library files are added or reindexed.
#[derive(Debug, Clone)]
pub enum FileIndexEvent {
    /// A library index completed a full refresh or mutation.
    IndexUpdated {
        /// Which library index was updated.
        which: IndexKind,
    },
    /// A single new item was added to a library directory.
    ItemAdded {
        /// Which library index was updated.
        which: IndexKind,
        /// Path to the newly indexed file.
        path: PathBuf,
    },
}

/// Options controlling side effects during spectrum import.
#[derive(Debug, Clone, Copy)]
pub struct ImportOptions {
    /// Whether to apply calibration coefficients from a matched instrument.
    pub load_calibration_from_instrument: bool,
    /// Whether to emit [`SpectrumManagerEvent::InstrumentDiscovered`] for embedded instruments.
    pub load_instrument_on_import: bool,
    /// Whether to emit [`SpectrumManagerEvent::PeaksImported`] for embedded peaks.
    pub load_rois_on_import: bool,
    /// Whether the spectrum came from an external user-selected file or the data library.
    pub source: ImportSource,
    /// Spectrum plot layout mode active during import.
    pub view_mode: SpectrumViewMode,
}

/// Origin of a spectrum import operation, controlling optional side effects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImportSource {
    /// Spectrum imported from a user-selected external file path.
    External,
    /// Spectrum loaded from the internal data library.
    #[default]
    Library,
}

/// Identifies one of the five indexed data library categories.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IndexKind {
    /// Generic instrument template JSON files.
    GenericInstrument,
    /// Saved ROI XML/JSON files.
    Roi,
    /// Saved SQLite spectrogram `.db` files.
    Spectrogram,
    /// Saved spectrum XML/N42/SPE/CHN files.
    Spectrum,
    /// Per-serial unique instrument JSON files.
    UniqueInstrument,
}

/// User-facing status and error notifications emitted by [`crate::IoManager`].
#[derive(Debug, Clone)]
pub enum IoManagerEvent {
    /// User-visible error dialog or alert payload.
    Error {
        /// Short error heading.
        title: String,
        /// Detailed human-readable error message.
        message: String,
    },
    /// Transient informational toast or status-bar message.
    StatusMessage(String),
}

/// Synchronized time-series buffer driving the geographic map and real-time track overlays.
#[derive(Debug, Clone)]
pub struct MappingBuffer {
    /// Interval-averaged count rates (`counts/s`) aligned with `timestamps`.
    pub count_rate: Vec<f64>,
    /// Interval-averaged dose rates (`uSv/h`) aligned with `timestamps`.
    pub dose_rate: Vec<f64>,
    /// Optional GPS fixes aligned with `timestamps`.
    pub gps: Vec<Option<GpsData>>,
    /// Per-ROI count-rate history keyed by [`SpectrogramRoi::tag`], shared with [`SpectrogramManagerEvent::RoiCountsUpdated`].
    pub roi_counts: Arc<HashMap<String, Vec<f64>>>,
    /// Unix timestamps in seconds for each spectrogram sample.
    pub timestamps: Vec<f64>,
}

/// Specification used to construct a new spectrum ROI in [`crate::RoiManager`].
#[derive(Debug, Clone)]
pub struct NewRoi {
    /// Optional human-readable display alias.
    pub alias: Option<String>,
    /// Number of edge channels on each side used for background estimation.
    pub bkg_est_channels: usize,
    /// Continuum background model (e.g. Linear, Quadratic, Step).
    pub bkg_type: BkgType,
    /// Optional associated nuclide emission line.
    pub emission: Option<Emission>,
    /// Peak fitting model (e.g. Gaussian, Voigt, None).
    pub fit_type: FitType,
    /// Whether overlapping ROIs should be fitted jointly as a multiplet.
    pub merge: bool,
    /// Arbitrary key-value metadata attached to the ROI.
    pub meta: Map<String, Value>,
    /// Whether the ROI can be dragged interactively in the plot.
    pub movable: bool,
    /// Optional owning spectrum name (`None` applies to all spectra).
    pub owner_spectrum: Option<String>,
    /// Residual weighting scheme for nonlinear peak fitting.
    pub weighting: luracs_numerics::RoiWeighting,
    /// Upper ROI bound in energy (`keV`) or channel units.
    pub x_high: f64,
    /// Lower ROI bound in energy (`keV`) or channel units.
    pub x_low: f64,
}

/// Events emitted by [`crate::RoiManager`] when ROIs or display modes change.
#[derive(Debug, Clone)]
pub enum RoiManagerEvent {
    /// Background subtraction toggle changed.
    BkgSubChanged(bool),
    /// Counts-per-second normalization toggle changed.
    CpsChanged(bool),
    /// A new ROI was added to the registry.
    Created {
        /// Generated unique ROI tag (e.g. `"ROI_0"`).
        tag: String,
    },
    /// An ROI was removed from the registry.
    Deleted {
        /// Tag of the removed ROI.
        tag: String,
    },
    /// An ROI's fitted/computed metrics were updated for a specific spectrum.
    Updated {
        /// ROI tag.
        tag: String,
        /// Target spectrum name.
        spectrum: String,
        /// Updated ROI snapshot including fit results.
        data: Box<Roi>,
    },
}

/// Events emitted by [`crate::RunManager`] from live detectors, GPS sources, and discovery scans.
#[derive(Debug, Clone)]
pub enum RunManagerEvent {
    /// Bluetooth discovery scan failed.
    BluetoothError(String),
    /// Bluetooth discovery scan completed with the discovered devices.
    BluetoothFound(Vec<BleDeviceInfo>),
    /// A detector completed its transport handshake and started polling.
    DeviceConnected {
        /// Connected device key.
        name: String,
    },
    /// A detector encountered a connection, polling, or command error.
    DeviceError {
        /// Device key (or target name).
        name: String,
        /// Human-readable error description.
        error: String,
    },
    /// New GPS fix received from a detector's integrated GPS receiver.
    DeviceGpsUpdated {
        /// Connected device key.
        name: String,
        /// GPS fix payload.
        data: GpsData,
    },
    /// A detector was disconnected and removed from [`crate::RunManager`].
    DeviceRemoved {
        /// Disconnected device key.
        name: String,
    },
    /// Result of applying a single hardware setting to a detector.
    DeviceSettingApplied {
        /// Connected device key.
        name: String,
        /// Setting identifier.
        id: String,
        /// `Ok(())` on success or `Err(message)` on failure.
        result: Result<(), String>,
    },
    /// A detector reported its current hardware settings map.
    DeviceSettingsUpdated {
        /// Connected device key.
        name: String,
        /// Map of setting ID to current [`SettingValue`].
        values: HashMap<String, SettingValue>,
    },
    /// Emitted on device removal so [`crate::SpectrumManager`] drops its live spectrum.
    DeviceSpectrumRemovalRequested {
        /// Spectrum name to remove.
        name: String,
    },
    /// Emitted after a device connects so [`crate::SpectrumManager`] creates its live spectrum.
    DeviceSpectrumRequested {
        /// Device name used as the spectrum identifier.
        device_name: String,
        /// Number of detector channels.
        channels: usize,
        /// Connection key linking the spectrum to the live device.
        connection: String,
    },
    /// A connected detector transitioned to a new [`DeviceState`].
    DeviceStateUpdated {
        /// Connected device key.
        name: String,
        /// Updated device lifecycle state.
        state: DeviceState,
    },
    /// A new device wrapper was registered before the transport handshake completed.
    DeviceWrapped {
        /// Connected device key.
        name: String,
    },
    /// Standalone GPS connection state changed (`true` = connected).
    GpsConnection(bool),
    /// Standalone GPS transport encountered an error.
    GpsError {
        /// Short error heading.
        title: String,
        /// Detailed error description.
        message: String,
    },
    /// New GPS fix received from the standalone or external GPS source.
    GpsUpdated(GpsData),
    /// Updated rolling count-rate (`counts/s`) and dose-rate (`uSv/h`) history buffers.
    RealTimeBuffersUpdated {
        /// Connected device key.
        name: String,
        /// Rolling count-rate buffer (`counts/s`).
        cps: Vec<f64>,
        /// Rolling dose-rate buffer (`uSv/h`).
        dr: Vec<f64>,
    },
    /// New real-time count-rate and dose-rate sample from a connected detector.
    RealTimeUpdated {
        /// Connected device key.
        name: String,
        /// Real-time telemetry packet.
        data: WrappedRealTimePackage,
    },
    /// [`crate::RunManager::shutdown`] has completed.
    ShutdownFinished,
    /// [`crate::RunManager::shutdown`] has started stopping devices and background tasks.
    ShutdownStarted,
    /// New cumulative spectrum readout from a connected detector.
    SpectrumUpdated {
        /// Connected device key.
        name: String,
        /// Spectrum telemetry packet.
        data: WrappedSpectrumPackage,
    },
    /// New hardware status sample (temperature, battery, HV) from a connected detector.
    StatusUpdated {
        /// Connected device key.
        name: String,
        /// Status telemetry packet.
        data: WrappedStatusPackage,
    },
    /// USB discovery scan completed with the discovered devices.
    UsbFound(Vec<UsbDeviceInfo>),
}

/// Events emitted by [`crate::SpectrogramManager`] for sessions, ROIs, and map buffers.
#[derive(Debug, Clone)]
pub enum SpectrogramManagerEvent {
    /// A spectrogram session was closed and removed.
    Closed {
        /// Logical database stem name.
        name: String,
    },
    /// Forwarded snapshot from an open [`Spectrogram`].
    DataUpdated {
        /// Logical database stem name.
        name: String,
        /// Materialized spectrogram snapshot.
        data: Arc<WrappedSpectrogramData>,
    },
    /// Rolling buffer depth was resized across all open spectrograms.
    DequeResized,
    /// Synchronized map/track buffer was updated for `logger_name`.
    MapBufferUpdated {
        /// Logical database stem name.
        logger_name: String,
        /// Updated mapping buffer snapshot.
        buffer: MappingBuffer,
    },
    /// A new spectrogram ROI was added.
    RoiAdded {
        /// Added spectrogram ROI metadata.
        roi: SpectrogramRoi,
    },
    /// Per-ROI count-rate histories were recomputed for `logger_name`.
    RoiCountsUpdated {
        /// Logical database stem name.
        logger_name: String,
        /// Map from [`SpectrogramRoi::tag`] to per-row count-rate series.
        counts: Arc<HashMap<String, Vec<f64>>>,
    },
    /// A spectrogram ROI was removed.
    RoiRemoved {
        /// Removed spectrogram ROI metadata.
        roi: SpectrogramRoi,
    },
    /// An existing spectrogram ROI's bounds or alias changed.
    RoiUpdated {
        /// Updated spectrogram ROI metadata.
        roi: SpectrogramRoi,
    },
    /// A spectrogram session was registered and started.
    Started {
        /// Logical database stem name.
        name: String,
    },
}

/// Energy region of interest tracked across a spectrogram's time slices.
#[derive(Debug, Clone)]
pub struct SpectrogramRoi {
    /// Human-readable display label.
    pub alias: String,
    /// Energy bounds `(low_keV, high_keV)`.
    pub e_region: (f64, f64),
    /// Optional associated nuclide emission line.
    pub emission: Option<Emission>,
    /// Initial movability captured from `roi_edit_mode` at creation; views should consult
    /// [`crate::SpectrogramManager::roi_edit_mode`] for the live edit toggle.
    pub movable: bool,
    /// Unique generated tag (e.g. `"SGROI_0"`).
    pub tag: String,
}

/// Structured bundle passed to [`crate::SpectrumManager::import_spectrum`].
#[derive(Debug, Clone, Default)]
pub struct SpectrumImportBundle {
    /// Optional background spectrum counts and timing metadata.
    pub background: Option<SpectrumData>,
    /// Optional energy calibration polynomial coefficients.
    pub calibration: Option<Vec<f64>>,
    /// Optional foreground spectrum counts and timing metadata.
    pub foreground: Option<SpectrumData>,
    /// Optional unique instrument metadata embedded in the file.
    pub instrument: Option<UniqueInstrument>,
    /// Optional instrument serial/unique identifier string.
    pub instrument_id: Option<String>,
    /// Optional instrument model identifier string.
    pub instrument_model: Option<String>,
    /// Target spectrum name.
    pub name: String,
    /// Embedded peak/ROI definitions from the imported file.
    pub peaks: Vec<Roi>,
    /// Optional free-text remark or description.
    pub remark: Option<String>,
}

/// Events emitted by [`crate::SpectrumManager`] when spectra or their metadata change.
#[derive(Debug, Clone)]
pub enum SpectrumManagerEvent {
    /// Background spectrum was cleared from `(spectrum_name, "bkg")`.
    BackgroundRemoved(String, String),
    /// Foreground or background plot color changed for the given spectrum name.
    ColorUpdated(String),
    /// An imported spectrum carries an instrument for [`crate::IoManager`] to persist and register.
    InstrumentDiscovered(Box<UniqueInstrument>),
    /// A newly discovered instrument was written to disk at the given path.
    NewInstrumentLoaded(PathBuf),
    /// Imported spectrum peaks should be registered as ROIs in [`crate::RoiManager`].
    PeaksImported(Vec<NewRoi>),
    /// A new spectrum was created or imported under the given name.
    SpectrumCreated(String),
    /// A spectrum was removed from the registry.
    SpectrumRemoved(String),
    /// A spectrum was renamed from `old_name` to `new_name`.
    SpectrumRenamed {
        /// Previous spectrum name.
        old_name: String,
        /// New spectrum name.
        new_name: String,
    },
    /// A spectrum's counts, calibration, background, or metadata were updated.
    SpectrumUpdated(String),
    /// Plot visibility changed for `(spectrum_name, visible)`.
    VisibilityChanged(String, bool),
}

/// Spectrum plot layout mode active during import.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SpectrumViewMode {
    /// All loaded spectra share a single combined plot view.
    #[default]
    Combined,
    /// Each spectrum is displayed in its own tab; newly imported ROIs are owned by the spectrum.
    Tabbed,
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
            load_calibration_from_instrument: true,
            load_instrument_on_import: true,
            load_rois_on_import: true,
            source: ImportSource::Library,
            view_mode: SpectrumViewMode::Combined,
        }
    }
}

impl NewRoi {
    /// Creates a [`NewRoi`] spanning `(x_low, x_high)` with default Gaussian/linear fit settings.
    #[must_use]
    pub fn new(x_low: f64, x_high: f64) -> Self {
        Self {
            alias: None,
            bkg_est_channels: 3,
            bkg_type: BkgType::Linear,
            emission: None,
            fit_type: FitType::Gaussian,
            merge: true,
            meta: Map::new(),
            movable: true,
            owner_spectrum: None,
            weighting: luracs_numerics::RoiWeighting::Unweighted,
            x_high,
            x_low,
        }
    }
}

impl From<ParsedData> for SpectrumImportBundle {
    fn from(parsed: ParsedData) -> Self {
        let instrument = match parsed.instrument {
            Some(InstrumentData::Unique(unique)) => Some(unique),
            Some(InstrumentData::Generic(_)) | None => None,
        };
        Self {
            background: parsed.background,
            calibration: parsed.calibration,
            foreground: parsed.foreground,
            instrument,
            instrument_id: parsed.instrument_id,
            instrument_model: parsed.instrument_model,
            name: parsed.name,
            peaks: parsed.peaks,
            remark: parsed.remark,
        }
    }
}
