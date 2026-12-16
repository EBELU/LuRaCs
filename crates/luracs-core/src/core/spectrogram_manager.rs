//! Spectrogram lifecycle manager, energy-space ROI tracking, and map-buffer derivation.
//!
//! [`SpectrogramManager`] owns open [`Spectrogram`] instances, forwards live
//! device/GPS updates to matching loggers, computes per-ROI count-rate histories
//! (`counts/s`), and emits [`SpectrogramManagerEvent`]s for spectrogram and map views.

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

/// Errors returned by [`SpectrogramManager`] buffer processing and ROI operations.
#[derive(Debug, Error)]
pub enum SpectrogramManagerError {
    /// Requested spectrogram ROI tag was not found.
    #[error("spectrogram ROI not found: {0:?}")]
    RoiNotFound(String),
    /// No calibrated energy axis was registered for the given spectrogram logger.
    #[error("no energy axis registered for logger {0:?}")]
    MissingEnergyAxis(String),
    /// Incoming spectrogram row length did not match the registered energy axis length.
    #[error(
        "spectrogram row length {row_len} does not match energy axis length {axis_len} \
         for logger {logger:?}"
    )]
    AxisLengthMismatch {
        /// Spectrogram logger name.
        logger: String,
        /// Number of channels in the spectrogram row.
        row_len: usize,
        /// Number of elements in the registered energy axis.
        axis_len: usize,
    },
}

/// Convenience result alias for spectrogram manager operations.
pub type Result<T> = std::result::Result<T, SpectrogramManagerError>;

/// Specification for creating a new energy-space ROI in [`SpectrogramManager::add_roi`].
#[derive(Debug, Clone, Default)]
pub struct NewSpectrogramRoi {
    /// Energy bounds `(lower, upper)` in `keV`.
    pub e_region: (f64, f64),
    /// Optional human-readable display label (defaults to the generated tag).
    pub alias: Option<String>,
    /// Optional nuclide emission line associated with this ROI.
    pub emission: Option<Emission>,
}

/// Manages open [`Spectrogram`] loggers, energy-space ROIs, and derived mapping buffers.
pub struct SpectrogramManager {
    /// Active `Spectrogram` logger instances keyed by database name.
    spectrograms: HashMap<String, Spectrogram>,

    /// Set of active spectrogram logger names for enumeration.
    pub spectrogram_registry: HashSet<String>,

    /// Energy-space ROIs tracked across all spectrograms, keyed by tag.
    pub roi_registry: HashMap<String, SpectrogramRoi>,
    /// Cached calibrated energy axis (`keV`) per spectrogram logger name.
    pub energy_axes_buffer: HashMap<String, Array1<f64>>,
    /// Monotonic counter used to mint unique `SG_ROI_<n>` tags.
    pub roi_counter: usize,
    /// Global toggle controlling whether spectrogram ROIs are interactively draggable.
    pub roi_edit_mode: bool,

    events: VecDeque<SpectrogramManagerEvent>,
}

impl Default for SpectrogramManager {
    fn default() -> Self {
        Self::new()
    }
}

impl SpectrogramManager {
    /// Creates an empty [`SpectrogramManager`].
    pub fn new() -> Self {
        Self {
            spectrograms: HashMap::new(),
            spectrogram_registry: HashSet::new(),
            roi_registry: HashMap::new(),
            energy_axes_buffer: HashMap::new(),
            roi_counter: 0,
            roi_edit_mode: false,
            events: VecDeque::new(),
        }
    }

    /// Polls all owned [`Spectrogram`] loggers and drains all pending [`SpectrogramManagerEvent`]s.
    pub fn drain_events(&mut self) -> Vec<SpectrogramManagerEvent> {
        self.poll_spectrograms();
        self.events.drain(..).collect()
    }

    /// Drains pending events from all owned [`Spectrogram`] loggers, computes ROI counts and map buffers, and enqueues manager events.
    pub fn poll_spectrograms(&mut self) {
        let db_names: Vec<String> = self.spectrograms.keys().cloned().collect();
        for db_name in &db_names {
            let events = self
                .spectrograms
                .get_mut(db_name)
                .map(|sp| sp.drain_events())
                .unwrap_or_default();
            for ev in events {
                match ev {
                    SpectrogramEvent::Started { .. } => {
                        // NOTE: `Started` is already emitted synchronously by `add_spectrogram`.
                    }
                    SpectrogramEvent::DataUpdated { db_name, data } => {
                        if let Err(e) = self.receive_buffer(&db_name, &data) {
                            tracing::warn!(spectrogram = %db_name, error = %e, "Failed to process spectrogram buffer");
                        }
                        self.emit(SpectrogramManagerEvent::DataUpdated {
                            name: db_name,
                            data,
                        });
                    }
                }
            }
        }
    }

    /// Returns a read-only reference to the open [`Spectrogram`] named `name`.
    pub fn get_spectrogram(&self, name: &str) -> Option<&Spectrogram> {
        self.spectrograms.get(name)
    }

    pub(crate) fn get_spectrogram_mut(&mut self, name: &str) -> Option<&mut Spectrogram> {
        self.spectrograms.get_mut(name)
    }

    /// Registers `spectrogram` under `name`, caches its calibrated energy axis, and emits [`SpectrogramManagerEvent::Started`].
    pub fn add_spectrogram(&mut self, name: String, spectrogram: Spectrogram) {
        self.register_logger(&name);
        self.set_energy_axis(&name, energy_axis_for(&spectrogram));
        self.spectrograms.insert(name.clone(), spectrogram);
        self.emit(SpectrogramManagerEvent::Started { name });
    }

    /// Closes and drops the spectrogram named `name`, unregistering its axis and emitting [`SpectrogramManagerEvent::Closed`].
    pub fn close_spectrogram(&mut self, name: &str) {
        if self.spectrograms.remove(name).is_some() {
            self.unregister_logger(name);
            self.emit(SpectrogramManagerEvent::Closed {
                name: name.to_string(),
            });
        }
    }

    /// Resizes the rolling history buffer of every open spectrogram and emits [`SpectrogramManagerEvent::DequeResized`].
    pub fn resize_spectrogram_deque(&mut self, new_len: usize) {
        for sp in self.spectrograms.values_mut() {
            sp.resize_deque(new_len);
        }
        self.emit(SpectrogramManagerEvent::DequeResized);
    }

    /// Pauses or resumes `name` and requests an immediate snapshot refresh.
    pub fn set_spectrogram_paused(&mut self, name: &str, paused: bool) {
        if let Some(sp) = self.spectrograms.get_mut(name) {
            sp.set_paused(paused);
            sp.request_data();
        }
    }

    /// Routes live device and GPS [`AppEvent`]s to matching open [`Spectrogram`] loggers.
    pub fn handle_event(&mut self, event: &AppEvent) {
        match event {
            AppEvent::Run(RunManagerEvent::GpsUpdated(data)) => {
                for sp in self.spectrograms.values_mut() {
                    sp.receive_gps(data);
                }
            }
            AppEvent::Run(RunManagerEvent::DeviceGpsUpdated { name, data }) => {
                for sp in self.spectrograms.values_mut() {
                    if sp.connection_key() == name {
                        sp.receive_gps(data);
                    }
                }
            }
            AppEvent::Run(RunManagerEvent::RealTimeUpdated { name, data }) => {
                for sp in self.spectrograms.values_mut() {
                    if sp.connection_key() == name {
                        sp.receive_current(name, data);
                    }
                }
            }
            AppEvent::Run(RunManagerEvent::StatusUpdated { name, data }) => {
                for sp in self.spectrograms.values_mut() {
                    if sp.connection_key() == name {
                        sp.receive_status(name, data);
                    }
                }
            }
            AppEvent::Run(RunManagerEvent::SpectrumUpdated { name, data }) => {
                for (db_name, sp) in &mut self.spectrograms {
                    if sp.connection_key() == name
                        && let Err(e) = sp.receive_spectrum(name, data)
                    {
                        tracing::warn!(spectrogram = %db_name, device = %name, error = %e, "Spectrogram receive_spectrum failed");
                    }
                }
            }
            _ => {}
        }
    }
    /// Executes an [`AppCommand`] targeting spectrogram or spectrogram-ROI state.
    pub fn handle_command(&mut self, cmd: &AppCommand) {
        match cmd {
            AppCommand::AddSpectrogram { name, spectrogram } => {
                let sp = spectrogram
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
                if let Some(sp) = sp {
                    self.add_spectrogram(name.clone(), sp);
                }
            }
            AppCommand::LoadLibrarySpectrogram {
                name,
                library_dir,
                config,
            } => match Spectrogram::open(name, library_dir, *config, SpectrogramMode::Resume) {
                Ok(sp) => self.add_spectrogram(name.clone(), sp),
                Err(e) => {
                    tracing::warn!(spectrogram = %name, "open spectrogram failed: {e}");
                }
            },
            AppCommand::CloseSpectrogram { name } => {
                self.close_spectrogram(name);
            }
            AppCommand::ResizeSpectrogramDeque(new_len) => {
                self.resize_spectrogram_deque(*new_len);
            }
            AppCommand::SetSpectrogramPaused { name, paused } => {
                self.set_spectrogram_paused(name, *paused);
            }
            AppCommand::AddSpectrogramRoi {
                e_region,
                alias,
                emission,
            } => {
                self.add_roi(NewSpectrogramRoi {
                    e_region: *e_region,
                    alias: alias.clone(),
                    emission: emission.clone(),
                });
            }
            AppCommand::RemoveSpectrogramRoi { tag } => {
                self.remove_roi(tag);
            }
            AppCommand::ClearSpectrogramRois => {
                self.clear_rois();
            }
            AppCommand::LoadRoisToSpectrogram(rois) => {
                self.load_rois(rois);
            }
            AppCommand::SetSpectrogramRoiEditMode(state) => {
                self.set_roi_edit_mode(*state);
            }
            AppCommand::UpdateSpectrogramRoiBounds {
                tag,
                e_region,
                recompute,
            } => {
                if self.update_roi_bounds(tag, *e_region) && *recompute {
                    self.request_data_all();
                }
            }
            AppCommand::UpdateSpectrogramRoiAlias { tag, alias } => {
                self.update_roi_alias(tag, alias.clone());
            }
            _ => {}
        }
    }
    /// Records `name` in [`Self::spectrogram_registry`] for enumeration.
    pub fn register_logger(&mut self, name: impl Into<String>) {
        self.spectrogram_registry.insert(name.into());
    }
    /// Removes `name` from [`Self::spectrogram_registry`] and clears its cached energy axis.
    pub fn unregister_logger(&mut self, name: &str) {
        self.spectrogram_registry.remove(name);
        self.energy_axes_buffer.remove(name);
    }
    /// Sets whether spectrogram ROIs can be edited interactively.
    pub const fn set_roi_edit_mode(&mut self, state: bool) {
        self.roi_edit_mode = state;
    }
    /// Returns `true` when interactive spectrogram ROI editing is enabled.
    pub const fn roi_edit_mode(&self) -> bool {
        self.roi_edit_mode
    }
    /// Caches the calibrated energy axis (`keV`) for `logger_name` prior to calling [`Self::receive_buffer`].
    pub fn set_energy_axis(&mut self, logger_name: impl Into<String>, axis: Array1<f64>) {
        self.energy_axes_buffer.insert(logger_name.into(), axis);
    }
    /// Removes the cached energy axis for `logger_name`.
    pub fn remove_energy_axis(&mut self, logger_name: &str) {
        self.energy_axes_buffer.remove(logger_name);
    }
    /// Creates a new energy-space ROI, emits [`SpectrogramManagerEvent::RoiAdded`], triggers a data refresh, and returns its tag.
    pub fn add_roi(&mut self, spec: NewSpectrogramRoi) -> String {
        let tag = format!("SG_ROI_{}", self.roi_counter);
        self.roi_counter += 1;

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
    /// Updates the energy bounds (`keV`) of `tag`, returning `false` if `tag` is unknown.
    pub fn update_roi_bounds(&mut self, tag: &str, e_region: (f64, f64)) -> bool {
        if let Some(roi) = self.roi_registry.get_mut(tag) {
            roi.e_region = (e_region.0.min(e_region.1), e_region.0.max(e_region.1));
            true
        } else {
            false
        }
    }
    /// Updates the display alias of `tag` and emits [`SpectrogramManagerEvent::RoiUpdated`], returning `false` if unknown.
    pub fn update_roi_alias(&mut self, tag: &str, alias: String) -> bool {
        let updated = if let Some(roi) = self.roi_registry.get_mut(tag) {
            let trimmed = alias.trim();
            roi.alias = if trimmed.is_empty() {
                roi.tag.clone()
            } else {
                trimmed.to_string()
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
    /// Requests a fresh snapshot from every open spectrogram so ROI counts and map buffers recompute immediately.
    pub fn request_data_all(&mut self) {
        for sp in self.spectrograms.values_mut() {
            sp.request_data();
        }
    }
    /// Removes the spectrogram ROI with `tag`, emitting [`SpectrogramManagerEvent::RoiRemoved`] and refreshing snapshots.
    pub fn remove_roi(&mut self, tag: &str) {
        if let Some(roi) = self.roi_registry.remove(tag) {
            self.emit(SpectrogramManagerEvent::RoiRemoved { roi });
            self.request_data_all();
        }
    }
    /// Removes all spectrogram ROIs, emitting [`SpectrogramManagerEvent::RoiRemoved`] for each.
    pub fn clear_rois(&mut self) {
        let tags: Vec<String> = self.roi_registry.keys().cloned().collect();
        for tag in tags {
            self.remove_roi(&tag);
        }
    }
    /// Imports spectrum-style [`Roi`] entries as spectrogram ROIs, using each `roi_bound` as `e_region` (`keV`).
    pub fn load_rois(&mut self, rois: &[Roi]) {
        for peak in rois {
            self.add_roi(NewSpectrogramRoi {
                e_region: peak.roi_bound,
                alias: Some(peak.alias.clone()),
                emission: peak.emission.clone(),
            });
        }
    }
    /// Returns the display alias for `tag`, if registered.
    pub fn get_roi_alias_from_tag(&self, tag: &str) -> Option<&str> {
        self.roi_registry.get(tag).map(|r| r.alias.as_str())
    }
    /// Looks up a registered [`SpectrogramRoi`] by `tag`.
    pub fn get_roi(&self, tag: &str) -> Option<&SpectrogramRoi> {
        self.roi_registry.get(tag)
    }
    /// Computes per-ROI count-rate histories (`counts/s`) and a [`MappingBuffer`] from `buffer`, emitting update events.
    ///
    /// # Errors
    ///
    /// Returns [`SpectrogramManagerError::MissingEnergyAxis`] if no energy axis was registered for `logger_name`,
    /// or [`SpectrogramManagerError::AxisLengthMismatch`] if any spectrogram row length differs from the axis length.
    pub fn receive_buffer(
        &mut self,
        logger_name: &str,
        buffer: &WrappedSpectrogramData,
    ) -> Result<()> {
        if buffer.spectrogram.is_empty() {
            return Ok(());
        }

        let eaxis = self
            .energy_axes_buffer
            .get(logger_name)
            .ok_or_else(|| SpectrogramManagerError::MissingEnergyAxis(logger_name.to_string()))?
            .clone();

        let expected_cols = eaxis.len();
        for row in &buffer.spectrogram {
            if row.len() != expected_cols {
                return Err(SpectrogramManagerError::AxisLengthMismatch {
                    logger: logger_name.to_string(),
                    row_len: row.len(),
                    axis_len: expected_cols,
                });
            }
        }
        let n_rows = buffer.spectrogram.len();

        let counts: Arc<HashMap<String, Vec<f64>>> = if !self.roi_registry.is_empty() {
            let mut results: HashMap<String, Vec<f64>> =
                HashMap::with_capacity(self.roi_registry.len());

            for roi in self.roi_registry.values() {
                let (emin, emax) = roi.e_region;
                let i0 = searchsorted_left_arr(&eaxis, emin);
                let i1 = searchsorted_left_arr(&eaxis, emax);

                let mut series = Vec::with_capacity(n_rows);
                if i0 >= i1 {
                    // NOTE: An ROI outside the calibrated energy range yields zeros rather than an error.
                    series.resize(n_rows, 0.0);
                } else {
                    for row in &buffer.spectrogram {
                        let s_row: f64 = row.slice(s![i0..i1]).sum();
                        series.push(s_row / buffer.save_interval);
                    }
                }
                results.insert(roi.tag.clone(), series);
            }
            let shared = Arc::new(results);
            self.emit(SpectrogramManagerEvent::RoiCountsUpdated {
                logger_name: logger_name.to_string(),
                counts: shared.clone(),
            });
            shared
        } else {
            Arc::new(HashMap::new())
        };

        let mapping_buffer = MappingBuffer {
            timestamps: buffer.timestamp_deque.clone(),
            gps: buffer.gps_queue.clone(),
            count_rate: buffer.count_rate_queue.clone(),
            dose_rate: buffer.dose_rate_queue.clone(),
            roi_counts: counts,
        };
        self.emit(SpectrogramManagerEvent::MapBufferUpdated {
            logger_name: logger_name.to_string(),
            buffer: mapping_buffer,
        });

        Ok(())
    }
    fn emit(&mut self, ev: SpectrogramManagerEvent) {
        self.events.push_back(ev);
    }
}

/// Builds a calibrated energy axis (`keV`) from polynomial coefficients `[a_n, ..., a_0]`, channel count, and rebinning factor.
pub fn energy_axis_from_calibration(
    coeffs: &[f64],
    channels: usize,
    concat_factor: usize,
) -> Array1<f64> {
    // NOTE: Each concatenated bin `i` maps to raw channel `i * concat_factor` when
    // evaluating the device calibration polynomial.
    let step = concat_factor.max(1) as f64;
    if coeffs.is_empty() {
        return Array1::from_iter((0..channels).map(|i| i as f64 * step));
    }
    Array1::from_iter((0..channels).map(|i| polyval(coeffs, i as f64 * step)))
}

/// Derives the calibrated energy axis (`keV`) directly from a [`Spectrogram`]'s header metadata.
pub fn energy_axis_for(spectrogram: &Spectrogram) -> Array1<f64> {
    energy_axis_from_calibration(
        spectrogram.calibration_coeff(),
        spectrogram.spect_channels(),
        spectrogram.concat_factor(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spectrogram::SpectrogramState;

    fn sample_buffer(rows: Vec<Array1<f64>>) -> WrappedSpectrogramData {
        let n = rows.len();
        WrappedSpectrogramData {
            db_name: "sg0".to_string(),
            instrument: "Mock".to_string(),
            calibration_coefficients: vec![1.0, 0.0],
            start_date: 0.0,
            duration: 10.0,
            concat: 1,
            spect_channels: 4,
            save_interval: 2.0,
            latest_spectrum: rows.last().cloned(),
            spectrogram: rows,
            timestamp_deque: vec![1.0; n],
            time_delta: 2.0,
            estimated_dose: 0.1,
            status: SpectrogramState::Active,
            gps_queue: vec![None; n],
            count_rate_queue: vec![10.0; n],
            dose_rate_queue: vec![0.1; n],
        }
    }

    #[test]
    fn test_spectrogram_manager_rois_and_receive_buffer() {
        let mut mgr = SpectrogramManager::default();
        mgr.register_logger("sg0");
        assert!(mgr.spectrogram_registry.contains("sg0"));

        mgr.set_roi_edit_mode(true);
        assert!(mgr.roi_edit_mode());

        let tag0 = mgr.add_roi(NewSpectrogramRoi {
            e_region: (10.0, 30.0),
            alias: Some("PeakA".into()),
            emission: None,
        });
        let tag_empty = mgr.add_roi(NewSpectrogramRoi {
            e_region: (500.0, 600.0),
            alias: None,
            emission: None,
        });
        assert_eq!(mgr.get_roi_alias_from_tag(&tag0), Some("PeakA"));
        assert!(mgr.get_roi(&tag0).unwrap().movable);
        assert!(mgr.update_roi_bounds(&tag0, (35.0, 5.0)));
        assert_eq!(mgr.get_roi(&tag0).unwrap().e_region, (5.0, 35.0));
        assert!(!mgr.update_roi_bounds("missing", (0.0, 1.0)));
        assert!(mgr.update_roi_alias(&tag0, "Cs-137".into()));
        assert_eq!(mgr.get_roi_alias_from_tag(&tag0), Some("Cs-137"));
        assert!(!mgr.update_roi_alias("missing", "X".into()));

        // Empty buffer -> Ok(())
        let empty = sample_buffer(vec![]);
        assert!(mgr.receive_buffer("sg0", &empty).is_ok());

        // Missing energy axis -> Err
        let buf = sample_buffer(vec![Array1::from_vec(vec![10.0, 20.0, 30.0, 40.0])]);
        assert!(matches!(
            mgr.receive_buffer("sg0", &buf),
            Err(SpectrogramManagerError::MissingEnergyAxis(_))
        ));

        // Length mismatch -> Err
        mgr.set_energy_axis("sg0", Array1::from_vec(vec![0.0, 10.0, 20.0]));
        assert!(matches!(
            mgr.receive_buffer("sg0", &buf),
            Err(SpectrogramManagerError::AxisLengthMismatch { .. })
        ));

        // Valid axis + ROIs
        let axis = energy_axis_from_calibration(&[10.0, 0.0], 4, 1);
        assert_eq!(axis.as_slice().unwrap(), &[0.0, 10.0, 20.0, 30.0]);
        assert_eq!(
            energy_axis_from_calibration(&[10.0, 0.0], 4, 2)
                .as_slice()
                .unwrap(),
            &[0.0, 20.0, 40.0, 60.0]
        );
        assert_eq!(
            energy_axis_from_calibration(&[], 3, 1).as_slice().unwrap(),
            &[0.0, 1.0, 2.0]
        );
        mgr.set_energy_axis("sg0", axis);
        mgr.receive_buffer("sg0", &buf).unwrap();

        let events = mgr.drain_events();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, SpectrogramManagerEvent::RoiCountsUpdated { .. }))
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, SpectrogramManagerEvent::MapBufferUpdated { .. }))
        );

        // load_rois, remove_roi, clear_rois, unregister_logger
        let r = Roi {
            tag: "t0".into(),
            alias: "Imported".into(),
            spectrum: String::new(),
            roi_bound: (1.0, 2.0),
            region_bound: (0.0, 3.0),
            fit_type: luracs_numerics::FitType::None,
            bkg_type: luracs_numerics::BkgType::None,
            bkg_est_channels: 1,
            fit: None,
            roi_counts: 0.0,
            live_time: 1.0,
            emission: None,
            meta: serde_json::Map::new(),
            merge: false,
            movable: true,
            weighting: luracs_numerics::RoiWeighting::Unweighted,
            owner_spectrum: None,
        };
        mgr.load_rois(&[r]);
        mgr.remove_roi(&tag_empty);
        mgr.clear_rois();
        assert!(mgr.roi_registry.is_empty());

        mgr.remove_energy_axis("sg0");
        mgr.unregister_logger("sg0");
        assert!(!mgr.spectrogram_registry.contains("sg0"));
    }

    #[test]
    fn spectrogram_manager_ingests_data_when_instrument_name_differs_from_device_key() {
        use crate::core::dispatcher::EventDispatcher;
        use crate::core::io_manager::{IoManager, SaveFn};
        use crate::core::roi_manager::RoiManager;
        use crate::core::run_manager::RunManager;
        use crate::core::spectrum_manager::SpectrumManager;
        use crate::settings::{PathOverrides, Paths, Settings};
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
            async fn read_realtime(
                &self,
            ) -> std::result::Result<WrappedRealTimePackage, DeviceError> {
                Ok(WrappedRealTimePackage::default())
            }
            async fn read_status(&self) -> std::result::Result<WrappedStatusPackage, DeviceError> {
                Ok(WrappedStatusPackage::default())
            }
            async fn read_spectrum(
                &self,
            ) -> std::result::Result<WrappedSpectrumPackage, DeviceError> {
                Ok(WrappedSpectrumPackage {
                    y_axis: Array1::zeros(4),
                    live_time: 1.0,
                    ..Default::default()
                })
            }
        }

        register_driver("SgKeyTestDriver", |_, _| {
            Ok(ConnectedDriver {
                driver: Box::new(SgKeyTestDriver),
                link: Box::new(MockLink::usb_mock("MOCK:SgKey")),
            })
        });

        let dir = std::env::temp_dir().join(format!("luracs_test_sg_key_{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();

        let mut dispatcher = EventDispatcher::new();
        let mut spec_mgr = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            std::path::Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        let mut roi_mgr = RoiManager::new();
        let mut sg_mgr = SpectrogramManager::new();
        let noop = || -> SaveFn { Box::new(|_| Err("noop".into())) };
        let mut io_mgr = IoManager::new(&dir, dir.clone(), false, noop(), noop(), noop(), noop());
        let paths = Paths::with_overrides(
            PathOverrides::new()
                .base(dir.clone())
                .config(dir.join("cfg.json"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.clone()),
        )
        .unwrap();
        let settings = std::sync::Arc::new(std::sync::RwLock::new(
            Settings::builder()
                .headless(true)
                .paths(paths)
                .load_from_disk(false)
                .build()
                .unwrap(),
        ));
        let mut run_mgr = RunManager::new(
            8,
            PollConfig {
                update_loop_delay: 10.0,
                spectrum_update_delay: 10.0,
            },
        )
        .unwrap();

        let jh = run_mgr.add_device(
            DeviceAddress::Other("raw_device_key_123".into()),
            DeviceKind::Custom("SgKeyTestDriver".into()),
            ConnectionType::Network,
        );
        run_mgr.runtime_handle().block_on(jh).unwrap();

        // Create spectrum connected to raw_device_key_123, but attach a UniqueInstrument
        // with a DIFFERENT display name.
        spec_mgr
            .create_spectrum(
                "raw_device_key_123",
                4,
                Some("raw_device_key_123"),
                false,
            )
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
                interval: 1.0,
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
                cps: 12.5,
                dr: 0.25,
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
                y_axis: Array1::from_vec(vec![1.0, 2.0, 3.0, 4.0]),
                live_time: 1.0,
                timestamp: 100.0,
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
}
