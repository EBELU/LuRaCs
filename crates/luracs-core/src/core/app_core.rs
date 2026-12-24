//! Top-level application core state and frame-step coordinator.
//!
//! [`AppCore`] owns all domain managers, settings, the event/command
//! dispatcher, and shutdown state, independent of any UI framework.

use std::fmt;
use std::sync::Arc;

use crate::core::dispatcher::EventDispatcher;
use crate::core::events::{AppCommand, AppEvent};
use crate::core::{
    IoManager, RoiManager, RunManager, SpectrogramManager, SpectrumManager, shutdown_all,
};
use crate::logging::LogBuffer;
use crate::settings::SharedSettings;
use crate::theme::ThemeManager;

/// Headless-capable application core owning all managers and the dispatcher.
///
/// Manager fields are private with read-only getters so frontends can only
/// mutate domain state through [`AppCommand`] ([`Self::send_command`],
/// [`Self::step_with_commands`], or [`Self::tick`]).
pub struct AppCore {
    /// Whether [`Self::shutdown`] has already been initiated.
    pub closing: bool,
    dispatcher: EventDispatcher,
    io_manager: IoManager,
    /// Shared in-memory ring buffer capturing formatted `tracing` log lines.
    pub log_buffer: Arc<LogBuffer>,
    roi_manager: RoiManager,
    run_manager: RunManager,
    /// Shared thread-safe handle to application settings.
    pub settings: SharedSettings,
    spectrogram_manager: SpectrogramManager,
    spectrum_manager: SpectrumManager,
    theme_manager: Option<ThemeManager>,
}

/// Trait implemented by UI frontends (GUI, headless CLI, TUI) driven by [`AppCore`].
///
/// Frontends only ever receive `&AppCore` (read-only) and communicate state
/// changes back via [`AppCommand`].
pub trait Frontend {
    /// Drains any [`AppCommand`]s queued by the frontend since the last tick.
    fn drain_commands(&mut self) -> Vec<AppCommand>;

    /// Reacts to backend [`AppEvent`]s emitted during [`AppCore::step_with_commands`].
    fn handle_events(&mut self, core: &AppCore, events: &[AppEvent]);

    /// Performs optional frontend cleanup immediately before [`AppCore::shutdown`].
    fn on_shutdown(&mut self) {}
}

impl AppCore {
    /// Enables non-blocking background ROI peak fitting on the internal [`RoiManager`].
    pub fn enable_async_roi_fitting(&mut self) {
        self.roi_manager.enable_async_fitting();
    }

    /// Returns a read-only reference to the file I/O and library manager.
    pub const fn io_manager(&self) -> &IoManager {
        &self.io_manager
    }

    /// Constructs an [`AppCore`] from already-initialized managers.
    #[expect(
        clippy::too_many_arguments,
        reason = "top-level core container receives all initialized managers"
    )]
    pub const fn new(
        settings: SharedSettings,
        run_manager: RunManager,
        spectrum_manager: SpectrumManager,
        roi_manager: RoiManager,
        spectrogram_manager: SpectrogramManager,
        io_manager: IoManager,
        theme_manager: Option<ThemeManager>,
        log_buffer: Arc<LogBuffer>,
    ) -> Self {
        Self {
            closing: false,
            dispatcher: EventDispatcher::new(),
            io_manager,
            log_buffer,
            roi_manager,
            run_manager,
            settings,
            spectrogram_manager,
            spectrum_manager,
            theme_manager,
        }
    }

    /// Returns a read-only reference to the ROI manager.
    pub const fn roi_manager(&self) -> &RoiManager {
        &self.roi_manager
    }

    /// Returns a read-only reference to the device and GPS orchestration manager.
    pub const fn run_manager(&self) -> &RunManager {
        &self.run_manager
    }

    /// Enqueues a single imperative [`AppCommand`] for the next dispatch cycle.
    pub fn send_command(&mut self, cmd: AppCommand) {
        self.dispatcher.send_command(cmd);
    }

    /// Enqueues a batch of imperative [`AppCommand`]s for the next dispatch cycle.
    pub fn send_commands<I: IntoIterator<Item = AppCommand>>(&mut self, cmds: I) {
        self.dispatcher.send_commands(cmds);
    }

    /// Idempotently persists settings, closes spectrograms, and stops the async runtime.
    pub fn shutdown(&mut self) {
        if self.closing {
            return;
        }
        self.closing = true;
        shutdown_all(
            &mut self.run_manager,
            &mut self.spectrogram_manager,
            &self.settings,
        );
    }

    /// Returns a read-only reference to the spectrogram manager.
    pub const fn spectrogram_manager(&self) -> &SpectrogramManager {
        &self.spectrogram_manager
    }

    /// Returns a read-only reference to the spectrum manager.
    pub const fn spectrum_manager(&self) -> &SpectrumManager {
        &self.spectrum_manager
    }

    /// Runs one dispatch cycle over queued commands and pending manager/device events,
    /// returning the [`AppEvent`]s emitted during this cycle.
    pub fn step(&mut self) -> Vec<AppEvent> {
        self.step_with_commands(std::iter::empty())
    }

    /// Runs one dispatch cycle with additional incoming [`AppCommand`]s and
    /// returns the [`AppEvent`]s emitted during this cycle.
    pub fn step_with_commands<I: IntoIterator<Item = AppCommand>>(
        &mut self,
        commands: I,
    ) -> Vec<AppEvent> {
        self.dispatcher.dispatch_with_commands(
            &mut self.spectrum_manager,
            &mut self.roi_manager,
            &mut self.spectrogram_manager,
            &mut self.run_manager,
            &mut self.io_manager,
            self.theme_manager.as_mut(),
            &self.settings,
            commands,
        )
    }

    /// Returns a read-only reference to the optional theme manager.
    pub const fn theme_manager(&self) -> Option<&ThemeManager> {
        self.theme_manager.as_ref()
    }

    /// Runs one frontend-synchronized tick: drains frontend commands, steps all
    /// managers, and delivers emitted events back to the frontend.
    pub fn tick<F: Frontend>(&mut self, frontend: &mut F) {
        let cmds = frontend.drain_commands();
        let events = self.step_with_commands(cmds);
        frontend.handle_events(self, &events);
    }
}

impl fmt::Debug for AppCore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppCore")
            .field("closing", &self.closing)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::events::{NewRoi, RoiManagerEvent};
    use crate::settings::{PathOverrides, Paths, Settings, SharedSettingsExt as _};
    use crate::theme::ColorScheme;
    use luracs_clients::PollConfig;
    use std::path::PathBuf;
    use std::sync::RwLock;

    struct FakeFrontend {
        created_rois: Vec<String>,
        outgoing: Vec<AppCommand>,
    }

    impl Frontend for FakeFrontend {
        fn drain_commands(&mut self) -> Vec<AppCommand> {
            std::mem::take(&mut self.outgoing)
        }

        fn handle_events(&mut self, _core: &AppCore, events: &[AppEvent]) {
            for ev in events {
                if let AppEvent::Roi(RoiManagerEvent::Created { tag }) = ev {
                    self.created_rois.push(tag.clone());
                }
            }
        }
    }

    #[test]
    fn app_core_shutdown_is_idempotent() {
        let (mut core, dir) = make_core("shutdown");

        assert!(!core.closing);
        core.shutdown();
        assert!(core.closing);
        // Second call must be a clean no-op
        core.shutdown();
        assert!(core.closing);

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn app_core_tick_dispatches_frontend_commands_and_delivers_events() {
        let (mut core, dir) = make_core("tick");
        let mut frontend = FakeFrontend {
            created_rois: Vec::new(),
            outgoing: vec![AppCommand::AddRoi(Box::new(NewRoi::new(
                50.0_f64, 150.0_f64,
            )))],
        };

        core.tick(&mut frontend);

        assert_eq!(core.roi_manager().registry().len(), 1);
        assert_eq!(frontend.created_rois.len(), 1);

        core.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }

    fn make_core(tag: &str) -> (AppCore, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("luracs_test_app_core_{tag}_{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::with_overrides(
            PathOverrides::new()
                .base(dir.clone())
                .config(dir.join("cfg.json"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.clone()),
        )
        .unwrap();
        let settings = Arc::new(RwLock::new(
            Settings::builder()
                .headless(true)
                .paths(paths)
                .load_from_disk(false)
                .build()
                .unwrap(),
        ));
        let run_mgr = RunManager::new(8, PollConfig::default()).unwrap();
        let spec_mgr = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            std::path::Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        let io_mgr = IoManager::from_settings(&settings.read_settings());
        let core = AppCore::new(
            settings,
            run_mgr,
            spec_mgr,
            RoiManager::new(),
            SpectrogramManager::new(),
            io_mgr,
            None,
            Arc::new(LogBuffer::new(16)),
        );
        (core, dir)
    }

    fn setup_export_spectrogram_core(tag: &str) -> (AppCore, PathBuf) {
        use crate::spectrogram::{Spectrogram, SpectrogramConfig, SpectrogramMode};
        use luracs_clients::WrappedSpectrumPackage;
        use std::sync::Mutex;

        let (mut core, dir) = make_core(tag);
        let sg_dir = core
            .settings
            .read_settings()
            .paths
            .spectrogram_library
            .clone();

        // 8 device channels with concat_factor = 2 -> 4 spectrogram channels.
        // Calibration [2.5, 10.0] -> E(i) = 2.5 * (2 * i) + 10.0 = [10, 15, 20, 25].
        let mut sp = Spectrogram::open(
            "sg_exp",
            &sg_dir,
            SpectrogramConfig::default(),
            SpectrogramMode::New {
                save_interval: 1.0_f64,
                spect_channels: 8,
                device_id: "det0".into(),
                calibration_coeff: vec![2.5_f64, 10.0_f64],
                concat_factor: 2,
                header_meta: serde_json::Value::Null,
            },
        )
        .unwrap();

        let packets = [
            (vec![0.0_f64; 8], 0.0_f64, 100.0_f64),
            (
                vec![
                    1.0_f64, 1.0_f64, 2.0_f64, 2.0_f64, 3.0_f64, 3.0_f64, 4.0_f64, 4.0_f64,
                ],
                2.0_f64,
                102.0_f64,
            ),
            (
                vec![
                    3.0_f64, 3.0_f64, 5.0_f64, 5.0_f64, 7.0_f64, 7.0_f64, 9.0_f64, 9.0_f64,
                ],
                5.0_f64,
                105.0_f64,
            ),
            (
                vec![
                    8.0_f64, 8.0_f64, 5.0_f64, 5.0_f64, 8.0_f64, 8.0_f64, 11.0_f64, 11.0_f64,
                ],
                10.0_f64,
                110.0_f64,
            ),
        ];
        for (counts, live_time, timestamp) in packets {
            sp.receive_spectrum(
                "det0",
                &WrappedSpectrumPackage {
                    y_axis: counts.into(),
                    live_time,
                    real_time: Some(live_time),
                    calib_coeff: None,
                    timestamp,
                },
            )
            .unwrap();
        }

        core.step_with_commands([AppCommand::AddSpectrogram {
            name: "sg_exp".into(),
            spectrogram: Arc::new(Mutex::new(Some(sp))),
        }]);
        (core, dir)
    }

    #[test]
    fn step_with_commands_export_spectrogram_full_and_slice() {
        let (mut core, dir) = setup_export_spectrogram_core("export_sg_full_slice");

        core.step_with_commands([AppCommand::ExportSpectrogramToSpectrum {
            db_name: "sg_exp".into(),
            spectrum_name: "SgFull".into(),
            remark: "all rows summed".into(),
            row_range: None,
        }]);

        let full = core
            .spectrum_manager()
            .get_spectrum("SgFull")
            .expect("SgFull must exist in SpectrumManager");
        assert_eq!(full.remark, "all rows summed");
        assert!(full.calibrated);
        assert_eq!(
            full.x_axis.as_slice().unwrap(),
            &[10.0_f64, 15.0_f64, 20.0_f64, 25.0_f64]
        );
        let full_fg = full.foreground.as_ref().unwrap();
        assert_eq!(
            full_fg.y_axis.as_slice().unwrap(),
            &[16.0_f64, 10.0_f64, 16.0_f64, 22.0_f64]
        );
        assert!((full_fg.live_time - 10.0_f64).abs() < 1e-9_f64);
        assert_eq!(full_fg.real_time, Some(10.0_f64));
        assert_eq!(core.io_manager().file_index.spectrum.len(), 1);

        core.step_with_commands([AppCommand::ExportSpectrogramToSpectrum {
            db_name: "sg_exp".into(),
            spectrum_name: "SgSlice".into(),
            remark: "rows 1 to 2".into(),
            row_range: Some((1, 99)),
        }]);

        let slice = core
            .spectrum_manager()
            .get_spectrum("SgSlice")
            .expect("SgSlice must exist in SpectrumManager");
        assert_eq!(slice.remark, "rows 1 to 2");
        assert_eq!(
            slice.x_axis.as_slice().unwrap(),
            &[10.0_f64, 15.0_f64, 20.0_f64, 25.0_f64]
        );
        let slice_fg = slice.foreground.as_ref().unwrap();
        assert_eq!(
            slice_fg.y_axis.as_slice().unwrap(),
            &[14.0_f64, 6.0_f64, 10.0_f64, 14.0_f64]
        );
        assert!((slice_fg.live_time - 8.0_f64).abs() < 1e-9_f64);
        assert_eq!(slice_fg.real_time, Some(8.0_f64));
        assert_eq!(core.io_manager().file_index.spectrum.len(), 2);

        core.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn step_with_commands_export_spectrogram_overwrite_and_errors() {
        let (mut core, dir) = setup_export_spectrogram_core("export_sg_overwrite");

        core.step_with_commands([AppCommand::ExportSpectrogramToSpectrum {
            db_name: "sg_exp".into(),
            spectrum_name: "SgSlice".into(),
            remark: "only row 0".into(),
            row_range: Some((0, 0)),
        }]);
        core.step_with_commands([AppCommand::ExportSpectrogramToSpectrum {
            db_name: "sg_exp".into(),
            spectrum_name: "SgSlice".into(),
            remark: "only row 0".into(),
            row_range: Some((0, 0)),
        }]);
        let updated = core.spectrum_manager().get_spectrum("SgSlice").unwrap();
        assert_eq!(updated.remark, "only row 0");
        let updated_fg = updated.foreground.as_ref().unwrap();
        assert_eq!(
            updated_fg.y_axis.as_slice().unwrap(),
            &[2.0_f64, 4.0_f64, 6.0_f64, 8.0_f64]
        );
        assert!((updated_fg.live_time - 2.0_f64).abs() < 1e-9_f64);
        assert_eq!(core.io_manager().file_index.spectrum.len(), 1);

        let spec_lib_dir = core.settings.read_settings().paths.spectrum_library.clone();
        let lib_parsed = luracs_io::XmlParser::open(spec_lib_dir.join("SgSlice.xml"), false)
            .expect("SgSlice.xml must exist in spectrum_library")
            .into_data();
        assert_eq!(lib_parsed.remark.as_deref(), Some("only row 0"));
        assert_eq!(lib_parsed.calibration, Some(vec![5.0_f64, 10.0_f64]));

        core.step_with_commands([AppCommand::ExportSpectrogramToSpectrum {
            db_name: "sg_exp".into(),
            spectrum_name: "SgInverted".into(),
            remark: "inverted range".into(),
            row_range: Some((2, 0)),
        }]);
        assert_eq!(
            core.spectrum_manager()
                .get_spectrum("SgInverted")
                .unwrap()
                .foreground
                .as_ref()
                .unwrap()
                .y_axis
                .as_slice()
                .unwrap(),
            &[16.0_f64, 10.0_f64, 16.0_f64, 22.0_f64]
        );

        let err_evs = core.step_with_commands([
            AppCommand::ExportSpectrogramToSpectrum {
                db_name: "missing_sg".into(),
                spectrum_name: "Nope".into(),
                remark: String::new(),
                row_range: None,
            },
            AppCommand::ExportSpectrogramToSpectrum {
                db_name: "sg_exp".into(),
                spectrum_name: "   ".into(),
                remark: String::new(),
                row_range: None,
            },
        ]);
        let io_err_count = err_evs
            .iter()
            .filter(|ev| {
                matches!(
                    ev,
                    AppEvent::Io(crate::core::events::IoManagerEvent::Error { .. })
                )
            })
            .count();
        assert_eq!(io_err_count, 2);

        core.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn step_with_commands_save_spectrum_and_rois_to_library() {
        use crate::core::events::{
            FileIndexEvent, IndexKind, IoManagerEvent, SpectrumImportBundle,
        };
        use luracs_domain::SpectrumData;
        use ndarray::Array1;

        let (mut core, dir) = make_core("save_to_library");

        core.step_with_commands([AppCommand::ImportSpectrumBundle(Box::new(
            SpectrumImportBundle {
                name: "LibSpec".into(),
                foreground: Some(SpectrumData {
                    y_axis: Array1::from_vec(vec![10.0_f64, 20.0_f64, 30.0_f64, 40.0_f64]),
                    channels: 4,
                    total_counts: 100,
                    live_time: 5.0_f64,
                    real_time: Some(5.0_f64),
                    avg_dose_rate: None,
                    avg_cps: Some(20.0_f64),
                    start_date: None,
                    end_date: None,
                    spectrum_name: Some("LibSpec".into()),
                    instrument: None,
                }),
                remark: Some("saved via command".into()),
                ..Default::default()
            },
        ))]);

        assert_eq!(core.io_manager().file_index.spectrum.len(), 0);
        let save_spec_events = core.step_with_commands([AppCommand::SaveSpectrumToLibrary {
            name: "LibSpec".into(),
        }]);
        assert_eq!(core.io_manager().file_index.spectrum.len(), 1);
        assert!(save_spec_events.iter().any(|ev| matches!(
            ev,
            AppEvent::FileIndex(FileIndexEvent::ItemAdded {
                which: IndexKind::Spectrum,
                ..
            })
        )));
        assert!(save_spec_events.iter().any(|ev| matches!(
            ev,
            AppEvent::FileIndex(FileIndexEvent::IndexUpdated {
                which: IndexKind::Spectrum
            })
        )));

        let missing_events = core.step_with_commands([AppCommand::SaveSpectrumToLibrary {
            name: "DoesNotExist".into(),
        }]);
        assert!(
            missing_events
                .iter()
                .any(|ev| matches!(ev, AppEvent::Io(IoManagerEvent::Error { .. })))
        );

        let mut roi_a = NewRoi::new(1.0_f64, 2.0_f64);
        roi_a.alias = Some("PeakA".into());
        roi_a.owner_spectrum = Some("SpecA".into());

        let mut roi_b = NewRoi::new(2.0_f64, 3.0_f64);
        roi_b.alias = Some("PeakB".into());
        roi_b.owner_spectrum = Some("SpecB".into());

        let mut roi_unowned = NewRoi::new(0.5_f64, 1.5_f64);
        roi_unowned.alias = Some("PeakGlobal".into());
        roi_unowned.owner_spectrum = None;

        core.step_with_commands([AppCommand::AddRois(vec![roi_a, roi_b, roi_unowned])]);

        let save_filtered_events = core.step_with_commands([AppCommand::SaveRoisToLibrary {
            name: "SpecAOnly".into(),
            owner_spectrum: Some("SpecA".into()),
        }]);
        assert_eq!(core.io_manager().file_index.roi.len(), 1);
        assert!(save_filtered_events.iter().any(|ev| matches!(
            ev,
            AppEvent::FileIndex(FileIndexEvent::IndexUpdated {
                which: IndexKind::Roi
            })
        )));

        let roi_lib_dir = core.settings.read_settings().paths.roi_library.clone();
        let parsed_a = luracs_io::XmlParser::open(roi_lib_dir.join("SpecAOnly.xml"), false)
            .expect("saved SpecAOnly.xml should parse");
        let rois_a = parsed_a.get_rois();
        assert_eq!(rois_a.len(), 1);
        assert_eq!(rois_a.first().expect("one ROI present").alias, "PeakA");

        core.step_with_commands([AppCommand::SaveRoisToLibrary {
            name: "AllThreeRois".into(),
            owner_spectrum: None,
        }]);
        assert_eq!(core.io_manager().file_index.roi.len(), 2);
        let parsed_all = luracs_io::XmlParser::open(roi_lib_dir.join("AllThreeRois.xml"), false)
            .expect("saved AllThreeRois.xml should parse");
        assert_eq!(parsed_all.get_rois().len(), 3);

        core.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn step_with_commands_send_device_command_delivers_and_reports_missing_device() {
        use crate::core::events::RunManagerEvent;
        use luracs_clients::link::MockLink;
        use luracs_clients::{
            ConnectedDriver, ConnectionType, DeviceAddress, DeviceCommand, DeviceDriver,
            DeviceError, DeviceInfo, DeviceKind, WrappedRealTimePackage, WrappedSpectrumPackage,
            WrappedStatusPackage, register_driver,
        };
        use std::sync::mpsc;
        use std::time::Duration;

        struct CmdCaptureDriver {
            info: DeviceInfo,
            tx: mpsc::Sender<Vec<f64>>,
        }

        #[async_trait::async_trait]
        impl DeviceDriver for CmdCaptureDriver {
            fn info(&self) -> DeviceInfo {
                self.info.clone()
            }
            async fn read_realtime(&self) -> Result<WrappedRealTimePackage, DeviceError> {
                Ok(WrappedRealTimePackage::default())
            }
            async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
                Ok(WrappedSpectrumPackage {
                    y_axis: ndarray::Array1::zeros(self.info.channels),
                    live_time: 1.0_f64,
                    ..Default::default()
                })
            }
            async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
                Ok(WrappedStatusPackage::default())
            }
            async fn set_calibration(&self, coeffs: &[f64]) -> Result<(), DeviceError> {
                drop(self.tx.send(coeffs.to_vec()));
                Ok(())
            }
        }

        let (tx, rx) = mpsc::channel();
        register_driver("AppCoreCmdDev", move |_, conn| {
            Ok(ConnectedDriver {
                driver: Box::new(CmdCaptureDriver {
                    info: DeviceInfo {
                        name: "cmd_dev_0".into(),
                        model: "AppCoreCmdDev".into(),
                        kind: DeviceKind::Mock,
                        channels: 8,
                        connection_type: conn,
                        supported_settings: Vec::new(),
                        settings_schema: Vec::new(),
                    },
                    tx: tx.clone(),
                }),
                link: Box::new(MockLink::usb_mock("MOCK:AppCoreCmdDev")),
            })
        });

        let (mut core, dir) = make_core("send_device_cmd");

        let jh = core.run_manager.add_device(
            DeviceAddress::Other("cmd_dev_0".into()),
            DeviceKind::Custom("AppCoreCmdDev".into()),
            ConnectionType::Network,
        );
        core.run_manager().runtime_handle().block_on(jh).unwrap();
        core.step();

        core.step_with_commands([AppCommand::SendDeviceCommand {
            name: "cmd_dev_0".into(),
            command: DeviceCommand::SetCalibration(vec![2.25_f64, 0.5_f64]),
        }]);

        let received = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("driver should receive SetCalibration command");
        assert_eq!(received, vec![2.25_f64, 0.5_f64]);

        let err_events = core.step_with_commands([AppCommand::SendDeviceCommand {
            name: "no_such_device".into(),
            command: DeviceCommand::ResetSpectrum,
        }]);
        assert!(err_events.iter().any(|ev| matches!(
            ev,
            AppEvent::Run(RunManagerEvent::DeviceError { name, .. }) if name == "no_such_device"
        )));

        core.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn step_with_commands_set_spectrum_background_updates_and_refits_bkg_sub_rois() {
        use crate::core::events::{IoManagerEvent, SpectrumImportBundle, SpectrumManagerEvent};
        use luracs_domain::SpectrumData;
        use luracs_numerics::{BkgType, FitType};
        use ndarray::Array1;

        let (mut core, dir) = make_core("set_spec_bkg");

        core.step_with_commands([AppCommand::ImportSpectrumBundle(Box::new(
            SpectrumImportBundle {
                name: "FgSpec".into(),
                foreground: Some(SpectrumData {
                    y_axis: Array1::from_vec(vec![
                        20.0_f64, 40.0_f64, 60.0_f64, 40.0_f64, 20.0_f64,
                    ]),
                    channels: 5,
                    total_counts: 180,
                    live_time: 2.0_f64,
                    real_time: Some(2.0_f64),
                    avg_dose_rate: None,
                    avg_cps: None,
                    start_date: None,
                    end_date: None,
                    spectrum_name: Some("FgSpec".into()),
                    instrument: None,
                }),
                ..Default::default()
            },
        ))]);

        let mut nr = NewRoi::new(1.0_f64, 3.0_f64);
        nr.fit_type = FitType::None;
        nr.bkg_type = BkgType::None;
        core.step_with_commands([
            AppCommand::AddAndFitRoi(Box::new(nr)),
            AppCommand::SetRoiBkgSub(true),
        ]);

        let pre_counts = core
            .spectrum_manager()
            .get_spectrum("FgSpec")
            .unwrap()
            .rois
            .get("ROI_0")
            .expect("ROI_0 present")
            .roi_counts;
        assert!((pre_counts - 0.0_f64).abs() < 1e-9_f64);

        let bkg = SpectrumData {
            y_axis: Array1::from_vec(vec![10.0_f64, 10.0_f64, 10.0_f64, 10.0_f64, 10.0_f64]),
            channels: 5,
            total_counts: 50,
            live_time: 2.0_f64,
            real_time: Some(2.0_f64),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: Some("Bkg".into()),
            instrument: None,
        };

        let events = core.step_with_commands([AppCommand::SetSpectrumBackground {
            target_spectrum: "FgSpec".into(),
            background: bkg,
        }]);

        let spec = core.spectrum_manager().get_spectrum("FgSpec").unwrap();
        assert!(spec.background.is_some());
        assert!(events.iter().any(|ev| matches!(
            ev,
            AppEvent::Spectrum(SpectrumManagerEvent::SpectrumUpdated(name)) if name == "FgSpec"
        )));
        assert!(events.iter().any(|ev| matches!(
            ev,
            AppEvent::Roi(RoiManagerEvent::Updated { tag, spectrum, .. })
                if tag == "ROI_0" && spectrum == "FgSpec"
        )));
        assert!(spec.rois.get("ROI_0").expect("ROI_0 present").roi_counts > 0.0_f64);

        let mismatch_events = core.step_with_commands([AppCommand::SetSpectrumBackground {
            target_spectrum: "FgSpec".into(),
            background: SpectrumData {
                y_axis: Array1::zeros(3),
                channels: 3,
                total_counts: 0,
                live_time: 1.0_f64,
                real_time: None,
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
        }]);
        assert!(
            mismatch_events
                .iter()
                .any(|ev| matches!(ev, AppEvent::Io(IoManagerEvent::Error { .. })))
        );

        core.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn step_with_commands_update_roi_settings_patches_propagates_and_refits() {
        use crate::RoiSettingsPatch;
        use crate::core::events::SpectrumImportBundle;
        use luracs_domain::SpectrumData;
        use luracs_numerics::{BkgType, FitType};
        use ndarray::Array1;

        let (mut core, dir) = make_core("update_roi_settings");

        let base_patch = RoiSettingsPatch {
            alias: Some("Cs-137".into()),
            fit_type: Some(FitType::Gaussian),
            bkg_type: Some(BkgType::Quadratic),
            bkg_est_channels: Some(4),
            merge: Some(true),
            movable: Some(false),
            weighting: Some(luracs_numerics::RoiWeighting::PoissonSigma),
        };
        let cloned_patch = base_patch.clone();
        assert_eq!(format!("{base_patch:?}"), format!("{cloned_patch:?}"));

        let y_vals = synthetic_double_peak_counts();

        core.step_with_commands([AppCommand::ImportSpectrumBundle(Box::new(
            SpectrumImportBundle {
                name: "s1".into(),
                foreground: Some(SpectrumData {
                    y_axis: Array1::from_vec(y_vals),
                    channels: 100,
                    total_counts: 5000,
                    live_time: 10.0_f64,
                    real_time: Some(10.0_f64),
                    avg_dose_rate: None,
                    avg_cps: None,
                    start_date: None,
                    end_date: None,
                    spectrum_name: Some("s1".into()),
                    instrument: None,
                }),
                ..Default::default()
            },
        ))]);

        core.step_with_commands([AppCommand::AddAndFitRois(vec![
            NewRoi::new(38.0_f64, 50.0_f64),
            NewRoi::new(48.0_f64, 60.0_f64),
        ])]);
        assert_eq!(core.roi_manager().groupings().len(), 1);

        core.settings.write_settings().optimizer.use_chi2_weight = false;
        let events = core.step_with_commands([AppCommand::UpdateRoiSettings {
            tag: "ROI_0".into(),
            patch: cloned_patch,
        }]);

        let r0 = core.roi_manager().get_roi("ROI_0").unwrap();
        assert_eq!(r0.alias, "Cs-137");
        assert_eq!(r0.bkg_type, BkgType::Quadratic);
        assert_eq!(r0.bkg_est_channels, 4_i32);
        assert!(!r0.movable);
        assert_eq!(r0.weighting, luracs_numerics::RoiWeighting::PoissonSigma);
        assert_eq!(
            core.spectrum_manager()
                .get_spectrum("s1")
                .unwrap()
                .rois
                .get("ROI_0")
                .expect("ROI_0 present")
                .meta
                .get("chi2_weighted_err"),
            Some(&serde_json::Value::Bool(false))
        );

        let r1 = core.roi_manager().get_roi("ROI_1").unwrap();
        assert_eq!(r1.bkg_type, BkgType::Quadratic);
        assert_eq!(r1.bkg_est_channels, 4_i32);
        assert_eq!(r1.weighting, luracs_numerics::RoiWeighting::PoissonSigma);

        assert!(events.iter().any(|ev| matches!(
            ev,
            AppEvent::Roi(RoiManagerEvent::Updated { tag, spectrum, .. })
                if tag == "ROI_0" && spectrum == "s1"
        )));

        core.settings.write_settings().optimizer.use_chi2_weight = true;
        core.step_with_commands([AppCommand::UpdateRoiSettings {
            tag: "ROI_0".into(),
            patch: RoiSettingsPatch {
                merge: Some(false),
                ..Default::default()
            },
        }]);
        assert_eq!(core.roi_manager().groupings().len(), 2);
        assert_eq!(
            core.spectrum_manager()
                .get_spectrum("s1")
                .unwrap()
                .rois
                .get("ROI_0")
                .expect("ROI_0 present")
                .meta
                .get("chi2_weighted_err"),
            Some(&serde_json::Value::Bool(true))
        );

        core.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }

    fn synthetic_double_peak_counts() -> Vec<f64> {
        (0_i32..100_i32)
            .map(|idx| {
                let x_pos = f64::from(idx);
                let p1 = 500.0_f64 * (-0.5_f64 * ((x_pos - 45.0_f64) / 2.5_f64).powi(2)).exp();
                let p2 = 300.0_f64 * (-0.5_f64 * ((x_pos - 53.0_f64) / 2.5_f64).powi(2)).exp();
                10.0_f64 + p1 + p2
            })
            .collect()
    }
}
