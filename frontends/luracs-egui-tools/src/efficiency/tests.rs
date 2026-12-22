use std::f64::consts::PI;
use std::path::{Path, PathBuf};

use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use iridium::kinetics::{decay_activity_uncertain, integrated_decays_uncertain};
use iridium::{ActivityUnit, TimeUnit, Uncertain};
use luracs_core::theme::ColorScheme;
use luracs_core::{ForegroundInput, IoManager, SpectrumManager};
use luracs_domain::{Emission, Roi, SpectrumData, dimensionless};
use luracs_numerics::{BkgType, Fit, FitType, Quantity};
use ndarray::Array1;

use super::EfficiencyWindow;
use super::model::{EfficiencySource, SourceUiDraft, format_timedelta_hms, parse_datetime_local};
use super::physics::{compute_point_efficiency, compute_solid_angle};

struct EfficiencyTestState {
    closed: bool,
    io: IoManager,
    sm: SpectrumManager,
    win: EfficiencyWindow,
}

fn make_nuclide_roi(tag: &str, alias: &str, energy_kev: f64, counts: f64) -> Roi {
    let q_e = Quantity::new(energy_kev, 0.5, dimensionless());
    let q_i = Quantity::new(85.0, 1.0, dimensionless());
    let em = Emission {
        parent_nuclide: Some("Cs-137".parse().unwrap()),
        energy_kev: Some(q_e),
        intensity_percent: Some(q_i),
        r#type: None,
    };
    let fit = Fit {
        region_lower: None,
        region_upper: None,
        lower: energy_kev - 10.0,
        upper: energy_kev + 10.0,
        peak: luracs_core::PeakShape::Gaussian {
            amplitude: 100.0_f64,
            amplitude_err: 5.0_f64,
            center: energy_kev,
            center_err: 0.1_f64,
            sigma: 4.0_f64,
            sigma_err: 0.2_f64,
        },
        continuum: luracs_core::ContinuumShape::None,
        quality: luracs_core::FitQuality::default(),
        bkg_est_channels: 3,
        gross_counts: counts,
        bkg_counts: 0.0,
        n: counts,
        peak_area: counts,
        g_err: counts.sqrt(),
        b_err: 0.0,
        n_err: counts.sqrt(),
        peak_area_err: counts.sqrt(),
    };
    Roi {
        tag: tag.to_owned(),
        alias: alias.to_owned(),
        spectrum: "spec_a".to_owned(),
        roi_bound: (0.0, 10.0),
        region_bound: (0.0, 10.0),
        fit_type: FitType::Gaussian,
        bkg_type: BkgType::Linear,
        bkg_est_channels: 3,
        fit: Some(fit),
        roi_counts: counts,
        live_time: 100.0,
        emission: Some(em),
        meta: serde_json::Map::new(),
        merge: false,
        movable: true,
        weighting: luracs_core::RoiWeighting::PoissonSigma,
        owner_spectrum: None,
    }
}

fn make_spectrum_manager_with_peaks() -> SpectrumManager {
    let dir = std::env::temp_dir().join("luracs_eff_win_sm");
    drop(std::fs::create_dir_all(&dir));
    let mut sm = SpectrumManager::new(
        ColorScheme::default(),
        dir,
        Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../resources/nuclide_data"
        )),
    )
    .unwrap();
    let t0 = parse_datetime_local("2026-01-01 12:00:00").unwrap();
    let t1 = parse_datetime_local("2026-01-01 12:02:00").unwrap();
    sm.create_spectrum("spec_a", 128, None, false).unwrap();
    sm.set_foreground_spectrum(
        "spec_a",
        ForegroundInput::Raw(SpectrumData {
            y_axis: Array1::from_vec(vec![10.0_f64; 128]),
            channels: 128,
            total_counts: 1280,
            live_time: 100.0,
            real_time: Some(120.0_f64),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: Some(t0),
            end_date: Some(t1),
            spectrum_name: None,
            instrument: None,
        }),
    )
    .unwrap();
    let rois: Vec<Roi> = [
        (122.0_f64, 5000.0_f64),
        (344.0_f64, 3200.0_f64),
        (661.7_f64, 1800.0_f64),
        (1173.2_f64, 950.0_f64),
    ]
    .iter()
    .enumerate()
    .map(|(idx, (energy, counts))| {
        make_nuclide_roi(
            &format!("roi_{idx}"),
            &format!("Peak {idx}"),
            *energy,
            *counts,
        )
    })
    .collect();
    if let Some(spec) = sm.spectrum_registry.get_mut("spec_a") {
        for roi in rois {
            spec.set_roi(roi);
        }
    }
    sm
}

fn verify_assign_and_json_roundtrip(harness: &mut Harness<'_, EfficiencyTestState>) {
    harness
        .get_by_label("Assign to Selected Instrument")
        .click();
    harness.run();
    assert!(
        harness
            .state()
            .win
            .status_msg
            .contains("Assigned efficiency curve to")
    );
    harness.get_by_label("Assign to Instrument Model").click();
    harness.run();
    assert!(
        harness
            .state()
            .win
            .status_msg
            .contains("Assigned efficiency curve to")
    );

    let tmp = std::env::temp_dir().join("luracs_eff_win_test.json");
    drop(std::fs::remove_file(&tmp));
    harness
        .state_mut()
        .win
        .export_slot
        .set_ready_for_test(Some(tmp.clone()));
    harness.run();
    assert!(harness.state().win.status_msg.contains("Saved"));

    harness
        .state_mut()
        .win
        .import_slot
        .set_ready_for_test(Some(tmp.clone()));
    harness.run();
    assert!(harness.state().win.status_msg.contains("Loaded 1 source"));
    assert_eq!(harness.state().win.sources.len(), 2);
    drop(std::fs::remove_file(&tmp));

    harness.get_by_label("Close").click();
    harness.run();
    assert!(harness.state().closed);
}

#[test]
fn decay_and_efficiency_math_matches_python() {
    let a_half =
        decay_activity_uncertain(Uncertain::new(1000.0_f64, 50.0_f64), 100.0_f64, 100.0_f64);
    assert!((a_half.value - 500.0_f64).abs() < 1e-6_f64);
    let a_stable =
        decay_activity_uncertain(Uncertain::new(1000.0_f64, 50.0_f64), 0.0_f64, 100.0_f64);
    assert_eq!(
        (a_stable.value, a_stable.uncertainty),
        (1000.0_f64, Some(50.0_f64))
    );

    let decays =
        integrated_decays_uncertain(Uncertain::new(1000.0_f64, 10.0_f64), 100.0_f64, 100.0_f64);
    let expected = 1000.0_f64 * (100.0_f64 / std::f64::consts::LN_2) * 0.5_f64;
    assert!((decays.value - expected).abs() < 1e-6_f64);
    let decays_zero =
        integrated_decays_uncertain(Uncertain::new(1000.0_f64, 10.0_f64), 100.0_f64, 0.0_f64);
    assert_eq!(
        (decays_zero.value, decays_zero.uncertainty),
        (0.0_f64, Some(0.0_f64))
    );
    let decays_neg =
        integrated_decays_uncertain(Uncertain::new(1000.0_f64, 10.0_f64), -1.0_f64, 5.0_f64);
    assert_eq!(
        (decays_neg.value, decays_neg.uncertainty),
        (5000.0_f64, Some(50.0_f64))
    );

    assert_eq!(
        compute_solid_angle(1.0, 0.1, 0.0_f64, 0.1),
        (0.0_f64, 0.0_f64)
    );
    let (om, om_u) = compute_solid_angle(4.0 * PI * 100.0, 0.0, 10.0, 0.0);
    assert!((om - 1.0).abs() < 1e-9_f64);
    assert!(om_u.abs() < 1e-9_f64);

    let t0 = parse_datetime_local("2026-01-01 12:00:00").unwrap();
    let t1 = parse_datetime_local("2026-01-01 12:01:40").unwrap(); // 100s
    let src = EfficiencySource {
        name: "Source 0".into(),
        half_life_s: 1e12,
        ref_activity_bq: 1000.0,
        ref_activity_uncert_bq: 10.0,
        calibration_time: t0.clone(),
        measurement_start: t0.clone(),
        measurement_end: t1,
        distance_cm: 10.0,
        distance_uncert_cm: 0.0,
        measurement_decay_compensate: false,
        ..EfficiencySource::default()
    };
    // solid_angle = 1.0, A = 1000 Bq, yield = 1.0, cps = 50 -> eff = 50 / 1000 = 0.05
    let (eff, unc) =
        compute_point_efficiency(&src, 4.0 * PI * 100.0, 0.0, 50.0, 5.0, 1.0, 0.0).unwrap();
    assert!((eff - 0.05).abs() < 1e-9_f64);
    assert!(unc > 0.0_f64);

    // Validation errors match Python's ValueError checks
    drop(compute_point_efficiency(&src, 1.0, 0.0, 50.0, 5.0, 0.0, 0.0).unwrap_err());
    let zero_dur = EfficiencySource {
        measurement_end: t0,
        ..src.clone()
    };
    drop(
        compute_point_efficiency(&zero_dur, 4.0 * PI * 100.0, 0.0, 50.0, 5.0, 1.0, 0.0).unwrap_err(),
    );

    let mut manual_src = EfficiencySource {
        measurement_decay_compensate: true,
        manual_solid_angle: true,
        solid_angle: 0.0,
        ..src
    };
    drop(compute_point_efficiency(&manual_src, 1.0, 0.0, 50.0, 5.0, 1.0, 0.0).unwrap_err());
    manual_src.solid_angle = 0.05_f64;
    manual_src.solid_angle_uncert = 0.001_f64;
    let (eff_m, _) =
        compute_point_efficiency(&manual_src, 1.0, 0.0, 50.0, 5.0, 1.0, 0.0).unwrap();
    assert!((eff_m - 1.0).abs() < 1e-4_f64);
}

#[test]
fn efficiency_source_form_fits_horizontally_at_default_size() {
    let mut win = EfficiencyWindow::new(None);
    win.open();
    let sm = make_spectrum_manager_with_peaks();
    let noop = || -> luracs_core::SaveFn { Box::new(|_| Err("noop".into())) };
    let io = IoManager::new(
        Path::new("."),
        PathBuf::from("."),
        false,
        noop(),
        noop(),
        noop(),
        noop(),
    );

    let width = 1120.0_f32;
    let height = 760.0_f32;
    let mut harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(width, height))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, (win, sm, io): &mut (EfficiencyWindow, SpectrumManager, IoManager)| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                win.render_contents(ui, sm, io, true);
            },
            (win, sm, io),
        );
    harness.run();

    // Column 4 labels and controls must fit inside [1120, 760].
    for label in ["Measurement End:", "Activity End:"] {
        let rect = harness.get_by_label(label).rect();
        assert!(
            rect.min.x >= 0.0 && rect.max.x <= width + 1.0,
            "Label '{label}' overflowed horizontally at width {width}: rect={rect:?}"
        );
    }

    // Every text input (including Measurement End and Activity End) in the form
    // must stay within the viewport width.
    let text_inputs: Vec<_> = harness
        .query_all_by_role(egui::accesskit::Role::TextInput)
        .collect();
    assert!(
        !text_inputs.is_empty(),
        "expected source form TextInput controls to be present"
    );
    for node in &text_inputs {
        let rect = node.rect();
        assert!(
            rect.min.x >= 0.0 && rect.max.x <= width + 1.0,
            "TextInput overflowed horizontally at width {width}: rect={rect:?}"
        );
    }
    // Check `± sr` NumberField fits horizontally.
    let sr_nodes: Vec<_> = harness
        .query_all_by_role(egui::accesskit::Role::SpinButton)
        .filter(|node| {
            let ak = node.accesskit_node();
            let matches = |text: String| text.contains("± ") && text.contains(" sr");
            ak.label().is_some_and(matches) || ak.value().is_some_and(matches)
        })
        .collect();
    assert!(
        !sr_nodes.is_empty(),
        "expected at least one `± sr` NumberField node to be matched"
    );
    for node in &sr_nodes {
        let rect = node.rect();
        assert!(
            rect.min.x >= 0.0 && rect.max.x <= width + 1.0,
            "± sr control overflowed horizontally at width {width}: rect={rect:?}"
        );
    }

    // Remove the auto-created source so selected_source becomes None -> Remove Source must be disabled.
    harness.get_by_label("Remove Source").click();
    harness.run();
    assert!(harness.state().0.selected_source.is_none());
    let remove_btn = harness.get_by_label("Remove Source");
    assert!(
        remove_btn.accesskit_node().is_disabled(),
        "Remove Source must be disabled when selected_source is None"
    );
}

#[test]
fn kittest_auto_assign_sources_calculate_and_assign() {
    let mut win = EfficiencyWindow::new(None);
    win.open();
    let sm = make_spectrum_manager_with_peaks();
    let noop = || -> luracs_core::SaveFn { Box::new(|_| Err("noop".into())) };
    let io = IoManager::new(
        Path::new("."),
        PathBuf::from("."),
        false,
        noop(),
        noop(),
        noop(),
        noop(),
    );
    let mut harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(1120.0, 760.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, state: &mut EfficiencyTestState| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                if !state.closed && state.win.render_contents(ui, &state.sm, &state.io, true) {
                    state.closed = true;
                }
            },
            EfficiencyTestState {
                closed: false,
                io,
                sm,
                win,
            },
        );
    harness.run();

    // On open, auto_assign_sources created Source 0 for Cs-137 in spec_a,
    // populated timestamps from spec_a, and auto-checked all 4 fitted+emission peaks!
    assert_eq!(harness.state().win.sources.len(), 1);
    assert_eq!(harness.state().win.selected_peaks.len(), 4);
    assert_eq!(harness.state().win.peak_sources.len(), 4);

    // Add and remove a source via UI buttons.
    harness.get_by_label("Add Source").click();
    harness.run();
    assert_eq!(harness.state().win.sources.len(), 2);
    assert_eq!(harness.state().win.selected_source, Some(1));

    harness.get_by_label("Remove Source").click();
    harness.run();
    assert_eq!(harness.state().win.sources.len(), 1);
    assert_eq!(harness.state().win.selected_source, Some(0));

    // Try assigning before fit.
    harness
        .get_by_label("Assign to Selected Instrument")
        .click();
    harness.run();
    assert_eq!(
        harness.state().win.status_msg,
        "Calculate a valid 4-parameter fit first."
    );

    // Configure activity + distance on auto-assigned Source 0 and calculate -> 4-param fit runs.
    let t0 = parse_datetime_local("2026-01-01 12:00:00").unwrap();
    let t1 = parse_datetime_local("2026-01-01 12:02:00").unwrap();
    {
        let src = harness.state_mut().win.sources.first_mut().unwrap();
        src.ref_activity_bq = 3.7e7_f64;
        src.ref_activity_uncert_bq = 1.85e6_f64;
        src.distance_cm = 10.0_f64;
        src.distance_uncert_cm = 0.2_f64;
        src.calibration_time = t0.clone();
        src.measurement_start = t0;
        src.measurement_end = t1;
    }
    harness.state_mut().win.draft = harness
        .state()
        .win
        .sources
        .first()
        .map(SourceUiDraft::from_source);

    harness.get_by_label("Calculate").click();
    harness.run();
    assert_eq!(
        harness.state().win.energies.len(),
        4,
        "status: {}",
        harness.state().win.status_msg
    );
    assert_eq!(
        harness.state().win.fit_params.len(),
        4,
        "status: {}",
        harness.state().win.status_msg
    );
    assert!(harness.state().win.status_msg.contains("Fitted 4 points"));

    verify_assign_and_json_roundtrip(&mut harness);
}

#[test]
fn source_json_roundtrip_and_python_naive_iso() {
    let src = EfficiencySource {
        name: "Source 0".into(),
        nuclide: "Cs137".into(),
        ..EfficiencySource::default()
    };
    let json = serde_json::to_string(&vec![src.clone()]).unwrap();
    let back: Vec<EfficiencySource> = serde_json::from_str(&json).unwrap();
    assert_eq!(back.len(), 1);
    let item = back.first().unwrap();
    assert_eq!(item.name, src.name);
    assert_eq!(item.nuclide, src.nuclide);
    assert_eq!(item.display_label(), "Source 0 - [Cs137]");

    // Python `datetime.isoformat()` produces naive ISO strings without timezone
    let py_json = r#"[{
        "name": "Source 0",
        "nuclide": "Other",
        "spectrum": "None",
        "half_life_s": 1000.0,
        "ref_activity_Bq": 37000.0,
        "ref_activity_uncert_Bq": 500.0,
        "calibration_time": "2026-01-01T12:00:00",
        "measurement_start": "2026-01-02T12:00:00.500000",
        "measurement_end": "2026-01-02T13:00:00",
        "distance_cm": 10.0,
        "distance_uncert_cm": 0.2,
        "solid_angle": 0.001,
        "solid_angle_uncert": 0.0001,
        "measurement_decay_compensate": true,
        "manual_solid_angle": false
    }]"#;
    let parsed: Vec<EfficiencySource> = serde_json::from_str(py_json).unwrap();
    assert_eq!(parsed.len(), 1);
    let py_item = parsed.first().unwrap();
    assert_eq!(py_item.display_label(), "Source 0");
    assert!((py_item.ref_activity_bq - 37000.0_f64).abs() < 1e-9_f64);
}

#[test]
fn timedelta_and_datetime_formatting() {
    assert_eq!(format_timedelta_hms(120), "0:02:00");
    assert_eq!(format_timedelta_hms(90_061), "1 day, 1:01:01");
    assert_eq!(format_timedelta_hms(-65), "-0:01:05");

    assert!(parse_datetime_local("2025-01-01T12:00:00Z").is_some());
    assert!(parse_datetime_local("2025-01-01T12:00:00.123456").is_some());
    assert!(parse_datetime_local("2025-01-01 12:00:00").is_some());
    assert!(parse_datetime_local("invalid").is_none());
}

#[test]
fn unit_conversions_and_scaling() {
    assert_eq!(TimeUnit::ALL.len(), 7);
    assert_eq!(TimeUnit::Min.symbol(), "min");
    assert!((TimeUnit::H.seconds() - 3600.0).abs() < 1e-9_f64);
    assert_eq!(ActivityUnit::ALL.len(), 11);
    assert_eq!(ActivityUnit::KBq.symbol(), "kBq");
    assert!((ActivityUnit::Ci.bq_factor() - 3.7e10).abs() < 1e-6_f64);

    assert_eq!(TimeUnit::scale(0.0_f64), (0.0_f64, TimeUnit::S));
    assert_eq!(TimeUnit::scale(120.0_f64), (2.0_f64, TimeUnit::Min));
    assert_eq!(TimeUnit::scale(1e-7).1, TimeUnit::Us);

    let (s0, u0) = ActivityUnit::scale_si_uncertain(Uncertain::new(0.0_f64, 0.0_f64));
    assert_eq!(
        (s0.value, s0.uncertainty, u0),
        (0.0_f64, Some(0.0_f64), ActivityUnit::Bq)
    );
    let (s1, u1) = ActivityUnit::scale_si_uncertain(Uncertain::new(2_000.0_f64, 100.0_f64));
    assert_eq!(
        (s1.value, s1.uncertainty, u1),
        (2.0_f64, Some(0.1_f64), ActivityUnit::KBq)
    );
    let (s2, u2) = ActivityUnit::scale_si_uncertain(Uncertain::new(0.5_f64, 0.05_f64));
    assert_eq!(
        (s2.value, s2.uncertainty, u2),
        (0.5_f64, Some(0.05_f64), ActivityUnit::Bq)
    );
}
