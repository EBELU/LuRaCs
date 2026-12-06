//! Central event and command dispatcher.

use std::collections::VecDeque;

use crate::core::events::{
    AppCommand, AppEvent, ImportOptions, IoManagerEvent, SpectrumManagerEvent,
};
use crate::core::instrument_library::Instrument;
use crate::core::io_manager::{ImportFilter, ImportOutcome, IoManager};
use crate::core::roi_manager::RoiManager;
use crate::core::run_manager::RunManager;
use crate::core::spectrogram_manager::SpectrogramManager;
use crate::core::spectrum_manager::SpectrumManager;
use crate::settings::{Category, SharedSettings, SharedSettingsExt};
use crate::spectrogram::{Spectrogram, SpectrogramConfig, SpectrogramMode};
use crate::theme::{ThemeManager, ThemeManagerEvent};
use luracs_io::InstrumentData;

/// Central dispatcher routing commands to managers and events between managers
/// and the GUI/Headless runner.
pub struct EventDispatcher {
    command_inbox: VecDeque<AppCommand>,
    event_inbox: VecDeque<AppEvent>,
}

impl Default for EventDispatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl EventDispatcher {
    pub const fn new() -> Self {
        Self {
            command_inbox: VecDeque::new(),
            event_inbox: VecDeque::new(),
        }
    }
    /// Enqueue a single imperative command.
    pub fn send_command(&mut self, cmd: AppCommand) {
        self.command_inbox.push_back(cmd);
    }
    /// Enqueue a batch of imperative commands.
    pub fn send_commands<I: IntoIterator<Item = AppCommand>>(&mut self, cmds: I) {
        self.command_inbox.extend(cmds);
    }
    /// Enqueue a single event.
    pub fn send_event(&mut self, event: impl Into<AppEvent>) {
        self.event_inbox.push_back(event.into());
    }
    /// Enqueue a batch of events.
    pub fn send_events<I: IntoIterator<Item = AppEvent>>(&mut self, events: I) {
        self.event_inbox.extend(events);
    }
    /// Run a single-frame dispatch cycle without extra commands (used by headless mode).
    #[expect(
        clippy::too_many_arguments,
        reason = "coordinator dispatches across all top-level managers"
    )]
    pub fn dispatch(
        &mut self,
        spectrum_mgr: &mut SpectrumManager,
        roi_mgr: &mut RoiManager,
        spectrogram_mgr: &mut SpectrogramManager,
        run_mgr: &mut RunManager,
        io_mgr: &mut IoManager,
        theme_mgr: Option<&mut ThemeManager>,
        settings: &SharedSettings,
    ) -> Vec<AppEvent> {
        self.dispatch_with_commands(
            spectrum_mgr,
            roi_mgr,
            spectrogram_mgr,
            run_mgr,
            io_mgr,
            theme_mgr,
            settings,
            std::iter::empty(),
        )
    }
    /// Run a single-frame dispatch cycle:
    /// 1. Execute queued and incoming [`AppCommand`]s on their target managers.
    /// 2. Collect pending [`AppEvent`]s from background services and manager outboxes.
    /// 3. Dispatch this frame's event batch once across cross-manager listeners.
    /// 4. Queue any follow-up events emitted during step 3 for the next frame.
    #[expect(
        clippy::too_many_arguments,
        reason = "coordinator dispatches across all top-level managers"
    )]
    pub fn dispatch_with_commands(
        &mut self,
        spectrum_mgr: &mut SpectrumManager,
        roi_mgr: &mut RoiManager,
        spectrogram_mgr: &mut SpectrogramManager,
        run_mgr: &mut RunManager,
        io_mgr: &mut IoManager,
        mut theme_mgr: Option<&mut ThemeManager>,
        settings: &SharedSettings,
        commands: impl IntoIterator<Item = AppCommand>,
    ) -> Vec<AppEvent> {
        let (use_chi2, load_calibration) = {
            let s = settings.read_settings();
            (s.optimizer.use_chi2_weight, s.importing.load_calibration)
        };

        // 1. Execute imperative commands on their target managers.
        self.command_inbox.extend(commands);
        let cmd_batch: Vec<AppCommand> = self.command_inbox.drain(..).collect();
        for cmd in &cmd_batch {
            tracing::trace!(target: "luracs::commands", command = ?cmd, "executing command");
            let pre_cal_x_axis = if let AppCommand::CalibrateSpectrum { name, .. } = cmd {
                spectrum_mgr
                    .get_spectrum(name)
                    .map(|s| (name.clone(), s.x_axis.to_vec()))
            } else {
                None
            };
            io_mgr.handle_command(cmd);
            spectrum_mgr.handle_command(cmd, load_calibration);
            if let Some((spec_name, old_x)) = pre_cal_x_axis
                && let Some(new_x) = spectrum_mgr
                    .get_spectrum(&spec_name)
                    .map(|s| s.x_axis.to_vec())
            {
                remap_rois_after_calibration(roi_mgr, &spec_name, &old_x, &new_x);
            }
            roi_mgr.handle_command(cmd, &mut spectrum_mgr.spectrum_registry, use_chi2);
            spectrogram_mgr.handle_command(cmd);
            run_mgr.handle_command(cmd);
            if let AppCommand::SetTheme { name } = cmd
                && let Some(tm) = theme_mgr.as_deref_mut()
                && let Err(e) = tm.set_theme_by_name(name)
            {
                tracing::warn!(theme = %name, "set_theme_by_name failed: {e}");
            }
            Self::handle_coordinated_command(
                cmd,
                spectrum_mgr,
                roi_mgr,
                spectrogram_mgr,
                run_mgr,
                io_mgr,
                settings,
            );
        }

        // 2. Ingest asynchronous events from background sources and manager outboxes.
        self.event_inbox
            .extend(run_mgr.poll().into_iter().map(AppEvent::Run));
        self.event_inbox.extend(Self::collect_manager_events(
            spectrum_mgr,
            roi_mgr,
            spectrogram_mgr,
            io_mgr,
            theme_mgr.as_deref_mut(),
            settings,
        ));

        if self.event_inbox.is_empty() {
            return Vec::new();
        }

        // 3. Dispatch this frame's event batch once (no in-frame cascade).
        let current_batch: Vec<AppEvent> = self.event_inbox.drain(..).collect();

        for ev in &current_batch {
            tracing::trace!(target: "luracs::events", event = ?ev, "dispatching event");

            // IO manager handles file-index instrument additions and discovered instruments
            io_mgr.handle_event(ev);

            // Spectrum manager ingests device / spectrum command events
            spectrum_mgr.handle_event(ev, load_calibration);

            // Attach matching library instrument when a new device spectrum is created
            if let AppEvent::Spectrum(SpectrumManagerEvent::SpectrumCreated(name)) = ev
                && let Some(dev) = spectrum_mgr
                    .get_spectrum(name)
                    .filter(|s| s.instrument.is_none())
                    .and_then(|s| s.connection.clone())
                && let Some(u) = io_mgr
                    .unique_instrument_library
                    .get_instrument_by_name(&dev)
                    .and_then(|i| i.as_unique())
                    .cloned()
            {
                let coeffs = if load_calibration {
                    u.calibration_coefficients.clone()
                } else {
                    None
                };
                if let Err(e) = spectrum_mgr.set_spectrum_instrument(name, u) {
                    tracing::warn!(spectrum = %name, error = %e, "Failed to attach library instrument to spectrum");
                }
                if let Some(c) = coeffs
                    && let Err(e) = spectrum_mgr.calibrate_spectrum(name, c)
                {
                    tracing::warn!(spectrum = %name, error = %e, "Failed to apply instrument calibration to spectrum");
                }
            }

            // ROI manager ingests ROI commands and spectrum lifecycle events
            roi_mgr.handle_event(ev, &mut spectrum_mgr.spectrum_registry, use_chi2);

            // Spectrogram manager ingests device/GPS updates
            spectrogram_mgr.handle_event(ev);

            // Theme persistence
            if let AppEvent::Theme(ThemeManagerEvent::ThemeChanged { name }) = ev {
                let mut s = settings.write_settings();
                if let Err(e) = s.update(
                    Category::Theme,
                    "name",
                    serde_json::Value::String(name.clone()),
                ) {
                    tracing::warn!("could not persist theme choice: {e}");
                }
            }
        }

        // 4. Queue any events emitted while handling this batch for the next frame.
        self.event_inbox.extend(Self::collect_manager_events(
            spectrum_mgr,
            roi_mgr,
            spectrogram_mgr,
            io_mgr,
            theme_mgr,
            settings,
        ));

        current_batch
    }
    fn collect_manager_events(
        spectrum_mgr: &mut SpectrumManager,
        roi_mgr: &mut RoiManager,
        spectrogram_mgr: &mut SpectrogramManager,
        io_mgr: &mut IoManager,
        theme_mgr: Option<&mut ThemeManager>,
        settings: &SharedSettings,
    ) -> Vec<AppEvent> {
        let mut collected = Vec::new();
        for ev in io_mgr.file_index.drain_events() {
            collected.push(AppEvent::FileIndex(ev));
        }
        for ev in io_mgr.drain_events() {
            collected.push(AppEvent::Io(ev));
        }
        for ev in spectrum_mgr.drain_events() {
            collected.push(AppEvent::Spectrum(ev));
        }
        for ev in roi_mgr.drain_events() {
            collected.push(AppEvent::Roi(ev));
        }
        for ev in spectrogram_mgr.drain_events() {
            collected.push(AppEvent::Spectrogram(Box::new(ev)));
        }
        for ev in io_mgr.unique_instrument_library.drain_events() {
            collected.push(AppEvent::Instrument(Box::new(ev)));
        }
        for ev in io_mgr.generic_instrument_library.drain_events() {
            collected.push(AppEvent::Instrument(Box::new(ev)));
        }
        for ev in spectrum_mgr.nuclide_library.drain_events() {
            collected.push(AppEvent::Nuclide(ev));
        }
        let settings_events = settings.write_settings().drain_events();
        for ev in settings_events {
            collected.push(AppEvent::Settings(ev));
        }
        if let Some(tm) = theme_mgr {
            for ev in tm.drain_events() {
                collected.push(AppEvent::Theme(ev));
            }
        }
        collected
    }

    fn handle_coordinated_command(
        cmd: &AppCommand,
        spectrum_mgr: &mut SpectrumManager,
        roi_mgr: &mut RoiManager,
        spectrogram_mgr: &mut SpectrogramManager,
        run_mgr: &RunManager,
        io_mgr: &mut IoManager,
        settings: &SharedSettings,
    ) {
        match cmd {
            AppCommand::StartSpectrogram {
                db_name,
                device,
                interval,
                channel_truncation,
            } => {
                let Some(device_obj) = run_mgr.get_device(device) else {
                    tracing::warn!(device = %device, "spectrogram start: device not connected");
                    return;
                };
                let channels = device_obj.channels;

                let mut calibration = Vec::new();
                let mut device_id = device.clone();
                for spectrum in spectrum_mgr.get_spectra_dict().values() {
                    if spectrum.connection.as_deref() == Some(device.as_str()) {
                        calibration = spectrum
                            .calibration_coefficients
                            .clone()
                            .unwrap_or_default();
                        if let Some(instr) = &spectrum.instrument {
                            device_id = instr.name.clone();
                        }
                        break;
                    }
                }

                let (config, library_dir) = {
                    let s = settings.read_settings();
                    (
                        SpectrogramConfig {
                            deque_length: s.spectrogram.history_length,
                            map_save_extra_gps_data: s.gps.save_extra_gps_data,
                            map_save_extra_measurement_time_data: s
                                .gps
                                .save_extra_measurement_time_data,
                        },
                        s.paths.spectrogram_library.clone(),
                    )
                };

                let mode = SpectrogramMode::New {
                    save_interval: *interval,
                    spect_channels: channels,
                    device_id,
                    calibration_coeff: calibration,
                    concat_factor: *channel_truncation,
                    header_meta: serde_json::json!({"version": 1, "gps_version": 1}),
                };

                match Spectrogram::open(db_name, &library_dir, config, mode) {
                    Ok(sp) => {
                        spectrogram_mgr.add_spectrogram(db_name.clone(), sp);
                        tracing::info!(name = %db_name, "spectrogram started");
                    }
                    Err(e) => {
                        tracing::error!(name = %db_name, "spectrogram open failed: {e}");
                    }
                }
            }
            AppCommand::ExportDataLibrary { zip_path } => {
                let appdata = settings.read_settings().paths.appdata.clone();
                io_mgr.export_data_library(&appdata, zip_path);
            }
            AppCommand::ImportDataLibrary { zip_path } => {
                let appdata = settings.read_settings().paths.appdata.clone();
                io_mgr.import_data_library(zip_path, &appdata);
            }
            AppCommand::ImportDriverFiles { files } => {
                let library = settings
                    .read_settings()
                    .paths
                    .third_party_drivers_library
                    .clone();
                io_mgr.import_driver_files(files, &library);
            }
            AppCommand::ImportPaths { paths } => {
                if paths.is_empty() {
                    return;
                }
                if let Some(parent) = paths[0].parent() {
                    io_mgr.importer.set_last_opened_dir(parent.to_path_buf());
                    settings.write_settings().paths.last_opened_dir = parent.to_path_buf();
                }
                {
                    let mut s = settings.write_settings();
                    for p in paths {
                        s.session.record_recent_file(p);
                    }
                }
                let spec_lib = settings.read_settings().paths.spectrogram_library.clone();
                let outcomes = io_mgr
                    .importer
                    .import_paths(paths, ImportFilter::All, &spec_lib);
                let total = outcomes.len();
                let mut had_toast = false;

                for outcome in outcomes {
                    match outcome {
                        ImportOutcome::Spectrum(bundle) => {
                            if let Err(e) = spectrum_mgr.import_spectrum(
                                bundle.into(),
                                ImportOptions {
                                    external_import: true,
                                    ..Default::default()
                                },
                            ) {
                                tracing::error!("Spectrum import failed: {e}");
                                io_mgr.emit(IoManagerEvent::StatusMessage(format!(
                                    "Spectrum import failed: {e}"
                                )));
                                had_toast = true;
                            }
                        }
                        ImportOutcome::Spectrogram(name) => {
                            let (library_dir, config) = {
                                let s = settings.read_settings();
                                (
                                    s.paths.spectrogram_library.clone(),
                                    SpectrogramConfig {
                                        deque_length: s.spectrogram.history_length,
                                        map_save_extra_gps_data: s.gps.save_extra_gps_data,
                                        map_save_extra_measurement_time_data: s
                                            .gps
                                            .save_extra_measurement_time_data,
                                    },
                                )
                            };
                            match Spectrogram::open(
                                &name,
                                &library_dir,
                                config,
                                SpectrogramMode::Resume,
                            ) {
                                Ok(sp) => {
                                    spectrogram_mgr.add_spectrogram(name, sp);
                                }
                                Err(e) => {
                                    tracing::error!(
                                        name = %name,
                                        "Spectrogram::open(Resume) failed: {e}"
                                    );
                                    io_mgr.emit(IoManagerEvent::Error {
                                        title: "Import failed".into(),
                                        message: format!("Could not open {name}: {e}"),
                                    });
                                }
                            }
                        }
                        ImportOutcome::Rois(rois) => {
                            roi_mgr.load_rois(&rois);
                            tracing::info!(count = rois.len(), "Imported ROIs");
                        }
                        ImportOutcome::Instrument(inst) => {
                            if let InstrumentData::Unique(u) = inst
                                && let Err(e) = io_mgr
                                    .unique_instrument_library
                                    .add_instrument(Instrument::Unique(u))
                            {
                                tracing::error!("Instrument import failed: {e}");
                            }
                        }
                        ImportOutcome::SpectrumAsBackground(_) => {}
                    }
                }
                if total > 0 && !had_toast {
                    io_mgr.emit(IoManagerEvent::StatusMessage(format!(
                        "Imported {total} item(s)"
                    )));
                }
            }
            _ => {}
        }
    }
}

/// Remap ROI energy bounds (`old_keV -> channel -> new_keV`) when `spec_name`
/// is recalibrated so existing peaks stay centered inside their ROIs.
///
/// Remaps ROIs explicitly owned by `spec_name` as well as unowned ROIs, while
/// leaving ROIs owned by other spectra untouched.
fn remap_rois_after_calibration(
    roi_mgr: &mut RoiManager,
    spec_name: &str,
    old_x: &[f64],
    new_x: &[f64],
) {
    if old_x.len() != new_x.len() || old_x.len() < 2 {
        return;
    }
    let updates: Vec<(String, (f64, f64))> = roi_mgr
        .registry()
        .iter()
        .filter(|(_, roi)| {
            roi.owner_spectrum.is_none() || roi.owner_spectrum.as_deref() == Some(spec_name)
        })
        .filter_map(|(tag, roi)| {
            let (lo, hi) = roi.roi_bound;
            let new_lo = luracs_numerics::interp(lo, old_x, new_x);
            let new_hi = luracs_numerics::interp(hi, old_x, new_x);
            if new_lo.is_finite() && new_hi.is_finite() && new_lo < new_hi {
                Some((tag.clone(), (new_lo, new_hi)))
            } else {
                None
            }
        })
        .collect();

    for (tag, bounds) in updates {
        roi_mgr.set_roi_bound_raw(&tag, bounds);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::events::{
        FileIndexEvent, IndexKind, NewRoi, RoiManagerEvent, RunManagerEvent,
        SpectrogramManagerEvent,
    };
    use crate::core::io_manager::SaveFn;
    use crate::settings::Settings;
    use crate::theme::ColorScheme;
    use luracs_clients::{PollConfig, WrappedSpectrumPackage};

    #[test]
    fn test_event_dispatcher_queue() {
        let mut dispatcher = EventDispatcher::default();

        dispatcher.send_command(AppCommand::RemoveSpectrum {
            name: "test".to_string(),
        });
        dispatcher.send_commands([AppCommand::CreateSpectrum {
            name: "s1".to_string(),
            channels: 8,
            connection: None,
            load_calibration: false,
        }]);
        assert_eq!(dispatcher.command_inbox.len(), 2);

        let dir = std::env::temp_dir().join("luracs_test_dispatcher");
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();

        let mut spec_mgr = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            std::path::Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        let mut run_mgr = RunManager::new(8, PollConfig::default()).unwrap();
        let mut sg_mgr = SpectrogramManager::new();
        let noop = || -> SaveFn { Box::new(|_| Err("noop".into())) };
        let mut io_mgr = IoManager::new(&dir, dir.clone(), false, noop(), noop(), noop(), noop());

        // Populate file_index with a UniqueInstrument XML and Spectrum XML before dispatch
        let ui_dir = dir.join("unique_instrument_library");
        let sp_dir = dir.join("spectrum_library");
        std::fs::create_dir_all(&ui_dir).unwrap();
        std::fs::create_dir_all(&sp_dir).unwrap();
        let mut tmp_spec = luracs_domain::Spectrum::new(4, "IdxSpec");
        tmp_spec.set_foreground(
            luracs_domain::SpectrumData {
                y_axis: ndarray::Array1::from_vec(vec![1.0, 2.0, 3.0, 4.0]),
                channels: 4,
                total_counts: 10,
                live_time: 1.0,
                real_time: None,
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
            None,
        );
        let mut u = luracs_domain::UniqueInstrument::from_template(
            "IdxDet",
            &luracs_domain::GenericInstrument::default(),
        );
        u.name = "IdxDet".to_string();
        tmp_spec.set_instrument(u);
        luracs_io::N42Writer::new(
            &tmp_spec,
            ui_dir.join("IdxDet"),
            luracs_io::WriteOptions {
                export_spectrum: false,
                export_rois: false,
                export_instrument: true,
                comment: None,
            },
        )
        .unwrap()
        .write_out()
        .unwrap();
        luracs_io::N42Writer::new(
            &tmp_spec,
            sp_dir.join("IdxSpec"),
            luracs_io::WriteOptions::default(),
        )
        .unwrap()
        .write_out()
        .unwrap();
        io_mgr.file_index.run_index_all();

        // Queue a SpectrogramManagerEvent and a ThemeManagerEvent
        sg_mgr.resize_spectrogram_deque(8);
        let mut theme_mgr = ThemeManager::new(&dir, &dir, Some("dark-catppuccin"));
        drop(theme_mgr.set_theme_by_name("light-catppuccin"));

        let paths = crate::settings::Paths::with_overrides(
            crate::settings::PathOverrides::new()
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

        let mut roi_mgr = RoiManager::new();
        dispatcher.send_command(AppCommand::CalibrateSpectrum {
            name: "s1".to_string(),
            coefficients: vec![2.0, 0.0],
        });
        dispatcher.send_command(AppCommand::AddRoi(Box::new(NewRoi::new(2.0, 6.0))));
        let frame_events = dispatcher.dispatch(
            &mut spec_mgr,
            &mut roi_mgr,
            &mut sg_mgr,
            &mut run_mgr,
            &mut io_mgr,
            Some(&mut theme_mgr),
            &settings,
        );

        assert!(!frame_events.is_empty());
        assert!(spec_mgr.get_spectrum("s1").is_some());
        assert_eq!(roi_mgr.registry().len(), 1);

        // Exercise From<...> impls, ThemeChanged persistence, and remaining AppCommands
        drop(AppEvent::from(RunManagerEvent::DeviceRemoved {
            name: "d".into(),
        }));
        drop(AppEvent::from(SpectrumManagerEvent::SpectrumRemoved(
            "s".into(),
        )));
        drop(AppEvent::from(RoiManagerEvent::Deleted { tag: "t".into() }));
        drop(AppEvent::from(SpectrogramManagerEvent::RoiCountsUpdated {
            logger_name: "l".into(),
            counts: std::sync::Arc::new(std::collections::HashMap::new()),
        }));
        drop(AppEvent::from(FileIndexEvent::IndexUpdated {
            which: IndexKind::Spectrum,
        }));
        dispatcher.send_event(ThemeManagerEvent::ThemeChanged {
            name: "light-catppuccin".into(),
        });
        dispatcher.send_command(AppCommand::UpdateForeground {
            name: "s1".into(),
            package: WrappedSpectrumPackage {
                y_axis: ndarray::Array1::from_vec(vec![1.0; 8]),
                live_time: 2.0,
                real_time: Some(2.0),
                calib_coeff: None,
                timestamp: 1.0,
            },
        });
        dispatcher.send_command(AppCommand::RemoveRoi {
            tag: "ROI_0".into(),
        });
        dispatcher.send_command(AppCommand::RemoveSpectrum { name: "s1".into() });
        dispatcher.dispatch(
            &mut spec_mgr,
            &mut roi_mgr,
            &mut sg_mgr,
            &mut run_mgr,
            &mut io_mgr,
            None,
            &settings,
        );
        assert!(spec_mgr.get_spectrum("s1").is_none());

        // Direct manager mutations (with empty inbox) must still be harvested and dispatched.
        let direct_tag = roi_mgr.add_roi(NewRoi::new(1.0, 3.0));
        let direct_events = dispatcher.dispatch(
            &mut spec_mgr,
            &mut roi_mgr,
            &mut sg_mgr,
            &mut run_mgr,
            &mut io_mgr,
            Some(&mut theme_mgr),
            &settings,
        );
        assert!(direct_events.iter().any(|e| matches!(
            e,
            AppEvent::Roi(RoiManagerEvent::Created { tag }) if tag == &direct_tag
        )));

        // AppCommand::SetTheme updates ThemeManager and persists ThemeChanged in the same frame.
        dispatcher.send_command(AppCommand::SetTheme {
            name: "catppuccin-mocha".into(),
        });
        dispatcher.dispatch(
            &mut spec_mgr,
            &mut roi_mgr,
            &mut sg_mgr,
            &mut run_mgr,
            &mut io_mgr,
            Some(&mut theme_mgr),
            &settings,
        );
        assert_eq!(settings.read_settings().theme.name, "catppuccin-mocha");

        // Extra commands passed to dispatch_with_commands execute and emit events.
        let cmd_events = dispatcher.dispatch_with_commands(
            &mut spec_mgr,
            &mut roi_mgr,
            &mut sg_mgr,
            &mut run_mgr,
            &mut io_mgr,
            Some(&mut theme_mgr),
            &settings,
            [AppCommand::AddRoi(Box::new(NewRoi::new(4.0, 5.0)))],
        );
        assert!(
            cmd_events
                .iter()
                .any(|e| matches!(e, AppEvent::Roi(RoiManagerEvent::Created { .. })))
        );

        run_mgr.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn calibrate_spectrum_remaps_owned_and_unowned_roi_bounds_only() {
        let mut roi_mgr = RoiManager::new();
        let mut r_unowned = NewRoi::new(10.0, 20.0);
        r_unowned.owner_spectrum = None;
        let t_unowned = roi_mgr.add_roi(r_unowned);

        let mut r_s1 = NewRoi::new(30.0, 40.0);
        r_s1.owner_spectrum = Some("s1".into());
        let t_s1 = roi_mgr.add_roi(r_s1);

        let mut r_s2 = NewRoi::new(30.0, 40.0);
        r_s2.owner_spectrum = Some("s2".into());
        let t_s2 = roi_mgr.add_roi(r_s2);

        let old_x: Vec<f64> = (0..100).map(|i| i as f64).collect();
        let new_x: Vec<f64> = (0..100).map(|i| (i as f64).mul_add(2.0, 5.0)).collect();

        remap_rois_after_calibration(&mut roi_mgr, "s1", &old_x, &new_x);

        assert_eq!(roi_mgr.get_roi(&t_unowned).unwrap().roi_bound, (25.0, 45.0));
        assert_eq!(roi_mgr.get_roi(&t_s1).unwrap().roi_bound, (65.0, 85.0));
        // ROI owned by s2 must remain untouched.
        assert_eq!(roi_mgr.get_roi(&t_s2).unwrap().roi_bound, (30.0, 40.0));
    }
}
