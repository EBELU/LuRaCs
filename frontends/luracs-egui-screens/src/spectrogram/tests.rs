use egui_kittest::Harness;
use egui_kittest::kittest::Queryable as _;
use ndarray::Array1;

use luracs_core::settings::{PathOverrides, Paths};
use luracs_core::spectrogram::SpectrogramState;

use super::helpers::*;
use super::*;

struct SidebarTestEnv<'env> {
    data_map: &'env HashMap<String, Arc<WrappedSpectrogramData>>,
    devices: &'env [String],
    mgr: &'env SpectrogramManager,
    settings: &'env Settings,
}

#[test]
fn formatting_and_energy_axis_helpers() {
    assert_eq!(format_duration(0.0_f64), "0");
    assert_eq!(format_duration(65.0_f64), "1:05");
    assert_eq!(format_duration(3665.0_f64), "1:01:05");

    assert_eq!(format_dose(0.25_f64), (250.0_f64, "nSv"));
    assert_eq!(format_dose(10.0_f64), (10.0_f64, "uSv"));
    assert_eq!(format_dose(1000.0_f64), (1.0_f64, "mSv"));

    let data = make_sample_data("sg1");
    let axis = energy_axis(&data).unwrap();
    assert_eq!(
        axis.as_slice().unwrap(),
        &[0.0_f64, 100.0_f64, 200.0_f64, 300.0_f64]
    );
    assert_ne!(epoch_to_local_string(1_700_000_000.0_f64), "");

    // Y-axis timestamp formatting
    assert_eq!(format_y_timestamp(0.0_f64, false), "");
    assert!(!format_y_timestamp(1_700_000_000.0_f64, false).contains('\n'));
    assert!(format_y_timestamp(1_700_000_000.0_f64, true).contains('\n'));

    // Time selector info text prints older -> newer with half-open duration
    let mut screen = SpectrogramScreen::new(None);
    screen.time_selector_enabled = true;
    screen.selector_range = (0.0_f64, 2.0_f64);
    let info = screen.build_info_text(&data);
    let older = epoch_to_local_string(1_700_000_000.0_f64);
    let newer = epoch_to_local_string(1_700_000_010.0_f64);
    assert!(info.contains(&format!("{older} -> {newer}")));
}

#[test]
fn kittest_edit_roi_dialog_apply_and_delete() {
    struct State {
        actions: Vec<GuiAction>,
        data: HashMap<String, Arc<WrappedSpectrogramData>>,
        devices: Vec<String>,
        mgr: SpectrogramManager,
        screen: SpectrogramScreen,
        settings: Settings,
    }

    let dir = std::env::temp_dir().join("luracs_sg_edit_roi_test");
    drop(std::fs::create_dir_all(&dir));
    let settings = make_test_settings(&dir);

    let mut mgr = SpectrogramManager::new();
    mgr.spectrogram_registry.insert("sg_alpha".to_owned());
    let tag = mgr.add_roi(luracs_core::NewSpectrogramRoi {
        alias: Some("Cs-137".into()),
        e_region: (600.0_f64, 720.0_f64),
        emission: None,
    });
    let roi = mgr.get_roi(&tag).unwrap().clone();

    let mut data_map = HashMap::new();
    data_map.insert("sg_alpha".to_owned(), make_sample_data("sg_alpha"));

    let mut screen = SpectrogramScreen::new(None);
    screen.edit_roi_dialog = Some(EditRoiDialogState::from_roi(&roi));

    let mut harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(1000.0_f32, 680.0_f32))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                st.screen
                    .render(ui, &st.mgr, &st.data, &st.settings, &st.devices);
                st.actions.extend(st.screen.gui_actions.drain());
            },
            State {
                actions: Vec::new(),
                data: data_map,
                devices: vec!["Det1".into()],
                mgr,
                screen,
                settings,
            },
        );
    harness.run();
    harness.get_by_label("Apply").click();
    harness.run();
    assert!(harness.state().screen.edit_roi_dialog.is_none());
    assert!(harness.state().actions.iter().any(|action| matches!(
        action,
        GuiAction::Command(cmd) if matches!(
            cmd.as_ref(),
            AppCommand::UpdateSpectrogramRoiBounds {
                recompute: true,
                ..
            }
        )
    )));
    assert!(harness.state().actions.iter().any(|action| matches!(
        action,
        GuiAction::Command(cmd) if matches!(
            cmd.as_ref(),
            AppCommand::UpdateSpectrogramRoiAlias { .. }
        )
    )));

    // Reopen and test Delete
    harness.state_mut().actions.clear();
    harness.state_mut().screen.edit_roi_dialog = Some(EditRoiDialogState::from_roi(&roi));
    harness.run();
    harness.get_by_label("Delete").click();
    harness.run();
    assert!(harness.state().screen.edit_roi_dialog.is_none());
    assert!(harness.state().actions.iter().any(|action| matches!(
        action,
        GuiAction::Command(cmd) if matches!(
            cmd.as_ref(),
            AppCommand::RemoveSpectrogramRoi { tag: removed } if removed == &tag
        )
    )));

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn kittest_spectrogram_screen_controls_and_dialogs() {
    struct State {
        actions: Vec<GuiAction>,
        data: HashMap<String, Arc<WrappedSpectrogramData>>,
        devices: Vec<String>,
        mgr: SpectrogramManager,
        screen: SpectrogramScreen,
        settings: Settings,
    }

    let dir = std::env::temp_dir().join("luracs_sg_screen_test");
    drop(std::fs::create_dir_all(&dir));
    let settings = make_test_settings(&dir);

    let mut mgr = SpectrogramManager::new();
    mgr.spectrogram_registry.insert("sg_alpha".to_owned());
    let mut data_map = HashMap::new();
    data_map.insert("sg_alpha".to_owned(), make_sample_data("sg_alpha"));

    let mut harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(1000.0_f32, 680.0_f32))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                st.screen
                    .render(ui, &st.mgr, &st.data, &st.settings, &st.devices);
                st.actions.extend(st.screen.gui_actions.drain());
            },
            State {
                actions: Vec::new(),
                data: data_map,
                devices: vec!["Det1".into()],
                mgr,
                screen: SpectrogramScreen::new(None),
                settings,
            },
        );
    harness.run();
    assert_eq!(
        harness.state().screen.selected_spectrogram.as_deref(),
        Some("sg_alpha")
    );

    // Start New dialog -> OK -> emits SpectrogramCommand::Start
    harness.get_by_label("Start New").click();
    harness.run();
    assert!(harness.state().screen.start_dialog.is_some());
    harness.get_by_label("OK").click();
    harness.run();
    assert!(matches!(
        harness.state().actions.last(),
        Some(GuiAction::Spectrogram(SpectrogramCommand::Start { .. }))
    ));

    // Load -> OpenDataLibrary(Some(DataLibraryTab::Spectrogram))
    harness.get_by_label("Load").click();
    harness.run();
    assert!(matches!(
        harness.state().actions.last(),
        Some(GuiAction::OpenDataLibrary(Some(
            DataLibraryTab::Spectrogram
        )))
    ));

    // Stop -> SpectrogramCommand::Pause
    harness.get_by_label("Stop").click();
    harness.run();
    assert!(matches!(
        harness.state().actions.last(),
        Some(GuiAction::Spectrogram(SpectrogramCommand::Pause { .. }))
    ));

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn kittest_spectrogram_screen_menu_actions_and_export() {
    struct State {
        actions: Vec<GuiAction>,
        data: HashMap<String, Arc<WrappedSpectrogramData>>,
        devices: Vec<String>,
        mgr: SpectrogramManager,
        screen: SpectrogramScreen,
        settings: Settings,
    }

    let dir = std::env::temp_dir().join("luracs_sg_screen_menu_test");
    drop(std::fs::create_dir_all(&dir));
    let settings = make_test_settings(&dir);

    let mut mgr = SpectrogramManager::new();
    mgr.spectrogram_registry.insert("sg_alpha".to_owned());
    let mut data_map = HashMap::new();
    data_map.insert("sg_alpha".to_owned(), make_sample_data("sg_alpha"));

    let mut harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(1000.0_f32, 680.0_f32))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                st.screen
                    .render(ui, &st.mgr, &st.data, &st.settings, &st.devices);
                st.actions.extend(st.screen.gui_actions.drain());
            },
            State {
                actions: Vec::new(),
                data: data_map,
                devices: vec!["Det1".into()],
                mgr,
                screen: SpectrogramScreen::new(None),
                settings,
            },
        );
    harness.run();

    // Menu actions: Time Selector + Clear ROIs + Accumulated to Spectrum
    harness.get_by_label("…").click();
    harness.run();
    harness.get_by_label("Time Selector").click();
    harness.run();
    assert!(harness.state().screen.time_selector_enabled);

    if harness.query_by_label("Clear ROIs").is_none() {
        harness.get_by_label("…").click();
        harness.run();
    }
    harness.get_by_label("Clear ROIs").click();
    harness.run();
    assert!(harness.state().screen.pending_clear_rois_confirm);
    harness.get_by_label("Yes").click();
    harness.run();
    assert!(matches!(
        harness.state().actions.last(),
        Some(GuiAction::Spectrogram(SpectrogramCommand::ClearRois))
    ));

    harness.get_by_label("…").click();
    harness.run();
    harness.get_by_label("Accumulated to Spectrum").click();
    harness.run();
    assert!(harness.state().screen.export_dialog.is_some());
    harness.get_by_label("OK").click();
    harness.run();
    assert!(matches!(
        harness.state().actions.last(),
        Some(GuiAction::Spectrogram(
            SpectrogramCommand::ExportAccumulated { .. }
        ))
    ));

    // Unload -> SpectrogramCommand::Close
    harness.get_by_label("Unload").click();
    harness.run();
    assert!(matches!(
        harness.state().actions.last(),
        Some(GuiAction::Spectrogram(SpectrogramCommand::Close { .. }))
    ));

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn pending_message_renders_modal_and_clears_on_ok() {
    struct State {
        data: HashMap<String, Arc<WrappedSpectrogramData>>,
        devices: Vec<String>,
        mgr: SpectrogramManager,
        screen: SpectrogramScreen,
        settings: Settings,
    }

    let dir = std::env::temp_dir().join(format!(
        "luracs_sg_pending_message_test_{}",
        std::process::id()
    ));
    drop(std::fs::create_dir_all(&dir));
    let settings = make_test_settings(&dir);

    let mut screen = SpectrogramScreen::new(None);
    // Trigger pending_message the same way exporting with no spectrogram does.
    screen.begin_export(false);
    assert!(screen.pending_message.is_some());
    assert!(screen.has_open_modal());

    let mut harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(900.0_f32, 600.0_f32))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                st.screen
                    .render(ui, &st.mgr, &st.data, &st.settings, &st.devices);
            },
            State {
                data: HashMap::new(),
                devices: Vec::new(),
                mgr: SpectrogramManager::new(),
                screen,
                settings,
            },
        );

    harness.run();
    assert!(
        harness.query_by_label("No spectrogram to export").is_some(),
        "pending_message text must be rendered in ModalShell"
    );

    harness.get_by_label("OK").click();
    harness.run();

    assert!(
        harness.state().screen.pending_message.is_none(),
        "clicking OK must clear pending_message"
    );
    assert!(
        !harness.state().screen.has_open_modal(),
        "has_open_modal() must return false after dismissing pending_message"
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn per_spectrogram_lut_state_lifecycle() {
    let mut screen = SpectrogramScreen::new(None);
    assert!(screen.lut_auto());
    assert!(!screen.lut_flags.initialized);

    let mut mgr = SpectrogramManager::new();
    mgr.spectrogram_registry.insert("sg_a".to_owned());
    mgr.spectrogram_registry.insert("sg_b".to_owned());

    screen.selected_spectrogram = Some("sg_a".to_owned());
    screen.sync_active_lut_state(&mgr);
    assert!(screen.lut_auto());
    assert!(screen.apply_lut_data(&[0.0_f64, 5.0_f64, 20.0_f64], 20.0_f32));
    assert!(screen.lut_auto());
    assert_eq!(screen.lut_state.levels, (0.0_f64, 20.0_f64));
    assert_eq!(screen.lut_state.view_range, (0.0_f64, 20.0_f64));

    // Customize sg_a (manual levels + zoomed histogram view).
    screen.lut_flags.auto_level = false;
    screen.lut_state.set_levels(2.0_f64, 8.0_f64);
    screen.lut_state.view_range = (1.0_f64, 10.0_f64);

    // Switch to sg_b for the first time -> starts at zoom-fit + Auto.
    screen.selected_spectrogram = Some("sg_b".to_owned());
    screen.sync_active_lut_state(&mgr);
    assert!(screen.lut_auto() && !screen.lut_flags.initialized);
    assert!(screen.apply_lut_data(&[0.0_f64, 50.0_f64, 100.0_f64], 100.0_f32));
    assert_eq!(
        (screen.lut_state.levels, screen.lut_state.view_range),
        ((0.0_f64, 100.0_f64), (0.0_f64, 100.0_f64))
    );

    // Switch back to sg_a -> preserves custom levels, zoom, and manual Auto=false.
    screen.selected_spectrogram = Some("sg_a".to_owned());
    screen.sync_active_lut_state(&mgr);
    assert!(!screen.lut_auto() && screen.lut_flags.initialized);
    assert!(!screen.apply_lut_data(&[0.0_f64, 5.0_f64, 20.0_f64], 20.0_f32));
    assert_eq!(
        (screen.lut_state.levels, screen.lut_state.view_range),
        ((2.0_f64, 8.0_f64), (1.0_f64, 10.0_f64))
    );
}

#[test]
fn per_spectrogram_lut_state_resets_after_unload() {
    let mut screen = SpectrogramScreen::new(None);
    let mut mgr = SpectrogramManager::new();
    mgr.spectrogram_registry.insert("sg_a".to_owned());
    mgr.spectrogram_registry.insert("sg_b".to_owned());

    screen.selected_spectrogram = Some("sg_a".to_owned());
    screen.sync_active_lut_state(&mgr);
    assert!(screen.apply_lut_data(&[0.0_f64, 5.0_f64, 20.0_f64], 20.0_f32));
    screen.lut_flags.auto_level = false;

    screen.selected_spectrogram = Some("sg_b".to_owned());
    screen.sync_active_lut_state(&mgr);
    assert!(screen.apply_lut_data(&[0.0_f64, 50.0_f64, 100.0_f64], 100.0_f32));

    // Unload sg_a, switch to sg_b, then reload sg_a -> fresh zoom-fit + Auto.
    mgr.spectrogram_registry.remove("sg_a");
    screen.selected_spectrogram = Some("sg_b".to_owned());
    screen.sync_active_lut_state(&mgr);
    assert!(screen.lut_auto());
    assert_eq!(screen.lut_state.levels, (0.0_f64, 100.0_f64));
    mgr.spectrogram_registry.insert("sg_a".to_owned());
    screen.selected_spectrogram = Some("sg_a".to_owned());
    screen.sync_active_lut_state(&mgr);
    assert!(screen.lut_auto());
    assert!(!screen.lut_flags.initialized);
}

#[test]
fn sg_roi_hit_test_and_drag_bounds() {
    let mut reg = HashMap::new();
    reg.insert(
        "SG_ROI_0".to_owned(),
        SpectrogramRoi {
            alias: "Outer".to_owned(),
            e_region: (100.0_f64, 400.0_f64),
            emission: None,
            movable: true,
            tag: "SG_ROI_0".to_owned(),
        },
    );
    reg.insert(
        "SG_ROI_1".to_owned(),
        SpectrogramRoi {
            alias: "Inner".to_owned(),
            e_region: (200.0_f64, 260.0_f64),
            emission: None,
            movable: true,
            tag: "SG_ROI_1".to_owned(),
        },
    );
    let x_to_px = |x_val: f64| crate::f64_to_f32(x_val);
    let idle = SgRoiInteraction::Idle;

    // Edge hit takes priority over interior.
    assert_eq!(
        hit_test_sg_rois(&reg, &idle, &x_to_px, 102.0_f32),
        Some(("SG_ROI_0".to_owned(), Some(Edge::Lower)))
    );
    assert_eq!(
        hit_test_sg_rois(&reg, &idle, &x_to_px, 258.0_f32),
        Some(("SG_ROI_1".to_owned(), Some(Edge::Upper)))
    );
    // Nested interior prefers the narrowest ROI so inner ROI stays selectable.
    assert_eq!(
        hit_test_sg_rois(&reg, &idle, &x_to_px, 230.0_f32),
        Some(("SG_ROI_1".to_owned(), None))
    );
    // Outer interior outside inner ROI hits outer.
    assert_eq!(
        hit_test_sg_rois(&reg, &idle, &x_to_px, 150.0_f32),
        Some(("SG_ROI_0".to_owned(), None))
    );
    // Outside all ROIs returns None.
    assert_eq!(hit_test_sg_rois(&reg, &idle, &x_to_px, 50.0_f32), None);

    // Edge drag clamps to min width and axis bounds.
    assert_eq!(
        compute_sg_roi_drag_bounds(
            (100.0_f64, 200.0_f64),
            Some(Edge::Lower),
            0.0_f64,
            140.0_f64,
            (0.0_f64, 500.0_f64),
        ),
        (140.0_f64, 200.0_f64)
    );
    assert_eq!(
        compute_sg_roi_drag_bounds(
            (100.0_f64, 200.0_f64),
            Some(Edge::Upper),
            0.0_f64,
            900.0_f64,
            (0.0_f64, 500.0_f64),
        ),
        (100.0_f64, 500.0_f64)
    );
    let collapsed = compute_sg_roi_drag_bounds(
        (100.0_f64, 200.0_f64),
        Some(Edge::Lower),
        0.0_f64,
        250.0_f64,
        (0.0_f64, 500.0_f64),
    );
    assert!(collapsed.1 - collapsed.0 >= MIN_SG_ROI_WIDTH - 1e-9_f64);

    // Interior translation preserves width at both lower and upper axis limits.
    assert_eq!(
        compute_sg_roi_drag_bounds(
            (100.0_f64, 200.0_f64),
            None,
            150.0_f64,
            200.0_f64,
            (0.0_f64, 500.0_f64),
        ),
        (150.0_f64, 250.0_f64)
    );
    assert_eq!(
        compute_sg_roi_drag_bounds(
            (100.0_f64, 200.0_f64),
            None,
            150.0_f64,
            490.0_f64,
            (0.0_f64, 500.0_f64),
        ),
        (400.0_f64, 500.0_f64)
    );
    assert_eq!(
        compute_sg_roi_drag_bounds(
            (100.0_f64, 200.0_f64),
            None,
            150.0_f64,
            10.0_f64,
            (0.0_f64, 500.0_f64),
        ),
        (0.0_f64, 100.0_f64)
    );
}

#[test]
fn spectrogram_bar_plot_scales_proportionally_and_auto_checkbox_fits() {
    struct State {
        data: HashMap<String, Arc<WrappedSpectrogramData>>,
        devices: Vec<String>,
        mgr: SpectrogramManager,
        screen: SpectrogramScreen,
        settings: Settings,
    }

    let dir = std::env::temp_dir().join("luracs_sg_proportional_test");
    drop(std::fs::create_dir_all(&dir));
    let settings = make_test_settings(&dir);

    let mut mgr = SpectrogramManager::new();
    mgr.spectrogram_registry.insert("sg_tall".to_owned());
    let mut data_map = HashMap::new();
    data_map.insert("sg_tall".to_owned(), make_sample_data("sg_tall"));

    let mut harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(900.0_f32, 900.0_f32))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                st.screen
                    .render(ui, &st.mgr, &st.data, &st.settings, &st.devices);
            },
            State {
                data: data_map,
                devices: vec!["Det1".into()],
                mgr,
                screen: SpectrogramScreen::new(None),
                settings,
            },
        );

    harness.run();

    let bar_rect = harness.state().screen.last_bar_rect;
    let waterfall_rect = harness.state().screen.last_waterfall_rect;
    let lut_rect = harness.state().screen.last_lut_rect;

    assert!(
        (100.0_f32..=220.0_f32).contains(&bar_rect.height()),
        "bar plot height ({}) must be in [100.0, 220.0]",
        bar_rect.height()
    );
    assert!(
        waterfall_rect.height() >= 160.0_f32,
        "waterfall height ({}) must be >= 160.0",
        waterfall_rect.height()
    );

    let auto_node = harness.get_by_label("Auto");
    let auto_rect = auto_node.rect();
    assert!(
        auto_rect.min.x >= lut_rect.min.x - 1.0_f32
            && auto_rect.max.x <= lut_rect.max.x + 1.0_f32
            && auto_rect.min.y >= lut_rect.min.y - 1.0_f32
            && auto_rect.max.y <= lut_rect.max.y + 1.0_f32,
        "Auto checkbox ({auto_rect:?}) must stay inside LUT rect ({lut_rect:?})"
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn spectrogram_sidebar_controls_never_elide_or_clip_under_pill_themes_and_narrow_pane() {
    let dir = std::env::temp_dir().join(format!("luracs_sg_clip_test_{}", std::process::id()));
    drop(std::fs::create_dir_all(&dir));
    let settings = make_test_settings(&dir);
    let mgr = SpectrogramManager::new();
    let data_map: HashMap<String, Arc<WrappedSpectrogramData>> = HashMap::new();
    let devices: Vec<String> = vec!["Det1".into()];

    let env = SidebarTestEnv {
        data_map: &data_map,
        devices: &devices,
        mgr: &mgr,
        settings: &settings,
    };
    for theme_def in &sidebar_clip_themes() {
        for &(label, size, require_unelided_load) in &[
            ("survey_half", egui::vec2(620.0_f32, 500.0_f32), true),
            ("narrow_pane", egui::vec2(480.0_f32, 420.0_f32), false),
        ] {
            assert_sidebar_theme_layout(theme_def, label, size, require_unelided_load, &env);
        }
    }

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn spectrogram_waterfall_ticks_adapt_to_plot_height() {
    let short_ticks = plots::waterfall_y_tick_count(180.0_f32, 14.0_f32);
    assert!(
        short_ticks <= 5,
        "short waterfall (180px) must emit <= 5 Y-axis ticks, got {short_ticks}"
    );
    assert!(
        short_ticks >= 3,
        "short waterfall must emit at least 3 ticks, got {short_ticks}"
    );
    let tall_ticks = plots::waterfall_y_tick_count(600.0_f32, 14.0_f32);
    assert!(
        (6..=10).contains(&tall_ticks),
        "tall waterfall (600px) should emit 6..=10 ticks, got {tall_ticks}"
    );
}

#[test]
fn square_pixel_waterfall_padding_and_y_limits() {
    // 1024 channels in an 800x400 viewport -> needs 512 rows for 1:1 square pixels.
    assert_eq!(padded_waterfall_rows(50, 1024, (800.0_f64, 400.0_f64)), 512);
    // When data already exceeds the viewport square-pixel height, keep n_rows verbatim.
    assert_eq!(
        padded_waterfall_rows(700, 1024, (800.0_f64, 400.0_f64)),
        700
    );

    // Calibrated energy axis: x_scale = 2.5 keV/ch, 1024 channels -> span 2560 keV.
    // Full X view in 800x400 viewport -> visible Y span = 1024 * (400/800) = 512 rows.
    let (y_lo, y_hi) = square_pixel_y_limits(
        (0.0_f64, 2560.0_f64),
        2.5_f64,
        (800.0_f64, 400.0_f64),
        700.0_f64,
        700.0_f64,
        None,
        true,
    );
    assert!((y_hi - 700.0_f64).abs() < 1e-9_f64);
    assert!((y_hi - y_lo - 512.0_f64).abs() < 1e-9_f64);

    // Zoomed in 4x on X (256 cols visible) -> visible Y span = 128 rows (1:1 square pixels).
    let (z_lo, z_hi) = square_pixel_y_limits(
        (500.0_f64, 1140.0_f64),
        2.5_f64,
        (800.0_f64, 400.0_f64),
        700.0_f64,
        700.0_f64,
        Some((200.0_f64, 400.0_f64)),
        false,
    );
    assert!((z_hi - z_lo - 128.0_f64).abs() < 1e-9_f64);
    // Preserves Y center (300.0) when not pinned to top.
    assert!(f64::mul_add(z_lo + z_hi, 0.5_f64, -300.0_f64).abs() < 1e-9_f64);
}

#[test]
fn z_score_in_time_single_row_produces_zero() {
    let mut single = vec![42.0_f32, 7.0_f32];
    let (s_min, s_max) = z_score_waterfall_in_time(&mut single, 0, 1, 2);
    assert_eq!(single, vec![0.0_f32, 0.0_f32]);
    assert_eq!((s_min, s_max), (0.0_f32, 0.0_f32));
}

#[test]
fn z_score_in_time_standardizes_each_channel_across_time() {
    // 1 padded bottom row + 3 real time rows, 3 energy channels:
    // ch 0: [10, 20, 30] -> mean=20, std=sqrt(200/3) ≈ 8.1649658 -> z ≈ [-1.22474, 0.0, +1.22474]
    // ch 1: [5, 5, 5]    -> constant across time -> z = [0, 0, 0]
    // ch 2: [0, 0, 12]   -> mean=4, std=sqrt(32) ≈ 5.656854 -> z ≈ [-0.70711, -0.70711, +1.41421]
    let pad_rows = 1;
    let n_rows = 3;
    let channels = 3;
    let mut data = vec![
        99.0_f32, 99.0_f32, 99.0_f32, // pad row 0 (must remain untouched)
        10.0_f32, 5.0_f32, 0.0_f32, // real row 0
        20.0_f32, 5.0_f32, 0.0_f32, // real row 1
        30.0_f32, 5.0_f32, 12.0_f32, // real row 2
    ];

    let (z_min, z_max) = z_score_waterfall_in_time(&mut data, pad_rows, n_rows, channels);

    assert!(matches!(
        *data.as_slice(),
        [_, _, _, _, _, _, _, _, _, _, _, _]
    ));
    if let [
        pad0,
        pad1,
        pad2,
        r0_c0,
        r0_c1,
        r0_c2,
        r1_c0,
        r1_c1,
        r1_c2,
        r2_c0,
        r2_c1,
        r2_c2,
    ] = *data.as_slice()
    {
        // Padded row untouched
        assert_eq!([pad0, pad1, pad2], [99.0_f32, 99.0_f32, 99.0_f32]);

        // Channel 0
        let z0 = (10.0_f64 - 20.0_f64) / (200.0_f64 / 3.0_f64).sqrt();
        assert!((f64::from(r0_c0) - z0).abs() < 1e-5_f64);
        assert!(r1_c0.abs() < 1e-6_f32);
        assert!((f64::from(r2_c0) - (-z0)).abs() < 1e-5_f64);

        // Channel 1 (zero variance -> 0.0, no NaN)
        assert!((r0_c1 - 0.0_f32).abs() < f32::EPSILON);
        assert!((r1_c1 - 0.0_f32).abs() < f32::EPSILON);
        assert!((r2_c1 - 0.0_f32).abs() < f32::EPSILON);

        // Channel 2 (transient spike in row 2)
        let std2 = 32.0_f64.sqrt();
        assert!((f64::from(r0_c2) - (-4.0_f64 / std2)).abs() < 1e-5_f64);
        assert!((f64::from(r1_c2) - (-4.0_f64 / std2)).abs() < 1e-5_f64);
        assert!((f64::from(r2_c2) - (8.0_f64 / std2)).abs() < 1e-5_f64);

        assert!((f64::from(z_min) - z0).abs() < 1e-5_f64);
        assert!((f64::from(z_max) - (8.0_f64 / std2)).abs() < 1e-5_f64);
    }
}

fn assert_sidebar_theme_layout(
    theme_def: &craft_theme::ThemeDef,
    label: &str,
    size: egui::Vec2,
    require_unelided_load: bool,
    env: &SidebarTestEnv<'_>,
) {
    use craft_ui_contract::runtime::frame::{FrameInput, set_input, take_output};
    use luracs_egui_kit::theme_egui::{
        CraftAppearance, Density, Scheme, apply_appearance, craft_root_env,
    };

    let ctx = egui::Context::default();
    luracs_egui_kit::install_craft_runtime(&ctx);
    ctx.set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
    apply_appearance(
        &ctx,
        theme_def,
        CraftAppearance {
            brightness: None,
            density: Density::Comfortable,
            scheme: Scheme::Quiet,
            ..Default::default()
        },
        14.0_f32,
    );

    let mut screen = SpectrogramScreen::new(None);
    let mut last_shapes = Vec::new();
    // Run 3 frames with active Craft FrameInput so capsule/pill theme + ScrollArea state apply.
    for frame_idx in 0_u32..3_u32 {
        drop(take_output(&ctx));
        set_input(&ctx, FrameInput::new(craft_root_env(&ctx)));
        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            time: Some(f64::from(frame_idx) * 0.016_f64),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw_input, |ui| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |panel_ui| {
                    screen.render(panel_ui, env.mgr, env.data_map, env.settings, env.devices);
                });
        });
        out.textures_delta.clear();
        last_shapes = out.shapes;
    }

    let sidebar_limit = screen.last_waterfall_rect.left().max(260.0_f32);
    let mut texts = Vec::new();
    let mut rects = Vec::new();
    collect_sidebar_painted_shapes(&last_shapes, sidebar_limit, &mut texts, &mut rects);

    if require_unelided_load {
        assert!(
            texts.iter().any(|(text, _, _)| text.trim() == "Load"),
            "theme '{}' ({label}): 'Load' button text was elided instead of rendering 'Load'; painted texts: {:?}",
            theme_def.id,
            texts
                .iter()
                .map(|(text, _, _)| text.as_str())
                .collect::<Vec<_>>()
        );
    }

    for (text, rect, clip) in &texts {
        let over_r = rect.right() - clip.right();
        let over_l = clip.left() - rect.left();
        assert!(
            over_r <= 0.5_f32 && over_l <= 0.5_f32,
            "theme '{}' ({label}): sidebar text {text:?} ({rect:?}) clipped horizontally by clip_rect ({clip:?}) (over_l={over_l:.1}, over_r={over_r:.1})",
            theme_def.id,
        );
    }

    for (rect, clip) in &rects {
        // Skip full-pane background fills if any; check control frames (height <= 200).
        if rect.height() <= 200.0_f32 && rect.width() >= 20.0_f32 {
            let over_r = rect.right() - clip.right();
            let over_l = clip.left() - rect.left();
            assert!(
                over_r <= 0.5_f32 && over_l <= 0.5_f32,
                "theme '{}' ({label}): sidebar control rect ({rect:?}) sliced horizontally by clip_rect ({clip:?}) (over_l={over_l:.1}, over_r={over_r:.1})",
                theme_def.id,
            );
        }
    }
}

fn collect_sidebar_painted_shapes(
    shapes: &[egui::epaint::ClippedShape],
    sidebar_right_bound: f32,
    texts: &mut Vec<(String, egui::Rect, egui::Rect)>,
    rects: &mut Vec<(egui::Rect, egui::Rect)>,
) {
    fn visit(
        shape: &egui::Shape,
        clip: egui::Rect,
        sidebar_right_bound: f32,
        texts: &mut Vec<(String, egui::Rect, egui::Rect)>,
        rects: &mut Vec<(egui::Rect, egui::Rect)>,
    ) {
        if let egui::Shape::Vec(children) = shape {
            for child in children {
                visit(child, clip, sidebar_right_bound, texts, rects);
            }
        } else if let egui::Shape::Rect(rect_shape) = shape {
            if rect_shape.rect.left() < sidebar_right_bound
                && rect_shape.rect.width() < sidebar_right_bound
            {
                rects.push((rect_shape.rect, clip));
            }
        } else if let egui::Shape::Text(text_shape) = shape {
            let rect = text_shape.galley.rect.translate(text_shape.pos.to_vec2());
            if rect.left() < sidebar_right_bound {
                texts.push((text_shape.galley.text().to_owned(), rect, clip));
            }
        }
    }
    for clipped in shapes {
        visit(
            &clipped.shape,
            clipped.clip_rect,
            sidebar_right_bound,
            texts,
            rects,
        );
    }
}

fn make_sample_data(name: &str) -> Arc<WrappedSpectrogramData> {
    let row0 = Array1::from_vec(vec![1.0_f64, 4.0_f64, 2.0_f64, 0.5_f64]);
    let row1 = Array1::from_vec(vec![2.0_f64, 8.0_f64, 3.0_f64, 1.0_f64]);
    Arc::new(WrappedSpectrogramData {
        calibration_coefficients: vec![100.0_f64, 0.0_f64],
        concat: 1,
        count_rate_queue: vec![10.0_f64, 14.0_f64],
        db_name: name.to_owned(),
        dose_rate_queue: vec![0.1_f64, 0.15_f64],
        duration: 65.0_f64,
        estimated_dose: 0.25_f64,
        gps_queue: vec![None, None],
        instrument: "MockDet".to_owned(),
        latest_spectrum: Some(row1.clone()),
        save_interval: 1.0_f64,
        spect_channels: 4,
        spectrogram: vec![row0, row1],
        start_date: 1_700_000_000.0_f64,
        status: SpectrogramState::Active,
        time_delta: 10.0_f64,
        timestamp_deque: vec![1_700_000_000.0_f64, 1_700_000_010.0_f64],
    })
}

fn make_test_settings(dir: &std::path::Path) -> Settings {
    let paths = Paths::with_overrides(
        PathOverrides::default()
            .config(dir.join("cfg"))
            .appdata(dir.join("app"))
            .last_opened_dir(dir.to_path_buf()),
    )
    .unwrap();
    Settings::builder().paths(paths).build().unwrap()
}

fn sidebar_clip_themes() -> Vec<craft_theme::ThemeDef> {
    use craft_theme::{RadiusSeed, ShapeSeed};

    let mut themes: Vec<craft_theme::ThemeDef> = craft_theme::builtins().to_vec();
    let mut capsule_mocha = luracs_core::theme::catppuccin_mocha();
    capsule_mocha.shape = Some(ShapeSeed {
        edge: None,
        knob: None,
        radius: Some(RadiusSeed {
            button: Some(999.0_f32),
            pill: Some(999.0_f32),
            ..Default::default()
        }),
        radius_offset: None,
        wells: None,
    });
    themes.push(capsule_mocha);
    themes
}
