//! Spectrum registry manager, color assignment, calibration, and nuclide library owner.
//!
//! [`SpectrumManager`] owns all loaded and live [`Spectrum`] instances, assigns
//! foreground/background colors via [`ColorRotator`], owns [`NuclideLibrary`],
//! and emits [`SpectrumManagerEvent`]s on every state mutation.
//!
//! Note: [`SpectrumManager::remove_instrument_from_spectra`] matches attached
//! instruments by `name` because each [`Spectrum`] wraps its [`UniqueInstrument`]
//! in a fresh [`Arc`].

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

/// Errors returned by [`SpectrumManager`] operations.
#[derive(Debug, Error)]
pub enum SpectrumManagerError {
    /// Target spectrum name was not found in the registry.
    #[error("spectrum not found: {0:?}")]
    NotFound(String),

    /// Background or incoming spectrum channel count differed from the target spectrum.
    #[error("channel count mismatch for {spectrum:?}: expected {expected}, got {got}")]
    ChannelMismatch {
        /// Name of the target spectrum.
        spectrum: String,
        /// Expected number of channels.
        expected: usize,
        /// Actual number of channels provided.
        got: usize,
    },

    /// Foreground spectrum data was missing or malformed.
    #[error("invalid foreground data")]
    InvalidForegroundData,

    /// Underlying [`NuclideLibrary`] initialization error.
    #[error("nuclide library error: {0}")]
    Nuclide(#[from] NuclideLibraryError),

    /// Underlying [`crate::InstrumentLibrary`] error.
    #[error("instrument library error: {0}")]
    Instrument(#[from] InstrumentLibraryError),

    /// N42 XML serialization error.
    #[error("XML write error: {0}")]
    Xml(#[from] N42Error),

    /// Filesystem I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Convenience result alias for spectrum manager operations.
pub type Result<T> = std::result::Result<T, SpectrumManagerError>;

/// Converts a live device [`WrappedSpectrumPackage`] into a [`SpectrumData`] record.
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
        // NOTE: Floor live_time at 1.0 s to avoid division by zero on freshly reset spectra.
        avg_cps: Some(total / live_time.max(1.0)),
        start_date: Some(start),
        end_date: Some(end),
        spectrum_name,
        instrument: None,
    }
}

/// Input accepted by [`SpectrumManager::set_foreground_spectrum`].
pub enum ForegroundInput {
    /// Live readout package received from a hardware or mock device driver.
    Wrapped(WrappedSpectrumPackage),
    /// Pre-constructed [`SpectrumData`] (for example from a file import or deconvolution).
    Raw(SpectrumData),
}

/// Manages loaded and live spectra, color assignment, calibration, and [`NuclideLibrary`].
///
/// # Examples
///
/// ```
/// use std::path::PathBuf;
/// use luracs_core::{SpectrumManager, theme::ColorScheme};
///
/// let mut mgr = SpectrumManager::new(
///     ColorScheme::Mpl,
///     PathBuf::from("/nonexistent/instruments"),
///     std::path::Path::new("/nonexistent/nuclides"),
/// )?;
/// assert!(mgr.create_spectrum("Cs-137", 1024, None, false)?);
/// assert!(mgr.get_spectrum("Cs-137").is_some());
/// assert_eq!(mgr.drain_events().len(), 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct SpectrumManager {
    /// Round-robin color allocator used when creating new spectra.
    pub color_rotation: ColorRotator,
    /// Map of loaded and live [`Spectrum`] instances keyed by unique name.
    pub spectrum_registry: HashMap<String, Spectrum>,
    /// Nuclide emission catalog owned by this manager.
    pub nuclide_library: NuclideLibrary,
    /// Directory storing persisted unique instrument profiles.
    pub unique_instrument_library_dir: PathBuf,
    events: VecDeque<SpectrumManagerEvent>,
}

impl SpectrumManager {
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

    /// Creates a [`SpectrumManager`] with the given color scheme, instrument directory, and nuclide override directory.
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError::Nuclide`] if loading custom nuclide overrides from `nuclide_data_dir` fails.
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
            events: VecDeque::new(),
        })
    }

    /// Drains and returns all pending [`SpectrumManagerEvent`] values in FIFO order.
    pub fn drain_events(&mut self) -> Vec<SpectrumManagerEvent> {
        self.events.drain(..).collect()
    }

    /// Reacts to cross-manager [`AppEvent`]s (live device spectrum creation, updates, and removal).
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

    /// Executes an [`AppCommand`] targeting spectrum or nuclide-selection state.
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
    /// Creates a new empty spectrum under `name`, returning `Ok(true)` if inserted or `Ok(false)` if `name` already exists.
    ///
    /// # Errors
    ///
    /// Propagates errors from [`Self::calibrate_spectrum`] when `load_calibration_from_instrument` is `true`.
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

    /// Replaces the spectrum stored under `name`, preserving its existing connection, instrument, and colors.
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError::NotFound`] if `name` is not registered.
    pub fn set_spectrum(&mut self, name: &str, mut spectrum: Spectrum) -> Result<()> {
        let Some(old) = self.spectrum_registry.get(name) else {
            return Err(SpectrumManagerError::NotFound(name.to_string()));
        };
        spectrum.connection = old.connection.clone();
        spectrum.instrument = old.instrument.clone();
        spectrum.color_foreground = old.color_foreground;
        spectrum.color_background = old.color_background;
        self.spectrum_registry.insert(name.to_string(), spectrum);
        self.emit(SpectrumManagerEvent::SpectrumUpdated(name.to_string()));
        Ok(())
    }

    /// Replaces the foreground data of `name`, applying device-supplied calibration if uncalibrated.
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError::NotFound`] if `name` is not registered.
    ///
    /// # Panics
    ///
    /// Does not panic in practice; the internal registry lookup is guarded by an upfront existence check.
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

        // NOTE: Apply device-supplied calibration only while uncalibrated so user or library
        // calibrations are not overwritten on subsequent live polls.
        let needs_calibration = {
            let spec = self.spectrum_registry.get(name).unwrap();
            !spec.calibrated && calib_coeff.is_some()
        };

        if let Some(spec) = self.spectrum_registry.get_mut(name) {
            spec.set_foreground(new_spectrum, None);
        }

        if needs_calibration && let Some(cal) = calib_coeff {
            self.calibrate_spectrum(name, cal)?;
        }

        self.emit(SpectrumManagerEvent::SpectrumUpdated(name.to_string()));
        Ok(())
    }

    /// Attaches a background [`SpectrumData`] to `foreground_name` and emits [`SpectrumManagerEvent::SpectrumUpdated`].
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError::NotFound`] if `foreground_name` is absent, or
    /// [`SpectrumManagerError::ChannelMismatch`] if the background channel count differs.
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

    /// Clears the background spectrum attached to `name` and emits [`SpectrumManagerEvent::BackgroundRemoved`].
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

    /// Removes `name` from the registry and emits [`SpectrumManagerEvent::SpectrumRemoved`] if it existed.
    pub fn remove_spectrum(&mut self, name: &str) {
        if self.spectrum_registry.remove(name).is_some() {
            self.emit(SpectrumManagerEvent::SpectrumRemoved(name.to_string()));
        }
    }

    /// Renames `current_name` to `new_name` and emits the standard remove/create/update/rename event sequence.
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError::NotFound`] if `current_name` is not registered.
    pub fn rename_spectrum(&mut self, current_name: &str, new_name: &str) -> Result<()> {
        let Some(mut spectrum) = self.spectrum_registry.remove(current_name) else {
            return Err(SpectrumManagerError::NotFound(current_name.to_string()));
        };
        spectrum.name = new_name.to_string();
        self.spectrum_registry
            .insert(new_name.to_string(), spectrum);

        // INVARIANT: Emit removed(old) -> created(new) -> updated(new) -> renamed(old -> new)
        // so listeners that only track create/remove stay consistent.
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

    /// Applies polynomial energy calibration coefficients (`keV`) to `name` and emits [`SpectrumManagerEvent::SpectrumUpdated`].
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

    /// Sets the foreground (`"foreground"`, case-insensitive) or background plot color on `name`.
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

    /// Sets whether `name` is visible in the spectrum plot and emits [`SpectrumManagerEvent::VisibilityChanged`].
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

    /// Looks up a registered [`Spectrum`] by `name`.
    pub fn get_spectrum(&self, name: &str) -> Option<&Spectrum> {
        self.spectrum_registry.get(name)
    }

    /// Returns a read-only reference to the full spectrum registry map.
    pub const fn get_spectra_dict(&self) -> &HashMap<String, Spectrum> {
        &self.spectrum_registry
    }

    pub(crate) const fn get_spectra_dict_mut(&mut self) -> &mut HashMap<String, Spectrum> {
        &mut self.spectrum_registry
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

    /// Detaches any instrument from `spectrum_name` and emits [`SpectrumManagerEvent::SpectrumUpdated`].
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

    /// Detaches any instrument whose `name` equals `removed_name` from all spectra.
    pub fn remove_instrument_from_spectra(&mut self, removed_name: &str) {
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

    /// Imports a [`SpectrumImportBundle`] (foreground, optional background, calibration, peaks, and instrument).
    ///
    /// # Errors
    ///
    /// Propagates errors from spectrum creation, foreground/background attachment, calibration, or instrument attachment.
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

    /// Attaches the foreground data inside `bundle` as the background of `spectrum_name`.
    ///
    /// # Errors
    ///
    /// Returns [`SpectrumManagerError::NotFound`] or [`SpectrumManagerError::ChannelMismatch`]
    /// from [`Self::set_background_spectrum`].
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
    fn emit(&mut self, ev: SpectrumManagerEvent) {
        self.events.push_back(ev);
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
}
