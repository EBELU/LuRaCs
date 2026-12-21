struct TestApp {
    core: luracs_core::AppCore,
}

fn make_headless_app(dir: &std::path::Path) -> TestApp {
    use luracs_core::logging::LogBuffer;
    use luracs_core::{AppCore, IoManager, RoiManager, SpectrogramManager, SpectrumManager};
    use std::sync::Arc;

    drop(std::fs::create_dir_all(dir));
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
    let sm = SpectrumManager::new(
        ColorScheme::default(),
        dir.join("app").join("unique_instrument_library"),
        std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../resources/nuclide_data"
        )),
    )
    .unwrap();
    let io = IoManager::from_settings(&settings.read_settings());
    let rm = RunManager::new(16, Default::default()).unwrap();
    let sg = SpectrogramManager::new();
    let tm = ThemeManager::in_memory(None);
    let log_buffer = Arc::new(LogBuffer::new(100));
    TestApp {
        core: AppCore::new(settings, rm, sm, RoiManager::new(), sg, io, Some(tm), log_buffer),
    }
}

use super::*;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use luracs_core::settings::{PathOverrides, Paths};
use luracs_core::theme::ColorScheme;
use luracs_core::theme::ThemeRegistry;

#[test]
fn os_close_reverts_active_live_preview_after_discard_confirmation() {
    use luracs_egui_kit::theme_egui::apply_startup_theme;
    use luracs_egui_kit::theme_egui::{Density, tokens_from_ctx};

    let dir = std::env::temp_dir().join(format!(
        "luracs_test_settings_os_close_revert_{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&dir));
    let app = make_headless_app(&dir);
    let initial_theme_settings = app.core.settings.read_settings().theme.clone();
    let initial_theme_def = app.core.theme_manager().unwrap().current().clone();
    let mut dlg = SettingsDialog::new();
    dlg.open_with(&app.core.settings.read_settings());

    struct HarnessState {
        dlg: SettingsDialog,
        app: TestApp,
        modals: Vec<Modal>,
    }

    let mut harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(720.0, 560.0))
        .with_max_steps(10)
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut HarnessState| {
                st.dlg.render(
                    ui,
                    &st.app.core.settings,
                    st.app.core.theme_manager().unwrap(),
                    st.app.core.run_manager(),
                    &mut st.modals,
                );
            },
            HarnessState {
                dlg,
                app,
                modals: Vec::new(),
            },
        );

    apply_startup_theme(&harness.ctx, &initial_theme_def, &initial_theme_settings);
    harness.run();
    assert_eq!(tokens_from_ctx(&harness.ctx).density, Density::Comfortable);

    // Trigger a live preview change.
    harness.get_by_label("Compact").click();
    harness.run();
    assert_eq!(tokens_from_ctx(&harness.ctx).density, Density::Compact);
    assert!(harness.state().dlg.has_live_preview());

    // Simulate OS window close (×) -> opens discard modal.
    let settings_vp = egui::ViewportId::from_hash_of(VIEWPORT_ID);
    harness
        .input_mut()
        .viewports
        .entry(settings_vp)
        .or_default()
        .events
        .push(egui::ViewportEvent::Close);
    harness
        .input_mut()
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .events
        .push(egui::ViewportEvent::Close);
    harness.run();
    assert!(harness.state().dlg.open);
    assert_eq!(harness.state().modals.len(), 1);

    // Confirm discard -> closes dialog and reverts live preview to Comfortable.
    harness.get_by_label("OK").click();
    harness.run();
    assert!(!harness.state().dlg.open);
    assert!(!harness.state().dlg.has_live_preview());
    assert_eq!(tokens_from_ctx(&harness.ctx).density, Density::Comfortable);

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn repeated_os_close_while_dirty_does_not_push_duplicate_discard_modal() {
        use egui_kittest::kittest::Queryable;

    let dir = std::env::temp_dir().join(format!(
        "luracs_settings_dup_discard_test_{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&dir));
    let app = make_headless_app(&dir);
    let mut dlg = SettingsDialog::new();
    dlg.open_with(&app.core.settings.read_settings());

    struct HarnessState {
        dlg: SettingsDialog,
        app: TestApp,
        modals: Vec<Modal>,
    }

    let mut harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(720.0, 560.0))
        .with_max_steps(10)
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut HarnessState| {
                st.dlg.render(
                    ui,
                    &st.app.core.settings,
                    st.app.core.theme_manager().unwrap(),
                    st.app.core.run_manager(),
                    &mut st.modals,
                );
            },
            HarnessState {
                dlg,
                app,
                modals: Vec::new(),
            },
        );

    harness.run();
    harness.get_by_label("Plotting").click();
    harness.run();
    harness.get_by_label("Tabbed spectrum view").click();
    harness.run();

    // First Cancel click pushes DiscardSettingsChanges.
    harness.get_by_label("Cancel").click();
    harness.run();
    assert_eq!(harness.state().modals.len(), 1);

    // Simulate a repeated OS close request while DiscardSettingsChanges is already open
    // (targeting both SettingsDialog's viewport ID and ROOT for single-viewport harnesses).
    let settings_vp = egui::ViewportId::from_hash_of(VIEWPORT_ID);
    harness
        .input_mut()
        .events
        .push(egui::Event::WindowFocused(true));
    harness
        .input_mut()
        .viewports
        .entry(settings_vp)
        .or_default()
        .events
        .push(egui::ViewportEvent::Close);
    harness
        .input_mut()
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .events
        .push(egui::ViewportEvent::Close);
    harness.step();
    assert_eq!(
        harness.state().modals.len(),
        1,
        "repeated OS close while DiscardSettingsChanges is open must not push duplicate modals"
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn settings_apply_gated_on_dirty_and_sidebar_non_movable() {
        use egui_kittest::kittest::NodeT;

    let dir = std::env::temp_dir().join("luracs_settings_t9_test");
    drop(std::fs::remove_dir_all(&dir));
    let app = make_headless_app(&dir);

    let mut dlg = SettingsDialog::new();
    dlg.open_with(&app.core.settings.read_settings());

    struct State {
        dlg: SettingsDialog,
        app: TestApp,
        modal_stack: Vec<Modal>,
    }

    let mut harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(720.0, 560.0))
        .with_max_steps(10)
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                st.dlg.render(
                    ui,
                    &st.app.core.settings,
                    st.app.core.theme_manager().unwrap(),
                    st.app.core.run_manager(),
                    &mut st.modal_stack,
                );
            },
            State {
                dlg,
                app,
                modal_stack: Vec::new(),
            },
        );
    harness.run();

    // 1. Apply must be disabled when !dirty.
    let apply_btn = harness.get_by_label("Apply");
    assert!(
        apply_btn.accesskit_node().is_disabled(),
        "Apply button must be disabled when settings are not dirty"
    );

    // 2. Sidebar and content render inside [720, 560] with resizable Split::horizontal
    // (no collapsible header toggle; heading + separator) and sidebar width clamped to [150, 220].
    let sidebar_w = harness.state().dlg.last_sidebar_rect.width();
    assert!(
        (150.0..=220.0).contains(&sidebar_w),
        "settings sidebar width ({sidebar_w}) must be clamped within [150, 220]"
    );
    harness.get_by_label("Plotting").click();
    harness.run();
    assert_eq!(
        harness.state().dlg.selected_nav,
        SettingsNavSelection::App(AppSettingsSection::Plotting)
    );

    // 3. Mutating a setting enables Apply.
    harness.get_by_label("Tabbed spectrum view").click();
    harness.run();
    let apply_btn = harness.get_by_label("Apply");
    assert!(
        !apply_btn.accesskit_node().is_disabled(),
        "Apply button must be enabled when settings are dirty"
    );

    // 4. Escape does not close while dirty; after Apply (clean), Escape closes via ViewportShell.
    harness.key_press(egui::Key::Escape);
    harness.step();
    assert!(
        harness.state().dlg.open,
        "Escape must not close Settings while dirty"
    );

    harness.get_by_label("Apply").click();
    harness.run();
    harness.key_press(egui::Key::Escape);
    harness.step();
    assert!(
        !harness.state().dlg.open,
        "Escape must close Settings via ViewportShell when clean"
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn settings_craft_appearance_live_preview_cancel_apply_and_startup_restore() {
    use luracs_egui_kit::theme_egui::apply_startup_theme;
    use luracs_egui_kit::theme_egui::{Brightness, Density, Scheme, tokens_from_ctx};

    let dir = std::env::temp_dir().join(format!(
        "luracs_test_settings_craft_stage_{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&dir));
    let app = make_headless_app(&dir);
    let initial_theme_settings = app.core.settings.read_settings().theme.clone();
    let initial_theme_def = app.core.theme_manager().unwrap().current().clone();
    let mut dlg = SettingsDialog::new();
    dlg.open_with(&app.core.settings.read_settings());

    struct HarnessState {
        dlg: SettingsDialog,
        app: TestApp,
        modals: Vec<Modal>,
    }

    let mut harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(720.0, 560.0))
        .with_max_steps(10)
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut HarnessState| {
                st.dlg.render(
                    ui,
                    &st.app.core.settings,
                    st.app.core.theme_manager().unwrap(),
                    st.app.core.run_manager(),
                    &mut st.modals,
                );
            },
            HarnessState {
                dlg,
                app,
                modals: Vec::new(),
            },
        );

    // Apply initial startup theme to the test harness ctx so tokens reflect committed state.
    apply_startup_theme(&harness.ctx, &initial_theme_def, &initial_theme_settings);
    let baseline_tokens = tokens_from_ctx(&harness.ctx);
    harness.run();
    assert_eq!(tokens_from_ctx(&harness.ctx).scheme, Scheme::Flat);
    assert_eq!(tokens_from_ctx(&harness.ctx).density, Density::Comfortable);
    assert_eq!(
        tokens_from_ctx(&harness.ctx).typography.body,
        initial_theme_settings.font_size as f32
    );
    assert!(
        !harness
            .state()
            .dlg
            .is_dirty(&harness.state().app.core.settings.read_settings())
    );

    // Live preview all 4 appearance controls:
    // 1. UI Density -> Compact
    harness.get_by_label("Compact").click();
    harness.run();
    assert_eq!(tokens_from_ctx(&harness.ctx).density, Density::Compact);
    assert_eq!(tokens_from_ctx(&harness.ctx).size.rail_width, 36.0);

    // 3. Craft Tone -> Light (via CraftSelect popup)
    harness
        .get_by_role_and_label(egui::accesskit::Role::ComboBox, "Craft Tone")
        .click();
    harness.run();
    harness.get_by_label("Light").click();
    harness.run();
    assert_eq!(tokens_from_ctx(&harness.ctx).brightness, Brightness::Light);
    assert!(!tokens_from_ctx(&harness.ctx).dark_mode);

    // 4. Font size -> increment via slider keyboard step (deferred until Apply so the slider never shifts mid-drag)
    harness
        .get_by_role_and_label(egui::accesskit::Role::Slider, "Font size")
        .focus();
    harness.key_press(egui::Key::ArrowRight);
    harness.run();
    let previewed_font_size = harness.state().dlg.draft.font_size;
    assert_ne!(previewed_font_size, initial_theme_settings.font_size);
    assert_eq!(
        tokens_from_ctx(&harness.ctx).typography.body,
        initial_theme_settings.font_size as f32
    );

    // 5. Theme -> Catppuccin Latte (clears Craft Tone override and shows light theme palette)
    harness
        .get_by_role_and_label(egui::accesskit::Role::ComboBox, "Theme")
        .click();
    harness.run();
    harness.get_by_label("Catppuccin Latte").click();
    harness.run();
    assert_eq!(
        harness.state().dlg.draft.theme_name,
        luracs_core::theme::names::CATPPUCCIN_LATTE
    );
    assert_eq!(harness.state().dlg.draft.appearance.brightness, None);
    assert!(!tokens_from_ctx(&harness.ctx).dark_mode);

    assert!(
        harness
            .state()
            .dlg
            .is_dirty(&harness.state().app.core.settings.read_settings()),
        "live-previewed appearance changes must mark settings dirty"
    );

    // Cancel -> opens discard modal; OK discard reverts ALL 5 back to committed baseline.
    harness.get_by_label("Cancel").click();
    harness.run();
    assert!(harness.state().dlg.open);
    harness.get_by_label("OK").click();
    harness.run();
    assert!(!harness.state().dlg.open);

    let reverted = tokens_from_ctx(&harness.ctx);
    assert_eq!(reverted.scheme, baseline_tokens.scheme);
    assert_eq!(reverted.brightness, baseline_tokens.brightness);
    assert_eq!(reverted.density, baseline_tokens.density);
    assert_eq!(reverted.dark_mode, baseline_tokens.dark_mode);
    assert_eq!(reverted.typography.body, baseline_tokens.typography.body);
    assert_eq!(
        reverted.colors.surface.panel,
        baseline_tokens.colors.surface.panel
    );

    // Reopen, select Dark + Compact, and Apply -> commits to ctx, persists to disk,
    // and restores identically via apply_startup_theme.
    {
        let st = harness.state_mut();
        st.dlg.open_with(&st.app.core.settings.read_settings());
    }
    harness.run();
    harness.get_by_label("Compact").click();
    harness.run();
    harness.state_mut().dlg.draft.appearance.brightness = Some(Brightness::Dark);
    harness.run();
    harness.get_by_label("Apply").click();
    harness.run();

    let applied_tokens = tokens_from_ctx(&harness.ctx);
    assert_eq!(applied_tokens.scheme, Scheme::Flat);
    assert_eq!(applied_tokens.brightness, Brightness::Dark);
    assert_eq!(applied_tokens.density, Density::Compact);
    assert!(
        !harness
            .state()
            .dlg
            .is_dirty(&harness.state().app.core.settings.read_settings())
    );

    // Verify persisted into settings.theme, written to config.toml, and startup-restored identically.
    {
        let s = harness.state().app.core.settings.read_settings();
        assert_eq!(s.theme.craft_brightness.as_deref(), Some("dark"));
        assert_eq!(s.theme.craft_density.as_deref(), Some("compact"));
        let paths = s.paths.clone();
        drop(s);
        let mut reloaded = Settings::with_paths(paths);
        reloaded.load().unwrap();
        assert_eq!(reloaded.theme.craft_brightness.as_deref(), Some("dark"));
        assert_eq!(reloaded.theme.craft_density.as_deref(), Some("compact"));

        let fresh_ctx = egui::Context::default();
        apply_startup_theme(&fresh_ctx, &initial_theme_def, &reloaded.theme);
        let restored = tokens_from_ctx(&fresh_ctx);
        assert_eq!(restored.scheme, applied_tokens.scheme);
        assert_eq!(restored.brightness, applied_tokens.brightness);
        assert_eq!(restored.density, applied_tokens.density);
        assert_eq!(restored.typography.body, applied_tokens.typography.body);
    }

    // Clearing craft_brightness back to Theme Default (None) omits it from config.toml.
    harness.state_mut().dlg.draft.appearance.brightness = None;
    harness.run();
    assert!(
        harness
            .state()
            .dlg
            .is_dirty(&harness.state().app.core.settings.read_settings())
    );
    harness.get_by_label("Apply").click();
    harness.run();

    {
        let s = harness.state().app.core.settings.read_settings();
        assert_eq!(s.theme.craft_brightness, None);
        let settings_path = s.paths.settings_file.clone();
        drop(s);
        let raw = std::fs::read_to_string(&settings_path).unwrap();
        assert!(
            !raw.contains("craft_brightness"),
            "clearing craft_brightness to None must omit it from config.toml, got:\n{raw}"
        );
    }

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn settings_layouts_section_displays_path_and_emits_actions() {
        use luracs_egui_kit::GuiAction;

    let dir = std::env::temp_dir().join(format!(
        "luracs_settings_layouts_section_test_{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&dir));
    let app = make_headless_app(&dir);
    let expected_path = LayoutStore::layouts_path_from_persistence(
        &app.core.settings.read_settings().paths.persistence_file,
    );

    let mut dlg = SettingsDialog::new();
    dlg.open_with(&app.core.settings.read_settings());

    struct HarnessState {
        dlg: SettingsDialog,
        app: TestApp,
        modals: Vec<Modal>,
    }

    let mut harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(720.0, 560.0))
        .with_max_steps(10)
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut HarnessState| {
                st.dlg.render(
                    ui,
                    &st.app.core.settings,
                    st.app.core.theme_manager().unwrap(),
                    st.app.core.run_manager(),
                    &mut st.modals,
                );
            },
            HarnessState {
                dlg,
                app,
                modals: Vec::new(),
            },
        );

    harness.run();
    harness.get_by_label("Layouts").click();
    harness.run();
    assert_eq!(
        harness.state().dlg.selected_nav,
        SettingsNavSelection::App(AppSettingsSection::Layouts)
    );
    assert!(
        harness
            .query_by_label(expected_path.display().to_string().as_str())
            .is_some(),
        "Layouts section must display layouts.json path"
    );
    assert!(harness.query_by_label("Export Layouts…").is_some());
    assert!(harness.query_by_label("Import Layouts…").is_some());

    harness.get_by_label("Reset All Built-in Presets").click();
    harness.run();
    let actions = harness.state_mut().dlg.gui_actions.drain();
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, GuiAction::ResetBuiltInLayouts)),
        "clicking Reset All Built-in Presets must emit GuiAction::ResetBuiltInLayouts"
    );

    let export_path = dir.join("exported_layouts.json");
    harness
        .state_mut()
        .dlg
        .layout_file_slot
        .set_ready_for_test(LayoutFileResult::Export(Some(export_path.clone())));
    harness.run();
    let actions = harness.state_mut().dlg.gui_actions.drain();
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, GuiAction::ExportLayouts(p) if p == &export_path)),
        "completed export file slot must emit GuiAction::ExportLayouts"
    );

    let import_path = dir.join("imported_layouts.json");
    harness
        .state_mut()
        .dlg
        .layout_file_slot
        .set_ready_for_test(LayoutFileResult::Import(Some(import_path.clone())));
    harness.run();
    let actions = harness.state_mut().dlg.gui_actions.drain();
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, GuiAction::ImportLayouts(p) if p == &import_path)),
        "completed import file slot must emit GuiAction::ImportLayouts"
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn test_settings_dialog_density_live_preview_cancel_apply_and_persist() {
    use luracs_egui_kit::theme_egui::{Density, tokens_from_ctx};

    let dir = std::env::temp_dir().join(format!(
        "luracs_test_settings_density_{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&dir));
    let app = make_headless_app(&dir);
    let mut dlg = SettingsDialog::new();
    dlg.open_with(&app.core.settings.read_settings());

    struct State {
        app: TestApp,
        dlg: SettingsDialog,
        modals: Vec<Modal>,
    }

    let mut harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(820.0, 620.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                let tm = st.app.core.theme_manager().unwrap();
                st.dlg.render(
                    ui,
                    &st.app.core.settings,
                    tm,
                    st.app.core.run_manager(),
                    &mut st.modals,
                );
            },
            State {
                app,
                dlg,
                modals: Vec::new(),
            },
        );

    harness.run();
    assert_eq!(tokens_from_ctx(&harness.ctx).density, Density::Comfortable);

    // Click "Compact" -> live previews Density::Compact and marks dirty.
    harness.get_by_label("Compact").click();
    harness.run();
    assert_eq!(tokens_from_ctx(&harness.ctx).density, Density::Compact);
    assert!(
        harness
            .state()
            .dlg
            .is_dirty(&harness.state().app.core.settings.read_settings())
    );

    // Cancel + OK discard -> reverts ctx back to Density::Comfortable.
    harness.get_by_label("Cancel").click();
    harness.run();
    harness.get_by_label("OK").click();
    harness.run();
    assert!(!harness.state().dlg.open);
    assert_eq!(tokens_from_ctx(&harness.ctx).density, Density::Comfortable);

    // Reopen, click Compact, and Apply -> commits and persists to config.toml.
    {
        let st = harness.state_mut();
        st.dlg.open_with(&st.app.core.settings.read_settings());
    }
    harness.run();
    harness.get_by_label("Compact").click();
    harness.run();
    harness.get_by_label("Apply").click();
    harness.run();

    assert_eq!(tokens_from_ctx(&harness.ctx).density, Density::Compact);
    assert!(
        !harness
            .state()
            .dlg
            .is_dirty(&harness.state().app.core.settings.read_settings())
    );
    {
        let s = harness.state().app.core.settings.read_settings();
        assert_eq!(s.theme.craft_density.as_deref(), Some("compact"));
        let paths = s.paths.clone();
        drop(s);
        let mut reloaded = Settings::with_paths(paths);
        reloaded.load().unwrap();
        assert_eq!(reloaded.theme.craft_density.as_deref(), Some("compact"));
    }

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn test_settings_dialog_ui_font_live_preview_cancel_apply_and_persist() {
    use luracs_egui_kit::theme_egui::{UiFont, apply_startup_theme, installed_ui_font};

    let dir = std::env::temp_dir().join(format!(
        "luracs_test_settings_ui_font_{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&dir));
    let app = make_headless_app(&dir);
    let initial_theme_def = app.core.theme_manager().unwrap().current().clone();
    let mut dlg = SettingsDialog::new();
    dlg.open_with(&app.core.settings.read_settings());

    struct State {
        app: TestApp,
        dlg: SettingsDialog,
        modals: Vec<Modal>,
    }

    let mut harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(820.0, 620.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                let tm = st.app.core.theme_manager().unwrap();
                st.dlg.render(
                    ui,
                    &st.app.core.settings,
                    tm,
                    st.app.core.run_manager(),
                    &mut st.modals,
                );
            },
            State {
                app,
                dlg,
                modals: Vec::new(),
            },
        );

    harness.run();
    assert_eq!(installed_ui_font(&harness.ctx), UiFont::Inter);

    // Click "System" -> live previews UiFont::System and marks dirty.
    harness.get_by_label("System").click();
    harness.run();
    assert_eq!(installed_ui_font(&harness.ctx), UiFont::System);
    assert!(
        harness
            .state()
            .dlg
            .is_dirty(&harness.state().app.core.settings.read_settings())
    );

    // Cancel + OK discard -> reverts ctx back to UiFont::Inter.
    harness.get_by_label("Cancel").click();
    harness.run();
    harness.get_by_label("OK").click();
    harness.run();
    assert!(!harness.state().dlg.open);
    assert_eq!(installed_ui_font(&harness.ctx), UiFont::Inter);

    // Reopen, click "System", and Apply -> commits, persists to config.toml, and startup-restores.
    {
        let st = harness.state_mut();
        st.dlg.open_with(&st.app.core.settings.read_settings());
    }
    harness.run();
    harness.get_by_label("System").click();
    harness.run();
    harness.get_by_label("Apply").click();
    harness.run();

    assert_eq!(installed_ui_font(&harness.ctx), UiFont::System);
    assert!(
        !harness
            .state()
            .dlg
            .is_dirty(&harness.state().app.core.settings.read_settings())
    );
    {
        let s = harness.state().app.core.settings.read_settings();
        assert_eq!(s.theme.craft_ui_font.as_deref(), Some("system"));
        let paths = s.paths.clone();
        drop(s);
        let mut reloaded = Settings::with_paths(paths);
        reloaded.load().unwrap();
        assert_eq!(reloaded.theme.craft_ui_font.as_deref(), Some("system"));

        let fresh_ctx = egui::Context::default();
        luracs_egui_kit::install_craft_runtime(&fresh_ctx);
        apply_startup_theme(&fresh_ctx, &initial_theme_def, &reloaded.theme);
        assert_eq!(installed_ui_font(&fresh_ctx), UiFont::System);
    }

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn test_settings_dialog_kittest_sections_and_helpers() {
    assert_eq!(DrawMode::from_flags(true, false), DrawMode::Pen);
    assert_eq!(DrawMode::from_flags(false, true), DrawMode::Brush);
    assert_eq!(DrawMode::from_flags(true, true), DrawMode::Both);
    assert_eq!(DrawMode::Pen.to_flags(), (true, false));
    assert_eq!(DrawMode::Brush.to_flags(), (false, true));
    assert_eq!(DrawMode::Both.to_flags(), (true, true));
    assert_eq!(color_scheme_label(ColorScheme::Mpl), "Matplotlib");
    assert_eq!(color_scheme_label(ColorScheme::LibreOffice), "LibreOffice");
    assert_eq!(color_scheme_label(ColorScheme::Catppuccin), "Catppuccin");

    let dir = std::env::temp_dir().join("luracs_test_settings_dlg");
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
    let dlg = SettingsDialog::new_with(&settings);

    let registry = ThemeRegistry::with_builtins();

    let mut harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, (dlg, reg): &mut (SettingsDialog, ThemeRegistry)| {
                egui::ScrollArea::vertical()
                    .id_salt("settings_test_sections_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        dlg.render_sections_with_registry(reg, ui);
                    });
            },
            (dlg, registry),
        );
    harness.run();
    assert!(harness.query_all_by_label("Theme").next().is_some());
    assert!(harness.query_by_label("Plotting").is_some());
    assert!(harness.query_by_label("Logging").is_some());

    // Toggle DrawMode radio buttons
    harness.get_by_label("Pen").click();
    harness.run();
    assert_eq!(harness.state().0.draft.draw_mode, DrawMode::Pen);
    harness.get_by_label("Brush").click();
    harness.run();
    assert_eq!(harness.state().0.draft.draw_mode, DrawMode::Brush);

    luracs_egui_kit::theme_egui::apply_tokens_to_ctx(
        &harness.ctx,
        &luracs_egui_kit::theme_egui::tokens_from_ctx(&harness.ctx),
        16.0,
    );
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn test_settings_dialog_shortcuts_editor_filter_capture_conflict_cancel_and_apply() {
    let dir = std::env::temp_dir().join(format!(
        "luracs_test_settings_shortcuts_{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&dir));
    let app = make_headless_app(&dir);
    let mut dlg = SettingsDialog::new();
    dlg.open_with(&app.core.settings.read_settings());

    struct State {
        app: TestApp,
        dlg: SettingsDialog,
        modals: Vec<Modal>,
    }

    let mut harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(860.0, 640.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                let tm = st.app.core.theme_manager().unwrap();
                st.dlg.render(
                    ui,
                    &st.app.core.settings,
                    tm,
                    st.app.core.run_manager(),
                    &mut st.modals,
                );
            },
            State {
                app,
                dlg,
                modals: Vec::new(),
            },
        );

    harness.run();

    // Navigate to Shortcuts pane.
    harness.get_by_label("Shortcuts").click();
    harness.run();

    // Filter to "file.import".
    harness.state_mut().dlg.shortcut_filter = "file.import".to_owned();
    harness.run();

    // Click the Ctrl+O pill to enter capture mode.
    let default_label = luracs_core::Keymap::new()
        .effective_label("file.import", cfg!(target_os = "macos"))
        .unwrap();
    harness.get_by_label(&default_label).click();
    harness.run();
    assert!(harness.state().dlg.is_capturing_shortcut());
    assert!(harness.query_by_label("Press keys…").is_some());

    // Press bare 'A' (no modifier, not a function key) -> must be rejected, stay capturing.
    harness.key_press(egui::Key::A);
    harness.run();
    assert!(
        harness.state().dlg.is_capturing_shortcut(),
        "bare printable key without modifier must not bind during capture"
    );

    // Press Ctrl+Shift+I -> captures override and marks dialog dirty.
    harness.key_press_modifiers(
        egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
        egui::Key::I,
    );
    harness.run();
    assert!(!harness.state().dlg.is_capturing_shortcut());
    assert_eq!(
        harness
            .state()
            .dlg
            .draft
            .keybindings
            .get("file.import")
            .map(String::as_str),
        Some("Ctrl+Shift+I")
    );
    assert!(
        harness
            .state()
            .dlg
            .is_dirty(&harness.state().app.core.settings.read_settings())
    );

    // Re-enter capture and press bare Backspace -> unbinds command cleanly.
    let new_label = luracs_core::KeyChord::parse("Ctrl+Shift+I")
        .unwrap()
        .format_display(cfg!(target_os = "macos"));
    harness.get_by_label(&new_label).click();
    harness.run();
    assert!(harness.state().dlg.is_capturing_shortcut());
    harness.key_press(egui::Key::Backspace);
    harness.run();
    assert!(!harness.state().dlg.is_capturing_shortcut());
    assert_eq!(
        harness
            .state()
            .dlg
            .draft
            .keybindings
            .get("file.import")
            .map(String::as_str),
        Some("")
    );

    // Re-bind file.import -> Ctrl+Shift+I and stage a conflicting binding on file.exit.
    harness
        .state_mut()
        .dlg
        .draft
        .keybindings
        .insert("file.import".to_owned(), "Ctrl+Shift+I".to_owned());
    harness
        .state_mut()
        .dlg
        .draft
        .keybindings
        .insert("file.exit".to_owned(), "Ctrl+Shift+I".to_owned());
    harness.state_mut().dlg.shortcut_filter = "file.exit".to_owned();
    harness.run();
    assert!(
        harness.query_by_label("Conflict").is_some(),
        "conflicting shortcut must display inline Conflict badge"
    );

    // Cancel + OK discard -> clears capturing_command & settings.keybindings remains empty.
    harness.state_mut().dlg.capturing_command = Some("file.exit");
    harness.get_by_label("Cancel").click();
    harness.run();
    assert!(
        !harness.state().dlg.is_capturing_shortcut(),
        "request_cancel must clear capturing_command before opening discard modal"
    );
    harness.get_by_label("OK").click();
    harness.run();
    assert!(!harness.state().dlg.open);
    assert!(
        harness
            .state()
            .app
            .core
            .settings
            .read_settings()
            .keybindings
            .is_empty()
    );

    // Reopen, stage file.import -> Ctrl+Shift+I, and Apply -> persists & emits side effect.
    {
        let st = harness.state_mut();
        st.dlg.open_with(&st.app.core.settings.read_settings());
        st.dlg.selected_nav = SettingsNavSelection::App(AppSettingsSection::Shortcuts);
        st.dlg
            .draft
            .keybindings
            .insert("file.import".to_owned(), "Ctrl+Shift+I".to_owned());
    }
    harness.run();
    harness.get_by_label("Apply").click();
    harness.run();

    let actions = harness.state_mut().dlg.gui_actions.drain();
    assert!(
        actions.iter().any(|a| matches!(
            a,
            luracs_egui_kit::GuiAction::SettingsApplied(eff)
                if eff.keybindings.as_ref().and_then(|m| m.get("file.import")).map(String::as_str)
                    == Some("Ctrl+Shift+I")
        )),
        "Apply must emit SettingsApplied with updated keybindings"
    );
    {
        let s = harness.state().app.core.settings.read_settings();
        assert_eq!(
            s.keybindings.get("file.import").map(String::as_str),
            Some("Ctrl+Shift+I")
        );
        let paths = s.paths.clone();
        drop(s);
        let mut reloaded = Settings::with_paths(paths);
        reloaded.load().unwrap();
        assert_eq!(
            reloaded.keybindings.get("file.import").map(String::as_str),
            Some("Ctrl+Shift+I")
        );
    }

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn test_settings_dialog_two_pane_connected_detectors_isolation_and_disconnect() {
    use luracs_clients::driver::hv_and_amp_schema;
    use luracs_clients::link::MockLink;
    use luracs_clients::{
        ConnectedDriver, ConnectionType, DeviceAddress, DeviceDriver, DeviceError, DeviceInfo,
        DeviceKind, PollConfig, SettingValue, SupportedSetting, register_driver,
    };

    struct TwoPaneDriver(DeviceInfo);
    #[async_trait::async_trait]
    impl DeviceDriver for TwoPaneDriver {
        fn info(&self) -> DeviceInfo {
            self.0.clone()
        }
        async fn read_realtime(
            &self,
        ) -> Result<luracs_clients::WrappedRealTimePackage, DeviceError> {
            Ok(luracs_clients::WrappedRealTimePackage::default())
        }
        async fn read_status(&self) -> Result<luracs_clients::WrappedStatusPackage, DeviceError> {
            Ok(luracs_clients::WrappedStatusPackage::default())
        }
        async fn read_spectrum(
            &self,
        ) -> Result<luracs_clients::WrappedSpectrumPackage, DeviceError> {
            Ok(luracs_clients::WrappedSpectrumPackage::default())
        }
    }

    register_driver("TwoPaneDigiBase", |addr, conn| {
        let name = match addr {
            DeviceAddress::Other(s) => s,
            _ => "TwoPaneDigiBase".into(),
        };
        Ok(ConnectedDriver {
            driver: Box::new(TwoPaneDriver(DeviceInfo {
                name,
                model: "digiBase".into(),
                kind: DeviceKind::DigiBase,
                channels: 1024,
                connection_type: conn,
                supported_settings: vec![SupportedSetting::HvAndAmp],
                settings_schema: hv_and_amp_schema(1200.0, 0.5, 2.0, 1024),
            })),
            link: Box::new(MockLink::usb_mock("MOCK:TwoPane")),
        })
    });

    let mut rm = RunManager::new(8, PollConfig::default()).unwrap();
    let j1 = rm.add_device(
        DeviceAddress::Other("DigiA".into()),
        DeviceKind::Custom("TwoPaneDigiBase".into()),
        ConnectionType::Usb,
    );
    let j2 = rm.add_device(
        DeviceAddress::Other("DigiB".into()),
        DeviceKind::Custom("TwoPaneDigiBase".into()),
        ConnectionType::Usb,
    );
    rm.runtime_handle().block_on(async {
        j1.await.unwrap();
        j2.await.unwrap();
    });

    let mut dlg = SettingsDialog::new();
    dlg.selected_nav = SettingsNavSelection::Detector("DigiA".into());
    let reg = ThemeRegistry::with_builtins();

    let mut harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(660.0, 520.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, (dlg, reg, rm): &mut (SettingsDialog, ThemeRegistry, RunManager)| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                dlg.render_two_pane_content(ui, reg, rm, Path::new("layouts.json"), false);
            },
            (dlg, reg, rm),
        );
    harness.run();

    // Both connected detectors appear as separate sidebar entries, and DigiA's HV controls render.
    assert!(harness.query_by_label("DigiA (digiBase)").is_some());
    assert!(harness.query_by_label("DigiB (digiBase)").is_some());
    assert!(harness.query_all_by_label("High Voltage").next().is_some());

    // Initial render of DigiA's settings pane queues RefreshSettings via AppCommand.
    let initial_cmds = harness.state_mut().0.gui_actions.drain();
    assert!(initial_cmds.iter().any(|act| matches!(
        act,
        luracs_egui_kit::GuiAction::Command(cmd)
            if matches!(
                cmd.as_ref(),
                luracs_core::AppCommand::SendDeviceCommand {
                    name,
                    command: luracs_clients::DeviceCommand::RefreshSettings,
                } if name == "DigiA"
            )
    )));

    // Mutate DigiA's draft and switch to DigiB -> DigiB must remain isolated at default.
    harness
        .state_mut()
        .0
        .device_drafts
        .get_mut("DigiA")
        .unwrap()
        .values
        .insert("hv_volts".into(), SettingValue::Float(750.0));
    harness.get_by_label("DigiB (digiBase)").click();
    harness.run();
    assert_eq!(
        harness.state().0.selected_nav,
        SettingsNavSelection::Detector("DigiB".into())
    );
    assert_eq!(
        harness.state().0.device_drafts["DigiB"]
            .values
            .get("hv_volts"),
        Some(&SettingValue::Float(0.0))
    );

    // Disconnecting the active detector cleanly falls back to Application(Theme) and prunes draft.
    harness
        .state_mut()
        .2
        .remove_device("DigiB".to_string(), false);
    harness.run();
    assert_eq!(
        harness.state().0.selected_nav,
        SettingsNavSelection::App(AppSettingsSection::Theme)
    );
    assert!(!harness.state().0.device_drafts.contains_key("DigiB"));
}

#[test]
fn test_settings_shortcuts_tab_800x600_font_24_no_right_edge_clipping() {
    let dir = std::env::temp_dir().join(format!(
        "luracs_test_settings_shortcuts_24pt_{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&dir));
    let app = make_headless_app(&dir);
    let mut dlg = SettingsDialog::new();
    dlg.open_with(&app.core.settings.read_settings());
    dlg.selected_nav = SettingsNavSelection::App(AppSettingsSection::Shortcuts);
    dlg.shortcut_filter = "file.import".to_owned();
    dlg.draft
        .keybindings
        .insert("file.import".to_owned(), "Ctrl+Shift+I".to_owned());

    struct State {
        app: TestApp,
        dlg: SettingsDialog,
        modals: Vec<Modal>,
    }

    let mut harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(800.0, 600.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                luracs_egui_kit::theme_egui::apply_tokens_to_ctx(
                    ui.ctx(),
                    &luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx()),
                    24.0,
                );
                let tm = st.app.core.theme_manager().unwrap();
                st.dlg.render(
                    ui,
                    &st.app.core.settings,
                    tm,
                    st.app.core.run_manager(),
                    &mut st.modals,
                );
            },
            State {
                app,
                dlg,
                modals: Vec::new(),
            },
        );

    harness.run();
    let content_rect = harness.state().dlg.last_content_rect;
    assert!(content_rect.width() > 100.0);

    let reset_all_rect = harness.get_by_label("Reset All Shortcuts").rect();
    assert!(
        reset_all_rect.right() <= content_rect.right() + 1.0,
        "Reset All Shortcuts button must stay inside content pane at 800x600@24pt ({} > {})",
        reset_all_rect.right(),
        content_rect.right()
    );

    let chord_label = luracs_core::KeyChord::parse("Ctrl+Shift+I")
        .unwrap()
        .format_display(cfg!(target_os = "macos"));
    let pill_rect = harness.get_by_label(&chord_label).rect();
    assert!(
        pill_rect.right() <= content_rect.right() + 1.0,
        "Shortcut pill must stay inside content pane at 800x600@24pt ({} > {})",
        pill_rect.right(),
        content_rect.right()
    );

    let reset_row_rect = harness.get_by_label("Reset").rect();
    assert!(
        reset_row_rect.right() <= content_rect.right() + 1.0,
        "Row Reset button must stay inside content pane at 800x600@24pt ({} > {})",
        reset_row_rect.right(),
        content_rect.right()
    );

    let unbind_rect = harness.get_by_label("×").rect();
    assert!(
        unbind_rect.right() <= content_rect.right() + 1.0,
        "Row Unbind button must stay inside content pane at 800x600@24pt ({} > {})",
        unbind_rect.right(),
        content_rect.right()
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn theme_switch_then_reselect_same_craft_tone_preserves_explicit_tone_on_apply() {
    use luracs_egui_kit::theme_egui::apply_startup_theme;
    use luracs_egui_kit::theme_egui::{Brightness, tokens_from_ctx};

    let dir = std::env::temp_dir().join(format!(
        "luracs_test_settings_reselect_tone_{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&dir));
    let app = make_headless_app(&dir);
    {
        let mut s = app.core.settings.write_settings();
        s.theme.craft_brightness = Some("dark".to_owned());
    }
    let initial_theme_settings = app.core.settings.read_settings().theme.clone();
    let initial_theme_def = app.core.theme_manager().unwrap().current().clone();
    let mut dlg = SettingsDialog::new();
    dlg.open_with(&app.core.settings.read_settings());

    struct HarnessState {
        dlg: SettingsDialog,
        app: TestApp,
        modals: Vec<Modal>,
    }

    let mut harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(720.0, 560.0))
        .with_max_steps(10)
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut HarnessState| {
                st.dlg.render(
                    ui,
                    &st.app.core.settings,
                    st.app.core.theme_manager().unwrap(),
                    st.app.core.run_manager(),
                    &mut st.modals,
                );
            },
            HarnessState {
                dlg,
                app,
                modals: Vec::new(),
            },
        );

    apply_startup_theme(&harness.ctx, &initial_theme_def, &initial_theme_settings);
    harness.run();
    assert_eq!(
        harness.state().dlg.draft.appearance.brightness,
        Some(Brightness::Dark)
    );

    // 1. Switch Theme to Catppuccin Latte -> clears Craft Tone to None for live preview.
    harness
        .get_by_role_and_label(egui::accesskit::Role::ComboBox, "Theme")
        .click();
    harness.run();
    harness.get_by_label("Catppuccin Latte").click();
    harness.run();
    assert_eq!(harness.state().dlg.draft.appearance.brightness, None);

    // 2. Explicitly re-select the SAME Craft Tone (Dark) that was originally committed.
    harness
        .get_by_role_and_label(egui::accesskit::Role::ComboBox, "Craft Tone")
        .click();
    harness.run();
    harness.get_by_label("Dark").click();
    harness.run();
    assert_eq!(
        harness.state().dlg.draft.appearance.brightness,
        Some(Brightness::Dark)
    );
    assert_eq!(tokens_from_ctx(&harness.ctx).brightness, Brightness::Dark);

    // 3. Apply must preserve the user's explicit Dark tone rather than clearing it!
    harness.get_by_label("Apply").click();
    harness.run();
    assert_eq!(
        harness.state().dlg.draft.appearance.brightness,
        Some(Brightness::Dark)
    );
    assert_eq!(tokens_from_ctx(&harness.ctx).brightness, Brightness::Dark);
    assert_eq!(
        harness
            .state()
            .app
            .core
            .settings
            .read_settings()
            .theme
            .craft_brightness
            .as_deref(),
        Some("dark")
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn settings_scanning_ortec_rbf_dir_persists_and_clears_via_dialog() {
    let dir = std::env::temp_dir().join(format!(
        "luracs_test_settings_ortec_rbf_{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&dir));
    let app = make_headless_app(&dir);
    let mut dlg = SettingsDialog::new();
    dlg.open_with(&app.core.settings.read_settings());
    dlg.layout_file_slot
        .set_ready_for_test(LayoutFileResult::OrtecRbfDir(Some(PathBuf::from(
            "/opt/ortec/bitstreams",
        ))));

    struct State {
        dlg: SettingsDialog,
        app: TestApp,
        modals: Vec<Modal>,
    }

    let mut harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(720.0, 560.0))
        .with_max_steps(10)
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                st.dlg.render(
                    ui,
                    &st.app.core.settings,
                    st.app.core.theme_manager().unwrap(),
                    st.app.core.run_manager(),
                    &mut st.modals,
                );
            },
            State {
                dlg,
                app,
                modals: Vec::new(),
            },
        );

    harness.run();
    harness.get_by_label("Scanning").click();
    harness.run();
    assert_eq!(
        harness.state().dlg.draft.ortec_rbf_dir,
        "/opt/ortec/bitstreams"
    );
    assert!(harness.query_by_label("Browse…").is_some());
    assert!(harness.query_by_label("Clear").is_some());

    harness.get_by_label("Apply").click();
    harness.run();
    assert_eq!(
        harness
            .state()
            .app
            .core
            .settings
            .read_settings()
            .scanning
            .ortec_rbf_dir
            .as_deref(),
        Some("/opt/ortec/bitstreams")
    );

    harness.get_by_label("Clear").click();
    harness.run();
    harness.get_by_label("Apply").click();
    harness.run();
    assert_eq!(
        harness
            .state()
            .app
            .core
            .settings
            .read_settings()
            .scanning
            .ortec_rbf_dir,
        None
    );

    drop(std::fs::remove_dir_all(&dir));
}
