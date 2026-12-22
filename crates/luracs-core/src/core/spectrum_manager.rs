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
    AppCommand, AppEvent, ImportOptions, NewRoi, RunManagerEvent, SpectrumImportBundle,
    SpectrumManagerEvent,
};
use crate::core::{InstrumentLibraryError, NuclideLibrary, NuclideLibraryError};
use crate::settings::Settings;
use crate::theme::{ColorRotator, ColorScheme};
use luracs_clients::WrappedSpectrumPackage;
use luracs_domain::UniqueInstrument;
use luracs_domain::{Spectrum, SpectrumData};
use luracs_io::N42Error;

/// Foreground spectrum payload accepted by [`SpectrumManager::set_foreground_spectrum`].
pub enum ForegroundInput {
    /// Live packet emitted by a connected detector driver.
    Wrapped(WrappedSpectrumPackage),
    /// Pre-constructed [`SpectrumData`] (e.g. from file import or spectrogram export).
    Raw(SpectrumData),
}

/// Convenience result alias for [`SpectrumManager`] operations.
pub type Result<T> = std::result::Result<T, SpectrumManagerError>;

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
pub struct SpectrumManager {
    /// Round-robin color generator assigning foreground/background color pairs to new spectra.
    pub color_rotation: ColorRotator,
    /// Map from spectrum display name to [`Spectrum`].
    pub spectrum_registry: HashMap<String, Spectrum>,
    /// Embedded + custom nuclide library used for peak identification and emission overlays.
    pub nuclide_library: NuclideLibrary,
    /// Directory where newly discovered unique instruments are stored.
    pub unique_instrument_library_dir: PathBuf,
    /// Last device-reported calibration applied per live spectrum name, used to track dynamic
    /// hardware range/threshold updates without overwriting manual user calibrations.
    device_calibrations: HashMap<String, Vec<f64>>,
    events: VecDeque<SpectrumManagerEvent>,
}

/// Error returned by [`SpectrumManager`] spectrum, calibration, or library operations.
#[derive(Debug, Error)]
pub enum SpectrumManagerError {
    /// Requested spectrum name is not present in `spectrum_registry`.
    #[error("spectrum not found: {0:?}")]
    NotFound(String),

    /// Background or replacement spectrum channel count does not match the target spectrum.
    #[error("channel count mismatch for {spectrum:?}: expected {expected}, got {got}")]
    ChannelMismatch {
        /// Target spectrum name.
        spectrum: String,
        /// Expected channel count.
        expected: usize,
        /// Observed channel count.
        got: usize,
    },

    /// Supplied foreground payload was malformed or empty.
    #[error("invalid foreground data")]
    InvalidForegroundData,

    /// Underlying [`NuclideLibraryError`].
    #[error("nuclide library error: {0}")]
    Nuclide(#[from] NuclideLibraryError),

    /// Underlying [`InstrumentLibraryError`].
    #[error("instrument library error: {0}")]
    Instrument(#[from] InstrumentLibraryError),

    /// N42 XML serialization error.
    #[error("XML write error: {0}")]
    Xml(#[from] N42Error),

    /// Filesystem I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Converts a live [`WrappedSpectrumPackage`] into a domain [`SpectrumData`] record.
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
        total_counts: total.max(0.0) as u64,
        live_time,
        real_time: spectrum.real_time,
        avg_dose_rate: None,
        avg_cps: Some(total / live_time.max(1.0)),
        start_date: Some(start),
        end_date: Some(end),
        spectrum_name,
        instrument: None,
    }
}

impl SpectrumManager {
    /// Applies polynomial energy calibration `coeffs` to spectrum `name` and emits
    /// [`SpectrumManagerEvent::SpectrumUpdated`].
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError::NotFound`] if `name` is not registered.
    pub fn calibrate_spectrum(&mut self, name: &str, coeffs: Vec<f64>) -> Result<()> {
        let Some(spec) = self.spectrum_registry.get_mut(name) else {
            return Err(SpectrumManagerError::NotFound(name.to_string()));
        };
        spec.apply_calibration(coeffs);
        self.emit(SpectrumManagerEvent::SpectrumUpdated(name.to_string()));
        Ok(())
    }
    /// Removes the attached background spectrum from `name` and emits
    /// [`SpectrumManagerEvent::BackgroundRemoved`].
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError::NotFound`] if `name` is not registered.
    pub fn clear_background(&mut self, name: &str) -> Result<()> {
        let Some(spec) = self.spectrum_registry.get_mut(name) else {
            return Err(SpectrumManagerError::NotFound(name.to_string()));
        };
        spec.background = None;
        self.emit(SpectrumManagerEvent::BackgroundRemoved(
            name.to_string(),
            "bkg".to_string(),
        ));
        Ok(())
    }
    /// Detaches the associated [`UniqueInstrument`] from `spectrum_name`.
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError::NotFound`] if `spectrum_name` is not registered.
    pub fn clear_spectrum_instrument(&mut self, spectrum_name: &str) -> Result<()> {
        let Some(spec) = self.spectrum_registry.get_mut(spectrum_name) else {
            return Err(SpectrumManagerError::NotFound(spectrum_name.to_string()));
        };
        spec.instrument = None;
        self.emit(SpectrumManagerEvent::SpectrumUpdated(
            spectrum_name.to_string(),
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
    ) -> Result<bool> {
        if self.spectrum_registry.contains_key(name) {
            return Ok(false);
        }

        let mut new_spect = Spectrum::new(channels, name.to_string());
        new_spect.connection = device.map(str::to_string);

        let (fg_clr, bkg_clr) = self.color_rotation.get_color_pair();
        new_spect.color_foreground = fg_clr;
        new_spect.color_background = bkg_clr;

        self.spectrum_registry.insert(name.to_string(), new_spect);
        self.emit(SpectrumManagerEvent::SpectrumCreated(name.to_string()));

        if load_calibration_from_instrument {
            let coeffs_opt = self
                .spectrum_registry
                .get(name)
                .and_then(|s| s.instrument.as_ref())
                .and_then(|u| u.calibration_coefficients.clone());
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
    pub fn from_settings(settings: &Settings) -> Result<Self> {
        Self::new(
            settings.theme.color_rotator_scheme,
            settings.paths.unique_instrument_library.clone(),
            &settings.paths.nuclide_data,
        )
    }
    /// Returns a read-only reference to the full spectrum registry map.
    pub const fn get_spectra_dict(&self) -> &HashMap<String, Spectrum> {
        &self.spectrum_registry
    }
    pub(crate) const fn get_spectra_dict_mut(&mut self) -> &mut HashMap<String, Spectrum> {
        &mut self.spectrum_registry
    }
    /// Returns a read-only reference to the spectrum named `name`, if present.
    pub fn get_spectrum(&self, name: &str) -> Option<&Spectrum> {
        self.spectrum_registry.get(name)
    }

    /// Executes an [`AppCommand`] targeting spectra or the [`NuclideLibrary`].
    pub fn handle_command(&mut self, cmd: &AppCommand, load_calibration: bool) {
        match cmd {
            AppCommand::CreateSpectrum {
                name,
                channels,
                connection,
                load_calibration: cmd_load_cal,
            } => {
                if let Err(e) = self.create_spectrum(
                    name,
                    *channels,
                    connection.as_deref(),
                    *cmd_load_cal && load_calibration,
                ) {
                    tracing::warn!(spectrum = %name, "create_spectrum failed: {e}");
                }
            }
            AppCommand::RemoveSpectrum { name } => {
                self.remove_spectrum(name);
            }
            AppCommand::UpdateForeground { name, package } => {
                if let Err(e) =
                    self.set_foreground_spectrum(name, ForegroundInput::Wrapped(package.clone()))
                {
                    tracing::warn!(spectrum = %name, "set_foreground_spectrum failed: {e}");
                }
            }
            AppCommand::CalibrateSpectrum { name, coefficients } => {
                if let Err(e) = self.calibrate_spectrum(name, coefficients.clone()) {
                    tracing::warn!(spectrum = %name, "calibrate_spectrum failed: {e}");
                }
            }
            AppCommand::ImportSpectrumBundle(bundle) => {
                if let Err(e) =
                    self.import_spectrum(bundle.as_ref().clone(), ImportOptions::default())
                {
                    tracing::warn!("import_spectrum failed: {e}");
                }
            }
            AppCommand::LoadLibrarySpectrum { bundle, options } => {
                if let Err(e) = self.import_spectrum(bundle.as_ref().clone(), *options) {
                    tracing::warn!("import_spectrum failed: {e}");
                }
            }
            AppCommand::SetSpectrumVisibility { name, visible } => {
                if let Err(e) = self.update_visibility(name, *visible) {
                    tracing::warn!(spectrum = %name, "update_visibility failed: {e}");
                }
            }
            AppCommand::SetSpectrumColor { name, role, color } => {
                if let Err(e) = self.set_color(name, role, *color) {
                    tracing::warn!(spectrum = %name, "set_color failed: {e}");
                }
            }
            AppCommand::ClearSpectrumBackground { name } => {
                if let Err(e) = self.clear_background(name) {
                    tracing::warn!(spectrum = %name, "clear_background failed: {e}");
                }
            }
            AppCommand::RenameSpectrum {
                current_name,
                new_name,
            } => {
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
                } else if let Err(e) = self.rename_spectrum(current_name, trimmed) {
                    tracing::warn!(spectrum = %current_name, "rename_spectrum failed: {e}");
                }
            }
            AppCommand::SetSpectrumRemark { name, remark } => {
                if let Some(spec) = self.spectrum_registry.get_mut(name) {
                    spec.remark = remark.clone();
                    self.emit(SpectrumManagerEvent::SpectrumUpdated(name.clone()));
                } else {
                    tracing::warn!(spectrum = %name, "set_spectrum_remark failed: not found");
                }
            }
            AppCommand::SetSpectrumBackgroundFromLoaded {
                target_name,
                source_name,
            } => {
                let fg = self
                    .spectrum_registry
                    .get(source_name)
                    .and_then(|s| s.foreground.clone());
                match fg {
                    Some(data) => {
                        if let Err(e) = self.set_background_spectrum(target_name, data) {
                            tracing::warn!(
                                target = %target_name,
                                source = %source_name,
                                "set_background_spectrum failed: {e}"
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
            AppCommand::TrackSelectedNuclide { id, show, color } => {
                self.nuclide_library
                    .track_selected_nuclide(*id, *show, *color);
            }
            AppCommand::CreateDeconvolvedSpectrum {
                name,
                source_name,
                channels,
                x_axis,
                data,
            } => {
                let source_meta = source_name
                    .as_deref()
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
                match self.create_spectrum(name, *channels, None, false) {
                    Ok(_) => {
                        if let Some(spec) = self.spectrum_registry.get_mut(name) {
                            spec.x_axis = x_axis.clone();
                            if let Some((calibrated, coeffs, instr_id, instr_model, instr)) =
                                source_meta
                            {
                                spec.calibrated = calibrated;
                                spec.calibration_coefficients = coeffs;
                                spec.instrument_id = instr_id;
                                spec.instrument_model = instr_model;
                                spec.instrument = instr;
                            }
                        }
                        if let Err(e) =
                            self.set_foreground_spectrum(name, ForegroundInput::Raw(data.clone()))
                        {
                            tracing::warn!(spectrum = %name, "deconvolved foreground failed: {e}");
                        }
                    }
                    Err(e) => {
                        tracing::warn!(spectrum = %name, "deconvolved create_spectrum failed: {e}");
                    }
                }
            }
            _ => {}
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
                if let Err(e) =
                    self.create_spectrum(device_name, *channels, Some(connection), load_calibration)
                {
                    tracing::warn!(device = %device_name, "create_spectrum failed: {e}");
                }
            }
            AppEvent::Run(RunManagerEvent::DeviceSpectrumRemovalRequested { name }) => {
                self.remove_spectrum(name);
            }
            AppEvent::Run(RunManagerEvent::SpectrumUpdated { name, data }) => {
                if let Err(e) =
                    self.set_foreground_spectrum(name, ForegroundInput::Wrapped(data.clone()))
                {
                    tracing::warn!(device = %name, "set_foreground_spectrum failed: {e}");
                }
            }
            _ => {}
        }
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
    ) -> Result<()> {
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

        if let Some(bg) = bundle.background {
            self.set_background_spectrum(&bundle.name, bg)?;
        }

        if let Some(cal) = bundle.calibration {
            self.calibrate_spectrum(&bundle.name, cal)?;
        }

        if !bundle.peaks.is_empty() && (!opts.external_import || opts.load_rois_on_import) {
            let mut imported_peaks = Vec::with_capacity(bundle.peaks.len());
            for peak in &bundle.peaks {
                let owner = if opts.tabbed_spectrum_view {
                    Some(bundle.name.clone())
                } else {
                    None
                };
                let mut spec = NewRoi::new(peak.roi_bound.0, peak.roi_bound.1);
                spec.alias = Some(peak.alias.clone());
                spec.fit_type = peak.fit_type;
                spec.bkg_type = peak.bkg_type;
                spec.emission = peak.emission.clone();
                spec.owner_spectrum = owner;
                spec.meta = peak.meta.clone();
                imported_peaks.push(spec);
            }
            self.emit(SpectrumManagerEvent::PeaksImported(imported_peaks));
        }

        if let Some(instr) = bundle.instrument
            && (!opts.external_import || opts.load_instrument_on_import)
        {
            self.set_spectrum_instrument(&bundle.name, instr.clone())?;
            self.emit(SpectrumManagerEvent::InstrumentDiscovered(Box::new(instr)));
        }

        if let Some(spec) = self.spectrum_registry.get_mut(&bundle.name) {
            if let Some(r) = bundle.remark {
                spec.remark = r;
            }
            if let Some(m) = bundle.instrument_model {
                spec.instrument_model = Some(m);
            }
            if let Some(id) = bundle.instrument_id {
                spec.instrument_id = Some(id);
            }
        }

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
    ) -> Result<()> {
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
    ) -> Result<Self> {
        Ok(Self {
            color_rotation: ColorRotator::new(color_scheme),
            spectrum_registry: HashMap::new(),
            nuclide_library: NuclideLibrary::from_embedded_with_dir(nuclide_data_dir)?,
            unique_instrument_library_dir,
            device_calibrations: HashMap::new(),
            events: VecDeque::new(),
        })
    }
    /// Clears `instrument` from every loaded spectrum whose attached instrument matches `removed_name`.
    pub fn remove_instrument_from_spectra(&mut self, removed_name: &str) {
        // NOTE: Instruments are compared by `UniqueInstrument::name` because `Spectrum`
        // wraps each attached instrument in its own `Arc`.
        let to_update: Vec<String> = self
            .spectrum_registry
            .iter()
            .filter(|(_, s)| {
                s.instrument
                    .as_ref()
                    .map(|u| u.name == removed_name)
                    .unwrap_or(false)
            })
            .map(|(k, _)| k.clone())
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
            self.emit(SpectrumManagerEvent::SpectrumRemoved(name.to_string()));
        }
    }
    /// Renames `current_name` to `new_name` and emits removal, creation, update, and rename events.
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError::NotFound`] if `current_name` is not registered.
    pub fn rename_spectrum(&mut self, current_name: &str, new_name: &str) -> Result<()> {
        let Some(mut spectrum) = self.spectrum_registry.remove(current_name) else {
            return Err(SpectrumManagerError::NotFound(current_name.to_string()));
        };
        if let Some(dev_cal) = self.device_calibrations.remove(current_name) {
            self.device_calibrations
                .insert(new_name.to_string(), dev_cal);
        }
        spectrum.name = new_name.to_string();
        self.spectrum_registry
            .insert(new_name.to_string(), spectrum);

        // NOTE: Emit removed -> created -> updated -> renamed so downstream listeners that
        // track spectra by name refresh both plot tabs and ROI ownership.
        self.emit(SpectrumManagerEvent::SpectrumRemoved(
            current_name.to_string(),
        ));
        self.emit(SpectrumManagerEvent::SpectrumCreated(new_name.to_string()));
        self.emit(SpectrumManagerEvent::SpectrumUpdated(new_name.to_string()));
        self.emit(SpectrumManagerEvent::SpectrumRenamed {
            old_name: current_name.to_string(),
            new_name: new_name.to_string(),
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
    ) -> Result<()> {
        let Some(spec) = self.spectrum_registry.get_mut(foreground_name) else {
            return Err(SpectrumManagerError::NotFound(foreground_name.to_string()));
        };
        let axis_len = spectrum_data.y_axis.len();
        if spectrum_data.channels != spec.channels || axis_len != spec.channels {
            return Err(SpectrumManagerError::ChannelMismatch {
                spectrum: foreground_name.to_string(),
                expected: spec.channels,
                got: if spectrum_data.channels != spec.channels {
                    spectrum_data.channels
                } else {
                    axis_len
                },
            });
        }
        spec.set_background(spectrum_data, None);
        self.emit(SpectrumManagerEvent::SpectrumUpdated(
            foreground_name.to_string(),
        ));
        Ok(())
    }
    /// Updates the foreground (`"foreground"`) or background plot color of `name`.
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError::NotFound`] if `name` is not registered.
    pub fn set_color(&mut self, name: &str, fg_bkg: &str, color: Color) -> Result<()> {
        let Some(spec) = self.spectrum_registry.get_mut(name) else {
            return Err(SpectrumManagerError::NotFound(name.to_string()));
        };
        if fg_bkg.eq_ignore_ascii_case("foreground") {
            spec.color_foreground = color;
        } else {
            spec.color_background = color;
        }
        self.emit(SpectrumManagerEvent::ColorUpdated(name.to_string()));
        Ok(())
    }
    /// Replaces the foreground data of `name`, applying package calibration if uncalibrated.
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError::NotFound`] if `name` is not registered.
    ///
    /// # Panics
    ///
    /// Does not panic in practice; the internal lookup after the `contains_key` guard is infallible.
    pub fn set_foreground_spectrum(&mut self, name: &str, data: ForegroundInput) -> Result<()> {
        if !self.spectrum_registry.contains_key(name) {
            return Err(SpectrumManagerError::NotFound(name.to_string()));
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
                let avg_cps = Some(total / live_time.max(1.0));
                (
                    SpectrumData {
                        y_axis,
                        channels,
                        total_counts: total.max(0.0) as u64,
                        live_time,
                        real_time,
                        avg_dose_rate: None,
                        avg_cps,
                        start_date: Some(start),
                        end_date: Some(end),
                        spectrum_name: Some(name.to_string()),
                        instrument: None,
                    },
                    calib_coeff,
                )
            }
            ForegroundInput::Raw(sd) => (sd, None),
        };

        let (expected_channels, should_apply_device_cal) = {
            let spec = self.spectrum_registry.get(name).unwrap();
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
                spectrum: name.to_string(),
                expected: expected_channels,
                got: if new_spectrum.channels != expected_channels {
                    new_spectrum.channels
                } else {
                    axis_len
                },
            });
        }

        if let Some(spec) = self.spectrum_registry.get_mut(name) {
            spec.set_foreground(new_spectrum, None);
        }

        if should_apply_device_cal && let Some(cal) = calib_coeff {
            self.device_calibrations
                .insert(name.to_string(), cal.clone());
            self.calibrate_spectrum(name, cal)?;
        }

        self.emit(SpectrumManagerEvent::SpectrumUpdated(name.to_string()));
        Ok(())
    }
    /// Replaces the [`Spectrum`] under `name`, preserving its connection, instrument, and colors.
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError::NotFound`] if `name` is not registered.
    pub fn set_spectrum(&mut self, name: &str, mut spectrum: Spectrum) -> Result<()> {
        let Some(old) = self.spectrum_registry.get(name) else {
            return Err(SpectrumManagerError::NotFound(name.to_string()));
        };
        self.device_calibrations.remove(name);
        spectrum.connection = old.connection.clone();
        spectrum.instrument = old.instrument.clone();
        spectrum.color_foreground = old.color_foreground;
        spectrum.color_background = old.color_background;
        self.spectrum_registry.insert(name.to_string(), spectrum);
        self.emit(SpectrumManagerEvent::SpectrumUpdated(name.to_string()));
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
    ) -> Result<()> {
        let Some(spec) = self.spectrum_registry.get_mut(spectrum_name) else {
            return Err(SpectrumManagerError::NotFound(spectrum_name.to_string()));
        };
        spec.instrument = Some(Arc::new(instrument));
        self.emit(SpectrumManagerEvent::SpectrumUpdated(
            spectrum_name.to_string(),
        ));
        Ok(())
    }
    /// Updates plot visibility for `name` and emits [`SpectrumManagerEvent::VisibilityChanged`].
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError::NotFound`] if `name` is not registered.
    pub fn update_visibility(&mut self, name: &str, state: bool) -> Result<()> {
        let Some(spec) = self.spectrum_registry.get_mut(name) else {
            return Err(SpectrumManagerError::NotFound(name.to_string()));
        };
        spec.show_in_plot = state;
        self.emit(SpectrumManagerEvent::VisibilityChanged(
            name.to_string(),
            state,
        ));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use luracs_domain::{GenericInstrument, Roi};
    use ndarray::Array1;

    #[test]
    fn test_spectrum_manager_lifecycle_events_and_import() {
        let dir = std::env::temp_dir().join("luracs_test_spec_mgr");
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();

        let mut mgr = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();

        assert!(mgr.create_spectrum("spec1", 10, None, false).unwrap());
        assert!(!mgr.create_spectrum("spec1", 10, None, false).unwrap());
        assert!(mgr.get_spectrum("spec1").is_some());
        assert_eq!(mgr.get_spectra_dict().len(), 1);

        let wrapped = WrappedSpectrumPackage {
            y_axis: vec![1.0; 10].into(),
            live_time: 5.0,
            real_time: Some(6.0),
            calib_coeff: None,
            timestamp: 100.0,
        };
        let sd = spectrum_data_from_wrapped(&wrapped, Some("spec1".into()));
        assert_eq!(sd.channels, 10);

        mgr.set_foreground_spectrum("spec1", ForegroundInput::Wrapped(wrapped.clone()))
            .unwrap();
        mgr.set_background_spectrum("spec1", sd.clone()).unwrap();
        mgr.calibrate_spectrum("spec1", vec![2.0, 0.0]).unwrap();
        mgr.set_color("spec1", "fg", Color::RED).unwrap();
        mgr.set_color("spec1", "bkg", Color::BLUE).unwrap();
        mgr.update_visibility("spec1", false).unwrap();

        let mut u = UniqueInstrument::from_template("DetX", &GenericInstrument::default());
        u.name = "DetX".to_string();
        mgr.set_spectrum_instrument("spec1", u.clone()).unwrap();
        mgr.clear_spectrum_instrument("spec1").unwrap();

        mgr.rename_spectrum("spec1", "spec2").unwrap();
        assert!(mgr.get_spectrum("spec1").is_none());
        assert!(mgr.get_spectrum("spec2").is_some());

        // Import bundle with new instrument -> stores XML in unique_instrument_library_dir
        let bundle = SpectrumImportBundle {
            name: "imported".into(),
            foreground: Some(SpectrumData {
                y_axis: Array1::from_vec(vec![5.0; 10]),
                channels: 10,
                total_counts: 50,
                live_time: 4.0,
                real_time: None,
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            }),
            background: Some(sd),
            calibration: Some(vec![1.5, 0.0]),
            peaks: vec![Roi {
                tag: "r0".into(),
                alias: "r0".into(),
                spectrum: "imported".into(),
                roi_bound: (1.0, 3.0),
                region_bound: (0.0, 4.0),
                fit_type: luracs_numerics::FitType::None,
                bkg_type: luracs_numerics::BkgType::None,
                bkg_est_channels: 1,
                fit: None,
                roi_counts: 0.0,
                live_time: 4.0,
                emission: None,
                meta: serde_json::Map::new(),
                merge: false,
                movable: true,
                weighting: luracs_numerics::RoiWeighting::Unweighted,
                owner_spectrum: None,
            }],
            instrument: Some(u),
            remark: Some("rmk".into()),
            instrument_model: Some("M".into()),
            instrument_id: Some("ID".into()),
        };
        mgr.import_spectrum(bundle.clone(), ImportOptions::default())
            .unwrap();
        mgr.import_spectrum_as_background("spec2", bundle).unwrap();
        mgr.remove_instrument_from_spectra("DetX");

        // Handle AppCommands and AppEvents
        mgr.handle_command(
            &AppCommand::RemoveSpectrum {
                name: "spec2".into(),
            },
            false,
        );
        assert!(mgr.get_spectrum("spec2").is_none());

        // Exercise Run events, ImportSpectrumBundle, set_spectrum, clear_background, and error paths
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
                data: wrapped.clone(),
            }),
            false,
        );
        mgr.clear_background("imported").unwrap();
        let _ = mgr.get_spectra_dict_mut();
        mgr.set_spectrum("imported", Spectrum::new(4, "imported"))
            .unwrap();
        mgr.handle_event(
            &AppEvent::Run(RunManagerEvent::DeviceSpectrumRemovalRequested {
                name: "dev1".into(),
            }),
            false,
        );
        assert!(mgr.get_spectrum("dev1").is_none());

        // Error branches for unknown spectrum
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
                    live_time: 1.0,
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
        assert!(mgr.calibrate_spectrum("nope", vec![1.0]).is_err());
        assert!(mgr.set_color("nope", "fg", Color::RED).is_err());
        assert!(mgr.update_visibility("nope", true).is_err());
        assert!(mgr.clear_background("nope").is_err());
        assert!(mgr.clear_spectrum_instrument("nope").is_err());
        let u_missing = UniqueInstrument::from_template("DetM", &GenericInstrument::default());
        assert!(mgr.set_spectrum_instrument("nope", u_missing).is_err());

        // AppCommand::CreateSpectrum, UpdateForeground, CalibrateSpectrum + import with None fg & tabbed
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
                coefficients: vec![2.0, 0.0],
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

    #[test]
    fn test_set_foreground_spectrum_channel_mismatch_returns_err_instead_of_panicking() {
        let dir = std::env::temp_dir().join("luracs_test_spec_mgr_mismatch");
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();

        let mut mgr = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();

        assert!(mgr.create_spectrum("det1", 1024, Some("NET:det1"), false).unwrap());
        let mismatched = WrappedSpectrumPackage {
            y_axis: vec![1.0, 2.0, 3.0, 4.0].into(),
            live_time: 1.0,
            real_time: Some(1.0),
            calib_coeff: None,
            timestamp: 1.0,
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
    fn test_set_foreground_spectrum_updates_when_device_calib_changes_but_preserves_manual_override() {
        let dir = std::env::temp_dir().join("luracs_test_spec_mgr_dyn_cal");
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();

        let mut mgr = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();

        assert!(
            mgr.create_spectrum("Raysid_09CF", 1800, Some("Raysid_09CF"), false)
                .unwrap()
        );

        let mid_pkg = WrappedSpectrumPackage {
            y_axis: vec![0.0; 1800].into(),
            live_time: 1.0,
            real_time: Some(1.0),
            calib_coeff: Some(vec![1.15, 15.0]),
            timestamp: 1.0,
        };
        mgr.set_foreground_spectrum("Raysid_09CF", ForegroundInput::Wrapped(mid_pkg))
            .unwrap();
        assert_eq!(
            mgr.get_spectrum("Raysid_09CF")
                .unwrap()
                .calibration_coefficients,
            Some(vec![1.15, 15.0])
        );

        // Device range changes from Mid to High -> SpectrumManager must track new device calibration!
        let high_pkg = WrappedSpectrumPackage {
            y_axis: vec![0.0; 1800].into(),
            live_time: 2.0,
            real_time: Some(2.0),
            calib_coeff: Some(vec![1.93, 20.0]),
            timestamp: 2.0,
        };
        mgr.set_foreground_spectrum("Raysid_09CF", ForegroundInput::Wrapped(high_pkg))
            .unwrap();
        assert_eq!(
            mgr.get_spectrum("Raysid_09CF")
                .unwrap()
                .calibration_coefficients,
            Some(vec![1.93, 20.0]),
            "live spectrum following device calibration must update when device range/threshold changes"
        );

        // Once user manually calibrates the spectrum, live device updates must NOT overwrite it:
        mgr.calibrate_spectrum("Raysid_09CF", vec![2.0, 5.0])
            .unwrap();
        let low_pkg = WrappedSpectrumPackage {
            y_axis: vec![0.0; 1800].into(),
            live_time: 3.0,
            real_time: Some(3.0),
            calib_coeff: Some(vec![0.55, 8.0]),
            timestamp: 3.0,
        };
        mgr.set_foreground_spectrum("Raysid_09CF", ForegroundInput::Wrapped(low_pkg))
            .unwrap();
        assert_eq!(
            mgr.get_spectrum("Raysid_09CF")
                .unwrap()
                .calibration_coefficients,
            Some(vec![2.0, 5.0]),
            "manual user calibration must not be overwritten by subsequent device spectrum updates"
        );

        drop(std::fs::remove_dir_all(&dir));
    }
}
