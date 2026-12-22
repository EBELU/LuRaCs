//! Registry of loaded spectra, color assignment, calibration, and [`NuclideLibrary`] ownership.
//!
//! [`SpectrumManager`] handles live detector updates, imported [`SpectrumImportBundle`]s,
//! background attachment, and emits [`SpectrumManagerEvent`]s for ROI and UI synchronization.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use luracs_domain::Color;
use luracs_domain::datetime;
use thiserror::Error;

use crate::core::events::{
    AppCommand, AppEvent, ImportOptions, ImportSource, NewRoi, RunManagerEvent,
    SpectrumImportBundle, SpectrumManagerEvent, SpectrumViewMode,
};
use crate::core::{InstrumentLibraryError, NuclideLibrary, NuclideLibraryError};
use crate::settings::Settings;
use crate::theme::{ColorRotator, ColorScheme};
use luracs_clients::WrappedSpectrumPackage;
use luracs_domain::UniqueInstrument;
use luracs_domain::{Spectrum, SpectrumData};
use luracs_io::N42Error;

/// Foreground spectrum payload accepted by [`SpectrumManager::set_foreground_spectrum`].
#[derive(Debug, Clone)]
pub enum ForegroundInput {
    /// Pre-constructed [`SpectrumData`] (e.g. from file import or spectrogram export).
    Raw(SpectrumData),
    /// Live packet emitted by a connected detector driver.
    Wrapped(WrappedSpectrumPackage),
}

/// Convenience result alias for [`SpectrumManager`] operations.
pub type SpectrumManagerResult<T> = Result<T, SpectrumManagerError>;

/// Manages loaded [`Spectrum`] instances, plot color rotation, and the [`NuclideLibrary`].
///
/// # Examples
///
/// ```
/// use std::path::{Path, PathBuf};
/// use luracs_core::SpectrumManager;
/// use luracs_core::theme::ColorScheme;
///
/// let mut mgr = SpectrumManager::new(ColorScheme::Mpl, PathBuf::new(), Path::new(""))?;
/// assert!(mgr.create_spectrum("Cs137", 1024, None, false)?);
/// assert!(!mgr.create_spectrum("Cs137", 1024, None, false)?);
/// mgr.calibrate_spectrum("Cs137", vec![3.0, 0.0])?;
/// assert!(mgr.get_spectrum("Cs137").unwrap().calibrated);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct SpectrumManager {
    /// Round-robin color generator assigning foreground/background color pairs to new spectra.
    pub color_rotation: ColorRotator,
    /// Last device-reported calibration applied per live spectrum name, used to track dynamic
    /// hardware range/threshold updates without overwriting manual user calibrations.
    device_calibrations: HashMap<String, Vec<f64>>,
    events: VecDeque<SpectrumManagerEvent>,
    /// Embedded + custom nuclide library used for peak identification and emission overlays.
    pub nuclide_library: NuclideLibrary,
    /// Map from spectrum display name to [`Spectrum`].
    pub spectrum_registry: HashMap<String, Spectrum>,
    /// Directory where newly discovered unique instruments are stored.
    pub unique_instrument_library_dir: PathBuf,
}

/// Error returned by [`SpectrumManager`] spectrum, calibration, or library operations.
#[derive(Debug, Error)]
pub enum SpectrumManagerError {
    /// Background or replacement spectrum channel count does not match the target spectrum.
    #[error("channel count mismatch for {spectrum:?}: expected {expected}, got {got}")]
    ChannelMismatch {
        /// Expected channel count.
        expected: usize,
        /// Observed channel count.
        got: usize,
        /// Target spectrum name.
        spectrum: String,
    },

    /// Underlying [`InstrumentLibraryError`].
    #[error("instrument library error: {0}")]
    Instrument(#[from] InstrumentLibraryError),

    /// Supplied foreground payload was malformed or empty.
    #[error("invalid foreground data")]
    InvalidForegroundData,

    /// Filesystem I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// Requested spectrum name is not present in `spectrum_registry`.
    #[error("spectrum not found: {0:?}")]
    NotFound(String),

    /// Underlying [`NuclideLibraryError`].
    #[error("nuclide library error: {0}")]
    Nuclide(#[from] NuclideLibraryError),

    /// N42 XML serialization error.
    #[error("XML write error: {0}")]
    Xml(#[from] N42Error),
}

impl SpectrumManager {
    /// Applies polynomial energy calibration `coeffs` to spectrum `name` and emits
    /// [`SpectrumManagerEvent::SpectrumUpdated`].
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError::NotFound`] if `name` is not registered.
    pub fn calibrate_spectrum(
        &mut self,
        name: &str,
        coeffs: Vec<f64>,
    ) -> SpectrumManagerResult<()> {
        let Some(spec) = self.spectrum_registry.get_mut(name) else {
            return Err(SpectrumManagerError::NotFound(name.to_owned()));
        };
        spec.apply_calibration(coeffs);
        self.emit(SpectrumManagerEvent::SpectrumUpdated(name.to_owned()));
        Ok(())
    }

    /// Removes the attached background spectrum from `name` and emits
    /// [`SpectrumManagerEvent::BackgroundRemoved`].
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError::NotFound`] if `name` is not registered.
    pub fn clear_background(&mut self, name: &str) -> SpectrumManagerResult<()> {
        let Some(spec) = self.spectrum_registry.get_mut(name) else {
            return Err(SpectrumManagerError::NotFound(name.to_owned()));
        };
        spec.background = None;
        self.emit(SpectrumManagerEvent::BackgroundRemoved(
            name.to_owned(),
            "bkg".to_owned(),
        ));
        Ok(())
    }

    /// Detaches the associated [`UniqueInstrument`] from `spectrum_name`.
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError::NotFound`] if `spectrum_name` is not registered.
    pub fn clear_spectrum_instrument(&mut self, spectrum_name: &str) -> SpectrumManagerResult<()> {
        let Some(spec) = self.spectrum_registry.get_mut(spectrum_name) else {
            return Err(SpectrumManagerError::NotFound(spectrum_name.to_owned()));
        };
        spec.instrument = None;
        self.emit(SpectrumManagerEvent::SpectrumUpdated(
            spectrum_name.to_owned(),
        ));
        Ok(())
    }

    /// Creates a new spectrum under `name`, returning `Ok(false)` if `name` already exists.
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError`] if applying instrument calibration fails.
    pub fn create_spectrum(
        &mut self,
        name: &str,
        channels: usize,
        device: Option<&str>,
        load_calibration_from_instrument: bool,
    ) -> SpectrumManagerResult<bool> {
        if self.spectrum_registry.contains_key(name) {
            return Ok(false);
        }

        let mut new_spect = Spectrum::new(channels, name.to_owned());
        new_spect.connection = device.map(str::to_owned);

        let (fg_clr, bkg_clr) = self.color_rotation.get_color_pair();
        new_spect.color_foreground = fg_clr;
        new_spect.color_background = bkg_clr;

        self.spectrum_registry.insert(name.to_owned(), new_spect);
        self.emit(SpectrumManagerEvent::SpectrumCreated(name.to_owned()));

        if load_calibration_from_instrument {
            let coeffs_opt = self
                .spectrum_registry
                .get(name)
                .and_then(|spec| spec.instrument.as_ref())
                .and_then(|instr| instr.calibration_coefficients.clone());
            if let Some(coeffs) = coeffs_opt {
                self.calibrate_spectrum(name, coeffs)?;
            }
        }
        Ok(true)
    }

    /// Drains and returns all pending [`SpectrumManagerEvent`]s in FIFO order.
    pub fn drain_events(&mut self) -> Vec<SpectrumManagerEvent> {
        self.events.drain(..).collect()
    }

    fn emit(&mut self, ev: SpectrumManagerEvent) {
        self.events.push_back(ev);
    }

    /// Constructs a [`SpectrumManager`] from application [`Settings`].
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError::Nuclide`] if loading custom nuclide overrides fails.
    pub fn from_settings(settings: &Settings) -> SpectrumManagerResult<Self> {
        Self::new(
            settings.theme.color_rotator_scheme,
            settings.paths.unique_instrument_library.clone(),
            &settings.paths.nuclide_data,
        )
    }

    /// Returns a read-only reference to the full spectrum registry map.
    #[must_use]
    pub const fn get_spectra_dict(&self) -> &HashMap<String, Spectrum> {
        &self.spectrum_registry
    }

    /// Returns a read-only reference to the spectrum named `name`, if present.
    #[must_use]
    pub fn get_spectrum(&self, name: &str) -> Option<&Spectrum> {
        self.spectrum_registry.get(name)
    }

    fn handle_cmd_calibrate(&mut self, cmd: &AppCommand) {
        if let AppCommand::CalibrateSpectrum { name, coefficients } = cmd {
            Self::handle_cmd_warn_err(
                "calibrate_spectrum",
                Some(name),
                self.calibrate_spectrum(name, coefficients.clone()),
            );
        }
    }

    fn handle_cmd_clear_background(&mut self, name: &str) {
        Self::handle_cmd_warn_err("clear_background", Some(name), self.clear_background(name));
    }

    fn handle_cmd_create_deconvolved(&mut self, cmd: &AppCommand) {
        if let AppCommand::CreateDeconvolvedSpectrum {
            name,
            source_name,
            channels,
            x_axis,
            data,
        } = cmd
        {
            self.handle_create_deconvolved_spectrum(
                name,
                source_name.as_deref(),
                *channels,
                x_axis,
                data,
            );
        }
    }

    fn handle_cmd_create_spectrum(&mut self, cmd: &AppCommand, load_calibration: bool) {
        if let AppCommand::CreateSpectrum {
            name,
            channels,
            connection,
            load_calibration: cmd_load_cal,
        } = cmd
        {
            Self::handle_cmd_warn_err(
                "create_spectrum",
                Some(name),
                self.create_spectrum(
                    name,
                    *channels,
                    connection.as_deref(),
                    *cmd_load_cal && load_calibration,
                ),
            );
        }
    }

    fn handle_cmd_import(&mut self, bundle: &SpectrumImportBundle, options: ImportOptions) {
        Self::handle_cmd_warn_err(
            "import_spectrum",
            None,
            self.import_spectrum(bundle.clone(), options),
        );
    }

    fn handle_cmd_set_color(&mut self, cmd: &AppCommand) {
        if let AppCommand::SetSpectrumColor { name, role, color } = cmd {
            Self::handle_cmd_warn_err("set_color", Some(name), self.set_color(name, role, *color));
        }
    }

    fn handle_cmd_set_spectrum_remark(&mut self, cmd: &AppCommand) {
        if let AppCommand::SetSpectrumRemark { name, remark } = cmd {
            if let Some(spec) = self.spectrum_registry.get_mut(name) {
                remark.clone_into(&mut spec.remark);
                self.emit(SpectrumManagerEvent::SpectrumUpdated(name.to_owned()));
            } else {
                tracing::warn!(spectrum = %name, "set_spectrum_remark failed: not found");
            }
        }
    }

    fn handle_cmd_set_visibility(&mut self, cmd: &AppCommand) {
        if let AppCommand::SetSpectrumVisibility { name, visible } = cmd {
            Self::handle_cmd_warn_err(
                "update_visibility",
                Some(name),
                self.update_visibility(name, *visible),
            );
        }
    }

    fn handle_cmd_track_nuclide(&mut self, cmd: &AppCommand) {
        if let AppCommand::TrackSelectedNuclide { id, show, color } = cmd {
            self.nuclide_library
                .track_selected_nuclide(*id, *show, *color);
        }
    }

    fn handle_cmd_update_foreground(&mut self, cmd: &AppCommand) {
        if let AppCommand::UpdateForeground { name, package } = cmd {
            Self::handle_cmd_warn_err(
                "set_foreground_spectrum",
                Some(name),
                self.set_foreground_spectrum(name, ForegroundInput::Wrapped(package.clone())),
            );
        }
    }

    fn handle_cmd_warn_err<T>(action: &str, spectrum: Option<&str>, res: SpectrumManagerResult<T>) {
        if let Err(err) = res {
            if let Some(name) = spectrum {
                tracing::warn!(spectrum = %name, "{action} failed: {err}");
            } else {
                tracing::warn!("{action} failed: {err}");
            }
        }
    }

    /// Executes an [`AppCommand`] targeting spectra or the [`NuclideLibrary`].
    pub fn handle_command(&mut self, cmd: &AppCommand, load_calibration: bool) {
        match cmd {
            AppCommand::CreateSpectrum { .. } => {
                self.handle_cmd_create_spectrum(cmd, load_calibration);
            }
            AppCommand::RemoveSpectrum { name } => self.remove_spectrum(name),
            AppCommand::UpdateForeground { .. } => self.handle_cmd_update_foreground(cmd),
            AppCommand::CalibrateSpectrum { .. } => self.handle_cmd_calibrate(cmd),
            AppCommand::ImportSpectrumBundle(bundle) => {
                self.handle_cmd_import(bundle, ImportOptions::default());
            }
            AppCommand::LoadLibrarySpectrum { bundle, options } => {
                self.handle_cmd_import(bundle, *options);
            }
            AppCommand::SetSpectrumVisibility { .. } => self.handle_cmd_set_visibility(cmd),
            AppCommand::SetSpectrumColor { .. } => self.handle_cmd_set_color(cmd),
            AppCommand::ClearSpectrumBackground { name } => self.handle_cmd_clear_background(name),
            AppCommand::RenameSpectrum {
                current_name,
                new_name,
            } => self.handle_rename_command(current_name, new_name),
            AppCommand::SetSpectrumRemark { .. } => self.handle_cmd_set_spectrum_remark(cmd),
            AppCommand::SetSpectrumBackgroundFromLoaded {
                target_name,
                source_name,
            } => self.handle_set_background_from_loaded(target_name, source_name),
            AppCommand::TrackSelectedNuclide { .. } => self.handle_cmd_track_nuclide(cmd),
            AppCommand::CreateDeconvolvedSpectrum { .. } => self.handle_cmd_create_deconvolved(cmd),
            AppCommand::AddSpectrogram { .. }
            | AppCommand::CloseSpectrogram { .. }
            | AppCommand::ResizeSpectrogramDeque(_)
            | AppCommand::SetSpectrogramPaused { .. }
            | AppCommand::AddSpectrogramRoi { .. }
            | AppCommand::RemoveSpectrogramRoi { .. }
            | AppCommand::ClearSpectrogramRois
            | AppCommand::SetSpectrogramRoiEditMode(_)
            | AppCommand::UpdateSpectrogramRoiBounds { .. }
            | AppCommand::UpdateSpectrogramRoiAlias { .. }
            | AppCommand::StartAcquisitionAll
            | AppCommand::StopAcquisitionAll
            | AppCommand::ResetAllSpectra
            | AppCommand::DisconnectAllDevices
            | AppCommand::FitRoi { .. }
            | AppCommand::SetRoiEmission { .. }
            | AppCommand::RefitRois { .. }
            | AppCommand::SetRoiOwner { .. }
            | AppCommand::AddRoi(_)
            | AppCommand::RemoveRoi { .. }
            | AppCommand::SetTheme { .. }
            | AppCommand::ImportSpectrumBackgroundFile { .. }
            | AppCommand::SetSpectrumInstrumentFromLibrary { .. }
            | AppCommand::DisconnectDevice { .. }
            | AppCommand::SetRoiCps(_)
            | AppCommand::AddAndSelectRoi(_)
            | AppCommand::AddAndFitRoi(_)
            | AppCommand::AddRois(_)
            | AppCommand::AddAndFitRois(_)
            | AppCommand::PasteRoiAt { .. }
            | AppCommand::ClearAllRois
            | AppCommand::SelectRoi(_)
            | AppCommand::SetRoiBoundRaw { .. }
            | AppCommand::SetRoiBkgSub(_)
            | AppCommand::SetInstrumentCalibration { .. }
            | AppCommand::SetInstrumentResolution { .. }
            | AppCommand::SetInstrumentEfficiency { .. }
            | AppCommand::RunFileIndex
            | AppCommand::LoadLibrarySpectrogram { .. }
            | AppCommand::LoadRoisToSpectrum(_)
            | AppCommand::LoadRoisToSpectrogram(_)
            | AppCommand::DeleteLibraryFile { .. }
            | AppCommand::UpdateLibrarySpectrum { .. }
            | AppCommand::RenameLibrarySpectrogram { .. }
            | AppCommand::UpdateLibraryRois { .. }
            | AppCommand::SaveLibraryInstrument { .. }
            | AppCommand::SetTabbedSpectrumView(_)
            | AppCommand::ConnectDevice { .. }
            | AppCommand::AddMockDevice
            | AppCommand::RetryBluetooth { .. }
            | AppCommand::ConnectSerialGps { .. }
            | AppCommand::ConnectMockGps
            | AppCommand::DisconnectGps
            | AppCommand::PushExternalGpsData(_)
            | AppCommand::StartSpectrogram { .. }
            | AppCommand::ExportDataLibrary { .. }
            | AppCommand::ImportDataLibrary { .. }
            | AppCommand::ImportDriverFiles { .. }
            | AppCommand::ImportPaths { .. }
            | AppCommand::UpdateRoiSettings { .. }
            | AppCommand::SendDeviceCommand { .. }
            | AppCommand::SaveSpectrumToLibrary { .. }
            | AppCommand::SaveRoisToLibrary { .. }
            | AppCommand::SetSpectrumBackground { .. }
            | AppCommand::EstimateContinuumBackground { .. }
            | AppCommand::ExportSpectrogramToSpectrum { .. } => {}
        }
    }

    fn handle_create_deconvolved_spectrum(
        &mut self,
        name: &str,
        source_name: Option<&str>,
        channels: usize,
        x_axis: &ndarray::Array1<f64>,
        data: &SpectrumData,
    ) {
        let source_meta = source_name
            .and_then(|src| self.spectrum_registry.get(src))
            .map(|src| {
                (
                    src.calibrated,
                    src.calibration_coefficients.clone(),
                    src.instrument_id.clone(),
                    src.instrument_model.clone(),
                    src.instrument.clone(),
                )
            });
        match self.create_spectrum(name, channels, None, false) {
            Ok(_) => {
                if let Some(spec) = self.spectrum_registry.get_mut(name) {
                    spec.x_axis.clone_from(x_axis);
                    if let Some((calibrated, coeffs, instr_id, instr_model, instr)) = source_meta {
                        spec.calibrated = calibrated;
                        spec.calibration_coefficients = coeffs;
                        spec.instrument_id = instr_id;
                        spec.instrument_model = instr_model;
                        spec.instrument = instr;
                    }
                }
                if let Err(err) =
                    self.set_foreground_spectrum(name, ForegroundInput::Raw(data.clone()))
                {
                    tracing::warn!(spectrum = %name, "deconvolved foreground failed: {err}");
                }
            }
            Err(err) => {
                tracing::warn!(spectrum = %name, "deconvolved create_spectrum failed: {err}");
            }
        }
    }

    /// Ingests an incoming [`AppEvent`] from [`crate::RunManager`].
    pub fn handle_event(&mut self, event: &AppEvent, load_calibration: bool) {
        match event {
            AppEvent::Run(RunManagerEvent::DeviceSpectrumRequested {
                device_name,
                channels,
                connection,
            }) => {
                if let Err(err) =
                    self.create_spectrum(device_name, *channels, Some(connection), load_calibration)
                {
                    tracing::warn!(device = %device_name, "create_spectrum failed: {err}");
                }
            }
            AppEvent::Run(RunManagerEvent::DeviceSpectrumRemovalRequested { name }) => {
                self.remove_spectrum(name);
            }
            AppEvent::Run(RunManagerEvent::SpectrumUpdated { name, data }) => {
                if let Err(err) =
                    self.set_foreground_spectrum(name, ForegroundInput::Wrapped(data.clone()))
                {
                    tracing::warn!(device = %name, "set_foreground_spectrum failed: {err}");
                }
            }
            AppEvent::Run(
                RunManagerEvent::RealTimeUpdated { .. }
                | RunManagerEvent::StatusUpdated { .. }
                | RunManagerEvent::RealTimeBuffersUpdated { .. }
                | RunManagerEvent::DeviceWrapped { .. }
                | RunManagerEvent::DeviceStateUpdated { .. }
                | RunManagerEvent::DeviceConnected { .. }
                | RunManagerEvent::DeviceRemoved { .. }
                | RunManagerEvent::DeviceError { .. }
                | RunManagerEvent::DeviceSettingsUpdated { .. }
                | RunManagerEvent::DeviceSettingApplied { .. }
                | RunManagerEvent::GpsConnection(_)
                | RunManagerEvent::GpsUpdated(_)
                | RunManagerEvent::DeviceGpsUpdated { .. }
                | RunManagerEvent::GpsError { .. }
                | RunManagerEvent::ShutdownStarted
                | RunManagerEvent::ShutdownFinished
                | RunManagerEvent::BluetoothFound(_)
                | RunManagerEvent::BluetoothError(_)
                | RunManagerEvent::UsbFound(_),
            )
            | AppEvent::Spectrum(_)
            | AppEvent::Roi(_)
            | AppEvent::Spectrogram(_)
            | AppEvent::FileIndex(_)
            | AppEvent::Io(_)
            | AppEvent::Theme(_)
            | AppEvent::Instrument(_)
            | AppEvent::Nuclide(_)
            | AppEvent::Settings(_) => {}
        }
    }

    fn handle_rename_command(&mut self, current_name: &str, new_name: &str) {
        let trimmed = new_name.trim();
        if trimmed.is_empty()
            || trimmed == current_name
            || self.spectrum_registry.contains_key(trimmed)
        {
            tracing::warn!(
                current_name = %current_name,
                new_name = %new_name,
                "rename_spectrum skipped: invalid or duplicate name"
            );
        } else if let Err(err) = self.rename_spectrum(current_name, trimmed) {
            tracing::warn!(spectrum = %current_name, "rename_spectrum failed: {err}");
        }
    }

    fn handle_set_background_from_loaded(&mut self, target_name: &str, source_name: &str) {
        let fg = self
            .spectrum_registry
            .get(source_name)
            .and_then(|spec| spec.foreground.clone());
        match fg {
            Some(data) => {
                if let Err(err) = self.set_background_spectrum(target_name, data) {
                    tracing::warn!(
                        target = %target_name,
                        source = %source_name,
                        "set_background_spectrum failed: {err}"
                    );
                }
            }
            None => {
                tracing::warn!(
                    source = %source_name,
                    "set_background_spectrum skipped: source has no foreground data"
                );
            }
        }
    }

    fn import_apply_metadata(
        &mut self,
        name: &str,
        remark: Option<String>,
        model: Option<String>,
        id: Option<String>,
    ) {
        let Some(spec) = self.spectrum_registry.get_mut(name) else {
            return;
        };
        if let Some(remark) = remark {
            spec.remark = remark;
        }
        if let Some(model) = model {
            spec.instrument_model = Some(model);
        }
        if let Some(id) = id {
            spec.instrument_id = Some(id);
        }
    }

    fn import_peaks(&mut self, bundle: &SpectrumImportBundle, opts: ImportOptions) {
        let is_external = opts.source == ImportSource::External;
        if bundle.peaks.is_empty() || (is_external && !opts.load_rois_on_import) {
            return;
        }
        let mut imported_peaks = Vec::with_capacity(bundle.peaks.len());
        for peak in &bundle.peaks {
            let owner = (opts.view_mode == SpectrumViewMode::Tabbed).then(|| bundle.name.clone());
            let mut spec = NewRoi::new(peak.roi_bound.0, peak.roi_bound.1);
            spec.alias = Some(peak.alias.clone());
            spec.fit_type = peak.fit_type;
            spec.bkg_type = peak.bkg_type;
            spec.emission.clone_from(&peak.emission);
            spec.owner_spectrum = owner;
            spec.meta.clone_from(&peak.meta);
            imported_peaks.push(spec);
        }
        self.emit(SpectrumManagerEvent::PeaksImported(imported_peaks));
    }

    /// Imports a [`SpectrumImportBundle`], attaching foreground, optional background,
    /// calibration, peaks, and instrument metadata according to `opts`.
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError`] if setting foreground/background data, calibration,
    /// or instrument metadata fails (e.g. [`SpectrumManagerError::ChannelMismatch`]).
    pub fn import_spectrum(
        &mut self,
        bundle: SpectrumImportBundle,
        opts: ImportOptions,
    ) -> SpectrumManagerResult<()> {
        let Some(fg) = bundle.foreground.clone() else {
            tracing::warn!(spectrum = %bundle.name, "Skipping spectrum import: no foreground data");
            return Ok(());
        };
        let channels = fg.channels;

        self.create_spectrum(
            &bundle.name,
            channels,
            None,
            opts.load_calibration_from_instrument,
        )?;
        self.set_foreground_spectrum(&bundle.name, ForegroundInput::Raw(fg))?;

        if let Some(bg) = bundle.background.as_ref() {
            self.set_background_spectrum(&bundle.name, bg.clone())?;
        }

        if let Some(cal) = bundle.calibration.as_ref() {
            self.calibrate_spectrum(&bundle.name, cal.clone())?;
        }

        self.import_peaks(&bundle, opts);

        let is_external = opts.source == ImportSource::External;
        if let Some(instr) = bundle.instrument
            && (!is_external || opts.load_instrument_on_import)
        {
            self.set_spectrum_instrument(&bundle.name, instr.clone())?;
            self.emit(SpectrumManagerEvent::InstrumentDiscovered(Box::new(instr)));
        }

        self.import_apply_metadata(
            &bundle.name,
            bundle.remark,
            bundle.instrument_model,
            bundle.instrument_id,
        );

        tracing::info!(
            spectrum = %bundle.name,
            channels,
            peaks = bundle.peaks.len(),
            "Imported spectrum"
        );
        self.emit(SpectrumManagerEvent::SpectrumUpdated(bundle.name));
        Ok(())
    }

    /// Attaches the foreground data from `bundle` as the background of `spectrum_name`.
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError::NotFound`] or [`SpectrumManagerError::ChannelMismatch`]
    /// if `spectrum_name` does not exist or has a different channel count.
    pub fn import_spectrum_as_background(
        &mut self,
        spectrum_name: &str,
        bundle: SpectrumImportBundle,
    ) -> SpectrumManagerResult<()> {
        let Some(fg) = bundle.foreground else {
            return Ok(());
        };
        self.set_background_spectrum(spectrum_name, fg)
    }

    /// Creates a new [`SpectrumManager`] with the given plot `color_scheme`, instrument
    /// directory, and optional custom `nuclide_data_dir`.
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError::Nuclide`] if loading custom `*.json` nuclide overrides fails.
    pub fn new(
        color_scheme: ColorScheme,
        unique_instrument_library_dir: PathBuf,
        nuclide_data_dir: &Path,
    ) -> SpectrumManagerResult<Self> {
        Ok(Self {
            color_rotation: ColorRotator::new(color_scheme),
            device_calibrations: HashMap::new(),
            events: VecDeque::new(),
            nuclide_library: NuclideLibrary::from_embedded_with_dir(nuclide_data_dir)?,
            spectrum_registry: HashMap::new(),
            unique_instrument_library_dir,
        })
    }

    /// Clears `instrument` from every loaded spectrum whose attached instrument matches `removed_name`.
    pub fn remove_instrument_from_spectra(&mut self, removed_name: &str) {
        // NOTE: Instruments are compared by `UniqueInstrument::name` because `Spectrum`
        // wraps each attached instrument in its own `Arc`.
        let to_update: Vec<String> = self
            .spectrum_registry
            .iter()
            .filter(|(_, spec)| {
                spec.instrument
                    .as_ref()
                    .is_some_and(|instr| instr.name == removed_name)
            })
            .map(|(key, _)| key.clone())
            .collect();

        for name in to_update {
            if let Some(spec) = self.spectrum_registry.get_mut(&name) {
                spec.instrument = None;
            }
            self.emit(SpectrumManagerEvent::SpectrumUpdated(name));
        }
    }

    /// Removes the spectrum named `name` and emits [`SpectrumManagerEvent::SpectrumRemoved`].
    pub fn remove_spectrum(&mut self, name: &str) {
        self.device_calibrations.remove(name);
        if self.spectrum_registry.remove(name).is_some() {
            self.emit(SpectrumManagerEvent::SpectrumRemoved(name.to_owned()));
        }
    }

    /// Renames `current_name` to `new_name` and emits removal, creation, update, and rename events.
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError::NotFound`] if `current_name` is not registered.
    pub fn rename_spectrum(
        &mut self,
        current_name: &str,
        new_name: &str,
    ) -> SpectrumManagerResult<()> {
        let Some(mut spectrum) = self.spectrum_registry.remove(current_name) else {
            return Err(SpectrumManagerError::NotFound(current_name.to_owned()));
        };
        if let Some(dev_cal) = self.device_calibrations.remove(current_name) {
            self.device_calibrations
                .insert(new_name.to_owned(), dev_cal);
        }
        new_name.clone_into(&mut spectrum.name);
        self.spectrum_registry.insert(new_name.to_owned(), spectrum);

        // NOTE: Emit removed -> created -> updated -> renamed so downstream listeners that
        // track spectra by name refresh both plot tabs and ROI ownership.
        self.emit(SpectrumManagerEvent::SpectrumRemoved(
            current_name.to_owned(),
        ));
        self.emit(SpectrumManagerEvent::SpectrumCreated(new_name.to_owned()));
        self.emit(SpectrumManagerEvent::SpectrumUpdated(new_name.to_owned()));
        self.emit(SpectrumManagerEvent::SpectrumRenamed {
            old_name: current_name.to_owned(),
            new_name: new_name.to_owned(),
        });
        Ok(())
    }

    /// Attaches `spectrum_data` as the background of `foreground_name`.
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError::NotFound`] if `foreground_name` is not registered, or
    /// [`SpectrumManagerError::ChannelMismatch`] if channel counts differ.
    pub fn set_background_spectrum(
        &mut self,
        foreground_name: &str,
        spectrum_data: SpectrumData,
    ) -> SpectrumManagerResult<()> {
        let Some(spec) = self.spectrum_registry.get_mut(foreground_name) else {
            return Err(SpectrumManagerError::NotFound(foreground_name.to_owned()));
        };
        let axis_len = spectrum_data.y_axis.len();
        if spectrum_data.channels != spec.channels || axis_len != spec.channels {
            return Err(SpectrumManagerError::ChannelMismatch {
                expected: spec.channels,
                got: if spectrum_data.channels == spec.channels {
                    axis_len
                } else {
                    spectrum_data.channels
                },
                spectrum: foreground_name.to_owned(),
            });
        }
        spec.set_background(spectrum_data, None);
        self.emit(SpectrumManagerEvent::SpectrumUpdated(
            foreground_name.to_owned(),
        ));
        Ok(())
    }

    /// Updates the foreground (`"foreground"`) or background plot color of `name`.
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError::NotFound`] if `name` is not registered.
    pub fn set_color(
        &mut self,
        name: &str,
        fg_bkg: &str,
        color: Color,
    ) -> SpectrumManagerResult<()> {
        let Some(spec) = self.spectrum_registry.get_mut(name) else {
            return Err(SpectrumManagerError::NotFound(name.to_owned()));
        };
        if fg_bkg.eq_ignore_ascii_case("foreground") {
            spec.color_foreground = color;
        } else {
            spec.color_background = color;
        }
        self.emit(SpectrumManagerEvent::ColorUpdated(name.to_owned()));
        Ok(())
    }

    /// Replaces the foreground data of `name`, applying package calibration if uncalibrated.
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError::NotFound`] if `name` is not registered, or
    /// [`SpectrumManagerError::ChannelMismatch`] if the channel count differs.
    pub fn set_foreground_spectrum(
        &mut self,
        name: &str,
        data: ForegroundInput,
    ) -> SpectrumManagerResult<()> {
        if !self.spectrum_registry.contains_key(name) {
            return Err(SpectrumManagerError::NotFound(name.to_owned()));
        }

        let (new_spectrum, calib_coeff) = match data {
            ForegroundInput::Wrapped(WrappedSpectrumPackage {
                y_axis,
                live_time,
                real_time,
                calib_coeff,
                ..
            }) => {
                let duration = real_time.unwrap_or(live_time);
                let end = datetime::now();
                let start = datetime::minus_secs(&end, duration);
                let total: f64 = y_axis.iter().sum();
                let channels = y_axis.len();
                let avg_cps = Some(total / live_time.max(1.0_f64));
                (
                    SpectrumData {
                        y_axis,
                        channels,
                        total_counts: f64_to_u64_saturating(total),
                        live_time,
                        real_time,
                        avg_dose_rate: None,
                        avg_cps,
                        start_date: Some(start),
                        end_date: Some(end),
                        spectrum_name: Some(name.to_owned()),
                        instrument: None,
                    },
                    calib_coeff,
                )
            }
            ForegroundInput::Raw(sd) => (sd, None),
        };

        let (expected_channels, should_apply_device_cal) = {
            let Some(spec) = self.spectrum_registry.get(name) else {
                return Err(SpectrumManagerError::NotFound(name.to_owned()));
            };
            let apply_cal = calib_coeff.as_ref().is_some_and(|dev_cal| {
                let follows_device_cal = !spec.calibrated
                    || self.device_calibrations.get(name) == spec.calibration_coefficients.as_ref();
                let device_cal_changed =
                    !spec.calibrated || self.device_calibrations.get(name) != Some(dev_cal);
                follows_device_cal && device_cal_changed
            });
            (spec.channels, apply_cal)
        };
        let axis_len = new_spectrum.y_axis.len();
        if new_spectrum.channels != expected_channels || axis_len != expected_channels {
            return Err(SpectrumManagerError::ChannelMismatch {
                expected: expected_channels,
                got: if new_spectrum.channels == expected_channels {
                    axis_len
                } else {
                    new_spectrum.channels
                },
                spectrum: name.to_owned(),
            });
        }

        if let Some(spec) = self.spectrum_registry.get_mut(name) {
            spec.set_foreground(new_spectrum, None);
        }

        if should_apply_device_cal && let Some(cal) = calib_coeff {
            self.device_calibrations
                .insert(name.to_owned(), cal.clone());
            self.calibrate_spectrum(name, cal)?;
        }

        self.emit(SpectrumManagerEvent::SpectrumUpdated(name.to_owned()));
        Ok(())
    }

    /// Replaces the [`Spectrum`] under `name`, preserving its connection, instrument, and colors.
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError::NotFound`] if `name` is not registered.
    pub fn set_spectrum(
        &mut self,
        name: &str,
        mut spectrum: Spectrum,
    ) -> SpectrumManagerResult<()> {
        let Some(old) = self.spectrum_registry.get(name) else {
            return Err(SpectrumManagerError::NotFound(name.to_owned()));
        };
        self.device_calibrations.remove(name);
        spectrum.connection.clone_from(&old.connection);
        spectrum.instrument.clone_from(&old.instrument);
        spectrum.color_foreground = old.color_foreground;
        spectrum.color_background = old.color_background;
        self.spectrum_registry.insert(name.to_owned(), spectrum);
        self.emit(SpectrumManagerEvent::SpectrumUpdated(name.to_owned()));
        Ok(())
    }

    /// Attaches `instrument` to `spectrum_name` and emits [`SpectrumManagerEvent::SpectrumUpdated`].
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError::NotFound`] if `spectrum_name` is not registered.
    pub fn set_spectrum_instrument(
        &mut self,
        spectrum_name: &str,
        instrument: UniqueInstrument,
    ) -> SpectrumManagerResult<()> {
        let Some(spec) = self.spectrum_registry.get_mut(spectrum_name) else {
            return Err(SpectrumManagerError::NotFound(spectrum_name.to_owned()));
        };
        spec.instrument = Some(Arc::new(instrument));
        self.emit(SpectrumManagerEvent::SpectrumUpdated(
            spectrum_name.to_owned(),
        ));
        Ok(())
    }

    /// Updates plot visibility for `name` and emits [`SpectrumManagerEvent::VisibilityChanged`].
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError::NotFound`] if `name` is not registered.
    pub fn update_visibility(&mut self, name: &str, state: bool) -> SpectrumManagerResult<()> {
        let Some(spec) = self.spectrum_registry.get_mut(name) else {
            return Err(SpectrumManagerError::NotFound(name.to_owned()));
        };
        spec.show_in_plot = state;
        self.emit(SpectrumManagerEvent::VisibilityChanged(
            name.to_owned(),
            state,
        ));
        Ok(())
    }
}

fn f64_to_u64_saturating(val: f64) -> u64 {
    if val.is_nan() || val <= 0.0_f64 {
        return 0_u64;
    }
    if val.is_infinite() {
        return u64::MAX;
    }
    let bits = val.to_bits();
    let biased_exp = (bits >> 52_u32) & 0x7FF_u64;
    if biased_exp < 1023_u64 {
        return 0_u64;
    }
    let exp = biased_exp.saturating_sub(1023_u64);
    if exp >= 64_u64 {
        return u64::MAX;
    }
    let mantissa = (bits & 0x000F_FFFF_FFFF_FFFF_u64) | (1_u64 << 52_u32);
    if exp >= 52_u64 {
        mantissa << u32::try_from(exp.saturating_sub(52_u64)).unwrap_or(0)
    } else {
        mantissa >> u32::try_from(52_u64.saturating_sub(exp)).unwrap_or(0)
    }
}

/// Converts a live [`WrappedSpectrumPackage`] into a domain [`SpectrumData`] record.
#[must_use]
pub fn spectrum_data_from_wrapped(
    spectrum: &WrappedSpectrumPackage,
    spectrum_name: Option<String>,
) -> SpectrumData {
    let total: f64 = spectrum.y_axis.iter().sum();
    let channels = spectrum.y_axis.len();
    let live_time = spectrum.live_time;
    let end = datetime::now();
    let start = datetime::minus_secs(&end, spectrum.real_time.unwrap_or(live_time));
    SpectrumData {
        y_axis: spectrum.y_axis.clone(),
        channels,
        total_counts: f64_to_u64_saturating(total),
        live_time,
        real_time: spectrum.real_time,
        avg_dose_rate: None,
        avg_cps: Some(total / live_time.max(1.0_f64)),
        start_date: Some(start),
        end_date: Some(end),
        spectrum_name,
        instrument: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use luracs_domain::{GenericInstrument, Roi};
    use ndarray::Array1;

    fn sample_wrapped() -> WrappedSpectrumPackage {
        WrappedSpectrumPackage {
            y_axis: vec![1.0_f64; 10].into(),
            live_time: 5.0_f64,
            real_time: Some(6.0_f64),
            calib_coeff: None,
            timestamp: 100.0_f64,
        }
    }

    fn test_mgr(dir: &Path) -> SpectrumManager {
        drop(std::fs::remove_dir_all(dir));
        std::fs::create_dir_all(dir).unwrap();
        SpectrumManager::new(
            ColorScheme::default(),
            dir.to_path_buf(),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap()
    }

    #[test]
    fn set_foreground_spectrum_channel_mismatch_returns_err_instead_of_panicking() {
        let dir = std::env::temp_dir().join("luracs_test_spec_mgr_mismatch");
        let mut mgr = test_mgr(&dir);

        assert!(
            mgr.create_spectrum("det1", 1024, Some("NET:det1"), false)
                .unwrap()
        );
        let mismatched = WrappedSpectrumPackage {
            y_axis: vec![1.0_f64, 2.0_f64, 3.0_f64, 4.0_f64].into(),
            live_time: 1.0_f64,
            real_time: Some(1.0_f64),
            calib_coeff: None,
            timestamp: 1.0_f64,
        };
        let err = mgr
            .set_foreground_spectrum("det1", ForegroundInput::Wrapped(mismatched.clone()))
            .expect_err("channel count mismatch must return Err, not panic");
        assert!(matches!(
            err,
            SpectrumManagerError::ChannelMismatch {
                expected: 1024,
                got: 4,
                ..
            }
        ));

        // Event handler must also absorb the error without panicking
        mgr.handle_event(
            &AppEvent::Run(RunManagerEvent::SpectrumUpdated {
                name: "det1".into(),
                data: mismatched,
            }),
            false,
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn set_foreground_spectrum_updates_when_device_calib_changes_but_preserves_manual_override() {
        let dir = std::env::temp_dir().join("luracs_test_spec_mgr_dyn_cal");
        let mut mgr = test_mgr(&dir);

        assert!(
            mgr.create_spectrum("Raysid_09CF", 1800, Some("Raysid_09CF"), false)
                .unwrap()
        );

        let mid_pkg = WrappedSpectrumPackage {
            y_axis: vec![0.0_f64; 1800].into(),
            live_time: 1.0_f64,
            real_time: Some(1.0_f64),
            calib_coeff: Some(vec![1.15_f64, 15.0_f64]),
            timestamp: 1.0_f64,
        };
        mgr.set_foreground_spectrum("Raysid_09CF", ForegroundInput::Wrapped(mid_pkg))
            .unwrap();
        assert_eq!(
            mgr.get_spectrum("Raysid_09CF")
                .unwrap()
                .calibration_coefficients,
            Some(vec![1.15_f64, 15.0_f64])
        );

        // Device range changes from Mid to High -> SpectrumManager must track new device calibration!
        let high_pkg = WrappedSpectrumPackage {
            y_axis: vec![0.0_f64; 1800].into(),
            live_time: 2.0_f64,
            real_time: Some(2.0_f64),
            calib_coeff: Some(vec![1.93_f64, 20.0_f64]),
            timestamp: 2.0_f64,
        };
        mgr.set_foreground_spectrum("Raysid_09CF", ForegroundInput::Wrapped(high_pkg))
            .unwrap();
        assert_eq!(
            mgr.get_spectrum("Raysid_09CF")
                .unwrap()
                .calibration_coefficients,
            Some(vec![1.93_f64, 20.0_f64]),
            "live spectrum following device calibration must update when device range/threshold changes"
        );

        // Once user manually calibrates the spectrum, live device updates must NOT overwrite it:
        mgr.calibrate_spectrum("Raysid_09CF", vec![2.0_f64, 5.0_f64])
            .unwrap();
        let low_pkg = WrappedSpectrumPackage {
            y_axis: vec![0.0_f64; 1800].into(),
            live_time: 3.0_f64,
            real_time: Some(3.0_f64),
            calib_coeff: Some(vec![0.55_f64, 8.0_f64]),
            timestamp: 3.0_f64,
        };
        mgr.set_foreground_spectrum("Raysid_09CF", ForegroundInput::Wrapped(low_pkg))
            .unwrap();
        assert_eq!(
            mgr.get_spectrum("Raysid_09CF")
                .unwrap()
                .calibration_coefficients,
            Some(vec![2.0_f64, 5.0_f64]),
            "manual user calibration must not be overwritten by subsequent device spectrum updates"
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn spectrum_manager_commands_and_error_paths() {
        let dir = std::env::temp_dir().join("luracs_test_spec_mgr_cmds");
        let mut mgr = test_mgr(&dir);
        let wrapped = sample_wrapped();

        // Unknown spectrum error branches
        assert!(
            mgr.set_foreground_spectrum("nope", ForegroundInput::Wrapped(wrapped.clone()))
                .is_err()
        );
        assert!(
            mgr.set_background_spectrum(
                "nope",
                SpectrumData {
                    y_axis: Array1::zeros(4),
                    channels: 4,
                    total_counts: 0,
                    live_time: 1.0_f64,
                    real_time: None,
                    avg_dose_rate: None,
                    avg_cps: None,
                    start_date: None,
                    end_date: None,
                    spectrum_name: None,
                    instrument: None,
                }
            )
            .is_err()
        );
        assert!(mgr.rename_spectrum("nope", "x").is_err());
        assert!(mgr.calibrate_spectrum("nope", vec![1.0_f64]).is_err());
        assert!(mgr.set_color("nope", "fg", Color::RED).is_err());
        assert!(mgr.update_visibility("nope", true).is_err());
        assert!(mgr.clear_background("nope").is_err());
        assert!(mgr.clear_spectrum_instrument("nope").is_err());
        let instr_missing = UniqueInstrument::from_template("DetM", &GenericInstrument::default());
        assert!(mgr.set_spectrum_instrument("nope", instr_missing).is_err());

        // AppCommand::CreateSpectrum, UpdateForeground, CalibrateSpectrum + import with None fg
        mgr.handle_command(
            &AppCommand::CreateSpectrum {
                name: "cmd_s".into(),
                channels: 10,
                connection: None,
                load_calibration: false,
            },
            false,
        );
        mgr.handle_command(
            &AppCommand::UpdateForeground {
                name: "cmd_s".into(),
                package: wrapped,
            },
            false,
        );
        mgr.handle_command(
            &AppCommand::CalibrateSpectrum {
                name: "cmd_s".into(),
                coefficients: vec![2.0_f64, 0.0_f64],
            },
            false,
        );
        let empty_bundle = SpectrumImportBundle {
            name: "empty".into(),
            foreground: None,
            background: None,
            calibration: None,
            peaks: vec![],
            instrument: None,
            remark: None,
            instrument_model: None,
            instrument_id: None,
        };
        mgr.import_spectrum(empty_bundle.clone(), ImportOptions::default())
            .unwrap();
        mgr.import_spectrum_as_background("cmd_s", empty_bundle)
            .unwrap();

        // From<ParsedData> for SpectrumImportBundle
        let parser = luracs_io::XmlParser::open(
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/data/Raysid-GRF-Eu152.xml"
            )),
            false,
        )
        .unwrap();
        let converted = SpectrumImportBundle::from(parser.into_data());
        mgr.handle_command(
            &AppCommand::ImportSpectrumBundle(Box::new(converted)),
            false,
        );

        assert!(!mgr.drain_events().is_empty());

        drop(std::fs::remove_dir_all(&dir));
    }

    fn sample_import_bundle(sd: SpectrumData, instr: UniqueInstrument) -> SpectrumImportBundle {
        SpectrumImportBundle {
            name: "imported".into(),
            foreground: Some(SpectrumData {
                y_axis: Array1::from_vec(vec![5.0_f64; 10]),
                channels: 10,
                total_counts: 50,
                live_time: 4.0_f64,
                real_time: None,
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            }),
            background: Some(sd),
            calibration: Some(vec![1.5_f64, 0.0_f64]),
            peaks: vec![Roi {
                tag: "r0".into(),
                alias: "r0".into(),
                spectrum: "imported".into(),
                roi_bound: (1.0_f64, 3.0_f64),
                region_bound: (0.0_f64, 4.0_f64),
                fit_type: luracs_numerics::FitType::None,
                bkg_type: luracs_numerics::BkgType::None,
                bkg_est_channels: 1,
                fit: None,
                roi_counts: 0.0_f64,
                live_time: 4.0_f64,
                emission: None,
                meta: serde_json::Map::new(),
                merge: false,
                movable: true,
                weighting: luracs_numerics::RoiWeighting::Unweighted,
                owner_spectrum: None,
            }],
            instrument: Some(instr),
            remark: Some("rmk".into()),
            instrument_model: Some("M".into()),
            instrument_id: Some("ID".into()),
        }
    }

    #[test]
    fn spectrum_manager_lifecycle_events_and_import() {
        let dir = std::env::temp_dir().join("luracs_test_spec_mgr");
        let mut mgr = test_mgr(&dir);

        assert!(mgr.create_spectrum("spec1", 10, None, false).unwrap());
        assert!(!mgr.create_spectrum("spec1", 10, None, false).unwrap());
        assert!(mgr.get_spectrum("spec1").is_some());
        assert_eq!(mgr.get_spectra_dict().len(), 1);

        let wrapped = sample_wrapped();
        let sd = spectrum_data_from_wrapped(&wrapped, Some("spec1".into()));
        assert_eq!(sd.channels, 10);

        mgr.set_foreground_spectrum("spec1", ForegroundInput::Wrapped(wrapped.clone()))
            .unwrap();
        mgr.set_background_spectrum("spec1", sd.clone()).unwrap();
        mgr.calibrate_spectrum("spec1", vec![2.0_f64, 0.0_f64])
            .unwrap();
        mgr.set_color("spec1", "fg", Color::RED).unwrap();
        mgr.set_color("spec1", "bkg", Color::BLUE).unwrap();
        mgr.update_visibility("spec1", false).unwrap();

        let mut instr = UniqueInstrument::from_template("DetX", &GenericInstrument::default());
        instr.name = "DetX".to_owned();
        mgr.set_spectrum_instrument("spec1", instr.clone()).unwrap();
        mgr.clear_spectrum_instrument("spec1").unwrap();

        mgr.rename_spectrum("spec1", "spec2").unwrap();
        assert!(mgr.get_spectrum("spec1").is_none());
        assert!(mgr.get_spectrum("spec2").is_some());

        let bundle = sample_import_bundle(sd, instr);
        mgr.import_spectrum(bundle.clone(), ImportOptions::default())
            .unwrap();
        mgr.import_spectrum_as_background("spec2", bundle).unwrap();
        mgr.remove_instrument_from_spectra("DetX");

        mgr.handle_command(
            &AppCommand::RemoveSpectrum {
                name: "spec2".into(),
            },
            false,
        );
        assert!(mgr.get_spectrum("spec2").is_none());

        mgr.handle_event(
            &AppEvent::Run(RunManagerEvent::DeviceSpectrumRequested {
                device_name: "dev1".into(),
                channels: 10,
                connection: "dev1".into(),
            }),
            false,
        );
        mgr.handle_event(
            &AppEvent::Run(RunManagerEvent::SpectrumUpdated {
                name: "dev1".into(),
                data: wrapped,
            }),
            false,
        );
        mgr.clear_background("imported").unwrap();
        mgr.set_spectrum("imported", Spectrum::new(4, "imported"))
            .unwrap();
        mgr.handle_event(
            &AppEvent::Run(RunManagerEvent::DeviceSpectrumRemovalRequested {
                name: "dev1".into(),
            }),
            false,
        );
        assert!(mgr.get_spectrum("dev1").is_none());
        assert!(!mgr.drain_events().is_empty());

        drop(std::fs::remove_dir_all(&dir));
    }
}
