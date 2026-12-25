use std::path::Path;

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable as _;
use iridium::DataSource;
use luracs_core::settings::{PathOverrides, Paths};
use luracs_core::theme::ColorScheme;
use luracs_core::{ForegroundInput, NewRoi};
use luracs_domain::{Spectrum, SpectrumData};
use luracs_numerics::PeakSearchDiagnostics;
use ndarray::Array1;

use super::peak_search::{build_search_input, f64_to_u16_clamped, snap_odd_window};
use super::*;

type IsotopicsHarnessState = (
    IsotopicsTab,
    SpectrumManager,
    luracs_core::RoiManager,
    Settings,
    Option<String>,
);

#[test]
fn build_search_input_count_space_bkg_sub() {
    // fg_lt / bg_lt = 2 → y = fg - 2·bg, var = fg + 4·bg.
    let spec = spectrum_with(
        (vec![100.0_f64, 50.0_f64, 10.0_f64], 20.0_f64),
        Some((vec![10.0_f64, 5.0_f64, 8.0_f64], 10.0_f64)),
    );
    let (y_net, var) = build_search_input(&spec, true);
    assert_eq!(y_net, vec![80.0_f64, 40.0_f64, -6.0_f64]);
    assert_eq!(var, Some(vec![140.0_f64, 70.0_f64, 42.0_f64]));

    // Not background-subtracting: raw foreground counts, no variance.
    let (y_raw, var_raw) = build_search_input(&spec, false);
    assert_eq!(y_raw, vec![100.0_f64, 50.0_f64, 10.0_f64]);
    assert!(var_raw.is_none());
}

#[test]
fn build_search_input_missing_or_bad_background_falls_back() {
    let spec_no_bg = spectrum_with((vec![3.0_f64, 4.0_f64], 5.0_f64), None);
    let (y_vals, var) = build_search_input(&spec_no_bg, true);
    assert_eq!(y_vals, vec![3.0_f64, 4.0_f64]);
    assert!(var.is_none());

    // Zero background live time cannot be scaled.
    let spec_zero_lt = spectrum_with(
        (vec![3.0_f64, 4.0_f64], 5.0_f64),
        Some((vec![1.0_f64, 1.0_f64], 0.0_f64)),
    );
    let (y_zero, var_zero) = build_search_input(&spec_zero_lt, true);
    assert_eq!(y_zero, vec![3.0_f64, 4.0_f64]);
    assert!(var_zero.is_none());
}

#[test]
fn isotopics_clear_selected_clears_selection_and_fits_pane() {
    let (dir, mut spec_mgr, roi_mgr, settings) = make_test_env("clear_selected");
    let cs137 = NuclideId::from_name("Cs-137").unwrap();
    let co60 = NuclideId::from_name("Co-60").unwrap();
    spec_mgr
        .nuclide_library
        .track_selected_nuclide(cs137, true, DEFAULT_ROW_COLOR.to_domain());
    spec_mgr
        .nuclide_library
        .track_selected_nuclide(co60, true, DEFAULT_ROW_COLOR.to_domain());
    assert_eq!(spec_mgr.nuclide_library.selected().len(), 2);

    let mut harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(800.0, 600.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui,
             (tab, s_mgr, r_mgr, app_settings): &mut (
                IsotopicsTab,
                SpectrumManager,
                luracs_core::RoiManager,
                Settings,
            )| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                egui::CentralPanel::default().show(ui, |panel_ui| {
                    tab.render(panel_ui, s_mgr, r_mgr, app_settings, None);
                });
            },
            (IsotopicsTab::new(None), spec_mgr, roi_mgr, settings),
        );

    harness.run();

    let clear_rect = harness.get_by_label("Clear Selected").rect();
    let left_pane_rect = harness.state().0.last_left_pane_rect;
    assert!(
        left_pane_rect.is_positive(),
        "left pane rect should be recorded"
    );
    assert!(
        clear_rect.max.x <= left_pane_rect.max.x + 1.0,
        "Clear Selected button ({clear_rect:?}) overflowed left pane ({left_pane_rect:?})"
    );

    harness.get_by_label("Clear Selected").click();
    harness.run();

    let actions = harness.state_mut().0.gui_actions.drain();
    for action in actions {
        if let luracs_egui_kit::GuiAction::Command(cmd) = action {
            harness.state_mut().1.handle_command(&cmd, false);
        }
    }
    assert!(
        harness.state().1.nuclide_library.selected().is_empty(),
        "clicking Clear Selected must clear all selected nuclides"
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn isotopics_derivatives_splits_three_plots_proportionally() {
    let (dir, _sm, _roi_mgr, _settings) = make_test_env("derivatives_split");
    let tab = IsotopicsTab::new(None);

    let mut harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(860.0, 620.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, tab_state: &mut IsotopicsTab| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                egui::CentralPanel::default().show(ui, |panel_ui| {
                    tab_state.render_derivatives(panel_ui);
                });
            },
            tab,
        );

    harness.run();

    let rects = harness.state().debug.last_plot_rects;
    for (idx, rect) in rects.iter().enumerate() {
        assert!(
            rect.height() > 100.0,
            "derivative plot {idx} must have positive proportional height, got {rect:?}"
        );
    }
    let [rect0, rect1, rect2] = rects;
    let h0 = rect0.height();
    let h1 = rect1.height();
    let h2 = rect2.height();
    assert!(
        (h0 - h1).abs() <= 1.0 && (h1 - h2).abs() <= 1.0,
        "derivative plots must have equal heights, got [{h0}, {h1}, {h2}]"
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn isotopics_filter_popover_clamps_to_viewport_height() {
    let (dir, spec_mgr, roi_mgr, settings) = make_test_env("filter_popover");
    let mut tab = IsotopicsTab::new(None);
    tab.filter_menu_open = true;

    let mut harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(800.0, 600.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui,
             (tab_state, s_mgr, r_mgr, app_settings): &mut (
                IsotopicsTab,
                SpectrumManager,
                luracs_core::RoiManager,
                Settings,
            )| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                egui::CentralPanel::default().show(ui, |panel_ui| {
                    // Simulate Isotopics living in the bottom dock of a 600px viewport.
                    panel_ui.add_space(320.0);
                    tab_state.render(panel_ui, s_mgr, r_mgr, app_settings, None);
                });
            },
            (tab, spec_mgr, roi_mgr, settings),
        );

    harness.run();

    let popover_rect = harness.state().0.last_filter_popover_rect;
    assert!(
        popover_rect.is_positive(),
        "filter popover should have positive size"
    );
    assert!(
        popover_rect.min.y >= 320.0,
        "filter popover ({popover_rect:?}) should stay anchored below search bar instead of overflowing and shifting upward"
    );
    assert!(
        popover_rect.max.y <= 600.0,
        "filter popover bottom ({}) must stay inside 600px viewport",
        popover_rect.max.y
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn isotopics_tab_kittest_filter_info_and_peak_search() {
    let (dir, mut spec_mgr, roi_mgr, settings) = make_test_env("ui");
    spec_mgr
        .create_spectrum("IsoSpec", 120, None, false)
        .unwrap();
    let y_axis: Array1<f64> = (0_u32..120_u32)
        .map(|idx| {
            let delta = f64::from(idx) - 60.0_f64;
            400.0_f64.mul_add((-0.5_f64 * delta * delta / 9.0_f64).exp(), 5.0_f64)
        })
        .collect();
    spec_mgr
        .set_foreground_spectrum(
            "IsoSpec",
            ForegroundInput::Raw(SpectrumData {
                y_axis,
                channels: 120,
                total_counts: 1000,
                live_time: 10.0,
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

    let mut harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, (tab, s_mgr, r_mgr, app_settings, active_tab): &mut IsotopicsHarnessState| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                tab.render(ui, s_mgr, r_mgr, app_settings, active_tab.as_deref());
            },
            (IsotopicsTab::new(None), spec_mgr, roi_mgr, settings, None),
        );

    verify_filter_info_and_emissions(&mut harness);
    verify_peak_search_and_derivatives(&mut harness);
    verify_tabbed_mode_sync(&mut harness);

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn common_scope_hides_extended_nuclides() {
    let lib = NuclideLibrary::from_embedded_all();
    let rows = [
        mk_test_nuclide_row("Am-241", DataSource::Ddep, 1.37e10_f64, true, true), // 0
        mk_test_nuclide_row("Cs-137", DataSource::Ddep, 9.47e8_f64, true, false), // 1
        mk_test_nuclide_row("Ba-137m", DataSource::Ddep, 153.0_f64, true, false), // 2
        mk_test_nuclide_row("Co-47", DataSource::Nubase, 0.05_f64, false, false), // 3
        mk_test_nuclide_row("Co-60", DataSource::Ddep, 1.66e8_f64, true, false),  // 4
        RowItem::Chain {
            compact_lower: "th232chain".into(),
            label: "🔗 Th-232 -- Chain".into(),
            name: "Th-232 -- Chain".into(),
        }, // 5
    ];
    let def = NuclideFilterOptions::default();

    // Default Common scope hides extended nuclides (Ba-137m, Co-47) while keeping common ones and chains.
    assert_eq!(filter_and_rank_rows(&rows, "", def, &lib), vec![0, 1, 4, 5]);
    assert_eq!(
        filter_and_rank_rows(&rows, "ba137m", def, &lib),
        Vec::<usize>::new()
    );

    // Extended scope returns all rows.
    let extended = NuclideFilterOptions {
        scope: NuclideScope::Extended,
        ..def
    };
    assert_eq!(filter_and_rank_rows(&rows, "", extended, &lib).len(), 6);
}

#[test]
fn row_item_filter() {
    let lib = NuclideLibrary::from_embedded_all();
    let rows = [
        mk_test_nuclide_row("Am-241", DataSource::Ddep, 1.37e10_f64, true, true), // 0
        mk_test_nuclide_row("Cs-137", DataSource::Ddep, 9.47e8_f64, true, false), // 1
        mk_test_nuclide_row("Ba-137m", DataSource::Ddep, 153.0_f64, true, false), // 2
        mk_test_nuclide_row("Co-47", DataSource::Nubase, 0.05_f64, false, false), // 3
        mk_test_nuclide_row("Co-60", DataSource::Ddep, 1.66e8_f64, true, false),  // 4
        RowItem::Chain {
            compact_lower: "th232chain".into(),
            label: "🔗 Th-232 -- Chain".into(),
            name: "Th-232 -- Chain".into(),
        }, // 5
    ];
    let def = NuclideFilterOptions {
        scope: NuclideScope::Extended,
        ..NuclideFilterOptions::default()
    };

    // Empty filter in Extended scope returns all
    assert_eq!(filter_and_rank_rows(&rows, "", def, &lib).len(), 6);

    // Structured filters: DDEP only, no isomers, alpha only, min half-life >= 1 day
    let ddep_no_iso = NuclideFilterOptions {
        source: SourceFilter::DdepOnly,
        include_isomers: false,
        include_chains: false,
        ..def
    };
    assert_eq!(
        filter_and_rank_rows(&rows, "", ddep_no_iso, &lib),
        vec![0, 1, 4]
    );

    let alpha_only = NuclideFilterOptions {
        radiation: RadiationFilter::Alpha,
        include_chains: false,
        ..def
    };
    assert_eq!(filter_and_rank_rows(&rows, "", alpha_only, &lib), vec![0]);

    let long_lived = NuclideFilterOptions {
        min_half_life: MinHalfLifeFilter::OneDay,
        include_chains: false,
        ..def
    };
    assert_eq!(
        filter_and_rank_rows(&rows, "", long_lived, &lib),
        vec![0, 1, 4]
    );

    // Flexible notation: "cs137", "137cs", "ba137m" all put exact match first
    assert_eq!(
        filter_and_rank_rows(&rows, "cs137", def, &lib)
            .first()
            .copied(),
        Some(1)
    );
    assert_eq!(
        filter_and_rank_rows(&rows, "137cs", def, &lib)
            .first()
            .copied(),
        Some(1)
    );
    assert_eq!(
        filter_and_rank_rows(&rows, "ba137m", def, &lib)
            .first()
            .copied(),
        Some(2)
    );

    // Element name search (US & UK spelling)
    assert_eq!(filter_and_rank_rows(&rows, "cesium", def, &lib), vec![1]);
    assert_eq!(filter_and_rank_rows(&rows, "caesium", def, &lib), vec![1]);

    // DDEP ranking: "co" puts Co-60 (DDEP) ahead of exotic Co-47
    let co_hits = filter_and_rank_rows(&rows, "co", def, &lib);
    assert_eq!(co_hits.first().copied(), Some(4));
    assert!(co_hits.contains(&3));

    // Fuzzy subsequence match: "c137" -> Cs-137, "th232c" -> Th-232 -- Chain
    assert_eq!(
        filter_and_rank_rows(&rows, "c137", def, &lib)
            .first()
            .copied(),
        Some(1)
    );
    assert_eq!(
        filter_and_rank_rows(&rows, "th232c", def, &lib)
            .first()
            .copied(),
        Some(5)
    );

    // Energy search: "661.7" and "662 kev" find Cs-137 / Ba-137m; "@59.5" finds Am-241
    let e662 = filter_and_rank_rows(&rows, "661.7", def, &lib);
    assert!(e662.contains(&1) && e662.contains(&2));
    let e662_kev = filter_and_rank_rows(&rows, "662 kev", def, &lib);
    assert!(e662_kev.contains(&1));
    let e59 = filter_and_rank_rows(&rows, "@59.5", def, &lib);
    assert_eq!(e59.first().copied(), Some(0));
}

#[test]
fn snap_odd_window_bounds() {
    // Already odd and in range: unchanged.
    assert_eq!(snap_odd_window(31.0_f64, 31), 31);
    // Stepping up/down from an odd value lands on the next odd value.
    assert_eq!(snap_odd_window(32.0_f64, 31), 33);
    assert_eq!(snap_odd_window(30.0_f64, 31), 29);
    assert_eq!(snap_odd_window(6.0_f64, 7), 5);
    // Never below 5 (no 3, no even numbers), never above 1001.
    assert_eq!(snap_odd_window(3.0_f64, 5), 5);
    assert_eq!(snap_odd_window(4.0_f64, 5), 5);
    assert_eq!(snap_odd_window(0.0_f64, 31), 5);
    assert_eq!(snap_odd_window(1002.0_f64, 1001), 1001);
    assert_eq!(snap_odd_window(5000.0_f64, 31), 1001);
    // Fractional drag values round in the direction of travel.
    assert_eq!(snap_odd_window(31.4_f64, 31), 33);
    assert_eq!(snap_odd_window(30.6_f64, 31), 29);
    assert_eq!(snap_odd_window(f64::NAN, 31), 31);
    for prev in (5_usize..=1001_usize).step_by(2) {
        let prev_f = usize_to_f64(prev);
        for req in [prev_f - 1.0_f64, prev_f + 1.0_f64, prev_f] {
            let snapped = snap_odd_window(req, prev);
            assert!(
                snapped % 2 == 1 && (5..=1001).contains(&snapped),
                "{req} from {prev} -> {snapped}"
            );
        }
    }
}

fn make_test_env(
    suffix: &str,
) -> (
    std::path::PathBuf,
    SpectrumManager,
    luracs_core::RoiManager,
    Settings,
) {
    let dir = std::env::temp_dir().join(format!("luracs_test_isotopics_{suffix}"));
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).unwrap();
    let paths = Paths::with_overrides(
        PathOverrides::new()
            .base(std::path::PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../.."
            )))
            .config(dir.join("cfg"))
            .appdata(dir.join("app"))
            .last_opened_dir(dir.clone()),
    )
    .unwrap();
    let settings = Settings::builder().paths(paths).build().unwrap();
    let spec_mgr = SpectrumManager::new(
        ColorScheme::default(),
        dir.clone(),
        Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../resources/nuclide_data"
        )),
    )
    .unwrap();
    (dir, spec_mgr, luracs_core::RoiManager::new(), settings)
}

fn mk_test_nuclide_row(
    name: &str,
    source: DataSource,
    half_life_s: f64,
    has_photons: bool,
    has_alpha: bool,
) -> RowItem {
    let id = NuclideId::from_name(name).unwrap();
    let display = id.to_name();
    let compact_lower = display.to_lowercase().replace('-', "");
    RowItem::Nuclide {
        compact_lower,
        display,
        element_lower: id.element_name(Lang::En).to_lowercase(),
        emissions_count: if has_photons || has_alpha { 5 } else { 0 },
        half_life_s,
        has_alpha,
        has_beta: false,
        has_gamma: has_photons,
        has_photons,
        has_xray: false,
        id,
        is_common: NuclideLibrary::is_common_nuclide(id),
        source,
    }
}

fn spectrum_with(fg: (Vec<f64>, f64), bg: Option<(Vec<f64>, f64)>) -> Spectrum {
    let make = |(y_vals, live_time): (Vec<f64>, f64)| SpectrumData {
        channels: y_vals.len(),
        total_counts: u64::from(f64_to_u16_clamped(y_vals.iter().sum::<f64>(), 0, u16::MAX)),
        y_axis: Array1::from(y_vals),
        live_time,
        real_time: Some(live_time),
        avg_dose_rate: None,
        avg_cps: None,
        start_date: None,
        end_date: None,
        spectrum_name: None,
        instrument: None,
    };
    let channels = fg.0.len();
    let mut spec = Spectrum::new(channels, "t");
    spec.foreground = Some(make(fg));
    spec.background = bg.map(make);
    spec
}

fn verify_filter_info_and_emissions(harness: &mut Harness<'static, IsotopicsHarnessState>) {
    // Initial render populates nuclide list in Common scope by default.
    harness.run();
    assert!(!harness.state().0.all_rows.is_empty());
    assert_eq!(harness.state().0.filter_options.scope, NuclideScope::Common);
    let common_count = harness.state().0.filtered_rows.len();
    assert!(common_count < harness.state().0.all_rows.len());

    // Switching to Extended exposes the full library; switching back restores Common.
    harness.get_by_label("Extended").click();
    harness.run();
    assert_eq!(
        harness.state().0.filter_options.scope,
        NuclideScope::Extended
    );
    assert!(harness.state().0.filtered_rows.len() > common_count);
    harness.get_by_label("Common").click();
    harness.run();
    assert_eq!(harness.state().0.filter_options.scope, NuclideScope::Common);
    assert_eq!(harness.state().0.filtered_rows.len(), common_count);

    // Filter to Cs-137 and select it for info display
    harness.state_mut().0.filter = "cs-137".into();
    harness.run();
    assert_ne!(harness.state().0.filtered_rows, Vec::<usize>::new());
    let cs_id = harness
        .state()
        .0
        .filtered_rows
        .first()
        .and_then(|&idx| harness.state().0.all_rows.get(idx))
        .and_then(|row| match row {
            RowItem::Nuclide { id, .. } => Some(*id),
            RowItem::Chain { .. } => None,
        });
    if let Some(id) = cs_id {
        harness.state_mut().0.selected_info = Some(id);
        harness.run();
        assert!(harness.state().0.cached_info_text.contains("Half-Life ="));
    }

    // Auto Set Emissions is disabled until at least one nuclide is selected.
    harness
        .get_by_role_and_label(egui::accesskit::Role::Button, "Auto Set Emissions")
        .click();
    harness.run();
    assert!(harness.state().0.gui_actions.is_empty());

    // Selecting a nuclide enables Auto Set Emissions.
    let selected_id = cs_id.expect("Cs-137 should be present in Common scope");
    harness
        .state_mut()
        .1
        .nuclide_library
        .track_selected_nuclide(selected_id, true, luracs_domain::Color::RED);
    harness.run();
    harness
        .get_by_role_and_label(egui::accesskit::Role::Button, "Auto Set Emissions")
        .click();
    harness.run();
    assert!(!harness.state().0.gui_actions.is_empty());
    assert!(matches!(
        harness.state_mut().0.gui_actions.drain().as_slice(),
        [luracs_egui_kit::GuiAction::AutoSetIsotopicEmissions]
    ));
}

fn verify_peak_search_and_derivatives(harness: &mut Harness<'static, IsotopicsHarnessState>) {
    use egui_kittest::kittest::Queryable as _;

    // Advanced section is collapsed by default.
    assert!(harness.query_by_label("Split blended peaks").is_none());
    assert!(harness.query_by_label("Sensitivity (σ)").is_some());

    // Search peaks: auto multi-scale by default, one batched add-and-fit.
    harness.get_by_label("Search Peaks").click();
    harness.run();
    assert!(harness.state().0.debug.peaks.is_some());
    assert!(
        harness
            .state()
            .0
            .debug
            .diagnostics
            .as_ref()
            .is_some_and(PeakSearchDiagnostics::is_multiscale)
    );
    assert_eq!(
        harness.state().0.debug.curve_labels(),
        ("Adaptive Continuum", "Multi-Scale Peak SNR")
    );
    let n_peaks = harness.state().0.debug.peaks.as_ref().map_or(0, Vec::len);
    assert!(n_peaks >= 1, "synthetic Gaussian at ch 60 should be found");
    let actions = harness.state_mut().0.gui_actions.drain();
    let batches: Vec<&Vec<NewRoi>> = actions
        .iter()
        .filter_map(|action| {
            if let luracs_egui_kit::GuiAction::Command(cmd) = action
                && let luracs_core::AppCommand::AddAndFitRois(rois) = cmd.as_ref()
            {
                Some(rois)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(batches.len(), 1, "expected exactly one AddAndFitRois batch");
    assert_eq!(batches.first().map(|rois| rois.len()), Some(n_peaks));
    assert_eq!(actions.len(), 1, "no per-peak commands besides the batch");

    // Manual window override switches the debug view back to derivatives.
    harness.state_mut().0.manual_window_enabled = true;
    harness.state_mut().0.search_window_length = 11;
    harness.get_by_label("Search Peaks").click();
    harness.run();
    assert!(
        harness
            .state()
            .0
            .debug
            .diagnostics
            .as_ref()
            .is_some_and(|diag| !diag.is_multiscale())
    );
    assert_eq!(
        harness.state().0.debug.curve_labels(),
        ("First Derivative", "Second Derivative")
    );
    drop(harness.state_mut().0.gui_actions.drain());

    // View Derivatives routes to the dockable SpectrumDerivatives panel.
    harness.get_by_label("View Derivatives").click();
    harness.run();
    let dev_actions = harness.state_mut().0.gui_actions.drain();
    assert!(dev_actions.iter().any(|action| matches!(
        action,
        luracs_egui_kit::GuiAction::FocusOrOpenPanel(luracs_egui_kit::PanelId::SpectrumDerivatives)
    )));
}

fn verify_tabbed_mode_sync(harness: &mut Harness<'static, IsotopicsHarnessState>) {
    // In Tabbed mode (active_tab = Some("SpecB")), search_spectrum syncs to active tab.
    harness
        .state_mut()
        .1
        .create_spectrum("SpecB", 16, None, false)
        .unwrap();
    harness.state_mut().4 = Some("SpecB".to_owned());
    harness.run();
    assert_eq!(harness.state().0.search_spectrum.as_deref(), Some("SpecB"));

    // Switching back to Combined mode (None) keeps current selection rather than overwriting.
    harness.state_mut().4 = None;
    harness.run();
    assert_eq!(harness.state().0.search_spectrum.as_deref(), Some("SpecB"));
}
