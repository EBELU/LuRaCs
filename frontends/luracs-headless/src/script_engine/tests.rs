mod prop_tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(32))]
        #[test]
        fn prop_script_engine_eval_never_panics_on_arbitrary_input(
            line in "[a-zA-Z0-9_ .\"'-/]{0,60}"
        ) {
            let dir = std::env::temp_dir().join(format!("luracs_script_prop_{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let mut core = make_test_core_with_spectra(&dir, Vec::new());
            let engine = ScriptEngine::headless();
            drop(engine.eval(&line, &core));
            drop(engine.complete(&line, &core));
            core.shutdown();
        }
    }
}

use std::path::Path;
use std::sync::Arc;

use luracs_clients::{ConnectionType, DeviceAddress, DeviceKind, PollConfig};
use luracs_core::command_registry::{CommandCategory, CommandRegistry};
use luracs_core::logging::LogBuffer;
use luracs_core::settings::{PathOverrides, Paths, Settings, SharedSettingsExt as _};
use luracs_core::theme::ColorScheme;
use luracs_core::{AppCommand, AppCore, IoManager, RunManager, SpectrogramManager, SpectrumManager};

use super::cli::ConsoleCmd;
use super::device::select_auto_usb_device;
use super::plot::f64_to_f32;
use super::{ScriptContext, ScriptEngine, tokenize};

#[test]
fn commands_lists_canonical_registry_filters_and_completes() {
    let dir = std::env::temp_dir().join(format!(
        "luracs_test_script_commands_{}",
        std::process::id()
    ));
    let mut core = make_test_core(&dir);
    let headless = ScriptEngine::headless();
    let gui = ScriptEngine::gui_console();

    let all_out = headless.eval("commands", &core);
    assert_eq!(all_out.lines.len(), CommandRegistry::all().len());
    assert!(
        all_out
            .lines
            .iter()
            .any(|line| line.contains("file.import"))
    );
    assert!(
        all_out
            .lines
            .iter()
            .any(|line| line.contains("detector.acquisition.start"))
    );
    assert!(
        all_out
            .lines
            .iter()
            .any(|line| line.contains("panel.calibration.focus"))
    );

    let gui_all = gui.eval("commands", &core);
    assert_eq!(gui_all.lines.len(), CommandRegistry::all().len());

    let det_out = headless.eval("commands detector", &core);
    assert_eq!(
        det_out.lines.len(),
        CommandRegistry::by_category(CommandCategory::Detector).count()
    );
    assert!(
        det_out
            .lines
            .iter()
            .any(|line| line.contains("detector.acquisition.start"))
    );
    assert!(
        !det_out
            .lines
            .iter()
            .any(|line| line.contains("file.import"))
    );

    let sub_out = headless.eval("commands calibration", &core);
    assert!(
        sub_out
            .lines
            .iter()
            .any(|line| line.contains("gamma.calibration.open"))
    );
    assert!(
        sub_out
            .lines
            .iter()
            .any(|line| line.contains("panel.calibration.focus"))
    );

    let empty_out = headless.eval("commands zzz_no_such_cmd", &core);
    assert_eq!(empty_out.lines.len(), 1);
    assert!(
        empty_out
            .lines
            .first()
            .unwrap()
            .contains("no matching commands")
    );

    assert!(
        headless
            .complete("com", &core)
            .contains(&"commands".to_owned())
    );
    let det_completions = headless.complete("commands det", &core);
    assert!(det_completions.contains(&"commands detector".to_owned()));
    assert!(det_completions.contains(&"commands detector.acquisition.start".to_owned()));

    core.shutdown();
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn f64_to_f32_handles_special_and_normal_values() {
    assert_eq!(f64_to_f32(0.0_f64).to_bits(), 0.0_f32.to_bits());
    assert_eq!(f64_to_f32(-0.0_f64).to_bits(), (-0.0_f32).to_bits());
    assert!(f64_to_f32(f64::NAN).is_nan());
    assert_eq!(f64_to_f32(f64::INFINITY), f32::INFINITY);
    assert_eq!(f64_to_f32(f64::NEG_INFINITY), f32::NEG_INFINITY);
    assert_eq!(f64_to_f32(1.5_f64).to_bits(), 1.5_f32.to_bits());
    assert_eq!(f64_to_f32(1.0e40_f64), f32::INFINITY);
    assert_eq!(f64_to_f32(1.0e-50_f64).to_bits(), 0.0_f32.to_bits());
    assert_eq!(f64_to_f32(1.0e-40_f64).to_bits(), 1.0e-40_f32.to_bits());
}

fn make_test_core(dir: &Path) -> AppCore {
    make_test_core_with_spectra(dir, Vec::new())
}

fn make_test_core_with_spectra(
    dir: &Path,
    spectra: Vec<(String, luracs_domain::Spectrum)>,
) -> AppCore {
    drop(std::fs::remove_dir_all(dir));
    std::fs::create_dir_all(dir).unwrap();
    let paths = Paths::with_overrides(
        PathOverrides::default()
            .config(dir.join("cfg"))
            .appdata(dir.join("app"))
            .last_opened_dir(dir.to_path_buf()),
    )
    .unwrap();
    let settings = Arc::new(std::sync::RwLock::new(
        Settings::builder().paths(paths).build().unwrap(),
    ));
    let mut sm = SpectrumManager::new(
        ColorScheme::default(),
        dir.join("app").join("unique_instrument_library"),
        Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../resources/nuclide_data"
        )),
    )
    .unwrap();
    for (name, spec) in spectra {
        sm.spectrum_registry.insert(name, spec);
    }
    let io = IoManager::from_settings(&settings.read_settings());
    let rm = RunManager::new(8, PollConfig::default()).unwrap();
    let sg = SpectrogramManager::new();
    AppCore::new(
        settings,
        rm,
        sm,
        luracs_core::RoiManager::new(),
        sg,
        io,
        None,
        Arc::new(LogBuffer::new(32)),
    )
}

#[test]
fn plot_command_headless_and_gui_rejection() {
    use luracs_domain::{Spectrum, SpectrumData};
    use ndarray::Array1;

    let dir = std::env::temp_dir().join("luracs_test_script_plot");

    let mut spec = Spectrum::new(8, "TestSpec");
    let y = Array1::from_vec(vec![
        1.0_f64, 4.0_f64, 12.0_f64, 30.0_f64, 18.0_f64, 7.0_f64, 2.0_f64, 1.0_f64,
    ]);
    spec.foreground = Some(SpectrumData {
        y_axis: y,
        channels: 8,
        total_counts: 75,
        live_time: 10.0_f64,
        real_time: None,
        avg_dose_rate: None,
        avg_cps: None,
        start_date: None,
        end_date: None,
        spectrum_name: None,
        instrument: None,
    });

    let mut spec2 = Spectrum::new(8, "SecondSpec");
    let y2 = Array1::from_vec(vec![
        2.0_f64, 6.0_f64, 10.0_f64, 14.0_f64, 9.0_f64, 4.0_f64, 2.0_f64, 1.0_f64,
    ]);
    spec2.foreground = Some(SpectrumData {
        y_axis: y2,
        channels: 8,
        total_counts: 48,
        live_time: 5.0_f64,
        real_time: None,
        avg_dose_rate: None,
        avg_cps: None,
        start_date: None,
        end_date: None,
        spectrum_name: None,
        instrument: None,
    });
    let mut core = make_test_core_with_spectra(
        &dir,
        vec![("TestSpec".into(), spec), ("SecondSpec".into(), spec2)],
    );

    let headless = ScriptEngine::headless();
    let out = headless.eval("plot TestSpec --Emin 1 --Emax 6 --log --cps", &core);
    assert!(out.lines.len() > 2);
    let first_line = out.lines.first().unwrap();
    assert!(first_line.contains("TestSpec"));
    assert!(first_line.contains("cps, log10"));
    assert!(
        out.lines.iter().skip(1).any(|line| line
            .chars()
            .any(|ch| ('\u{2801}'..='\u{28FF}').contains(&ch))),
        "expected non-empty braille plot points, got:\n{}",
        out.lines.join("\n")
    );

    let all_out = headless.eval("plot all", &core);
    assert!(all_out.lines.len() > 2);
    let all_first = all_out.lines.first().unwrap();
    assert!(all_first.contains("SecondSpec"));
    assert!(all_first.contains("TestSpec"));

    let gui = ScriptEngine::gui_console();
    let gui_out = gui.eval("plot TestSpec", &core);
    assert!(gui_out.lines.first().unwrap().contains("headless only"));

    let completions = headless.complete("plot ", &core);
    assert!(completions.contains(&"plot all".into()));
    assert!(completions.contains(&"plot TestSpec".into()));

    core.shutdown();
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn script_context_constructors() {
    let headless = ScriptEngine::headless();
    assert_eq!(headless.context(), ScriptContext::Headless);

    let gui = ScriptEngine::gui_console();
    assert_eq!(gui.context(), ScriptContext::GuiConsole);

    let cmd = ConsoleCmd::Start;
    cmd.check_context(ScriptContext::Headless).unwrap();
    cmd.check_context(ScriptContext::GuiConsole).unwrap();
}

#[test]
fn script_engine_exec_handles_missing_file_and_recursion_limit() {
    let dir = std::env::temp_dir().join(format!(
        "luracs_test_script_exec_edge_{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).unwrap();

    let mut core = make_test_core_with_spectra(&dir, Vec::new());
    let engine = ScriptEngine::headless();

    let missing = engine.eval("exec does_not_exist.lrc", &core);
    assert!(
        missing
            .lines
            .iter()
            .any(|line| line.contains("file not found"))
    );

    let loop_script = dir.join("loop.lrc");
    std::fs::write(&loop_script, format!("exec {}\n", loop_script.display())).unwrap();
    let looped = engine.eval(&format!("exec {}", loop_script.display()), &core);
    assert!(
        looped
            .lines
            .iter()
            .any(|line| line.contains("max recursion depth")),
        "expected recursion limit message, got: {:?}",
        looped.lines
    );

    core.shutdown();
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn script_engine_help_and_lifecycle() {
    let dir = std::env::temp_dir().join("luracs_test_script_engine_help");
    let mut core = make_test_core(&dir);
    let engine = ScriptEngine::new();

    let help_out = engine.eval("help", &core);
    assert!(help_out.lines.iter().any(|line| line.contains("Commands:")));
    let roi_help = engine.eval("help roi", &core);
    assert!(roi_help.lines.iter().any(|line| line.contains("roi")));
    assert_ne!(
        engine.eval("unknown_cmd", &core).lines,
        Vec::<String>::new()
    );

    assert!(engine.eval("clear", &core).clear_requested);
    assert!(engine.eval("quit", &core).exit_requested);
    assert!(matches!(
        engine.eval("start", &core).commands.as_slice(),
        [AppCommand::StartAcquisitionAll]
    ));
    assert!(matches!(
        engine.eval("gps mock", &core).commands.as_slice(),
        [AppCommand::ConnectMockGps]
    ));
    assert!(engine.complete("sp", &core).contains(&"spectra".into()));

    core.shutdown();
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn script_engine_ortec_device_connections_and_completions() {
    let dir = std::env::temp_dir().join("luracs_test_script_engine_ortec");
    let mut core = make_test_core(&dir);
    let engine = ScriptEngine::new();

    // New ORTEC transports: USB Detective X, Network digiBase-E, Serial digiDART
    let usb_det = engine.eval(
        "device connect usb detective_x --pid 0x003f --serial DX1",
        &core,
    );
    assert!(matches!(
        usb_det.commands.as_slice(),
        [AppCommand::ConnectDevice {
            address: DeviceAddress::Usb {
                vendor_id: 0x0A2D,
                product_id: 0x003F,
                serial: Some(serial),
            },
            kind: DeviceKind::DetectiveX,
            connection: ConnectionType::Usb,
            use_gps: false,
        }] if serial == "DX1"
    ));

    let net_dbe = engine.eval(
        "device connect network 192.168.1.42:41598 digibase_e --use-gps",
        &core,
    );
    assert!(matches!(
        net_dbe.commands.as_slice(),
        [AppCommand::ConnectDevice {
            address: DeviceAddress::Network { host, port: 41598 },
            kind: DeviceKind::DigiBase,
            connection: ConnectionType::Network,
            use_gps: false,
        }] if host == "192.168.1.42"
    ));

    let ser_dart = engine.eval("device connect serial /dev/ttyUSB0", &core);
    assert!(matches!(
        ser_dart.commands.as_slice(),
        [AppCommand::ConnectDevice {
            address: DeviceAddress::Serial { port, baud_rate: 38_400 },
            kind: DeviceKind::DigiDart,
            connection: ConnectionType::Serial,
            use_gps: false,
        }] if port == "/dev/ttyUSB0"
    ));

    assert!(
        engine
            .complete("device connect network 10.0.0.1 d", &core)
            .contains(&"device connect network 10.0.0.1 digibase_e".into())
    );
    assert!(
        engine
            .complete("device connect usb d", &core)
            .contains(&"device connect usb detective_x".into())
    );
    assert!(
        engine
            .complete("device connect serial /dev/ttyUSB0 d", &core)
            .contains(&"device connect serial /dev/ttyUSB0 digidart".into())
    );

    core.shutdown();
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn script_engine_roi_dispatch() {
    let dir = std::env::temp_dir().join("luracs_test_script_engine_roi");
    let mut core = make_test_core(&dir);
    let engine = ScriptEngine::new();

    let roi_out = engine.eval("roi add 50 100 --alias PeakA", &core);
    assert!(matches!(
        roi_out.commands.as_slice(),
        [AppCommand::AddAndFitRoi(_)]
    ));
    core.step_with_commands(roi_out.commands);
    assert!(
        engine
            .eval("rois", &core)
            .lines
            .first()
            .unwrap()
            .contains("ROI_0")
    );

    // Autocomplete derived from clap Command + runtime core
    assert!(engine.complete("roi ", &core).contains(&"roi add".into()));
    assert_eq!(
        engine.complete("roi fit R", &core),
        vec!["roi fit ROI_0".to_owned()]
    );
    let hypermet_out = engine.eval("roi add 640 685 --fit hypermet", &core);
    assert!(matches!(
        hypermet_out.commands.as_slice(),
        [AppCommand::AddAndFitRoi(spec)] if spec.fit_type == luracs_core::FitType::Hypermet
    ));

    core.shutdown();
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn script_engine_theme_baseline_and_exec() {
    let dir = std::env::temp_dir().join("luracs_test_script_engine_exec");
    let mut core = make_test_core(&dir);
    let engine = ScriptEngine::new();

    assert!(matches!(
        engine
            .eval("spectrogram start sg0 dev0 2.0 1", &core)
            .commands
            .as_slice(),
        [AppCommand::StartSpectrogram { .. }]
    ));
    let gui_engine = ScriptEngine::gui_console();
    let headless_theme_out = engine.eval("theme catppuccin-mocha", &core);
    assert!(headless_theme_out.commands.is_empty());
    assert!(
        headless_theme_out
            .lines
            .first()
            .unwrap()
            .contains("GUI only")
    );
    assert!(matches!(
        gui_engine
            .eval("theme catppuccin-mocha", &core)
            .commands
            .as_slice(),
        [AppCommand::SetTheme { .. }]
    ));

    let snip_out = engine.eval("baseline SpecA --method arpls", &core);
    assert!(matches!(
        snip_out.commands.as_slice(),
        [AppCommand::EstimateContinuumBackground { target_spectrum, method, .. }]
            if target_spectrum == "SpecA" && *method == luracs_core::ContinuumMethod::Arpls
    ));

    // exec script file
    let script_path = dir.join("test.luracs");
    std::fs::write(
        &script_path,
        "# comment\n\nroi cps on\ntheme light-catppuccin\n",
    )
    .unwrap();
    let exec_out = gui_engine.eval(&format!("exec \"{}\"", script_path.display()), &core);
    assert_eq!(exec_out.commands.len(), 2);
    let headless_exec_out = engine.eval(&format!("exec \"{}\"", script_path.display()), &core);
    assert_eq!(headless_exec_out.commands.len(), 1);
    assert!(
        headless_exec_out
            .lines
            .iter()
            .any(|line| line.contains("GUI only"))
    );

    core.shutdown();
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn select_auto_usb_device_filters_by_vid_pid_and_case_insensitive_serial() {
    use luracs_clients::usb_scan::UsbDeviceInfo;

    let devs = vec![
        UsbDeviceInfo {
            vendor_id: 0x1111,
            product_id: 0x2222,
            serial: Some("MOUSE-1".into()),
            product: "Mouse".into(),
            bus_id: "1".into(),
            device_address: 1,
            detected_kind: None,
            is_priority: false,
        },
        UsbDeviceInfo {
            vendor_id: 0x0483,
            product_id: 0xF123,
            serial: Some("RC-102".into()),
            product: "RadiaCode-102".into(),
            bus_id: "1".into(),
            device_address: 2,
            detected_kind: Some(DeviceKind::Radiacode),
            is_priority: true,
        },
        UsbDeviceInfo {
            vendor_id: 0x0A2D,
            product_id: 0x001F,
            serial: None,
            product: "ORTEC digiBASE-RH".into(),
            bus_id: "1".into(),
            device_address: 3,
            detected_kind: Some(DeviceKind::DigiBase),
            is_priority: true,
        },
        UsbDeviceInfo {
            vendor_id: 0x0A2D,
            product_id: 0x003F,
            serial: Some("DX-0042".into()),
            product: "ORTEC Detective X".into(),
            bus_id: "1".into(),
            device_address: 4,
            detected_kind: Some(DeviceKind::DetectiveX),
            is_priority: true,
        },
    ];

    // Unfiltered picks the first recognized detector (skipping Mouse).
    assert_eq!(
        select_auto_usb_device(devs.clone(), None, None, None),
        Some((DeviceKind::Radiacode, 0x0483, 0xF123, Some("RC-102".into())))
    );

    // Filter by VID only picks first ORTEC unit.
    assert_eq!(
        select_auto_usb_device(devs.clone(), Some(0x0A2D), None, None),
        Some((DeviceKind::DigiBase, 0x0A2D, 0x001F, None))
    );

    // Filter by PID only picks Detective X.
    assert_eq!(
        select_auto_usb_device(devs.clone(), None, Some(0x003F), None),
        Some((
            DeviceKind::DetectiveX,
            0x0A2D,
            0x003F,
            Some("DX-0042".into())
        ))
    );

    // Filter by serial matches case-insensitively and skips devices with serial: None.
    assert_eq!(
        select_auto_usb_device(devs.clone(), Some(0x0A2D), None, Some("dx-0042")),
        Some((
            DeviceKind::DetectiveX,
            0x0A2D,
            0x003F,
            Some("DX-0042".into())
        ))
    );

    // Non-matching filter returns None (even if an unrecognized device has that serial).
    assert_eq!(
        select_auto_usb_device(devs.clone(), None, None, Some("MOUSE-1")),
        None
    );
    assert_eq!(
        select_auto_usb_device(devs, Some(0x0A2D), Some(0x001F), Some("DX-0042")),
        None
    );
}

#[test]
fn tokenize_quotes_comments_and_errors() {
    assert_eq!(
        tokenize("roi add 10 20 --alias \"Cs 137\" # comment").unwrap(),
        vec!["roi", "add", "10", "20", "--alias", "Cs 137"]
    );
    assert_eq!(tokenize("# full comment").unwrap(), Vec::<String>::new());
    drop(tokenize("roi add \"unclosed").unwrap_err());
}
