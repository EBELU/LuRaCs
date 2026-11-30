//! Centralized event system and dispatcher.
//!
//! Replaces direct cross-manager mutable borrows with an asynchronous
//! inbox/outbox event-driven architecture (EDA). Both Headless mode
//! and the GUI share this exact same event pipeline.

use std::collections::VecDeque;

use crate::core::instrument_library::InstrumentLibraryEvent;
use crate::core::io_manager::{FileIndexEvent, IoManager};
use crate::core::nuclide_library::NuclideLibraryEvent;
use crate::core::roi_manager::{NewRoi, RoiManagerEvent};
use crate::core::run_manager::{RunManager, RunManagerEvent};
use crate::core::spectogram_manager::{SpectrogramManager, SpectrogramManagerEvent};
use crate::core::spectrum_manager::{SpectrumImportBundle, SpectrumManager, SpectrumManagerEvent};
use crate::settings::{Category, SettingsEvent, SharedSettings, SharedSettingsExt};
use crate::theme::{ThemeManager, ThemeManagerEvent};
use crate::{ImportOptions, IndexKind, Instrument, SpectrogramConfig, spectogram::Spectrogram};
use luracs_clients::WrappedSpectrumPackage;
use luracs_domain::Emission;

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
    },
    StartAcquisitionAll,
    StopAcquisitionAll,
    ResetAllSpectra,
    RemoveAllDevices,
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
        id: nucleide_nuclei::NuclideId,
        show: bool,
        color: luracs_domain::Color,
    },
    AddAndSelectRoi(Box<NewRoi>),
    AddAndFitRoi(Box<NewRoi>),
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
    OnRoiChange {
        tag: String,
        update_all: bool,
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
}

// ===========================================================================
// Unified Application Event
// ===========================================================================

/// Unified event envelope.
#[derive(Debug)]
pub enum AppEvent {
    Run(RunManagerEvent),
    Spectrum(SpectrumManagerEvent),
    Roi(RoiManagerEvent),
    Spectrogram(SpectrogramManagerEvent),
    FileIndex(FileIndexEvent),
    Theme(ThemeManagerEvent),
    Instrument(InstrumentLibraryEvent),
    Nuclide(NuclideLibraryEvent),
    Settings(SettingsEvent),
    Command(AppCommand),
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
        Self::Spectrogram(ev)
    }
}

impl From<FileIndexEvent> for AppEvent {
    fn from(ev: FileIndexEvent) -> Self {
        Self::FileIndex(ev)
    }
}

impl From<ThemeManagerEvent> for AppEvent {
    fn from(ev: ThemeManagerEvent) -> Self {
        Self::Theme(ev)
    }
}

impl From<InstrumentLibraryEvent> for AppEvent {
    fn from(ev: InstrumentLibraryEvent) -> Self {
        Self::Instrument(ev)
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

impl From<AppCommand> for AppEvent {
    fn from(cmd: AppCommand) -> Self {
        Self::Command(cmd)
    }
}

// ===========================================================================
// Widget Event Queue
// ===========================================================================

/// Per-widget event outbox drained by the app and appended by `EventDispatcher`.
#[derive(Debug, Default)]
pub struct WidgetEventQueue {
    events: VecDeque<AppEvent>,
}

impl WidgetEventQueue {
    pub const fn new() -> Self {
        Self {
            events: VecDeque::new(),
        }
    }

    pub fn push(&mut self, event: impl Into<AppEvent>) {
        self.events.push_back(event.into());
    }

    pub fn drain(&mut self) -> Vec<AppEvent> {
        self.events.drain(..).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
}

// ===========================================================================
// Event Dispatcher
// ===========================================================================

/// Central dispatcher routing events between managers and the GUI/Headless runner.
pub struct EventDispatcher {
    inbox: VecDeque<AppEvent>,
}

impl Default for EventDispatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl EventDispatcher {
    pub const fn new() -> Self {
        Self {
            inbox: VecDeque::new(),
        }
    }
    /// Enqueue a single event or command.
    pub fn send(&mut self, event: impl Into<AppEvent>) {
        self.inbox.push_back(event.into());
    }
    /// Enqueue a batch of events.
    pub fn send_batch<I: IntoIterator<Item = AppEvent>>(&mut self, events: I) {
        self.inbox.extend(events);
    }
    /// Run a single-frame dispatch cycle without extra widget events (used by headless mode).
    pub fn dispatch(
        &mut self,
        spectrum_mgr: &mut SpectrumManager,
        spectrogram_mgr: &mut SpectrogramManager,
        run_mgr: &mut RunManager,
        io_mgr: &mut IoManager,
        theme_mgr: Option<&mut ThemeManager>,
        settings: &SharedSettings,
    ) -> Vec<AppEvent> {
        self.dispatch_with_widgets(
            spectrum_mgr,
            spectrogram_mgr,
            run_mgr,
            io_mgr,
            theme_mgr,
            settings,
            std::iter::empty(),
        )
    }
    /// Run a single-frame dispatch cycle: collect pending events from background
    /// services, manager outboxes, and widget queues, dispatch the current frame's
    /// batch once, queue any newly emitted manager events for the next frame, and
    /// return the events processed in this frame.
    #[expect(
        clippy::too_many_arguments,
        reason = "coordinator dispatches across all top-level managers"
    )]
    pub fn dispatch_with_widgets(
        &mut self,
        spectrum_mgr: &mut SpectrumManager,
        spectrogram_mgr: &mut SpectrogramManager,
        run_mgr: &mut RunManager,
        io_mgr: &mut IoManager,
        mut theme_mgr: Option<&mut ThemeManager>,
        settings: &SharedSettings,
        widget_events: impl IntoIterator<Item = AppEvent>,
    ) -> Vec<AppEvent> {
        // 1. Ingest asynchronous events from background sources and any pending
        //    manager outbox / widget events.
        self.inbox
            .extend(run_mgr.poll().into_iter().map(AppEvent::Run));
        self.inbox.extend(Self::collect_manager_events(
            spectrum_mgr,
            spectrogram_mgr,
            io_mgr,
            theme_mgr.as_deref_mut(),
            settings,
            widget_events,
        ));

        if self.inbox.is_empty() {
            return Vec::new();
        }

        let (use_chi2, load_calibration) = {
            let s = settings.read_settings();
            (s.optimizer.use_chi2_weight, s.importing.load_calibration)
        };

        // 2. Dispatch this frame's batch once (no in-frame cascade).
        let current_batch: Vec<AppEvent> = self.inbox.drain(..).collect();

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
                drop(spectrum_mgr.set_spectrum_instrument(name, u));
                if let Some(c) = coeffs {
                    drop(spectrum_mgr.calibrate_spectrum(name, c));
                }
            }

            // ROI manager ingests ROI commands and spectrum lifecycle events
            spectrum_mgr.roi_manager.handle_event(
                ev,
                &mut spectrum_mgr.spectrum_registry,
                use_chi2,
            );

            // Spectrogram manager ingests device/GPS updates and spectrogram commands
            spectrogram_mgr.handle_event(ev);

            // Theme manager ingests SetTheme commands
            if let AppEvent::Command(AppCommand::SetTheme { name }) = ev
                && let Some(tm) = theme_mgr.as_deref_mut()
                && let Err(e) = tm.set_theme_by_name(name)
            {
                tracing::warn!(theme = %name, "set_theme_by_name failed: {e}");
            }

            // Run manager ingests device commands
            match ev {
                AppEvent::Command(AppCommand::DisconnectDevice {
                    name,
                    remove_spectrum,
                }) => {
                    run_mgr.remove_device(name.clone(), *remove_spectrum);
                }
                AppEvent::Command(AppCommand::StartAcquisitionAll) => {
                    run_mgr.start_acquisition_all();
                }
                AppEvent::Command(AppCommand::StopAcquisitionAll) => {
                    run_mgr.stop_acquisition_all();
                }
                AppEvent::Command(AppCommand::ResetAllSpectra) => {
                    run_mgr.reset_all_spectra();
                }
                AppEvent::Command(AppCommand::RemoveAllDevices) => {
                    run_mgr.remove_all_devices();
                }
                _ => {}
            }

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

        // 3. Queue any events emitted while handling this batch for the next frame.
        self.inbox.extend(Self::collect_manager_events(
            spectrum_mgr,
            spectrogram_mgr,
            io_mgr,
            theme_mgr,
            settings,
            std::iter::empty(),
        ));

        current_batch
    }
    fn collect_manager_events(
        spectrum_mgr: &mut SpectrumManager,
        spectrogram_mgr: &mut SpectrogramManager,
        io_mgr: &mut IoManager,
        theme_mgr: Option<&mut ThemeManager>,
        settings: &SharedSettings,
        widget_events: impl IntoIterator<Item = AppEvent>,
    ) -> Vec<AppEvent> {
        let mut collected = Vec::new();
        for ev in io_mgr.file_index.drain_events() {
            collected.push(AppEvent::FileIndex(ev));
        }
        for ev in spectrum_mgr.drain_events() {
            collected.push(AppEvent::Spectrum(ev));
        }
        for ev in spectrum_mgr.roi_manager.drain_events() {
            collected.push(AppEvent::Roi(ev));
        }
        for ev in spectrogram_mgr.drain_events() {
            collected.push(AppEvent::Spectrogram(ev));
        }
        for ev in io_mgr.unique_instrument_library.drain_events() {
            collected.push(AppEvent::Instrument(ev));
        }
        for ev in io_mgr.generic_instrument_library.drain_events() {
            collected.push(AppEvent::Instrument(ev));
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
        collected.extend(widget_events);
        collected
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::io_manager::SaveFn;
    use crate::settings::Settings;
    use crate::theme::ColorScheme;
    use luracs_clients::PollConfig;

    #[test]
    fn test_event_dispatcher_queue() {
        let mut dispatcher = EventDispatcher::default();

        dispatcher.send(AppCommand::RemoveSpectrum {
            name: "test".to_string(),
        });
        dispatcher.send_batch([AppEvent::Command(AppCommand::CreateSpectrum {
            name: "s1".to_string(),
            channels: 8,
            connection: None,
            load_calibration: false,
        })]);
        assert_eq!(dispatcher.inbox.len(), 2);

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

        dispatcher.send(AppCommand::CalibrateSpectrum {
            name: "s1".to_string(),
            coefficients: vec![2.0, 0.0],
        });
        dispatcher.send(AppCommand::AddRoi(Box::new(NewRoi::new(2.0, 6.0))));
        let frame_events = dispatcher.dispatch(
            &mut spec_mgr,
            &mut sg_mgr,
            &mut run_mgr,
            &mut io_mgr,
            Some(&mut theme_mgr),
            &settings,
        );

        assert!(!frame_events.is_empty());
        assert!(spec_mgr.get_spectrum("s1").is_some());
        assert_eq!(spec_mgr.roi_manager.registry().len(), 1);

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
        dispatcher.send(ThemeManagerEvent::ThemeChanged {
            name: "light-catppuccin".into(),
        });
        dispatcher.send(AppCommand::UpdateForeground {
            name: "s1".into(),
            package: WrappedSpectrumPackage {
                y_axis: ndarray::Array1::from_vec(vec![1.0; 8]),
                live_time: 2.0,
                real_time: Some(2.0),
                calib_coeff: None,
                timestamp: 1.0,
            },
        });
        dispatcher.send(AppCommand::RemoveRoi {
            tag: "ROI_0".into(),
        });
        dispatcher.send(AppCommand::RemoveSpectrum { name: "s1".into() });
        dispatcher.dispatch(
            &mut spec_mgr,
            &mut sg_mgr,
            &mut run_mgr,
            &mut io_mgr,
            None,
            &settings,
        );
        assert!(spec_mgr.get_spectrum("s1").is_none());

        // Direct manager mutations (with empty inbox) must still be harvested and dispatched.
        let direct_tag = spec_mgr.roi_manager.add_roi(NewRoi::new(1.0, 3.0));
        let direct_events = dispatcher.dispatch(
            &mut spec_mgr,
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

        // AppCommand::SetTheme updates ThemeManager on frame 1 and persists ThemeChanged on frame 2.
        dispatcher.send(AppCommand::SetTheme {
            name: "catppuccin-mocha".into(),
        });
        dispatcher.dispatch(
            &mut spec_mgr,
            &mut sg_mgr,
            &mut run_mgr,
            &mut io_mgr,
            Some(&mut theme_mgr),
            &settings,
        );
        assert_eq!(settings.read_settings().theme.name, "light-catppuccin");
        dispatcher.dispatch(
            &mut spec_mgr,
            &mut sg_mgr,
            &mut run_mgr,
            &mut io_mgr,
            Some(&mut theme_mgr),
            &settings,
        );
        assert_eq!(settings.read_settings().theme.name, "catppuccin-mocha");

        // WidgetEventQueue is drained and appended via dispatch_with_widgets.
        let mut widget_q = WidgetEventQueue::new();
        assert!(widget_q.is_empty());
        widget_q.push(AppCommand::AddRoi(Box::new(NewRoi::new(4.0, 5.0))));
        let widget_batch = dispatcher.dispatch_with_widgets(
            &mut spec_mgr,
            &mut sg_mgr,
            &mut run_mgr,
            &mut io_mgr,
            Some(&mut theme_mgr),
            &settings,
            widget_q.drain(),
        );
        assert!(widget_q.is_empty());
        assert!(
            widget_batch
                .iter()
                .any(|e| matches!(e, AppEvent::Command(AppCommand::AddRoi(_))))
        );

        run_mgr.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }
}
