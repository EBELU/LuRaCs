use super::helpers::*;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use ndarray::Array1;

use super::*;
use luracs_core::settings::{PathOverrides, Paths};
use luracs_core::spectrogram::SpectrogramState;

fn make_sample_data(name: &str) -> Arc<WrappedSpectrogramData> {
    let row0 = Array1::from_vec(vec![1.0, 4.0, 2.0, 0.5]);
    let row1 = Array1::from_vec(vec![2.0, 8.0, 3.0, 1.0]);
    Arc::new(WrappedSpectrogramData {
        db_name: name.to_string(),
        instrument: "MockDet".to_string(),
        calibration_coefficients: vec![100.0, 0.0],
        start_date: 1_700_000_000.0,
        duration: 65.0,
        concat: 1,
        spect_channels: 4,
        save_interval: 1.0,
        latest_spectrum: Some(row1.clone()),
        spectrogram: vec![row0, row1],
        timestamp_deque: vec![1_700_000_000.0, 1_700_000_010.0],
        time_delta: 10.0,
        estimated_dose: 0.25,
        status: SpectrogramState::Active,
        gps_queue: vec![None, None],
        count_rate_queue: vec![10.0, 14.0],
        dose_rate_queue: vec![0.1, 0.15],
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

#[test]
fn pending_message_renders_modal_and_clears_on_ok() {
    let dir = std::env::temp_dir().join(format!(
        "luracs_sg_pending_message_test_{}",
        std::process::id()
    ));
    drop(std::fs::create_dir_all(&dir));
    let settings = make_test_settings(&dir);

    struct State {
        screen: SpectrogramScreen,
        mgr: SpectrogramManager,
        data: HashMap<String, Arc<WrappedSpectrogramData>>,
        settings: Settings,
        devices: Vec<String>,
    }

    let mut screen = SpectrogramScreen::new(None);
    // Trigger pending_message the same way exporting with no spectrogram does.
    screen.begin_export(false);
    assert!(screen.pending_message.is_some());
    assert!(screen.has_open_modal());

    let mut harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(900.0, 600.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                st.screen
                    .render(ui, &st.mgr, &st.data, &st.settings, &st.devices);
            },
            State {
                screen,
                mgr: SpectrogramManager::new(),
                data: HashMap::new(),
                settings,
                devices: Vec::new(),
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
fn spectrogram_bar_plot_scales_proportionally_and_auto_checkbox_fits() {
    let dir = std::env::temp_dir().join("luracs_sg_proportional_test");
    drop(std::fs::create_dir_all(&dir));
    let settings = make_test_settings(&dir);

    let mut mgr = SpectrogramManager::new();
    mgr.spectrogram_registry.insert("sg_tall".to_string());
    let mut data_map = HashMap::new();
    data_map.insert("sg_tall".to_string(), make_sample_data("sg_tall"));

    struct State {
        screen: SpectrogramScreen,
        mgr: SpectrogramManager,
        data: HashMap<String, Arc<WrappedSpectrogramData>>,
        settings: Settings,
        devices: Vec<String>,
    }

    let mut harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(900.0, 900.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                st.screen
                    .render(ui, &st.mgr, &st.data, &st.settings, &st.devices);
            },
            State {
                screen: SpectrogramScreen::new(None),
                mgr,
                data: data_map,
                settings,
                devices: vec!["Det1".into()],
            },
        );

    harness.run();

    let bar_rect = harness.state().screen.last_bar_rect;
    let waterfall_rect = harness.state().screen.last_waterfall_rect;
    let lut_rect = harness.state().screen.last_lut_rect;

    assert!(
        (100.0..=220.0).contains(&bar_rect.height()),
        "bar plot height ({}) must be in [100.0, 220.0]",
        bar_rect.height()
    );
    assert!(
        waterfall_rect.height() >= 160.0,
        "waterfall height ({}) must be >= 160.0",
        waterfall_rect.height()
    );

    let auto_node = harness.get_by_label("Auto");
    let auto_rect = auto_node.rect();
    assert!(
        auto_rect.min.x >= lut_rect.min.x - 1.0
            && auto_rect.max.x <= lut_rect.max.x + 1.0
            && auto_rect.min.y >= lut_rect.min.y - 1.0
            && auto_rect.max.y <= lut_rect.max.y + 1.0,
        "Auto checkbox ({auto_rect:?}) must stay inside LUT rect ({lut_rect:?})"
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn spectrogram_waterfall_ticks_adapt_to_plot_height() {
    let short_ticks = super::plots::waterfall_y_tick_count(180.0, 14.0);
    assert!(
        short_ticks <= 5,
        "short waterfall (180px) must emit <= 5 Y-axis ticks, got {short_ticks}"
    );
    assert!(
        short_ticks >= 3,
        "short waterfall must emit at least 3 ticks, got {short_ticks}"
    );
    let tall_ticks = super::plots::waterfall_y_tick_count(600.0, 14.0);
    assert!(
        (6..=10).contains(&tall_ticks),
        "tall waterfall (600px) should emit 6..=10 ticks, got {tall_ticks}"
    );
}

#[test]
fn test_formatting_and_energy_axis_helpers() {
    assert_eq!(format_duration(0.0), "0");
    assert_eq!(format_duration(65.0), "1:05");
    assert_eq!(format_duration(3665.0), "1:01:05");

    assert_eq!(format_dose(0.25), (250.0, "nSv"));
    assert_eq!(format_dose(10.0), (10.0, "uSv"));
    assert_eq!(format_dose(1000.0), (1.0, "mSv"));

    let data = make_sample_data("sg1");
    let axis = energy_axis(&data).unwrap();
    assert_eq!(axis.as_slice().unwrap(), &[0.0, 100.0, 200.0, 300.0]);
    assert!(!epoch_to_local_string(1_700_000_000.0).is_empty());

    // Y-axis timestamp formatting & LUT defaults
    assert!(format_y_timestamp(0.0, false).is_empty());
    assert!(!format_y_timestamp(1_700_000_000.0, false).contains('\n'));
    assert!(format_y_timestamp(1_700_000_000.0, true).contains('\n'));

    let mut screen = SpectrogramScreen::new(None);
    assert!(screen.lut_auto);
    assert!(!screen.lut_initialized);

    // Per-spectrogram LUT state: first load starts at zoom-fit + Auto,
    // switching away and back preserves custom zoom/levels/Auto state,
    // and unloading resets so a later reload starts fresh.
    let mut mgr = SpectrogramManager::new();
    mgr.spectrogram_registry.insert("sg_a".to_string());
    mgr.spectrogram_registry.insert("sg_b".to_string());

    screen.selected_spectrogram = Some("sg_a".to_string());
    screen.sync_active_lut_state(&mgr);
    assert!(screen.lut_auto);
    assert!(screen.apply_lut_data(&[0.0, 5.0, 20.0], 20.0));
    assert!(screen.lut_auto);
    assert_eq!(screen.lut_state.levels, (0.0, 20.0));
    assert_eq!(screen.lut_state.view_range, (0.0, 20.0));

    // Customize sg_a (manual levels + zoomed histogram view).
    screen.lut_auto = false;
    screen.lut_state.set_levels(2.0, 8.0);
    screen.lut_state.view_range = (1.0, 10.0);

    // Switch to sg_b for the first time -> starts at zoom-fit + Auto.
    screen.selected_spectrogram = Some("sg_b".to_string());
    screen.sync_active_lut_state(&mgr);
    assert!(screen.lut_auto);
    assert!(!screen.lut_initialized);
    assert!(screen.apply_lut_data(&[0.0, 50.0, 100.0], 100.0));
    assert_eq!(screen.lut_state.levels, (0.0, 100.0));
    assert_eq!(screen.lut_state.view_range, (0.0, 100.0));

    // Switch back to sg_a -> preserves custom levels, zoom, and manual Auto=false.
    screen.selected_spectrogram = Some("sg_a".to_string());
    screen.sync_active_lut_state(&mgr);
    assert!(!screen.lut_auto);
    assert!(screen.lut_initialized);
    assert!(!screen.apply_lut_data(&[0.0, 5.0, 20.0], 20.0));
    assert_eq!(screen.lut_state.levels, (2.0, 8.0));
    assert_eq!(screen.lut_state.view_range, (1.0, 10.0));

    // Unload sg_a, switch to sg_b, then reload sg_a -> fresh zoom-fit + Auto.
    mgr.spectrogram_registry.remove("sg_a");
    screen.selected_spectrogram = Some("sg_b".to_string());
    screen.sync_active_lut_state(&mgr);
    assert!(screen.lut_auto);
    assert_eq!(screen.lut_state.levels, (0.0, 100.0));
    mgr.spectrogram_registry.insert("sg_a".to_string());
    screen.selected_spectrogram = Some("sg_a".to_string());
    screen.sync_active_lut_state(&mgr);
    assert!(screen.lut_auto);
    assert!(!screen.lut_initialized);

    // Time selector info text prints older -> newer with half-open duration
    screen.time_selector_enabled = true;
    screen.selector_range = (0.0, 2.0);
    let info = screen.build_info_text(&data);
    let older = epoch_to_local_string(1_700_000_000.0);
    let newer = epoch_to_local_string(1_700_000_010.0);
    assert!(info.contains(&format!("{older} -> {newer}")));
}

#[test]
fn test_kittest_edit_roi_dialog_apply_and_delete() {
    let dir = std::env::temp_dir().join("luracs_sg_edit_roi_test");
    drop(std::fs::create_dir_all(&dir));
    let settings = make_test_settings(&dir);

    let mut mgr = SpectrogramManager::new();
    mgr.spectrogram_registry.insert("sg_alpha".to_string());
    let tag = mgr.add_roi(luracs_core::NewSpectrogramRoi {
        e_region: (600.0, 720.0),
        alias: Some("Cs-137".into()),
        emission: None,
    });
    let roi = mgr.get_roi(&tag).unwrap().clone();

    let mut data_map = HashMap::new();
    data_map.insert("sg_alpha".to_string(), make_sample_data("sg_alpha"));

    struct State {
        screen: SpectrogramScreen,
        mgr: SpectrogramManager,
        data: HashMap<String, Arc<WrappedSpectrogramData>>,
        settings: Settings,
        devices: Vec<String>,
        actions: Vec<GuiAction>,
    }

    let mut screen = SpectrogramScreen::new(None);
    screen.edit_roi_dialog = Some(EditRoiDialogState::from_roi(&roi));

    let mut harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(1000.0, 680.0))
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
                screen,
                mgr,
                data: data_map,
                settings,
                devices: vec!["Det1".into()],
                actions: Vec::new(),
            },
        );
    harness.run();
    harness.get_by_label("Apply").click();
    harness.run();
    assert!(harness.state().screen.edit_roi_dialog.is_none());
    assert!(harness.state().actions.iter().any(|a| matches!(
        a,
        GuiAction::Command(cmd) if matches!(
            cmd.as_ref(),
            AppCommand::UpdateSpectrogramRoiBounds {
                recompute: true,
                ..
            }
        )
    )));
    assert!(harness.state().actions.iter().any(|a| matches!(
        a,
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
    assert!(harness.state().actions.iter().any(|a| matches!(
        a,
        GuiAction::Command(cmd) if matches!(
            cmd.as_ref(),
            AppCommand::RemoveSpectrogramRoi { tag: t } if t == &tag
        )
    )));

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn test_kittest_spectrogram_screen_controls_and_dialogs() {
    let dir = std::env::temp_dir().join("luracs_sg_screen_test");
    drop(std::fs::create_dir_all(&dir));
    let settings = make_test_settings(&dir);

    let mut mgr = SpectrogramManager::new();
    mgr.spectrogram_registry.insert("sg_alpha".to_string());
    let mut data_map = HashMap::new();
    data_map.insert("sg_alpha".to_string(), make_sample_data("sg_alpha"));

    struct State {
        screen: SpectrogramScreen,
        mgr: SpectrogramManager,
        data: HashMap<String, Arc<WrappedSpectrogramData>>,
        settings: Settings,
        devices: Vec<String>,
        actions: Vec<GuiAction>,
    }

    let mut harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(1000.0, 680.0))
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
                screen: SpectrogramScreen::new(None),
                mgr,
                data: data_map,
                settings,
                devices: vec!["Det1".into()],
                actions: Vec::new(),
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
fn test_sg_roi_hit_test_and_drag_bounds() {
    let mut reg = HashMap::new();
    reg.insert(
        "SG_ROI_0".to_string(),
        SpectrogramRoi {
            tag: "SG_ROI_0".to_string(),
            alias: "Outer".to_string(),
            e_region: (100.0, 400.0),
            movable: true,
            emission: None,
        },
    );
    reg.insert(
        "SG_ROI_1".to_string(),
        SpectrogramRoi {
            tag: "SG_ROI_1".to_string(),
            alias: "Inner".to_string(),
            e_region: (200.0, 260.0),
            movable: true,
            emission: None,
        },
    );
    let x_to_px = |x: f64| x as f32;
    let idle = SgRoiInteraction::Idle;

    // Edge hit takes priority over interior.
    assert_eq!(
        hit_test_sg_rois(&reg, &idle, &x_to_px, 102.0),
        Some(("SG_ROI_0".to_string(), Some(Edge::Lower)))
    );
    assert_eq!(
        hit_test_sg_rois(&reg, &idle, &x_to_px, 258.0),
        Some(("SG_ROI_1".to_string(), Some(Edge::Upper)))
    );
    // Nested interior prefers the narrowest ROI so inner ROI stays selectable.
    assert_eq!(
        hit_test_sg_rois(&reg, &idle, &x_to_px, 230.0),
        Some(("SG_ROI_1".to_string(), None))
    );
    // Outer interior outside inner ROI hits outer.
    assert_eq!(
        hit_test_sg_rois(&reg, &idle, &x_to_px, 150.0),
        Some(("SG_ROI_0".to_string(), None))
    );
    // Outside all ROIs returns None.
    assert_eq!(hit_test_sg_rois(&reg, &idle, &x_to_px, 50.0), None);

    // Edge drag clamps to min width and axis bounds.
    assert_eq!(
        compute_sg_roi_drag_bounds((100.0, 200.0), Some(Edge::Lower), 0.0, 140.0, (0.0, 500.0)),
        (140.0, 200.0)
    );
    assert_eq!(
        compute_sg_roi_drag_bounds((100.0, 200.0), Some(Edge::Upper), 0.0, 900.0, (0.0, 500.0)),
        (100.0, 500.0)
    );
    let collapsed =
        compute_sg_roi_drag_bounds((100.0, 200.0), Some(Edge::Lower), 0.0, 250.0, (0.0, 500.0));
    assert!(collapsed.1 - collapsed.0 >= MIN_SG_ROI_WIDTH - 1e-9);

    // Interior translation preserves width at both lower and upper axis limits.
    assert_eq!(
        compute_sg_roi_drag_bounds((100.0, 200.0), None, 150.0, 200.0, (0.0, 500.0)),
        (150.0, 250.0)
    );
    assert_eq!(
        compute_sg_roi_drag_bounds((100.0, 200.0), None, 150.0, 490.0, (0.0, 500.0)),
        (400.0, 500.0)
    );
    assert_eq!(
        compute_sg_roi_drag_bounds((100.0, 200.0), None, 150.0, 10.0, (0.0, 500.0)),
        (0.0, 100.0)
    );
}

#[test]
fn test_square_pixel_waterfall_padding_and_y_limits() {
    use super::helpers::{padded_waterfall_rows, square_pixel_y_limits};

    // 1024 channels in an 800x400 viewport -> needs 512 rows for 1:1 square pixels.
    assert_eq!(padded_waterfall_rows(50, 1024, (800.0, 400.0)), 512);
    // When data already exceeds the viewport square-pixel height, keep n_rows verbatim.
    assert_eq!(padded_waterfall_rows(700, 1024, (800.0, 400.0)), 700);

    // Calibrated energy axis: x_scale = 2.5 keV/ch, 1024 channels -> span 2560 keV.
    // Full X view in 800x400 viewport -> visible Y span = 1024 * (400/800) = 512 rows.
    let (y_lo, y_hi) =
        square_pixel_y_limits((0.0, 2560.0), 2.5, (800.0, 400.0), 700.0, 700.0, None, true);
    assert!((y_hi - 700.0).abs() < 1e-9);
    assert!((y_hi - y_lo - 512.0).abs() < 1e-9);

    // Zoomed in 4x on X (256 cols visible) -> visible Y span = 128 rows (1:1 square pixels).
    let (z_lo, z_hi) = square_pixel_y_limits(
        (500.0, 1140.0),
        2.5,
        (800.0, 400.0),
        700.0,
        700.0,
        Some((200.0, 400.0)),
        false,
    );
    assert!((z_hi - z_lo - 128.0).abs() < 1e-9);
    // Preserves Y center (300.0) when not pinned to top.
    assert!(f64::mul_add(z_lo + z_hi, 0.5, -300.0).abs() < 1e-9);
}

#[test]
fn test_spectrogram_sidebar_controls_never_elide_or_clip_under_pill_themes_and_narrow_pane() {
    use craft_theme::{RadiusSeed, ShapeSeed};
    use craft_ui_contract::runtime::frame::{FrameInput, set_input, take_output};
    use luracs_egui_kit::theme_egui::{
        CraftAppearance, Density, Scheme, apply_appearance, craft_root_env,
    };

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
            match shape {
                egui::Shape::Vec(children) => {
                    for c in children {
                        visit(c, clip, sidebar_right_bound, texts, rects);
                    }
                }
                egui::Shape::Rect(rs) => {
                    if rs.rect.left() < sidebar_right_bound && rs.rect.width() < sidebar_right_bound
                    {
                        rects.push((rs.rect, clip));
                    }
                }
                egui::Shape::Text(ts) => {
                    let r = ts.galley.rect.translate(ts.pos.to_vec2());
                    if r.left() < sidebar_right_bound {
                        texts.push((ts.galley.text().to_owned(), r, clip));
                    }
                }
                _ => {}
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

    let dir = std::env::temp_dir().join(format!(
        "luracs_sg_clip_test_{}",
        std::process::id()
    ));
    drop(std::fs::create_dir_all(&dir));
    let settings = make_test_settings(&dir);
    let mgr = SpectrogramManager::new();
    let data_map: HashMap<String, Arc<WrappedSpectrogramData>> = HashMap::new();
    let devices: Vec<String> = vec!["Det1".into()];

    let mut themes: Vec<craft_theme::ThemeDef> = craft_theme::builtins().to_vec();
    let mut capsule_mocha = luracs_core::theme::catppuccin_mocha();
    capsule_mocha.shape = Some(ShapeSeed {
        radius: Some(RadiusSeed {
            button: Some(999.0),
            pill: Some(999.0),
            ..Default::default()
        }),
        radius_offset: None,
        edge: None,
        knob: None,
        wells: None,
    });
    themes.push(capsule_mocha);

    for theme_def in &themes {
        for &(label, size, require_unelided_load) in &[
            ("survey_half", egui::vec2(620.0, 500.0), true),
            ("narrow_pane", egui::vec2(480.0, 420.0), false),
        ] {
            let ctx = egui::Context::default();
            luracs_egui_kit::install_craft_runtime(&ctx);
            ctx.set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
            apply_appearance(
                &ctx,
                theme_def,
                CraftAppearance {
                    scheme: Scheme::Quiet,
                    brightness: None,
                    density: Density::Comfortable,
                    ..Default::default()
                },
                14.0,
            );

            let mut screen = SpectrogramScreen::new(None);
            let mut last_shapes = Vec::new();
            // Run 3 frames with active Craft FrameInput so capsule/pill theme + ScrollArea state apply.
            for frame_idx in 0..3 {
                drop(take_output(&ctx));
                set_input(&ctx, FrameInput::new(craft_root_env(&ctx)));
                let raw_input = egui::RawInput {
                    time: Some(f64::from(frame_idx) * 0.016),
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                };
                let mut out = ctx.run_ui(raw_input, |ui| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ui, |ui| {
                            screen.render(ui, &mgr, &data_map, &settings, &devices);
                        });
                });
                out.textures_delta.clear();
                last_shapes = out.shapes;
            }

            let sidebar_limit = screen.last_waterfall_rect.left().max(260.0);
            let mut texts = Vec::new();
            let mut rects = Vec::new();
            collect_sidebar_painted_shapes(&last_shapes, sidebar_limit, &mut texts, &mut rects);

            if require_unelided_load {
                assert!(
                    texts.iter().any(|(t, _, _)| t.trim() == "Load"),
                    "theme '{}' ({label}): 'Load' button text was elided instead of rendering 'Load'; painted texts: {:?}",
                    theme_def.id,
                    texts.iter().map(|(t, _, _)| t.as_str()).collect::<Vec<_>>()
                );
            }

            for (text, r, clip) in &texts {
                let over_r = r.right() - clip.right();
                let over_l = clip.left() - r.left();
                assert!(
                    over_r <= 0.5 && over_l <= 0.5,
                    "theme '{}' ({label}): sidebar text {:?} ({r:?}) clipped horizontally by clip_rect ({clip:?}) (over_l={over_l:.1}, over_r={over_r:.1})",
                    theme_def.id,
                    text
                );
            }

            for (r, clip) in &rects {
                // Skip full-pane background fills if any; check control frames (height <= 200).
                if r.height() <= 200.0 && r.width() >= 20.0 {
                    let over_r = r.right() - clip.right();
                    let over_l = clip.left() - r.left();
                    assert!(
                        over_r <= 0.5 && over_l <= 0.5,
                        "theme '{}' ({label}): sidebar control rect ({r:?}) sliced horizontally by clip_rect ({clip:?}) (over_l={over_l:.1}, over_r={over_r:.1})",
                        theme_def.id,
                    );
                }
            }
        }
    }

    drop(std::fs::remove_dir_all(&dir));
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
        99.0f32, 99.0, 99.0, // pad row 0 (must remain untouched)
        10.0, 5.0, 0.0, // real row 0
        20.0, 5.0, 0.0, // real row 1
        30.0, 5.0, 12.0, // real row 2
    ];

    let (z_min, z_max) = helpers::z_score_waterfall_in_time(&mut data, pad_rows, n_rows, channels);

    // Padded row untouched
    assert_eq!(&data[0..3], &[99.0, 99.0, 99.0]);

    // Channel 0
    let z0 = (10.0f64 - 20.0) / (200.0f64 / 3.0).sqrt();
    assert!((f64::from(data[3]) - z0).abs() < 1e-5);
    assert!(data[6].abs() < 1e-6);
    assert!((f64::from(data[9]) - (-z0)).abs() < 1e-5);

    // Channel 1 (zero variance -> 0.0, no NaN)
    assert_eq!(data[4], 0.0);
    assert_eq!(data[7], 0.0);
    assert_eq!(data[10], 0.0);

    // Channel 2 (transient spike in row 2)
    let std2 = (32.0f64).sqrt();
    assert!((f64::from(data[5]) - (-4.0 / std2)).abs() < 1e-5);
    assert!((f64::from(data[8]) - (-4.0 / std2)).abs() < 1e-5);
    assert!((f64::from(data[11]) - (8.0 / std2)).abs() < 1e-5);

    assert!((f64::from(z_min) - z0).abs() < 1e-5);
    assert!((f64::from(z_max) - (8.0 / std2)).abs() < 1e-5);

    // Single-row edge case produces 0.0 with no NaN
    let mut single = vec![42.0f32, 7.0];
    let (s_min, s_max) = helpers::z_score_waterfall_in_time(&mut single, 0, 1, 2);
    assert_eq!(single, vec![0.0, 0.0]);
    assert_eq!((s_min, s_max), (0.0, 0.0));
}
