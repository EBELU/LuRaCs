use std::path::Path;

use super::import::apply_import_outcome;
use super::spectrum_ops::{remap_rois_after_calibration, spectrum_fwhm_channels};
use super::*;
use crate::core::events::{
    FileIndexEvent, IndexKind, IoManagerEvent, NewRoi, RoiManagerEvent, RunManagerEvent,
    SpectrogramManagerEvent,
};
use crate::core::io_manager::{ImportOutcome, SaveFn};
use crate::core::spectrum_manager::ForegroundInput;
use crate::settings::Settings;
use crate::theme::ColorScheme;
use luracs_clients::WrappedSpectrumPackage;

struct TestEnv {
    dir: PathBuf,
    io_mgr: IoManager,
    roi_mgr: RoiManager,
    run_mgr: RunManager,
    settings: SharedSettings,
    sg_mgr: SpectrogramManager,
    spec_mgr: SpectrumManager,
    theme_mgr: ThemeManager,
}

#[test]
fn calibrate_spectrum_remaps_owned_and_unowned_roi_bounds_only() {
    let mut roi_mgr = RoiManager::new();
    let mut r_unowned = NewRoi::new(10.0_f64, 20.0_f64);
    r_unowned.owner_spectrum = None;
    let t_unowned = roi_mgr.add_roi(r_unowned);

    let mut r_s1 = NewRoi::new(30.0_f64, 40.0_f64);
    r_s1.owner_spectrum = Some("s1".into());
    let t_s1 = roi_mgr.add_roi(r_s1);

    let mut r_s2 = NewRoi::new(30.0_f64, 40.0_f64);
    r_s2.owner_spectrum = Some("s2".into());
    let t_s2 = roi_mgr.add_roi(r_s2);

    let old_x: Vec<f64> = (0_i32..100_i32).map(f64::from).collect();
    let new_x: Vec<f64> = (0_i32..100_i32)
        .map(|idx| f64::from(idx).mul_add(2.0_f64, 5.0_f64))
        .collect();

    remap_rois_after_calibration(&mut roi_mgr, "s1", &old_x, &new_x);

    assert_eq!(
        roi_mgr.get_roi(&t_unowned).unwrap().roi_bound,
        (25.0_f64, 45.0_f64)
    );
    assert_eq!(
        roi_mgr.get_roi(&t_s1).unwrap().roi_bound,
        (65.0_f64, 85.0_f64)
    );
    assert_eq!(
        roi_mgr.get_roi(&t_s2).unwrap().roi_bound,
        (30.0_f64, 40.0_f64)
    );
}

#[test]
fn dispatcher_propagates_live_scanning_poll_config_to_run_manager() {
    let mut env = make_test_env("poll_cfg");
    let mut dispatcher = EventDispatcher::new();

    {
        let mut cfg = env.settings.write_settings();
        cfg.update(
            Category::Scanning,
            "update_loop_delay_s",
            serde_json::json!(0.25_f64),
        )
        .unwrap();
        cfg.update(
            Category::Scanning,
            "spectrum_update_delay_s",
            serde_json::json!(2.5_f64),
        )
        .unwrap();
    }

    dispatcher.dispatch(
        &mut env.spec_mgr,
        &mut env.roi_mgr,
        &mut env.sg_mgr,
        &mut env.run_mgr,
        &mut env.io_mgr,
        None,
        &env.settings,
    );

    let cfg = env.run_mgr.poll_config_get();
    assert!(
        (cfg.update_loop_delay - 0.25_f64).abs() < 1e-9_f64,
        "expected update_loop_delay 0.25, got {}",
        cfg.update_loop_delay
    );
    assert!(
        (cfg.spectrum_update_delay - 2.5_f64).abs() < 1e-9_f64,
        "expected spectrum_update_delay 2.5, got {}",
        cfg.spectrum_update_delay
    );

    env.run_mgr.shutdown();
    drop(std::fs::remove_dir_all(&env.dir));
}

#[test]
fn estimate_continuum_background_accepts_full_snip_and_adaptive_snip_config() {
    let mut env = make_test_env("snip");
    assert!(
        !env.settings
            .read_settings()
            .temp
            .spectrum_view_show_uncertainty_band
    );
    let mut dispatcher = EventDispatcher::new();

    let ch_count = 128_usize;
    let y_vals: Vec<f64> = (0_u32..128_u32)
        .map(|idx| {
            let x_pos = f64::from(idx);
            500.0_f64.mul_add(
                (-0.5_f64 * ((x_pos - 64.0_f64) / 3.0_f64).powi(2)).exp(),
                100.0_f64 * (-x_pos / 80.0_f64).exp(),
            )
        })
        .collect();
    let fg = luracs_domain::SpectrumData {
        y_axis: ndarray::Array1::from_vec(y_vals),
        channels: ch_count,
        total_counts: 10_000,
        live_time: 60.0_f64,
        real_time: Some(60.0_f64),
        avg_dose_rate: None,
        avg_cps: None,
        start_date: None,
        end_date: None,
        spectrum_name: None,
        instrument: None,
    };
    env.spec_mgr
        .create_spectrum("HpgeSpec", ch_count, None, false)
        .unwrap();
    env.spec_mgr
        .set_foreground_spectrum("HpgeSpec", ForegroundInput::Raw(fg))
        .unwrap();

    for method in [
        luracs_numerics::ContinuumMethod::Snip,
        luracs_numerics::ContinuumMethod::AdaptiveSnip,
    ] {
        let config = luracs_numerics::ContinuumBaselineConfig {
            max_half_window: Some(16),
            snip_decreasing: true,
            snip_lls_transform: true,
            adaptive_snip_fwhm_mult: 1.5_f64,
            ..Default::default()
        };
        dispatcher.send_command(AppCommand::EstimateContinuumBackground {
            target_spectrum: "HpgeSpec".into(),
            method,
            config,
        });
        dispatcher.dispatch(
            &mut env.spec_mgr,
            &mut env.roi_mgr,
            &mut env.sg_mgr,
            &mut env.run_mgr,
            &mut env.io_mgr,
            None,
            &env.settings,
        );
        let bg = env
            .spec_mgr
            .get_spectrum("HpgeSpec")
            .unwrap()
            .background
            .as_ref()
            .expect("continuum background must be attached");
        assert_eq!(bg.channels, ch_count);
        assert!(
            bg.y_axis
                .iter()
                .all(|val| val.is_finite() && *val >= 0.0_f64)
        );
        let ch64 = *bg.y_axis.get(64).expect("channel 64 present");
        assert!(ch64 < 150.0_f64, "method={method} bg[64]={ch64}");
    }

    let spec = env.spec_mgr.spectrum_registry.get_mut("HpgeSpec").unwrap();
    spec.apply_calibration(vec![2.0_f64, 0.0_f64]);
    let mut inst = luracs_domain::UniqueInstrument::default();
    inst.generic.resolution_fn = Some(luracs_numerics::ResolutionSignature::KOverSqrtE);
    inst.generic.resolution_params = Some(vec![1.25_f64]);
    spec.instrument = Some(std::sync::Arc::new(inst));
    assert!(
        spectrum_fwhm_channels(spec).is_some(),
        "calibrated spectrum with resolution curve must compute per-channel FWHM"
    );
    let with_res = estimate_spectrum_continuum(
        spec,
        luracs_numerics::ContinuumMethod::AdaptiveSnip,
        &luracs_numerics::ContinuumBaselineConfig::default(),
    )
    .unwrap();
    assert_eq!(with_res.len(), ch_count);
    assert!(*with_res.get(64).expect("channel 64 present") < 150.0_f64);

    env.run_mgr.shutdown();
    drop(std::fs::remove_dir_all(&env.dir));
}

#[test]
fn event_dispatcher_commands_and_theme_persistence() {
    let mut env = make_test_env("disp_cmds");
    let mut dispatcher = EventDispatcher::default();

    dispatcher.send_command(AppCommand::RemoveSpectrum {
        name: "test".to_owned(),
    });
    dispatcher.send_commands([AppCommand::CreateSpectrum {
        name: "s1".to_owned(),
        channels: 8,
        connection: None,
        load_calibration: false,
    }]);
    assert_eq!(dispatcher.command_inbox.len(), 2);

    seed_indexed_files(&env.dir, &mut env.io_mgr);
    env.sg_mgr.resize_spectrogram_deque(8);
    drop(env.theme_mgr.set_theme_by_name("light-catppuccin"));

    dispatcher.send_command(AppCommand::CalibrateSpectrum {
        name: "s1".to_owned(),
        coefficients: vec![2.0_f64, 0.0_f64],
    });
    dispatcher.send_command(AppCommand::AddRoi(Box::new(NewRoi::new(2.0_f64, 6.0_f64))));
    let frame_events = dispatcher.dispatch(
        &mut env.spec_mgr,
        &mut env.roi_mgr,
        &mut env.sg_mgr,
        &mut env.run_mgr,
        &mut env.io_mgr,
        Some(&mut env.theme_mgr),
        &env.settings,
    );
    assert!(!frame_events.is_empty());
    assert!(env.spec_mgr.get_spectrum("s1").is_some());
    assert_eq!(env.roi_mgr.registry().len(), 1);

    dispatcher.send_event(ThemeManagerEvent::ThemeChanged {
        name: "light-catppuccin".into(),
    });
    dispatcher.send_command(AppCommand::UpdateForeground {
        name: "s1".into(),
        package: WrappedSpectrumPackage {
            y_axis: ndarray::Array1::from_vec(vec![1.0_f64; 8]),
            live_time: 2.0_f64,
            real_time: Some(2.0_f64),
            calib_coeff: None,
            timestamp: 1.0_f64,
        },
    });
    dispatcher.send_command(AppCommand::RemoveRoi {
        tag: "ROI_0".into(),
    });
    dispatcher.send_command(AppCommand::RemoveSpectrum { name: "s1".into() });
    dispatcher.dispatch(
        &mut env.spec_mgr,
        &mut env.roi_mgr,
        &mut env.sg_mgr,
        &mut env.run_mgr,
        &mut env.io_mgr,
        None,
        &env.settings,
    );
    assert!(env.spec_mgr.get_spectrum("s1").is_none());

    let direct_tag = env.roi_mgr.add_roi(NewRoi::new(1.0_f64, 3.0_f64));
    let direct_events = dispatcher.dispatch(
        &mut env.spec_mgr,
        &mut env.roi_mgr,
        &mut env.sg_mgr,
        &mut env.run_mgr,
        &mut env.io_mgr,
        Some(&mut env.theme_mgr),
        &env.settings,
    );
    assert!(direct_events.iter().any(|ev| matches!(
        ev,
        AppEvent::Roi(RoiManagerEvent::Created { tag }) if tag == &direct_tag
    )));

    env.run_mgr.shutdown();
    drop(std::fs::remove_dir_all(&env.dir));
}

#[test]
fn event_dispatcher_set_theme_and_direct_dispatch() {
    let mut env = make_test_env("disp_theme");
    let mut dispatcher = EventDispatcher::default();

    dispatcher.send_command(AppCommand::SetTheme {
        name: "catppuccin-mocha".into(),
    });
    dispatcher.dispatch(
        &mut env.spec_mgr,
        &mut env.roi_mgr,
        &mut env.sg_mgr,
        &mut env.run_mgr,
        &mut env.io_mgr,
        Some(&mut env.theme_mgr),
        &env.settings,
    );
    assert_eq!(env.settings.read_settings().theme.name, "catppuccin-mocha");

    let cmd_events = dispatcher.dispatch_with_commands(
        &mut env.spec_mgr,
        &mut env.roi_mgr,
        &mut env.sg_mgr,
        &mut env.run_mgr,
        &mut env.io_mgr,
        Some(&mut env.theme_mgr),
        &env.settings,
        [AppCommand::AddRoi(Box::new(NewRoi::new(4.0_f64, 5.0_f64)))],
    );
    assert!(
        cmd_events
            .iter()
            .any(|ev| matches!(ev, AppEvent::Roi(RoiManagerEvent::Created { .. })))
    );

    env.run_mgr.shutdown();
    drop(std::fs::remove_dir_all(&env.dir));
}

#[test]
fn event_from_conversions_cover_all_variants() {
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
}

#[test]
fn import_outcome_spectrum_as_background_attaches_to_target_spectrum() {
    let mut env = make_test_env("disp_bkg");

    env.spec_mgr
        .create_spectrum("ActiveSpec", 4, None, false)
        .unwrap();
    let parsed = luracs_io::ParsedData {
        name: "ImportedBkg".into(),
        foreground: Some(luracs_domain::SpectrumData {
            y_axis: ndarray::Array1::from_vec(vec![3.0_f64, 4.0_f64, 5.0_f64, 6.0_f64]),
            channels: 4,
            total_counts: 18,
            live_time: 2.0_f64,
            real_time: Some(2.0_f64),
            avg_dose_rate: None,
            avg_cps: Some(9.0_f64),
            start_date: None,
            end_date: None,
            spectrum_name: Some("ImportedBkg".into()),
            instrument: None,
        }),
        background: None,
        calibration: None,
        peaks: Vec::new(),
        peak_data: Vec::new(),
        instrument: None,
        remark: None,
        instrument_model: None,
        instrument_id: None,
        instrument_class_code: None,
    };

    let mut ctx = DispatchContext {
        io_mgr: &mut env.io_mgr,
        roi_mgr: &mut env.roi_mgr,
        run_mgr: &mut env.run_mgr,
        settings: &env.settings,
        spectrogram_mgr: &mut env.sg_mgr,
        spectrum_mgr: &mut env.spec_mgr,
        theme_mgr: None,
        use_chi2: false,
    };
    apply_import_outcome(&mut ctx, ImportOutcome::SpectrumAsBackground(parsed));

    let attached = ctx
        .spectrum_mgr
        .get_spectrum("ActiveSpec")
        .unwrap()
        .background
        .as_ref()
        .expect("ActiveSpec should receive imported background");
    assert_eq!(
        attached.y_axis.as_slice().unwrap(),
        &[3.0_f64, 4.0_f64, 5.0_f64, 6.0_f64]
    );

    let bad_parsed = luracs_io::ParsedData {
        name: "BadBkg".into(),
        foreground: Some(luracs_domain::SpectrumData {
            y_axis: ndarray::Array1::zeros(16),
            channels: 16,
            total_counts: 0,
            live_time: 1.0_f64,
            real_time: None,
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        }),
        background: None,
        calibration: None,
        peaks: Vec::new(),
        peak_data: Vec::new(),
        instrument: None,
        remark: None,
        instrument_model: None,
        instrument_id: None,
        instrument_class_code: None,
    };
    assert!(apply_import_outcome(
        &mut ctx,
        ImportOutcome::SpectrumAsBackground(bad_parsed),
    ));
    assert!(
        ctx.io_mgr
            .drain_events()
            .iter()
            .any(|ev| matches!(ev, IoManagerEvent::Error { .. }))
    );

    env.run_mgr.shutdown();
    drop(std::fs::remove_dir_all(&env.dir));
}

fn make_test_env(tag: &str) -> TestEnv {
    let dir = std::env::temp_dir().join(format!("luracs_test_disp_{tag}_{}", std::process::id()));
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).unwrap();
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
    let spec_mgr = SpectrumManager::new(
        ColorScheme::default(),
        dir.clone(),
        Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../resources/nuclide_data"
        )),
    )
    .unwrap();
    let roi_mgr = RoiManager::new();
    let sg_mgr = SpectrogramManager::new();
    let noop = || -> SaveFn { Box::new(|_| Err("noop".into())) };
    let io_mgr = IoManager::new(&dir, dir.clone(), false, noop(), noop(), noop(), noop());
    let run_mgr = RunManager::from_settings(&settings.read_settings()).unwrap();
    let theme_mgr = ThemeManager::new(&dir, Some("dark-catppuccin"));

    TestEnv {
        dir,
        io_mgr,
        roi_mgr,
        run_mgr,
        settings,
        sg_mgr,
        spec_mgr,
        theme_mgr,
    }
}

fn seed_indexed_files(dir: &Path, io_mgr: &mut IoManager) {
    let ui_dir = dir.join("unique_instrument_library");
    let sp_dir = dir.join("spectrum_library");
    std::fs::create_dir_all(&ui_dir).unwrap();
    std::fs::create_dir_all(&sp_dir).unwrap();
    let mut tmp_spec = luracs_domain::Spectrum::new(4, "IdxSpec");
    tmp_spec.set_foreground(
        luracs_domain::SpectrumData {
            y_axis: ndarray::Array1::from_vec(vec![1.0_f64, 2.0_f64, 3.0_f64, 4.0_f64]),
            channels: 4,
            total_counts: 10,
            live_time: 1.0_f64,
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
    let mut unique = luracs_domain::UniqueInstrument::from_template(
        "IdxDet",
        &luracs_domain::GenericInstrument::default(),
    );
    unique.name = "IdxDet".to_owned();
    tmp_spec.set_instrument(unique);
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
}
