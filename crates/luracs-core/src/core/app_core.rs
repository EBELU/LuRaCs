//! Top-level application core state and frame-step coordinator.
//!
//! [`AppCore`] owns all domain managers, settings, the event/command
//! dispatcher, and shutdown state, independent of any UI framework.

use std::sync::Arc;

use crate::core::dispatcher::EventDispatcher;
use crate::core::events::{AppCommand, AppEvent};
use crate::core::{
    IoManager, RoiManager, RunManager, SpectrogramManager, SpectrumManager, shutdown_all,
};
use crate::logging::LogBuffer;
use crate::settings::SharedSettings;
use crate::theme::ThemeManager;

/// Trait implemented by UI frontends (egui, headless, TUI, etc.) driven by [`AppCore`].
///
/// Frontends only ever receive `&AppCore` (read-only) and communicate state
/// changes back via [`AppCommand`].
pub trait Frontend {
    /// Reacts to backend [`AppEvent`]s emitted during [`AppCore::step_with_commands`].
    fn handle_events(&mut self, core: &AppCore, events: &[AppEvent]);

    /// Drains any [`AppCommand`]s queued by the frontend since the last tick.
    fn drain_commands(&mut self) -> Vec<AppCommand>;

    /// Invokes optional frontend cleanup before [`AppCore::shutdown`].
    fn on_shutdown(&mut self) {}
}

/// Headless-capable application core owning all managers and the dispatcher.
///
/// Manager fields are private with read-only getters so frontends can only
/// mutate domain state through [`AppCommand`] (`send_command` / `step_with_commands` / `tick`).
pub struct AppCore {
    /// Shared application settings handle (`Arc<RwLock<Settings>>`).
    pub settings: SharedSettings,
    run_manager: RunManager,
    spectrum_manager: SpectrumManager,
    roi_manager: RoiManager,
    spectrogram_manager: SpectrogramManager,
    io_manager: IoManager,
    theme_manager: Option<ThemeManager>,
    dispatcher: EventDispatcher,
    /// Shared in-memory tracing ring buffer displayed in the Log tab.
    pub log_buffer: Arc<LogBuffer>,
    /// Flag set once [`Self::shutdown`] has been invoked to keep shutdown idempotent.
    pub closing: bool,
}

impl AppCore {
    /// Returns read-only access to the device/GPS orchestration manager.
    pub const fn run_manager(&self) -> &RunManager {
        &self.run_manager
    }

    /// Returns read-only access to the spectrum manager.
    pub const fn spectrum_manager(&self) -> &SpectrumManager {
        &self.spectrum_manager
    }

    /// Returns read-only access to the ROI manager.
    pub const fn roi_manager(&self) -> &RoiManager {
        &self.roi_manager
    }

    /// Returns read-only access to the spectrogram manager.
    pub const fn spectrogram_manager(&self) -> &SpectrogramManager {
        &self.spectrogram_manager
    }

    /// Returns read-only access to the file I/O and library manager.
    pub const fn io_manager(&self) -> &IoManager {
        &self.io_manager
    }

    /// Returns read-only access to the optional theme manager.
    pub const fn theme_manager(&self) -> Option<&ThemeManager> {
        self.theme_manager.as_ref()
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
            settings,
            run_manager,
            spectrum_manager,
            roi_manager,
            spectrogram_manager,
            io_manager,
            theme_manager,
            dispatcher: EventDispatcher::new(),
            log_buffer,
            closing: false,
        }
    }

    /// Queues a single imperative [`AppCommand`] for the next dispatch cycle.
    pub fn send_command(&mut self, cmd: AppCommand) {
        self.dispatcher.send_command(cmd);
    }

    /// Queues a batch of imperative [`AppCommand`]s for the next dispatch cycle.
    pub fn send_commands<I: IntoIterator<Item = AppCommand>>(&mut self, cmds: I) {
        self.dispatcher.send_commands(cmds);
    }

    /// Runs one dispatch cycle (queued commands plus manager/device events) and returns emitted [`AppEvent`]s.
    pub fn step(&mut self) -> Vec<AppEvent> {
        self.step_with_commands(std::iter::empty())
    }

    /// Runs one dispatch cycle with additional incoming [`AppCommand`]s and returns emitted [`AppEvent`]s.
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

    /// Runs one frontend-synchronized tick: drains frontend commands, steps all managers, and delivers events back.
    pub fn tick<F: Frontend>(&mut self, frontend: &mut F) {
        // INVARIANT: Drain commands and step managers before `handle_events` so frontends
        // always observe post-command state through the read-only `&AppCore` borrow.
        let cmds = frontend.drain_commands();
        let events = self.step_with_commands(cmds);
        frontend.handle_events(self, &events);
    }

    /// Idempotently persists settings, closes spectrograms, and stops the async device runtime.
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::events::{NewRoi, RoiManagerEvent};
    use crate::settings::{PathOverrides, Paths, Settings, SharedSettingsExt};
    use crate::theme::ColorScheme;
    use luracs_clients::PollConfig;
    use std::path::PathBuf;
    use std::sync::RwLock;

    struct FakeFrontend {
        outgoing: Vec<AppCommand>,
        created_rois: Vec<String>,
    }

    impl Frontend for FakeFrontend {
        fn handle_events(&mut self, _core: &AppCore, events: &[AppEvent]) {
            for ev in events {
                if let AppEvent::Roi(RoiManagerEvent::Created { tag }) = ev {
                    self.created_rois.push(tag.clone());
                }
            }
        }

        fn drain_commands(&mut self) -> Vec<AppCommand> {
            std::mem::take(&mut self.outgoing)
        }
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

    #[test]
    fn app_core_tick_dispatches_frontend_commands_and_delivers_events() {
        let (mut core, dir) = make_core("tick");
        let mut frontend = FakeFrontend {
            outgoing: vec![AppCommand::AddRoi(Box::new(NewRoi::new(50.0, 150.0)))],
            created_rois: Vec::new(),
        };

        core.tick(&mut frontend);

        assert_eq!(core.roi_manager().registry().len(), 1);
        assert_eq!(frontend.created_rois.len(), 1);

        core.shutdown();
        drop(std::fs::remove_dir_all(&dir));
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
    fn step_with_commands_update_roi_settings_patches_propagates_and_refits() {
        use crate::RoiSettingsPatch;
        use crate::core::events::SpectrumImportBundle;
        use luracs_domain::SpectrumData;
        use luracs_numerics::{BkgType, FitType};
        use ndarray::Array1;

        let (mut core, dir) = make_core("update_roi_settings");

        // Verify RoiSettingsPatch is re-exported at crate root and implements Debug + Clone.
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

        let y: Vec<f64> = (0..100)
            .map(|i| {
                let x = f64::from(i);
                let p1 = 500.0 * (-0.5 * ((x - 45.0) / 2.5).powi(2)).exp();
                let p2 = 300.0 * (-0.5 * ((x - 53.0) / 2.5).powi(2)).exp();
                10.0 + p1 + p2
            })
            .collect();

        core.step_with_commands([AppCommand::ImportSpectrumBundle(Box::new(
            SpectrumImportBundle {
                name: "s1".into(),
                foreground: Some(SpectrumData {
                    y_axis: Array1::from_vec(y),
                    channels: 100,
                    total_counts: 5000,
                    live_time: 10.0,
                    real_time: Some(10.0),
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
            NewRoi::new(38.0, 50.0),
            NewRoi::new(48.0, 60.0),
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
        assert_eq!(r0.bkg_est_channels, 4);
        assert!(!r0.movable);
        assert_eq!(r0.weighting, luracs_numerics::RoiWeighting::PoissonSigma);
        assert_eq!(
            core.spectrum_manager()
                .get_spectrum("s1")
                .unwrap()
                .rois
                .get("ROI_0")
                .unwrap()
                .meta
                .get("chi2_weighted_err"),
            Some(&serde_json::Value::Bool(false))
        );

        // Shared group settings propagate to overlapping sibling ROI_1.
        let r1 = core.roi_manager().get_roi("ROI_1").unwrap();
        assert_eq!(r1.bkg_type, BkgType::Quadratic);
        assert_eq!(r1.bkg_est_channels, 4);
        assert_eq!(r1.weighting, luracs_numerics::RoiWeighting::PoissonSigma);

        assert!(events.iter().any(|ev| matches!(
            ev,
            AppEvent::Roi(RoiManagerEvent::Updated { tag, spectrum, .. })
                if tag == "ROI_0" && spectrum == "s1"
        )));

        // Disabling merge splits the overlapping group immediately and propagates use_chi2=true.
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
                .unwrap()
                .meta
                .get("chi2_weighted_err"),
            Some(&serde_json::Value::Bool(true))
        );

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
            async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
                Ok(WrappedStatusPackage::default())
            }
            async fn read_spectrum(&self) -> Result<WrappedSpectrumPackage, DeviceError> {
                Ok(WrappedSpectrumPackage {
                    y_axis: ndarray::Array1::zeros(self.info.channels),
                    live_time: 1.0,
                    ..Default::default()
                })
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
                        kind: luracs_clients::DeviceKind::Mock,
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
            command: DeviceCommand::SetCalibration(vec![2.25, 0.5]),
        }]);

        let received = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("driver should receive SetCalibration command");
        assert_eq!(received, vec![2.25, 0.5]);

        // Sending a command to an unknown device reports a DeviceError cleanly.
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
                    y_axis: Array1::from_vec(vec![10.0, 20.0, 30.0, 40.0]),
                    channels: 4,
                    total_counts: 100,
                    live_time: 5.0,
                    real_time: Some(5.0),
                    avg_dose_rate: None,
                    avg_cps: Some(20.0),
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

        // Missing spectrum reports IoManagerEvent::Error instead of panicking.
        let missing_events = core.step_with_commands([AppCommand::SaveSpectrumToLibrary {
            name: "DoesNotExist".into(),
        }]);
        assert!(
            missing_events
                .iter()
                .any(|ev| matches!(ev, AppEvent::Io(IoManagerEvent::Error { .. })))
        );

        // SaveRoisToLibrary: filtered by owner_spectrum vs None (all ROIs).
        let mut roi_a = NewRoi::new(1.0, 2.0);
        roi_a.alias = Some("PeakA".into());
        roi_a.owner_spectrum = Some("SpecA".into());

        let mut roi_b = NewRoi::new(2.0, 3.0);
        roi_b.alias = Some("PeakB".into());
        roi_b.owner_spectrum = Some("SpecB".into());

        let mut roi_unowned = NewRoi::new(0.5, 1.5);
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
        assert_eq!(parsed_a.get_rois().len(), 1);
        assert_eq!(parsed_a.get_rois()[0].alias, "PeakA");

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
                    y_axis: Array1::from_vec(vec![20.0, 40.0, 60.0, 40.0, 20.0]),
                    channels: 5,
                    total_counts: 180,
                    live_time: 2.0,
                    real_time: Some(2.0),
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

        let mut nr = NewRoi::new(1.0, 3.0);
        nr.fit_type = FitType::None;
        nr.bkg_type = BkgType::None;
        core.step_with_commands([
            AppCommand::AddAndFitRoi(Box::new(nr)),
            AppCommand::SetRoiBkgSub(true),
        ]);

        // Without background attached while bkg_sub is enabled, roi_counts is 0.0.
        let pre_counts = core
            .spectrum_manager()
            .get_spectrum("FgSpec")
            .unwrap()
            .rois
            .get("ROI_0")
            .unwrap()
            .roi_counts;
        assert!((pre_counts - 0.0).abs() < 1e-9);

        let bkg = SpectrumData {
            y_axis: Array1::from_vec(vec![10.0, 10.0, 10.0, 10.0, 10.0]),
            channels: 5,
            total_counts: 50,
            live_time: 2.0,
            real_time: Some(2.0),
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
            AppEvent::Spectrum(SpectrumManagerEvent::SpectrumUpdated(n)) if n == "FgSpec"
        )));
        assert!(events.iter().any(|ev| matches!(
            ev,
            AppEvent::Roi(RoiManagerEvent::Updated { tag, spectrum, .. })
                if tag == "ROI_0" && spectrum == "FgSpec"
        )));
        assert!(spec.rois.get("ROI_0").unwrap().roi_counts > 0.0);

        // Channel mismatch does not panic and emits IoManagerEvent::Error.
        let mismatch_events = core.step_with_commands([AppCommand::SetSpectrumBackground {
            target_spectrum: "FgSpec".into(),
            background: SpectrumData {
                y_axis: Array1::zeros(3),
                channels: 3,
                total_counts: 0,
                live_time: 1.0,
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
    fn step_with_commands_export_spectrogram_to_spectrum_sums_calibrates_and_saves() {
        use crate::spectrogram::{Spectrogram, SpectrogramConfig, SpectrogramMode};
        use luracs_clients::WrappedSpectrumPackage;
        use std::sync::Mutex;

        let (mut core, dir) = make_core("export_sg_to_spec");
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
                save_interval: 1.0,
                spect_channels: 8,
                device_id: "det0".into(),
                calibration_coeff: vec![2.5, 10.0],
                concat_factor: 2,
                header_meta: serde_json::Value::Null,
            },
        )
        .unwrap();

        // Baseline at t = 100.0: zeros
        sp.receive_spectrum(
            "det0",
            &WrappedSpectrumPackage {
                y_axis: vec![0.0; 8].into(),
                live_time: 0.0,
                real_time: Some(0.0),
                calib_coeff: None,
                timestamp: 100.0,
            },
        )
        .unwrap();
        // Row 0 (dt = 2.0): diff [1,1, 2,2, 3,3, 4,4] -> concat(2) = [2, 4, 6, 8]
        sp.receive_spectrum(
            "det0",
            &WrappedSpectrumPackage {
                y_axis: vec![1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0].into(),
                live_time: 2.0,
                real_time: Some(2.0),
                calib_coeff: None,
                timestamp: 102.0,
            },
        )
        .unwrap();
        // Row 1 (dt = 3.0): diff [2,2, 3,3, 4,4, 5,5] -> concat(2) = [4, 6, 8, 10]
        sp.receive_spectrum(
            "det0",
            &WrappedSpectrumPackage {
                y_axis: vec![3.0, 3.0, 5.0, 5.0, 7.0, 7.0, 9.0, 9.0].into(),
                live_time: 5.0,
                real_time: Some(5.0),
                calib_coeff: None,
                timestamp: 105.0,
            },
        )
        .unwrap();
        // Row 2 (dt = 5.0): diff [5,5, 0,0, 1,1, 2,2] -> concat(2) = [10, 0, 2, 4]
        sp.receive_spectrum(
            "det0",
            &WrappedSpectrumPackage {
                y_axis: vec![8.0, 8.0, 5.0, 5.0, 8.0, 8.0, 11.0, 11.0].into(),
                live_time: 10.0,
                real_time: Some(10.0),
                calib_coeff: None,
                timestamp: 110.0,
            },
        )
        .unwrap();

        core.step_with_commands([AppCommand::AddSpectrogram {
            name: "sg_exp".into(),
            spectrogram: Arc::new(Mutex::new(Some(sp))),
        }]);

        // 1. Export all rows (row_range: None)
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
        assert_eq!(full.x_axis.as_slice().unwrap(), &[10.0, 15.0, 20.0, 25.0]);
        let full_fg = full.foreground.as_ref().unwrap();
        assert_eq!(
            full_fg.y_axis.as_slice().unwrap(),
            &[16.0, 10.0, 16.0, 22.0]
        );
        assert!((full_fg.live_time - 10.0).abs() < 1e-9);
        assert_eq!(full_fg.real_time, Some(10.0));
        assert_eq!(core.io_manager().file_index.spectrum.len(), 1);

        // 2. Export inclusive clamped row_range Some((1, 99)) -> rows 1..=2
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
        assert_eq!(slice.x_axis.as_slice().unwrap(), &[10.0, 15.0, 20.0, 25.0]);
        let slice_fg = slice.foreground.as_ref().unwrap();
        assert_eq!(
            slice_fg.y_axis.as_slice().unwrap(),
            &[14.0, 6.0, 10.0, 14.0]
        );
        assert!((slice_fg.live_time - 8.0).abs() < 1e-9);
        assert_eq!(slice_fg.real_time, Some(8.0));
        assert_eq!(core.io_manager().file_index.spectrum.len(), 2);

        // 3. Updating an existing spectrum_name overwrites both SpectrumManager and DataLibrary.
        core.step_with_commands([AppCommand::ExportSpectrogramToSpectrum {
            db_name: "sg_exp".into(),
            spectrum_name: "SgSlice".into(),
            remark: "only row 0".into(),
            row_range: Some((0, 0)),
        }]);
        let updated = core.spectrum_manager().get_spectrum("SgSlice").unwrap();
        assert_eq!(updated.remark, "only row 0");
        let updated_fg = updated.foreground.as_ref().unwrap();
        assert_eq!(updated_fg.y_axis.as_slice().unwrap(), &[2.0, 4.0, 6.0, 8.0]);
        assert!((updated_fg.live_time - 2.0).abs() < 1e-9);
        assert_eq!(core.io_manager().file_index.spectrum.len(), 2);

        let spec_lib_dir = core.settings.read_settings().paths.spectrum_library.clone();
        let lib_parsed = luracs_io::XmlParser::open(spec_lib_dir.join("SgSlice.xml"), false)
            .expect("SgSlice.xml must exist in spectrum_library")
            .into_data();
        assert_eq!(lib_parsed.remark.as_deref(), Some("only row 0"));
        assert_eq!(lib_parsed.calibration, Some(vec![5.0, 10.0]));

        // 4. Inverted row_range Some((2, 0)) normalises cleanly; missing db / blank name emit errors.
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
            &[16.0, 10.0, 16.0, 22.0]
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
}
