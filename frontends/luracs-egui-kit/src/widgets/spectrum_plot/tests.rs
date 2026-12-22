use std::path::Path;

use eframe::egui::{self, Color32};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use ndarray::Array1;

use super::curves::{collect_background_curves, collect_primary_curves};
use super::interaction::{render_toolbar, roi_bounds_from_view};
use super::math::{
    snap_peak_bounds, spectrum_norm_scale, sync_norm_drag_bound, visible_y_range,
};
use super::{
    BkgDisplayMode, PoissonBandParams, SpectrumPlotState, compute_poisson_uncertainty_band,
    compute_roi_peak_height, emit_hard_background_subtraction, norm_roi_options, plot_id_from,
    render, set_norm_roi, sync_norm_roi, with_alpha,
};
use crate::widgets::plot_bounds::{f64_to_u64_saturating, usize_to_f64};
use crate::widgets::spectrum_bkg_options::BkgOverlayOptions;
use luracs_core::settings::{PathOverrides, Paths, Settings};
use luracs_core::theme::ColorScheme;
use luracs_core::{AppCommand, ForegroundInput, NewRoi, RoiManager, SpectrumManager};
use luracs_domain::{RoiInteraction, Spectrum, SpectrumData};

struct PlotHarnessState {
    plot: SpectrumPlotState,
    rm: RoiManager,
    settings: Settings,
    sm: SpectrumManager,
}

struct ToolbarStabilityState {
    plot: SpectrumPlotState,
    sm: SpectrumManager,
    toolbar_height: f32,
}

fn assert_norm_roi_helpers() {
    let mut ps = SpectrumPlotState::new(None);
    ps.norm_roi = Some("deleted_tag".into());
    let mut rm = RoiManager::new();
    sync_norm_roi(&mut ps, &rm);
    assert_eq!(ps.norm_roi, None);

    let mut r_a = NewRoi::new(10.0_f64, 20.0_f64);
    r_a.alias = Some("ROI_A".into());
    r_a.owner_spectrum = Some("SpecA".into());
    drop(rm.add_roi(r_a));
    let mut r_b = NewRoi::new(30.0_f64, 40.0_f64);
    r_b.alias = Some("ROI_B".into());
    r_b.owner_spectrum = Some("SpecB".into());
    drop(rm.add_roi(r_b));
    let opts_a = norm_roi_options(Some("SpecA"), &rm);
    assert_eq!(opts_a.len(), 2_usize);
    assert_eq!(
        opts_a.get(1_usize).map(|entry| entry.1.as_str()),
        Some("Norm to ROI_A")
    );
}

fn assert_plot_mode_and_snap_helpers(harness: &Harness<'_, PlotHarnessState>, dir: &Path) {
    let lin_range = visible_y_range(&harness.state().plot, &harness.state().sm, None);
    assert!(lin_range.is_some());
    assert_ne!(plot_id_from("A"), plot_id_from("B"));
    assert_eq!(with_alpha(Color32::RED, 42_u8).a(), 42_u8);

    let mut wide = SpectrumPlotState::new(None);
    wide.x_range = (0.0_f64, 8192.0_f64);
    let (w_lo, w_hi) = roi_bounds_from_view(&wide);
    let expected_width = 0.30_f64 * 8192.0_f64;
    assert!(((w_hi - w_lo) - expected_width).abs() < 1e-9_f64);

    let mut snap_spec = Spectrum::new(201_usize, "Snap");
    let y_vals: Vec<f64> = (0_i32..201_i32)
        .map(|idx| {
            let dx = f64::from(idx) - 100.0_f64;
            1000.0_f64 * (-0.5_f64 * (dx / 3.0_f64).powi(2_i32)).exp()
        })
        .collect();
    snap_spec.set_foreground(
        SpectrumData {
            y_axis: Array1::from_vec(y_vals),
            channels: 201_usize,
            total_counts: 7500_u64,
            live_time: 10.0_f64,
            real_time: Some(10.0_f64),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        },
        None,
    );
    let (s_lo, s_hi) = snap_peak_bounds(&snap_spec, 103.0_f64).unwrap();
    assert!(s_lo < 100.0_f64 && s_hi > 100.0_f64);

    let mut sm_log_cps = SpectrumManager::new(
        ColorScheme::default(),
        dir.to_path_buf(),
        Path::new("/nonexistent"),
    )
    .unwrap();
    let mut low_cps = Spectrum::new(2_usize, "LowCps");
    low_cps.set_foreground(
        SpectrumData {
            y_axis: Array1::from_vec(vec![10.0_f64, 20.0_f64]),
            channels: 2_usize,
            total_counts: 30_u64,
            live_time: 100.0_f64,
            real_time: Some(100.0_f64),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        },
        None,
    );
    sm_log_cps
        .spectrum_registry
        .insert("LowCps".into(), low_cps);
    let mut ps_log_cps = SpectrumPlotState::new(None);
    ps_log_cps.log = true;
    ps_log_cps.cps = true;
    ps_log_cps.x_range = (0.0_f64, 2.0_f64);
    let (lo_lc, hi_lc) = visible_y_range(&ps_log_cps, &sm_log_cps, None).unwrap();
    assert!(lo_lc > 0.0_f64 && lo_lc < 0.2_f64 && hi_lc > 0.2_f64);
}

fn build_measured_test_spectrum(channels: usize) -> Spectrum {
    let bg_counts: Vec<f64> = (0_usize..channels)
        .map(|idx| 80.0_f64.mul_add((-usize_to_f64(idx) / 180.0_f64).exp(), 12.0_f64))
        .collect();
    let counts: Vec<f64> = (0_usize..channels)
        .map(|idx| {
            let x_val = usize_to_f64(idx);
            let peak =
                900.0_f64 * (-0.5_f64 * ((x_val - 110.0_f64) / 3.0_f64).powi(2_i32)).exp();
            bg_counts.get(idx).copied().unwrap_or(0.0_f64) + peak
        })
        .collect();
    let total: f64 = counts.iter().sum();
    let bg_total: f64 = bg_counts.iter().sum();
    let mut spec = Spectrum::new(channels, "Solo");
    spec.set_foreground(
        SpectrumData {
            y_axis: Array1::from_vec(counts),
            channels,
            total_counts: f64_to_u64_saturating(total.round()),
            live_time: 20.0_f64,
            real_time: Some(20.0_f64),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        },
        None,
    );
    spec.set_background(
        SpectrumData {
            y_axis: Array1::from_vec(bg_counts),
            channels,
            total_counts: f64_to_u64_saturating(bg_total.round()),
            live_time: 20.0_f64,
            real_time: Some(20.0_f64),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        },
        None,
    );
    spec
}

fn make_test_settings(dir: &Path) -> Settings {
    let paths = Paths::with_overrides(
        PathOverrides::default()
            .config(dir.join("cfg"))
            .appdata(dir.join("app"))
            .last_opened_dir(dir.to_path_buf()),
    )
    .unwrap();
    Settings::builder().paths(paths).build().unwrap()
}

#[test]
fn bkg_mode_is_slimmed_and_roi_norm_and_poisson_band_math_are_exact() {
    assert_eq!(
        BkgDisplayMode::ALL,
        [
            BkgDisplayMode::None,
            BkgDisplayMode::Overlay,
            BkgDisplayMode::Subtract,
        ]
    );

    let x_vals = [0.0_f64, 10.0_f64, 20.0_f64, 30.0_f64, 40.0_f64];
    let y_vals = [10.0_f64, 100.0_f64, 400.0_f64, 25.0_f64, 0.0_f64];
    assert_eq!(
        compute_roi_peak_height(&x_vals, &y_vals, (10.0_f64, 30.0_f64)),
        Some(400.0_f64)
    );
    assert_eq!(
        compute_roi_peak_height(&x_vals, &y_vals, (35.0_f64, 45.0_f64)),
        None
    );
    assert_eq!(
        compute_roi_peak_height(&x_vals, &y_vals, (100.0_f64, 200.0_f64)),
        None
    );

    // Counts mode: y ± 1σ = y ± sqrt(N)
    let (lo, hi) = compute_poisson_uncertainty_band(&PoissonBandParams {
        cps: false,
        fg_live_time: 10.0_f64,
        k_sigma: 1.0_f64,
        log_y: false,
        norm_scale: 1.0_f64,
        raw_fg: &y_vals,
        sub_bg: None,
        y: &y_vals,
    });
    assert!((lo.get(1_usize).copied().unwrap() - 90.0_f64).abs() < 1e-9_f64);
    assert!((hi.get(1_usize).copied().unwrap() - 110.0_f64).abs() < 1e-9_f64);
    assert!((lo.get(2_usize).copied().unwrap() - 380.0_f64).abs() < 1e-9_f64);
    assert!((hi.get(2_usize).copied().unwrap() - 420.0_f64).abs() < 1e-9_f64);

    // CPS mode: y = N/10, σ = sqrt(N)/10
    let y_cps: Vec<f64> = y_vals.iter().map(|val| val / 10.0_f64).collect();
    let (lo_c, hi_c) = compute_poisson_uncertainty_band(&PoissonBandParams {
        cps: true,
        fg_live_time: 10.0_f64,
        k_sigma: 2.0_f64,
        log_y: false,
        norm_scale: 1.0_f64,
        raw_fg: &y_vals,
        sub_bg: None,
        y: &y_cps,
    });
    assert!((lo_c.get(1_usize).copied().unwrap() - (10.0_f64 - 2.0_f64)).abs() < 1e-9_f64);
    assert!((hi_c.get(1_usize).copied().unwrap() - (10.0_f64 + 2.0_f64)).abs() < 1e-9_f64);

    // Measured Subtract + ROI normalization (peak_h = 40.0):
    // fg_counts = 400 (t=10 -> 40 cps), bg_counts = 900 (t=30 -> 30 cps), alpha = 0.5
    // sigma_sub = sqrt(400/100 + 0.25 * 900/900) = sqrt(4 + 0.25) = sqrt(4.25)
    let bg_counts = [0.0_f64, 100.0_f64, 900.0_f64, 0.0_f64, 0.0_f64];
    let norm_scale = 1.0_f64 / 40.0_f64;
    let y_sub_norm: Vec<f64> = y_cps
        .iter()
        .zip(bg_counts.iter())
        .map(|(&fg_val, &bg_val)| {
            0.5_f64.mul_add(-(bg_val / 30.0_f64), fg_val).max(0.0_f64) * norm_scale
        })
        .collect();
    let (lo_s, hi_s) = compute_poisson_uncertainty_band(&PoissonBandParams {
        cps: true,
        fg_live_time: 10.0_f64,
        k_sigma: 1.0_f64,
        log_y: false,
        norm_scale,
        raw_fg: &y_vals,
        sub_bg: Some((&bg_counts, 30.0_f64, 0.5_f64)),
        y: &y_sub_norm,
    });
    let expected_sigma = 4.25_f64.sqrt() * norm_scale;
    let sub_val_2 = y_sub_norm.get(2_usize).copied().unwrap();
    assert!(
        (hi_s.get(2_usize).copied().unwrap() - (sub_val_2 + expected_sigma)).abs() < 1e-9_f64
    );
    assert!(
        (lo_s.get(2_usize).copied().unwrap() - (sub_val_2 - expected_sigma)).abs() < 1e-9_f64
    );

    // Log Y mode clamps lower bound strictly positive
    let (lo_log, _) = compute_poisson_uncertainty_band(&PoissonBandParams {
        cps: false,
        fg_live_time: 1.0_f64,
        k_sigma: 3.0_f64,
        log_y: true,
        norm_scale: 1.0_f64,
        raw_fg: &[1.0_f64, 0.0_f64],
        sub_bg: None,
        y: &[1.0_f64, 0.0_f64],
    });
    assert!(lo_log.first().copied().unwrap_or(0.0_f64) > 0.0_f64);
    assert!(lo_log.get(1_usize).copied().unwrap_or(0.0_f64) > 0.0_f64);

    assert_norm_roi_helpers();
}

#[test]
fn dragging_norm_roi_freezes_norm_scale_until_release() {
    let mut rm = RoiManager::new();
    let tag = rm.add_roi(NewRoi::new(100.0_f64, 120.0_f64));
    let x_vals: Vec<f64> = (0_i32..300_i32).map(f64::from).collect();
    let mut y_vals = vec![1.0_f64; 300_usize];
    if let Some(cell) = y_vals.get_mut(110_usize) {
        *cell = 500.0_f64;
    }
    if let Some(cell) = y_vals.get_mut(210_usize) {
        *cell = 50.0_f64;
    }

    let mut ps = SpectrumPlotState::new(None);
    let sm = SpectrumManager::new(
        ColorScheme::default(),
        Path::new("/nonexistent").to_path_buf(),
        Path::new("/nonexistent"),
    )
    .unwrap();
    set_norm_roi(&mut ps, &sm, &rm, Some(tag.clone()));
    assert_eq!(ps.norm_roi.as_deref(), Some(tag.as_str()));

    // Before drag: normalized to peak height 500 -> scale = 1/500
    let scale_before = spectrum_norm_scale(&ps, Some(&rm), &x_vals, &y_vals);
    assert!((scale_before - 1.0_f64 / 500.0_f64).abs() < 1e-12_f64);

    // Start dragging the normed ROI to a low-count region (200..220)
    ps.roi_view.interaction = RoiInteraction::DraggingRegion {
        tag: tag.clone(),
        grab_x: 110.0_f64,
        initial_bound: (100.0_f64, 120.0_f64),
    };
    rm.set_roi_bound_raw(&tag, (200.0_f64, 220.0_f64));
    sync_norm_drag_bound(&mut ps, &rm);

    // Mid-drag: scale stays frozen at pre-drag 1/500 instead of jumping 10x to 1/50
    let scale_mid = spectrum_norm_scale(&ps, Some(&rm), &x_vals, &y_vals);
    assert!((scale_mid - 1.0_f64 / 500.0_f64).abs() < 1e-12_f64);

    // Release drag: interaction returns to Idle -> scale updates to new peak height 50
    ps.roi_view.interaction = RoiInteraction::Idle;
    sync_norm_drag_bound(&mut ps, &rm);
    let scale_after = spectrum_norm_scale(&ps, Some(&rm), &x_vals, &y_vals);
    assert!((scale_after - 1.0_f64 / 50.0_f64).abs() < 1e-12_f64);
}

fn setup_cal_spec_manager(dir: &Path) -> SpectrumManager {
    let mut sm = SpectrumManager::new(
        ColorScheme::default(),
        dir.to_path_buf(),
        Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../resources/nuclide_data"
        )),
    )
    .unwrap();
    sm.create_spectrum("CalSpec", 128_usize, None, false)
        .unwrap();
    let y_arr: Array1<f64> = (0_i32..128_i32)
        .map(|idx| {
            let delta = f64::from(idx) - 66.0_f64;
            500.0_f64.mul_add((-0.5_f64 * delta * delta / 4.0_f64).exp(), 10.0_f64)
        })
        .collect();
    sm.set_foreground_spectrum(
        "CalSpec",
        ForegroundInput::Raw(SpectrumData {
            y_axis: y_arr,
            channels: 128_usize,
            total_counts: 5000_u64,
            live_time: 10.0_f64,
            real_time: Some(10.0_f64),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        }),
    )
    .unwrap();
    sm.spectrum_registry
        .get_mut("CalSpec")
        .unwrap()
        .apply_calibration(vec![10.0_f64, 0.0_f64]);
    sm
}

#[test]
fn kittest_spectrum_plot_toolbar_and_helpers() {
    let dir = std::env::temp_dir().join("luracs_spectrum_plot_test");
    drop(std::fs::create_dir_all(&dir));
    let mut settings = make_test_settings(&dir);
    settings.plotting.brush = true;
    settings.temp.spectrum_view_emission_lines_to_cursor = true;

    let sm = setup_cal_spec_manager(&dir);

    let mut plot = SpectrumPlotState::new(None);
    plot.x_range = (0.0_f64, 1280.0_f64);
    plot.cursor_x = 661.7_f64;

    let mut harness = Harness::builder()
        .with_context_setup(crate::install_craft_runtime)
        .with_size(egui::vec2(960.0_f32, 480.0_f32))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut PlotHarnessState| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                let mut cmds = Vec::new();
                render(ui, &mut st.plot, &st.sm, &st.rm, &st.settings, &mut cmds);
                for cmd in cmds {
                    if let AppCommand::AddAndFitRoi(roi) = cmd {
                        let tag = st.rm.add_roi(*roi);
                        st.rm
                            .on_roi_change(&mut st.sm.spectrum_registry, &tag, true, true);
                    }
                }
            },
            PlotHarnessState {
                plot,
                rm: RoiManager::new(),
                settings,
                sm,
            },
        );
    harness.run();

    // Toggle y-axis lock, Log, CPS, Cursor, Add ROI
    harness.get_by_label("Unlock y-axis").click();
    harness.run();
    assert!(!harness.state().plot.is_y_axis_locked());

    harness.get_by_label("Lock y-axis").click();
    harness.run();
    assert!(harness.state().plot.is_y_axis_locked());

    harness.get_by_label("Log").click();
    harness.run();
    assert!(harness.state().plot.log);
    let (log_curves, _) = collect_primary_curves(
        &harness.state().plot,
        &harness.state().sm,
        &harness.state().rm,
        &harness.state().settings,
    );
    assert!(log_curves.iter().all(|curve| curve.fill.is_some()));

    harness.get_by_label("CPS").click();
    harness.run();
    assert!(harness.state().plot.cps);

    harness.get_by_label("Cursor").click();
    harness.run();
    assert!(harness.state().plot.is_cursor_enabled());

    harness.get_by_label("Add ROI").click();
    harness.run();
    assert_eq!(harness.state().rm.registry().len(), 1_usize);

    harness.get_by_label("Reset Zoom").click();
    harness.run();

    assert_plot_mode_and_snap_helpers(&harness, &dir);
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn measured_bkg_overlay_subtract_roi_norm_and_uncertainty_band_collect_curves() {
    let dir = std::env::temp_dir().join(format!(
        "luracs_spectrum_measured_modes_{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).unwrap();
    let settings = make_test_settings(&dir);
    let mut sm = SpectrumManager::new(
        ColorScheme::default(),
        dir.clone(),
        Path::new("/nonexistent"),
    )
    .unwrap();
    let mut rm = RoiManager::new();

    let n_ch = 256_usize;
    let spec = build_measured_test_spectrum(n_ch);
    sm.spectrum_registry.insert("Solo".into(), spec);

    let mut roi = NewRoi::new(100.0_f64, 120.0_f64);
    roi.alias = Some("ROI_1".into());
    let roi_tag = rm.add_roi(roi);

    let tokens = crate::theme_egui::tokens_from_ctx(&egui::Context::default());
    let mut ps = SpectrumPlotState::new(None);
    ps.x_range = (0.0_f64, usize_to_f64(n_ch));
    ps.cps = true;

    // Measured Overlay + envelopes
    ps.bkg_mode = BkgDisplayMode::Overlay;
    ps.bkg_options.uncertainty_sigma = Some(1.0_f64);
    ps.bkg_options.show_currie_lc = true;
    ps.bkg_options.highlight_net_excess = true;
    let (bgs, dashed) = collect_background_curves(&ps, &sm, &rm, &settings, &tokens);
    let (prims_overlay, bands_overlay) = collect_primary_curves(&ps, &sm, &rm, &settings);
    assert_eq!(bgs.len(), 2_usize, "baseline + FG>BG highlight");
    assert_eq!(dashed.len(), 3_usize, "±1σ upper/lower + Currie L_C");
    assert_eq!(prims_overlay.len(), 1_usize);
    assert!(bands_overlay.is_empty());

    // Measured Subtract + ROI normalization + Poisson uncertainty band
    ps.bkg_options = BkgOverlayOptions::default();
    ps.bkg_mode = BkgDisplayMode::Subtract;
    ps.norm_roi = Some(roi_tag);
    ps.set_show_uncertainty_band(true);
    let (prims_sub, bands_sub) = collect_primary_curves(&ps, &sm, &rm, &settings);
    assert_eq!(prims_sub.len(), 1_usize);
    assert_eq!(bands_sub.len(), 1_usize);
    let norm_peak = prims_sub
        .first()
        .and_then(|curve| curve.y_vals.get(110_usize))
        .copied()
        .unwrap();
    assert!(
        (norm_peak - 1.0_f64).abs() < 1e-6_f64,
        "ROI peak should normalize to 1.0, got {norm_peak}"
    );
    let band = bands_sub.first().unwrap();
    assert!(band.upper.get(110_usize).copied().unwrap() > 1.0_f64);
    assert!(band.lower.get(110_usize).copied().unwrap() < 1.0_f64);
    assert!(visible_y_range(&ps, &sm, Some(&rm)).is_some());

    // Hard background subtraction emits CreateSpectrum + UpdateForeground for bkgsub_Solo
    let mut cmds = Vec::new();
    emit_hard_background_subtraction(&ps, &sm, "Solo", &mut cmds);
    assert_eq!(cmds.len(), 2_usize);
    assert!(matches!(
        cmds.first(),
        Some(AppCommand::CreateSpectrum { name, .. }) if name == "bkgsub_Solo"
    ));

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn measured_subtract_with_zero_bg_live_time_skips_spectrum_instead_of_exploding_band() {
    let dir = std::env::temp_dir().join(format!("luracs_zero_bg_lt_{}", std::process::id()));
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).unwrap();
    let settings = make_test_settings(&dir);
    let mut sm = SpectrumManager::new(
        ColorScheme::default(),
        dir.clone(),
        Path::new("/nonexistent"),
    )
    .unwrap();
    let rm = RoiManager::new();

    let n_ch = 64_usize;
    let mut spec = Spectrum::new(n_ch, "ZeroBgLt");
    spec.set_foreground(
        SpectrumData {
            y_axis: Array1::from_elem(n_ch, 100.0_f64),
            channels: n_ch,
            total_counts: 6400_u64,
            live_time: 10.0_f64,
            real_time: Some(10.0_f64),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        },
        None,
    );
    spec.set_background(
        SpectrumData {
            y_axis: Array1::from_elem(n_ch, 50.0_f64),
            channels: n_ch,
            total_counts: 3200_u64,
            live_time: 0.0_f64,
            real_time: Some(0.0_f64),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        },
        None,
    );
    sm.spectrum_registry.insert("ZeroBgLt".into(), spec);

    let mut ps = SpectrumPlotState::new(None);
    ps.bkg_mode = BkgDisplayMode::Subtract;
    ps.cps = true;
    ps.set_show_uncertainty_band(true);
    let (prims, bands) = collect_primary_curves(&ps, &sm, &rm, &settings);
    assert!(
        prims.is_empty() && bands.is_empty(),
        "zero live-time background must be skipped under Measured Subtract rather than falling back or exploding band"
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn spectrum_plot_toolbar_disabled_cps_ignores_clicks_and_keeps_stable_height() {
    let dir = std::env::temp_dir().join(format!(
        "luracs_spectrum_toolbar_stability_{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).unwrap();
    let sm = SpectrumManager::new(
        ColorScheme::default(),
        dir.clone(),
        Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../resources/nuclide_data"
        )),
    )
    .unwrap();

    let mut plot = SpectrumPlotState::new(None);
    plot.bkg_mode = BkgDisplayMode::Overlay;
    plot.cps = true;

    let mut harness = Harness::builder()
        .with_context_setup(crate::install_craft_runtime)
        .with_size(egui::vec2(1024.0_f32, 240.0_f32))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut ToolbarStabilityState| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let start_y = ui.cursor().top();
                    let mut cmds = Vec::new();
                    let rm = RoiManager::new();
                    render_toolbar(&mut st.plot, &st.sm, &rm, ui, &mut cmds);
                    st.toolbar_height = ui.cursor().top() - start_y;
                });
            },
            ToolbarStabilityState {
                plot,
                sm,
                toolbar_height: 0.0_f32,
            },
        );

    harness.run();
    let h_before = harness.state().toolbar_height;
    assert!(h_before > 0.0_f32, "toolbar must have positive height");

    // CPS toggle is disabled while Overlay background mode is active.
    assert!(
        harness.get_by_label("CPS").accesskit_node().is_disabled(),
        "CPS toggle must be disabled when background overlay is active"
    );
    let cps_center = harness.get_by_label("CPS").rect().center();
    harness.event(egui::Event::PointerMoved(cps_center));
    harness.event(egui::Event::PointerButton {
        pos: cps_center,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    harness.event(egui::Event::PointerButton {
        pos: cps_center,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    harness.run();
    assert!(
        harness.state().plot.cps,
        "disabled CPS button must ignore clicks"
    );

    // Toggling Log and Cursor between Ghost and Soft Accent must not shift toolbar height.
    harness.get_by_label("Log").click();
    harness.get_by_label("Cursor").click();
    harness.run();
    let h_after = harness.state().toolbar_height;
    assert!(
        (h_before - h_after).abs() < 1.0_f32,
        "toolbar height must stay stable across toggle states: before={h_before}, after={h_after}"
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn visible_y_range_linear_anchors_at_zero_without_negative_padding() {
    let mut sm = SpectrumManager::new(
        ColorScheme::default(),
        Path::new("/nonexistent").to_path_buf(),
        Path::new("/nonexistent"),
    )
    .unwrap();
    let mut spec = Spectrum::new(3_usize, "Hist");
    spec.set_foreground(
        SpectrumData {
            y_axis: Array1::from_vec(vec![0.0_f64, 50.0_f64, 100.0_f64]),
            channels: 3_usize,
            total_counts: 150_u64,
            live_time: 10.0_f64,
            real_time: Some(10.0_f64),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        },
        None,
    );
    sm.spectrum_registry.insert("Hist".into(), spec);

    let mut ps = SpectrumPlotState::new(None);
    ps.log = false;
    ps.cps = false;
    ps.x_range = (0.0_f64, 3.0_f64);

    let (lo, hi) = visible_y_range(&ps, &sm, None).unwrap();
    assert!((lo - 0.0_f64).abs() < f64::EPSILON);
    assert!(
        (hi - 115.0_f64).abs() < 1e-12_f64,
        "expected +15% headroom (115.0), got {hi}"
    );
}
