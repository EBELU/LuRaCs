//! Manager for open [`Spectrogram`] sessions, energy-space ROIs, and map/track buffers.
//!
//! Routes live detector and GPS events to active spectrograms by `connection_key`,
//! computes per-ROI count-rate histories from calibrated energy axes, and emits
//! [`SpectrogramManagerEvent`]s for plot and map views.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use ndarray::{Array1, s};
use thiserror::Error;

use crate::core::events::{
    AppCommand, AppEvent, MappingBuffer, RunManagerEvent, SpectrogramManagerEvent, SpectrogramRoi,
};
use crate::spectrogram::{Spectrogram, SpectrogramEvent, SpectrogramMode, WrappedSpectrogramData};
use luracs_domain::Emission;
use luracs_domain::Roi;
use luracs_numerics::{polyval, searchsorted_left_arr};

/// Specification for adding a new energy-space ROI to [`SpectrogramManager`].
#[derive(Debug, Clone, Default)]
pub struct NewSpectrogramRoi {
    /// Optional human-readable display label (defaults to the generated tag).
    pub alias: Option<String>,
    /// Energy bounds `(lower_keV, upper_keV)`.
    pub e_region: (f64, f64),
    /// Optional associated nuclide emission line.
    pub emission: Option<Emission>,
}

/// Convenience result alias for [`SpectrogramManager`] operations.
pub type SpectrogramManagerResult<T> = Result<T, SpectrogramManagerError>;

/// Owns active [`Spectrogram`] sessions, energy-space ROIs, and derived mapping buffers.
#[derive(Debug)]
pub struct SpectrogramManager {
    /// Cached calibrated energy axis (`keV`) per spectrogram database name.
    pub energy_axes_buffer: HashMap<String, Array1<f64>>,
    events: VecDeque<SpectrogramManagerEvent>,
    /// Monotonic counter used to allocate unique `"SG_ROI_<n>"` tags.
    pub roi_counter: usize,
    /// Whether spectrogram ROIs are currently draggable in the UI.
    pub roi_edit_mode: bool,
    /// Registered energy-space ROIs keyed by tag (e.g. `"SG_ROI_0"`).
    pub roi_registry: HashMap<String, SpectrogramRoi>,
    /// Set of registered spectrogram database names.
    pub spectrogram_registry: HashSet<String>,
    spectrograms: HashMap<String, Spectrogram>,
}

/// Error returned by [`SpectrogramManager`] ROI or buffer validation operations.
#[derive(Debug, Error)]
pub enum SpectrogramManagerError {
    /// A spectrogram row's channel count does not match the registered energy axis length.
    #[error(
        "spectrogram row length {row_len} does not match energy axis length {axis_len} \
         for logger {logger:?}"
    )]
    AxisLengthMismatch {
        /// Expected channel count from `energy_axes_buffer`.
        axis_len: usize,
        /// Logical spectrogram database name.
        logger: String,
        /// Observed channel count in the spectrogram row.
        row_len: usize,
    },
    /// No calibrated energy axis is registered for the given spectrogram name.
    #[error("no energy axis registered for logger {0:?}")]
    MissingEnergyAxis(String),
    /// Requested spectrogram ROI tag does not exist.
    #[error("spectrogram ROI not found: {0:?}")]
    RoiNotFound(String),
}

impl SpectrogramManager {
    /// Creates a new energy-space ROI, requests a snapshot refresh, and returns its tag.
    pub fn add_roi(&mut self, spec: NewSpectrogramRoi) -> String {
        let tag = format!("SG_ROI_{}", self.roi_counter);
        self.roi_counter = self.roi_counter.saturating_add(1);

        let alias = spec.alias.unwrap_or_else(|| tag.clone());
        let roi = SpectrogramRoi {
            tag: tag.clone(),
            alias,
            e_region: (
                spec.e_region.0.min(spec.e_region.1),
                spec.e_region.0.max(spec.e_region.1),
            ),
            movable: self.roi_edit_mode,
            emission: spec.emission,
        };
        self.roi_registry.insert(tag.clone(), roi.clone());
        self.emit(SpectrogramManagerEvent::RoiAdded { roi });
        self.request_data_all();
        tag
    }

    /// Registers an opened [`Spectrogram`], caches its energy axis, and emits [`SpectrogramManagerEvent::Started`].
    pub fn add_spectrogram(&mut self, name: String, spectrogram: Spectrogram) {
        self.register_logger(&name);
        self.set_energy_axis(&name, energy_axis_for(&spectrogram));
        self.spectrograms.insert(name.clone(), spectrogram);
        self.emit(SpectrogramManagerEvent::Started { name });
    }

    /// Removes every spectrogram ROI, emitting one [`SpectrogramManagerEvent::RoiRemoved`] per tag.
    pub fn clear_rois(&mut self) {
        let mut tags: Vec<String> = self.roi_registry.keys().cloned().collect();
        tags.sort();
        for tag in tags {
            self.remove_roi(&tag);
        }
    }

    /// Closes and drops the spectrogram named `name`, emitting [`SpectrogramManagerEvent::Closed`].
    pub fn close_spectrogram(&mut self, name: &str) {
        if self.spectrograms.remove(name).is_some() {
            self.unregister_logger(name);
            self.emit(SpectrogramManagerEvent::Closed {
                name: name.to_owned(),
            });
        }
    }

    /// Polls all open spectrograms and drains pending [`SpectrogramManagerEvent`]s in FIFO order.
    pub fn drain_events(&mut self) -> Vec<SpectrogramManagerEvent> {
        self.poll_spectrograms();
        self.events.drain(..).collect()
    }

    fn emit(&mut self, ev: SpectrogramManagerEvent) {
        self.events.push_back(ev);
    }

    /// Returns the spectrogram ROI registered under `tag`, if present.
    #[must_use]
    pub fn get_roi(&self, tag: &str) -> Option<&SpectrogramRoi> {
        self.roi_registry.get(tag)
    }

    /// Returns the display alias for the spectrogram ROI registered under `tag`.
    #[must_use]
    pub fn get_roi_alias_from_tag(&self, tag: &str) -> Option<&str> {
        self.roi_registry.get(tag).map(|roi| roi.alias.as_str())
    }

    /// Returns a read-only reference to the open [`Spectrogram`] named `name`.
    #[must_use]
    pub fn get_spectrogram(&self, name: &str) -> Option<&Spectrogram> {
        self.spectrograms.get(name)
    }

    /// Executes an [`AppCommand`] targeting spectrogram sessions or spectrogram ROIs.
    fn handle_cmd_add_roi(&mut self, cmd: &AppCommand) {
        if let AppCommand::AddSpectrogramRoi {
            e_region,
            alias,
            emission,
        } = cmd
        {
            self.add_roi(NewSpectrogramRoi {
                alias: alias.clone(),
                e_region: *e_region,
                emission: emission.clone(),
            });
        }
    }

    fn handle_cmd_add_spectrogram(
        &mut self,
        name: &str,
        spectrogram: &std::sync::Mutex<Option<Spectrogram>>,
    ) {
        let sp = spectrogram
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(sp) = sp {
            self.add_spectrogram(name.to_owned(), sp);
        }
    }

    fn handle_cmd_load_library_spectrogram(&mut self, cmd: &AppCommand) {
        if let AppCommand::LoadLibrarySpectrogram {
            name,
            library_dir,
            config,
        } = cmd
        {
            match Spectrogram::open(name, library_dir, *config, SpectrogramMode::Resume) {
                Ok(sp) => self.add_spectrogram(name.to_owned(), sp),
                Err(err) => {
                    tracing::warn!(spectrogram = %name, "open spectrogram failed: {err}");
                }
            }
        }
    }

    fn handle_cmd_update_roi_bounds(&mut self, cmd: &AppCommand) {
        if let AppCommand::UpdateSpectrogramRoiBounds {
            tag,
            e_region,
            recompute,
        } = cmd
            && self.update_roi_bounds(tag, *e_region)
            && *recompute
        {
            self.request_data_all();
        }
    }

    /// Executes an [`AppCommand`] targeting spectrogram sessions or ROIs.
    pub fn handle_command(&mut self, cmd: &AppCommand) {
        match cmd {
            AppCommand::AddSpectrogram { name, spectrogram } => {
                self.handle_cmd_add_spectrogram(name, spectrogram);
            }
            AppCommand::LoadLibrarySpectrogram { .. } => {
                self.handle_cmd_load_library_spectrogram(cmd);
            }
            AppCommand::CloseSpectrogram { name } => self.close_spectrogram(name),
            AppCommand::ResizeSpectrogramDeque(new_len) => {
                self.resize_spectrogram_deque(*new_len);
            }
            AppCommand::SetSpectrogramPaused { name, paused } => {
                self.set_spectrogram_paused(name, *paused);
            }
            AppCommand::AddSpectrogramRoi { .. } => self.handle_cmd_add_roi(cmd),
            AppCommand::RemoveSpectrogramRoi { tag } => self.remove_roi(tag),
            AppCommand::ClearSpectrogramRois => self.clear_rois(),
            AppCommand::LoadRoisToSpectrogram(rois) => self.load_rois(rois),
            AppCommand::SetSpectrogramRoiEditMode(state) => self.set_roi_edit_mode(*state),
            AppCommand::UpdateSpectrogramRoiBounds { .. } => self.handle_cmd_update_roi_bounds(cmd),
            AppCommand::UpdateSpectrogramRoiAlias { tag, alias } => {
                self.update_roi_alias(tag, alias);
            }
            AppCommand::CreateSpectrum { .. }
            | AppCommand::RemoveSpectrum { .. }
            | AppCommand::UpdateForeground { .. }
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
            | AppCommand::CalibrateSpectrum { .. }
            | AppCommand::ImportSpectrumBundle(_)
            | AppCommand::SetTheme { .. }
            | AppCommand::SetSpectrumVisibility { .. }
            | AppCommand::SetSpectrumColor { .. }
            | AppCommand::ClearSpectrumBackground { .. }
            | AppCommand::RenameSpectrum { .. }
            | AppCommand::SetSpectrumRemark { .. }
            | AppCommand::SetSpectrumBackgroundFromLoaded { .. }
            | AppCommand::ImportSpectrumBackgroundFile { .. }
            | AppCommand::SetSpectrumInstrumentFromLibrary { .. }
            | AppCommand::DisconnectDevice { .. }
            | AppCommand::SetRoiCps(_)
            | AppCommand::TrackSelectedNuclide { .. }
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
            | AppCommand::CreateDeconvolvedSpectrum { .. }
            | AppCommand::RunFileIndex
            | AppCommand::LoadLibrarySpectrum { .. }
            | AppCommand::LoadRoisToSpectrum(_)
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

    /// Routes live detector and GPS [`AppEvent`]s to matching open spectrograms.
    pub fn handle_event(&mut self, event: &AppEvent) {
        let mut db_names: Vec<String> = self.spectrograms.keys().cloned().collect();
        db_names.sort();
        match event {
            AppEvent::Run(RunManagerEvent::GpsUpdated(data)) => {
                for db_name in db_names {
                    if let Some(sp) = self.spectrograms.get_mut(&db_name) {
                        sp.receive_gps(data);
                    }
                }
            }
            AppEvent::Run(RunManagerEvent::DeviceGpsUpdated { name, data }) => {
                for db_name in db_names {
                    if let Some(sp) = self.spectrograms.get_mut(&db_name)
                        && sp.connection_key() == name
                    {
                        sp.receive_gps(data);
                    }
                }
            }
            AppEvent::Run(RunManagerEvent::RealTimeUpdated { name, data }) => {
                for db_name in db_names {
                    if let Some(sp) = self.spectrograms.get_mut(&db_name)
                        && sp.connection_key() == name
                    {
                        sp.receive_current(name, data);
                    }
                }
            }
            AppEvent::Run(RunManagerEvent::StatusUpdated { name, data }) => {
                for db_name in db_names {
                    if let Some(sp) = self.spectrograms.get_mut(&db_name)
                        && sp.connection_key() == name
                    {
                        sp.receive_status(name, data);
                    }
                }
            }
            AppEvent::Run(RunManagerEvent::SpectrumUpdated { name, data }) => {
                for db_name in db_names {
                    if let Some(sp) = self.spectrograms.get_mut(&db_name)
                        && sp.connection_key() == name
                        && let Err(err) = sp.receive_spectrum(name, data)
                    {
                        tracing::warn!(
                            spectrogram = %db_name,
                            device = %name,
                            error = %err,
                            "Spectrogram receive_spectrum failed"
                        );
                    }
                }
            }
            AppEvent::Run(
                RunManagerEvent::RealTimeBuffersUpdated { .. }
                | RunManagerEvent::DeviceWrapped { .. }
                | RunManagerEvent::DeviceStateUpdated { .. }
                | RunManagerEvent::DeviceConnected { .. }
                | RunManagerEvent::DeviceRemoved { .. }
                | RunManagerEvent::DeviceError { .. }
                | RunManagerEvent::DeviceSettingsUpdated { .. }
                | RunManagerEvent::DeviceSettingApplied { .. }
                | RunManagerEvent::DeviceSpectrumRequested { .. }
                | RunManagerEvent::DeviceSpectrumRemovalRequested { .. }
                | RunManagerEvent::GpsConnection(_)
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

    /// Populates the spectrogram ROI registry from parsed [`Roi`] entries, regenerating tags.
    pub fn load_rois(&mut self, rois: &[Roi]) {
        for peak in rois {
            self.add_roi(NewSpectrogramRoi {
                e_region: peak.roi_bound,
                alias: Some(peak.alias.clone()),
                emission: peak.emission.clone(),
            });
        }
    }

    /// Creates an empty [`SpectrogramManager`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            energy_axes_buffer: HashMap::new(),
            events: VecDeque::new(),
            roi_counter: 0,
            roi_edit_mode: false,
            roi_registry: HashMap::new(),
            spectrogram_registry: HashSet::new(),
            spectrograms: HashMap::new(),
        }
    }

    /// Drains pending events from all owned [`Spectrogram`] instances, recomputes ROI
    /// counts and mapping buffers, and enqueues [`SpectrogramManagerEvent`]s.
    pub fn poll_spectrograms(&mut self) {
        let mut db_names: Vec<String> = self.spectrograms.keys().cloned().collect();
        db_names.sort();
        for db_name in &db_names {
            let events = self
                .spectrograms
                .get_mut(db_name)
                .map_or_else(Vec::new, Spectrogram::drain_events);
            for ev in events {
                match ev {
                    SpectrogramEvent::Started { .. } => {}
                    SpectrogramEvent::DataUpdated {
                        db_name: updated_db_name,
                        data,
                    } => {
                        if let Err(err) = self.receive_buffer(&updated_db_name, &data) {
                            tracing::warn!(
                                spectrogram = %updated_db_name,
                                error = %err,
                                "Failed to process spectrogram buffer"
                            );
                        }
                        self.emit(SpectrogramManagerEvent::DataUpdated {
                            name: updated_db_name,
                            data,
                        });
                    }
                }
            }
        }
    }

    /// Consumes a spectrogram snapshot, computing per-ROI count-rate histories (`counts/s`)
    /// and emitting [`SpectrogramManagerEvent::RoiCountsUpdated`] and
    /// [`SpectrogramManagerEvent::MapBufferUpdated`].
    ///
    /// # Errors
    ///
    /// Returns [`SpectrogramManagerError::MissingEnergyAxis`] if no energy axis is registered
    /// for `logger_name`, or [`SpectrogramManagerError::AxisLengthMismatch`] if any row's
    /// channel count differs from the registered axis length.
    pub fn receive_buffer(
        &mut self,
        logger_name: &str,
        buffer: &WrappedSpectrogramData,
    ) -> SpectrogramManagerResult<()> {
        if buffer.spectrogram.is_empty() {
            return Ok(());
        }

        let eaxis = self
            .energy_axes_buffer
            .get(logger_name)
            .ok_or_else(|| SpectrogramManagerError::MissingEnergyAxis(logger_name.to_owned()))?
            .clone();

        let expected_cols = eaxis.len();
        for row in &buffer.spectrogram {
            if row.len() != expected_cols {
                return Err(SpectrogramManagerError::AxisLengthMismatch {
                    axis_len: expected_cols,
                    logger: logger_name.to_owned(),
                    row_len: row.len(),
                });
            }
        }
        let n_rows = buffer.spectrogram.len();

        let counts: Arc<HashMap<String, Vec<f64>>> = if self.roi_registry.is_empty() {
            Arc::new(HashMap::new())
        } else {
            let mut results: HashMap<String, Vec<f64>> =
                HashMap::with_capacity(self.roi_registry.len());

            let mut roi_tags: Vec<String> = self.roi_registry.keys().cloned().collect();
            roi_tags.sort();
            for tag in roi_tags {
                if let Some(roi) = self.roi_registry.get(&tag) {
                    let (emin, emax) = roi.e_region;
                    let i0 = searchsorted_left_arr(&eaxis, emin);
                    let i1 = searchsorted_left_arr(&eaxis, emax);

                    let mut series = Vec::with_capacity(n_rows);
                    if i0 >= i1 {
                        series.resize(n_rows, 0.0_f64);
                    } else {
                        for row in &buffer.spectrogram {
                            let s_row: f64 = row.slice(s![i0..i1]).sum();
                            series.push(s_row / buffer.save_interval);
                        }
                    }
                    results.insert(roi.tag.clone(), series);
                }
            }
            let shared = Arc::new(results);
            self.emit(SpectrogramManagerEvent::RoiCountsUpdated {
                logger_name: logger_name.to_owned(),
                counts: Arc::clone(&shared),
            });
            shared
        };

        let mapping_buffer = MappingBuffer {
            timestamps: buffer.timestamp_deque.clone(),
            gps: buffer.gps_queue.clone(),
            count_rate: buffer.count_rate_queue.clone(),
            dose_rate: buffer.dose_rate_queue.clone(),
            roi_counts: counts,
        };
        self.emit(SpectrogramManagerEvent::MapBufferUpdated {
            logger_name: logger_name.to_owned(),
            buffer: mapping_buffer,
        });

        Ok(())
    }

    /// Records `name` in `spectrogram_registry` for enumeration.
    pub fn register_logger<S: Into<String>>(&mut self, name: S) {
        self.spectrogram_registry.insert(name.into());
    }

    /// Removes the cached calibrated energy axis for `logger_name`.
    pub fn remove_energy_axis(&mut self, logger_name: &str) {
        self.energy_axes_buffer.remove(logger_name);
    }

    /// Removes the spectrogram ROI with `tag`, emitting [`SpectrogramManagerEvent::RoiRemoved`].
    pub fn remove_roi(&mut self, tag: &str) {
        if let Some(roi) = self.roi_registry.remove(tag) {
            self.emit(SpectrogramManagerEvent::RoiRemoved { roi });
            self.request_data_all();
        }
    }

    /// Requests a fresh snapshot from every open spectrogram so ROI counts and map buffers refresh.
    pub fn request_data_all(&mut self) {
        let mut db_names: Vec<String> = self.spectrograms.keys().cloned().collect();
        db_names.sort();
        for db_name in db_names {
            if let Some(sp) = self.spectrograms.get_mut(&db_name) {
                sp.request_data();
            }
        }
    }

    /// Resizes the rolling view buffers of all open spectrograms to `new_len` rows.
    pub fn resize_spectrogram_deque(&mut self, new_len: usize) {
        let mut db_names: Vec<String> = self.spectrograms.keys().cloned().collect();
        db_names.sort();
        for db_name in db_names {
            if let Some(sp) = self.spectrograms.get_mut(&db_name) {
                sp.resize_deque(new_len);
            }
        }
        self.emit(SpectrogramManagerEvent::DequeResized);
    }

    /// Returns whether interactive spectrogram ROI dragging is enabled.
    #[must_use]
    pub const fn roi_edit_mode(&self) -> bool {
        self.roi_edit_mode
    }

    /// Caches the calibrated energy axis (`keV`) for `logger_name`.
    pub fn set_energy_axis<S: Into<String>>(&mut self, logger_name: S, axis: Array1<f64>) {
        self.energy_axes_buffer.insert(logger_name.into(), axis);
    }

    /// Sets whether interactive spectrogram ROI dragging is enabled.
    pub const fn set_roi_edit_mode(&mut self, state: bool) {
        self.roi_edit_mode = state;
    }

    /// Pauses or resumes live packet ingestion on the open spectrogram `name`.
    pub fn set_spectrogram_paused(&mut self, name: &str, paused: bool) {
        if let Some(sp) = self.spectrograms.get_mut(name) {
            sp.set_paused(paused);
            sp.request_data();
        }
    }

    /// Removes `name` from `spectrogram_registry` and drops its cached energy axis.
    pub fn unregister_logger(&mut self, name: &str) {
        self.spectrogram_registry.remove(name);
        self.energy_axes_buffer.remove(name);
    }

    /// Updates the display alias of an existing spectrogram ROI, returning `false` if unknown.
    pub fn update_roi_alias(&mut self, tag: &str, alias: &str) -> bool {
        let updated = if let Some(roi) = self.roi_registry.get_mut(tag) {
            let trimmed = alias.trim();
            roi.alias = if trimmed.is_empty() {
                roi.tag.clone()
            } else {
                trimmed.to_owned()
            };
            Some(roi.clone())
        } else {
            None
        };
        updated.is_some_and(|roi| {
            self.emit(SpectrogramManagerEvent::RoiUpdated { roi });
            true
        })
    }

    /// Updates the normalized `(low_keV, high_keV)` bounds of an existing spectrogram ROI.
    pub fn update_roi_bounds(&mut self, tag: &str, e_region: (f64, f64)) -> bool {
        if let Some(roi) = self.roi_registry.get_mut(tag) {
            roi.e_region = (e_region.0.min(e_region.1), e_region.0.max(e_region.1));
            true
        } else {
            false
        }
    }
}

impl Default for SpectrogramManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Derives the calibrated energy axis (`keV`) directly from a [`Spectrogram`]'s header metadata.
#[must_use]
pub fn energy_axis_for(spectrogram: &Spectrogram) -> Array1<f64> {
    energy_axis_from_calibration(
        spectrogram.calibration_coeff(),
        spectrogram.spect_channels(),
        spectrogram.concat_factor(),
    )
}

/// Builds a calibrated energy axis (`keV`) from polynomial coefficients (`[a_n, ..., a_0]`),
/// channel count, and rebinning `concat_factor`.
#[must_use]
pub fn energy_axis_from_calibration(
    coeffs: &[f64],
    channels: usize,
    concat_factor: usize,
) -> Array1<f64> {
    let step = f64::from(u32::try_from(concat_factor.max(1)).unwrap_or(u32::MAX));
    if coeffs.is_empty() {
        return Array1::from_iter(
            (0..channels).map(|ch| f64::from(u32::try_from(ch).unwrap_or(u32::MAX)) * step),
        );
    }
    Array1::from_iter((0..channels).map(|ch| {
        polyval(
            coeffs,
            f64::from(u32::try_from(ch).unwrap_or(u32::MAX)) * step,
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::dispatcher::EventDispatcher;
    use crate::core::io_manager::{IoManager, SaveFn};
    use crate::core::roi_manager::RoiManager;
    use crate::core::run_manager::RunManager;
    use crate::core::spectrum_manager::SpectrumManager;
    use crate::settings::{PathOverrides, Paths, Settings, SharedSettings};
    use crate::spectrogram::SpectrogramState;
    use crate::theme::ColorScheme;
    use luracs_clients::link::MockLink;
    use luracs_clients::{
        ConnectedDriver, ConnectionType, DeviceAddress, DeviceDriver, DeviceError, DeviceInfo,
        DeviceKind, PollConfig, WrappedRealTimePackage, WrappedSpectrumPackage,
        WrappedStatusPackage, register_driver,
    };
    use luracs_domain::{GenericInstrument, UniqueInstrument};

    struct SgKeyTestDriver;

    #[async_trait::async_trait]
    impl DeviceDriver for SgKeyTestDriver {
        fn info(&self) -> DeviceInfo {
            DeviceInfo {
                name: "raw_device_key_123".into(),
                model: "SgKeyTest".into(),
                kind: DeviceKind::Mock,
                channels: 4,
                connection_type: ConnectionType::Network,
                supported_settings: Vec::new(),
                settings_schema: Vec::new(),
            }
        }
        async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
            Ok(WrappedRealTimePackage::default())
        }
        async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
            Ok(WrappedSpectrumPackage {
                y_axis: Array1::zeros(4),
                live_time: 1.0_f64,
                ..Default::default()
            })
        }
        async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
            Ok(WrappedStatusPackage::default())
        }
    }

    fn sample_buffer(rows: Vec<Array1<f64>>) -> WrappedSpectrogramData {
        let count = rows.len();
        WrappedSpectrogramData {
            db_name: "sg0".to_owned(),
            instrument: "Mock".to_owned(),
            calibration_coefficients: vec![1.0_f64, 0.0_f64],
            start_date: 0.0_f64,
            duration: 10.0_f64,
            concat: 1,
            spect_channels: 4,
            save_interval: 2.0_f64,
            latest_spectrum: rows.last().cloned(),
            spectrogram: rows,
            timestamp_deque: vec![1.0_f64; count],
            time_delta: 2.0_f64,
            estimated_dose: 0.1_f64,
            status: SpectrogramState::Active,
            gps_queue: vec![None; count],
            count_rate_queue: vec![10.0_f64; count],
            dose_rate_queue: vec![0.1_f64; count],
        }
    }

    fn setup_mismatch_test_env(
        dir: &std::path::Path,
    ) -> (
        EventDispatcher,
        SpectrumManager,
        RoiManager,
        SpectrogramManager,
        IoManager,
        SharedSettings,
        RunManager,
    ) {
        register_driver("SgKeyTestDriver", |_, _| {
            Ok(ConnectedDriver {
                driver: Box::new(SgKeyTestDriver),
                link: Box::new(MockLink::usb_mock("MOCK:SgKey")),
            })
        });

        let dispatcher = EventDispatcher::new();
        let spec_mgr = SpectrumManager::new(
            ColorScheme::default(),
            dir.to_path_buf(),
            std::path::Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        let roi_mgr = RoiManager::new();
        let sg_mgr = SpectrogramManager::new();
        let noop = || -> SaveFn { Box::new(|_| Err("noop".into())) };
        let io_mgr = IoManager::new(
            dir,
            dir.to_path_buf(),
            false,
            noop(),
            noop(),
            noop(),
            noop(),
        );
        let paths = Paths::with_overrides(
            PathOverrides::new()
                .base(dir.to_path_buf())
                .config(dir.join("cfg.json"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.to_path_buf()),
        )
        .unwrap();
        let settings = Arc::new(std::sync::RwLock::new(
            Settings::builder()
                .headless(true)
                .paths(paths)
                .load_from_disk(false)
                .build()
                .unwrap(),
        ));
        let run_mgr = RunManager::new(
            8,
            PollConfig {
                update_loop_delay: 10.0_f64,
                spectrum_update_delay: 10.0_f64,
            },
        )
        .unwrap();
        (
            dispatcher, spec_mgr, roi_mgr, sg_mgr, io_mgr, settings, run_mgr,
        )
    }

    #[test]
    fn spectrogram_manager_ingests_data_when_instrument_name_differs_from_device_key() {
        let dir = std::env::temp_dir().join(format!("luracs_test_sg_key_{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();

        let (
            mut dispatcher,
            mut spec_mgr,
            mut roi_mgr,
            mut sg_mgr,
            mut io_mgr,
            settings,
            mut run_mgr,
        ) = setup_mismatch_test_env(&dir);

        let jh = run_mgr.add_device(
            DeviceAddress::Other("raw_device_key_123".into()),
            DeviceKind::Custom("SgKeyTestDriver".into()),
            ConnectionType::Network,
        );
        run_mgr.runtime_handle().block_on(jh).unwrap();

        // Create spectrum connected to raw_device_key_123, but attach a UniqueInstrument
        // with a DIFFERENT display name.
        spec_mgr
            .create_spectrum("raw_device_key_123", 4, Some("raw_device_key_123"), false)
            .unwrap();
        let mut instr =
            UniqueInstrument::from_template("PrettyInstrumentAlias", &GenericInstrument::default());
        instr.name = "PrettyInstrumentAlias".into();
        spec_mgr
            .set_spectrum_instrument("raw_device_key_123", instr)
            .unwrap();

        dispatcher.dispatch_with_commands(
            &mut spec_mgr,
            &mut roi_mgr,
            &mut sg_mgr,
            &mut run_mgr,
            &mut io_mgr,
            None,
            &settings,
            [AppCommand::StartSpectrogram {
                db_name: "sg_mismatch_test".into(),
                device: "raw_device_key_123".into(),
                interval: 1.0_f64,
                channel_truncation: 1,
            }],
        );

        assert!(sg_mgr.get_spectrogram("sg_mismatch_test").is_some());
        assert_eq!(
            sg_mgr
                .get_spectrogram("sg_mismatch_test")
                .unwrap()
                .device_id(),
            "PrettyInstrumentAlias"
        );

        // Send RunManager events keyed by the RunManager device name ("raw_device_key_123").
        let before_values = sg_mgr
            .get_spectrogram("sg_mismatch_test")
            .unwrap()
            .buffers
            .received_values;
        sg_mgr.handle_event(&AppEvent::Run(RunManagerEvent::RealTimeUpdated {
            name: "raw_device_key_123".into(),
            data: WrappedRealTimePackage {
                cps: 12.5_f64,
                dr: 0.25_f64,
                ..Default::default()
            },
        }));
        assert_eq!(
            sg_mgr
                .get_spectrogram("sg_mismatch_test")
                .unwrap()
                .buffers
                .received_values,
            before_values + 1,
            "SpectrogramManager must route RealTimeUpdated by connection_key even when device_id differs"
        );

        sg_mgr.handle_event(&AppEvent::Run(RunManagerEvent::SpectrumUpdated {
            name: "raw_device_key_123".into(),
            data: WrappedSpectrumPackage {
                y_axis: Array1::from_vec(vec![1.0_f64, 2.0_f64, 3.0_f64, 4.0_f64]),
                live_time: 1.0_f64,
                timestamp: 100.0_f64,
                ..Default::default()
            },
        }));

        let sp = sg_mgr.get_spectrogram("sg_mismatch_test").unwrap();
        assert!(
            sp.buffers.latest_spectrum.is_some(),
            "SpectrogramManager must route SpectrumUpdated by connection_key even when device_id differs"
        );

        run_mgr.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn spectrogram_manager_receive_buffer_and_axes() {
        let mut mgr = SpectrogramManager::default();
        mgr.register_logger("sg0");
        mgr.add_roi(NewSpectrogramRoi {
            e_region: (10.0_f64, 30.0_f64),
            alias: Some("PeakA".into()),
            emission: None,
        });
        let tag_empty = mgr.add_roi(NewSpectrogramRoi {
            e_region: (500.0_f64, 600.0_f64),
            alias: None,
            emission: None,
        });

        let empty = sample_buffer(vec![]);
        mgr.receive_buffer("sg0", &empty).unwrap();

        let buf = sample_buffer(vec![Array1::from_vec(vec![
            10.0_f64, 20.0_f64, 30.0_f64, 40.0_f64,
        ])]);
        assert!(matches!(
            mgr.receive_buffer("sg0", &buf),
            Err(SpectrogramManagerError::MissingEnergyAxis(_))
        ));

        mgr.set_energy_axis("sg0", Array1::from_vec(vec![0.0_f64, 10.0_f64, 20.0_f64]));
        assert!(matches!(
            mgr.receive_buffer("sg0", &buf),
            Err(SpectrogramManagerError::AxisLengthMismatch { .. })
        ));

        let axis = energy_axis_from_calibration(&[10.0_f64, 0.0_f64], 4, 1);
        assert_eq!(
            axis.as_slice().unwrap(),
            &[0.0_f64, 10.0_f64, 20.0_f64, 30.0_f64]
        );
        assert_eq!(
            energy_axis_from_calibration(&[10.0_f64, 0.0_f64], 4, 2)
                .as_slice()
                .unwrap(),
            &[0.0_f64, 20.0_f64, 40.0_f64, 60.0_f64]
        );
        assert_eq!(
            energy_axis_from_calibration(&[], 3, 1).as_slice().unwrap(),
            &[0.0_f64, 1.0_f64, 2.0_f64]
        );
        mgr.set_energy_axis("sg0", axis);
        mgr.receive_buffer("sg0", &buf).unwrap();

        let events = mgr.drain_events();
        assert!(
            events
                .iter()
                .any(|ev| matches!(ev, SpectrogramManagerEvent::RoiCountsUpdated { .. }))
        );
        assert!(
            events
                .iter()
                .any(|ev| matches!(ev, SpectrogramManagerEvent::MapBufferUpdated { .. }))
        );

        let roi = Roi {
            tag: "t0".into(),
            alias: "Imported".into(),
            spectrum: String::new(),
            roi_bound: (1.0_f64, 2.0_f64),
            region_bound: (0.0_f64, 3.0_f64),
            fit_type: luracs_numerics::FitType::None,
            bkg_type: luracs_numerics::BkgType::None,
            bkg_est_channels: 1,
            fit: None,
            roi_counts: 0.0_f64,
            live_time: 1.0_f64,
            emission: None,
            meta: serde_json::Map::new(),
            merge: false,
            movable: true,
            weighting: luracs_numerics::RoiWeighting::Unweighted,
            owner_spectrum: None,
        };
        mgr.load_rois(&[roi]);
        mgr.remove_roi(&tag_empty);
        mgr.clear_rois();
        assert!(mgr.roi_registry.is_empty());

        mgr.remove_energy_axis("sg0");
        mgr.unregister_logger("sg0");
        assert!(!mgr.spectrogram_registry.contains("sg0"));
    }

    #[test]
    fn spectrogram_manager_roi_crud() {
        let mut mgr = SpectrogramManager::default();
        mgr.register_logger("sg0");
        assert!(mgr.spectrogram_registry.contains("sg0"));

        mgr.set_roi_edit_mode(true);
        assert!(mgr.roi_edit_mode());

        let tag0 = mgr.add_roi(NewSpectrogramRoi {
            e_region: (10.0_f64, 30.0_f64),
            alias: Some("PeakA".into()),
            emission: None,
        });
        assert_eq!(mgr.get_roi_alias_from_tag(&tag0), Some("PeakA"));
        assert!(mgr.get_roi(&tag0).unwrap().movable);
        assert!(mgr.update_roi_bounds(&tag0, (35.0_f64, 5.0_f64)));
        assert_eq!(mgr.get_roi(&tag0).unwrap().e_region, (5.0_f64, 35.0_f64));
        assert!(!mgr.update_roi_bounds("missing", (0.0_f64, 1.0_f64)));
        assert!(mgr.update_roi_alias(&tag0, "Cs-137"));
        assert_eq!(mgr.get_roi_alias_from_tag(&tag0), Some("Cs-137"));
        assert!(!mgr.update_roi_alias("missing", "X"));
    }
}
