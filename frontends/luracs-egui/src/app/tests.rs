use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use luracs_clients::{DeviceCommand, DeviceState, PollConfig};
use luracs_core::settings::{PathOverrides, Paths, Settings};
use luracs_core::{BleDeviceKind, NetworkDeviceKind, RunManagerEvent, UsbDeviceKind};

use super::shortcuts::poll_global_shortcut_command_id;
use super::*;
use crate::gui::workbench::{ConnectionTab, RibbonAction};
use crate::gui::{ConfirmAction, ConfirmModal, GuiAction};

struct ShortcutTestState {
    app: EguiApp,
    close_cmd_count: usize,
}

fn build_app_harness(app: EguiApp, size: egui::Vec2) -> Harness<'static, EguiApp> {
    Harness::builder()
        .with_context_setup(install_craft_runtime)
        .with_size(size)
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, egui_app: &mut EguiApp| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                egui_app.render_ui(ui);
            },
            app,
        )
}

fn assert_command_palette_and_modal_blocking(harness: &mut Harness<'static, EguiApp>) {
    // 1. Ctrl+K opens and toggles Command Palette.
    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::K);
    harness.step();
    assert!(harness.state().gui.command_palette.is_open());

    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::K);
    harness.step();
    assert!(!harness.state().gui.command_palette.is_open());

    // 2. Ctrl+K is blocked when a root ModalShell is open.
    harness
        .state_mut()
        .gui
        .modal_stack
        .push(Modal::root(ModalKind::Info(InfoModal::new(
            "Notice",
            "Blocking modal",
        ))));
    harness.run();
    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::K);
    harness.step();
    assert!(
        !harness.state().gui.command_palette.is_open(),
        "Ctrl+K must be blocked while a ModalShell is open"
    );
    harness.state_mut().gui.modal_stack.clear();
    harness.run();
}

fn assert_connections_hub_routing_and_escape(
    harness: &mut Harness<'static, EguiApp>,
    ctx: &egui::Context,
) {
    // 3. Connection commands and GuiAction::OpenUsbConnect route to ConnectionsHubState::open_tab.
    for (cmd_id, expected_tab) in [
        ("devices.usb.open", ConnectionTab::Usb),
        ("devices.ble.open", ConnectionTab::Ble),
        ("devices.network.open", ConnectionTab::Network),
        ("devices.serial.open", ConnectionTab::Serial),
        ("devices.serial_gps.open", ConnectionTab::SerialGps),
        ("file.drivers.open", ConnectionTab::Drivers),
    ] {
        let egui_app = harness.state_mut();
        assert!(egui_app.gui.execute_command_id(ctx, &egui_app.core, cmd_id));
        assert!(egui_app.gui.connections_hub.is_open());
        assert_eq!(egui_app.gui.connections_hub.active_tab(), expected_tab);
    }
    assert_eq!(harness.state().gui.network_window.address, "10.1.2.3");

    // RibbonAction::ToggleConnectionsHub closes when open, opens when closed.
    {
        let egui_app = harness.state_mut();
        egui_app
            .gui
            .handle_ribbon_action(ctx, &egui_app.core, RibbonAction::ToggleConnectionsHub);
        assert!(!egui_app.gui.connections_hub.is_open());
        egui_app
            .gui
            .handle_ribbon_action(ctx, &egui_app.core, RibbonAction::ToggleConnectionsHub);
        assert!(egui_app.gui.connections_hub.is_open());
    }

    // GuiAction::OpenUsbConnect switches to USB tab.
    {
        let egui_app = harness.state_mut();
        egui_app
            .gui
            .handle_gui_actions(ctx, &egui_app.core, vec![GuiAction::OpenUsbConnect]);
        assert!(egui_app.gui.connections_hub.is_open());
        assert_eq!(
            egui_app.gui.connections_hub.active_tab(),
            ConnectionTab::Usb
        );
    }

    // RibbonAction::Command("options.command_palette.open") opens palette and closes hub.
    {
        let egui_app = harness.state_mut();
        egui_app.gui.handle_ribbon_action(
            ctx,
            &egui_app.core,
            RibbonAction::Command("options.command_palette.open"),
        );
        assert!(egui_app.gui.command_palette.is_open());
        assert!(!egui_app.gui.connections_hub.is_open());
    }

    // 4. Foreground root ModalShell takes Escape priority over Command Palette & Connections Hub.
    harness
        .state_mut()
        .gui
        .modal_stack
        .push(Modal::root(ModalKind::Info(InfoModal::new(
            "Error",
            "Modal above palette",
        ))));
    harness.run();
    harness.key_press(egui::Key::Escape);
    harness.step();
    assert!(
        harness.state().gui.modal_stack.is_empty(),
        "Escape must dismiss foreground root ModalShell first"
    );
    assert!(
        harness.state().gui.command_palette.is_open(),
        "Command Palette behind a root ModalShell must remain open after first Escape"
    );

    harness.state_mut().gui.command_palette.close();
    {
        let egui_app = harness.state_mut();
        assert!(
            egui_app
                .gui
                .execute_command_id(ctx, &egui_app.core, "devices.network.open")
        );
    }
    harness
        .state_mut()
        .gui
        .modal_stack
        .push(Modal::root(ModalKind::Info(InfoModal::new(
            "Error",
            "Modal above connections hub",
        ))));
    harness.run();
    harness.key_press(egui::Key::Escape);
    harness.step();
    assert!(harness.state().gui.modal_stack.is_empty());
    assert!(
        harness.state().gui.connections_hub.is_open(),
        "Connections Hub behind a root ModalShell must remain open after first Escape"
    );
}

fn assert_driver_import_refreshes_hub(
    harness: &mut Harness<'static, EguiApp>,
    ctx: &egui::Context,
    dir: &Path,
) {
    // 5. Drivers tab refreshes on the frame after ImportDriverFiles executes.
    let src_driver = dir.join("imported_new_driver.so");
    std::fs::write(&src_driver, b"driver_bytes").expect("write source driver");
    {
        let egui_app = harness.state_mut();
        assert!(
            egui_app
                .gui
                .execute_command_id(ctx, &egui_app.core, "file.drivers.open")
        );
    }
    harness.run();
    assert!(harness.query_by_label("imported_new_driver.so").is_none());

    harness
        .state_mut()
        .gui
        .menu_file_dialog
        .slot
        .set_ready_for_test(MenuFileResult::ImportDrivers(Some(vec![src_driver])));
    for _ in 0..20_u8 {
        harness.step();
        if harness.query_by_label("imported_new_driver.so").is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(
        harness.query_by_label("imported_new_driver.so").is_some(),
        "Drivers list in open Connections Hub must reload after ImportDriverFiles tick"
    );
}

#[test]
fn add_calc_roi_opens_spectrogram_rois_in_dock_leaf_while_spectrum_focused() {
    let dir = std::env::temp_dir().join(format!(
        "luracs_app_add_calc_roi_leaf_test_{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&dir));
    let mut app = make_headless_app(&dir);

    // Focus Spectrum in the screen leaf of the default analysis preset.
    app.gui.workbench.focus_or_open(PanelId::Spectrum);
    let spectrum_node = app
        .gui
        .workbench
        .find_first_leaf_with_any(&[PanelId::Spectrum])
        .expect("Spectrum in analysis preset");
    let dock_node = app
        .gui
        .workbench
        .find_first_leaf_with_any(&[PanelId::SpectrumRois])
        .expect("SpectrumRois in analysis preset dock leaf");
    assert_ne!(spectrum_node, dock_node);

    // Trigger tools.calc_roi.add while Spectrum is focused.
    let ctx = egui::Context::default();
    assert!(
        app.gui
            .execute_command_id(&ctx, &app.core, "tools.calc_roi.add")
    );

    let sg_rois_node = app
        .gui
        .workbench
        .find_first_leaf_with_any(&[PanelId::SpectrogramRois])
        .expect("SpectrogramRois opened by AddCalcRoi");
    assert_eq!(
        sg_rois_node, dock_node,
        "AddCalcRoi must open SpectrogramRois in the bottom dock leaf, not the focused Spectrum leaf"
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn command_palette_shortcut_and_connections_hub_routing() {
    let dir = std::env::temp_dir().join(format!(
        "luracs_app_palette_hub_test_{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&dir));
    let app = make_headless_app(&dir);
    app.core.settings.write_settings().session.last_network_ip = "10.1.2.3".to_owned();

    let mut harness = build_app_harness(app, egui::vec2(1280.0, 800.0));
    harness.run();

    assert_command_palette_and_modal_blocking(&mut harness);
    let ctx = harness.ctx.clone();
    assert_connections_hub_routing_and_escape(&mut harness, &ctx);
    assert_driver_import_refreshes_hub(&mut harness, &ctx, &dir);

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn execute_command_id_handles_all_67_registry_commands_and_view_toggles() {
    use luracs_core::command_registry::CommandRegistry;

    assert_eq!(CommandRegistry::all().len(), 72);
    for spec in CommandRegistry::all() {
        assert!(
            is_command_id_handled(spec.id),
            "CommandRegistry command {:?} must be handled in Gui::execute_command_id",
            spec.id
        );
    }

    let dir = std::env::temp_dir().join(format!(
        "luracs_test_unified_dispatch_{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&dir));
    let mut app = make_headless_app(&dir);
    let ctx = egui::Context::default();

    // All 5 View toggles mutate their live target state cleanly via execute_command_id.
    let orig_track = app.gui.map_screen.track_current_location;
    assert!(
        app.gui
            .execute_command_id(&ctx, &app.core, "view.map.track_location")
    );
    assert_eq!(app.gui.map_screen.track_current_location, !orig_track);

    let orig_avg = app.gui.view_realtime_avg_line;
    assert!(
        app.gui
            .execute_command_id(&ctx, &app.core, "view.real_time.mark_average")
    );
    assert_eq!(app.gui.view_realtime_avg_line, !orig_avg);

    let orig_compact = app.gui.view_spectrogram_rois_compact;
    assert!(
        app.gui
            .execute_command_id(&ctx, &app.core, "view.spectrogram_rois.compact")
    );
    assert_eq!(app.gui.view_spectrogram_rois_compact, !orig_compact);

    let orig_cursor = app
        .core
        .settings
        .read_settings()
        .temp
        .spectrum_view_emission_lines_to_cursor;
    assert!(
        app.gui
            .execute_command_id(&ctx, &app.core, "view.spectrum.cursor_emissions")
    );
    assert_eq!(
        app.core
            .settings
            .read_settings()
            .temp
            .spectrum_view_emission_lines_to_cursor,
        !orig_cursor
    );

    let orig_roi_labels = app
        .core
        .settings
        .read_settings()
        .temp
        .spectrum_view_show_roi_labels;
    assert!(
        app.gui
            .execute_command_id(&ctx, &app.core, "view.spectrum.roi_labels")
    );
    assert_eq!(
        app.core
            .settings
            .read_settings()
            .temp
            .spectrum_view_show_roi_labels,
        !orig_roi_labels
    );

    let orig_band = app
        .core
        .settings
        .read_settings()
        .temp
        .spectrum_view_show_uncertainty_band;
    assert!(
        app.gui
            .execute_command_id(&ctx, &app.core, "view.spectrum.uncertainty_band")
    );
    assert_eq!(
        app.core
            .settings
            .read_settings()
            .temp
            .spectrum_view_show_uncertainty_band,
        !orig_band
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn external_theme_version_bump_preserves_settings_live_preview_and_updates_revert_target() {
    use crate::theme_egui::{Density, apply_startup_theme, tokens_from_ctx};

    let dir = std::env::temp_dir().join(format!(
        "luracs_test_external_theme_live_preview_{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&dir));
    let mut app = make_headless_app(&dir);
    let initial_theme_settings = app.core.settings.read_settings().theme.clone();
    let initial_theme_def = app.core.theme_manager().unwrap().current().clone();
    app.gui
        .settings_dialog
        .open_with(&app.core.settings.read_settings());

    let mut harness = Harness::builder()
        .with_context_setup(install_craft_runtime)
        .with_size(egui::vec2(1280.0, 800.0))
        .with_max_steps(10)
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, egui_app: &mut EguiApp| {
                egui_app.render_ui(ui);
            },
            app,
        );

    apply_startup_theme(&harness.ctx, &initial_theme_def, &initial_theme_settings);
    harness.run();
    assert_eq!(tokens_from_ctx(&harness.ctx).density, Density::Comfortable);

    // Start a live preview in Settings (UI Density -> Compact).
    harness.get_by_label("Compact").click();
    harness.run();
    assert_eq!(tokens_from_ctx(&harness.ctx).density, Density::Compact);
    assert!(harness.state().gui.settings_dialog.has_live_preview());

    // Trigger an external theme change (e.g. via AppCommand::SetTheme) while live preview is active.
    harness
        .state_mut()
        .gui
        .pending_commands
        .push(AppCommand::SetTheme {
            name: luracs_core::theme::names::CATPPUCCIN_LATTE.to_owned(),
        });
    harness.run();
    // Run one more frame so Gui::render polls the bumped ThemeManager version.
    harness.run();

    // Live preview must NOT be clobbered by the external theme version bump.
    assert_eq!(tokens_from_ctx(&harness.ctx).density, Density::Compact);
    assert!(harness.state().gui.settings_dialog.has_live_preview());

    // Canceling the live preview must revert to the updated external theme (Catppuccin Latte, light).
    harness.get_by_label("Cancel").click();
    harness.run();
    harness.get_by_label("OK").click();
    harness.run();
    assert!(!harness.state().gui.settings_dialog.open);
    let reverted = tokens_from_ctx(&harness.ctx);
    assert_eq!(reverted.density, Density::Comfortable);
    assert!(
        !reverted.dark_mode,
        "reverting after an external light theme switch must restore the light theme"
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn main_shell_dock_si_mode_roundtrip_preserves_preset_and_rects() {
    let dir = std::env::temp_dir().join("luracs_app_dock_si_roundtrip_test");
    drop(std::fs::remove_dir_all(&dir));
    let app = make_headless_app(&dir);

    let mut harness = build_app_harness(app, egui::vec2(1280.0, 900.0));

    assert!(harness.state_mut().gui.workbench.select_preset("survey"));
    harness.run();
    assert!(
        harness
            .state()
            .gui
            .last_panel_rects
            .contains_key(&PanelId::Map)
    );
    assert!(
        harness
            .state()
            .gui
            .last_panel_rects
            .contains_key(&PanelId::Spectrogram)
    );

    // Toggle si_mode on and off; locked Measure preset shown, then survey restored.
    harness.state_mut().gui.set_si_mode(true);
    harness.run();
    assert_eq!(
        harness.state().gui.workbench.store.active_preset_id(),
        "si_mode"
    );
    assert!(harness.state().gui.workbench.is_locked());
    let measure_rect = harness
        .state()
        .gui
        .last_panel_rects
        .get(&PanelId::Measure)
        .copied()
        .expect("Measure panel rendered in si_mode");
    assert!(
        measure_rect.width() > 0.0 && measure_rect.height() > 0.0,
        "Measure panel must have positive rect in si_mode: {measure_rect:?}"
    );
    assert_eq!(
        harness.state().gui.last_panel_rects.len(),
        1,
        "si_mode must render only Measure"
    );

    harness.state_mut().gui.set_si_mode(false);
    harness.run();
    assert_eq!(
        harness.state().gui.workbench.store.active_preset_id(),
        "survey"
    );
    assert!(!harness.state().gui.workbench.is_locked());
    assert!(
        harness
            .state()
            .gui
            .last_panel_rects
            .get(&PanelId::Map)
            .is_some_and(|rect| rect.height() > 0.0),
        "primary height must be non-zero after exiting si_mode"
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn main_shell_proportional_split_ignores_persisted_top_area_height() {
    let dir = std::env::temp_dir().join("luracs_app_main_shell_split_test");
    drop(std::fs::remove_dir_all(&dir));
    let app = make_headless_app(&dir);

    let mut harness = build_app_harness(app, egui::vec2(1280.0, 1200.0));

    // Seed stale persisted Panel::top("top_area") height into egui::Memory.
    let seed_input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(1280.0, 1200.0),
        )),
        ..Default::default()
    };
    let mut seed_output = harness.ctx.run_ui(seed_input, |ui| {
        egui::Panel::top("top_area")
            .resizable(true)
            .exact_size(120.0)
            .show(ui, |ui| {
                ui.label("stale");
            });
        egui::CentralPanel::default().show(ui, |_| {});
    });
    seed_output.textures_delta.clear();

    harness.run();

    let central_h = harness.state().gui.last_central_rect.height();
    let top_h = harness
        .state()
        .gui
        .last_panel_rects
        .get(&PanelId::Spectrum)
        .expect("Spectrum panel rect")
        .height();
    let bottom_h = harness
        .state()
        .gui
        .last_panel_rects
        .get(&PanelId::SpectrumInfo)
        .expect("SpectrumInfo panel rect")
        .height();

    assert!(
        top_h >= central_h * 0.50,
        "primary Spectrum dock pane height ({top_h}) must be >= 50% of available height ({central_h})"
    );
    assert!(
        bottom_h >= 180.0 && bottom_h <= central_h * 0.45,
        "bottom dock height ({bottom_h}) must stay proportional (~38%, >= 180px) of ({central_h})"
    );

    drop(std::fs::remove_dir_all(&dir));
}

pub(crate) fn make_headless_app(dir: &Path) -> EguiApp {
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
        Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../resources/nuclide_data"
        )),
    )
    .unwrap();
    let io = IoManager::from_settings(&settings.read_settings());
    let rm = RunManager::new(16, PollConfig::default()).unwrap();
    let sg = SpectrogramManager::new();
    let log_buffer = Arc::new(LogBuffer::new(100));
    EguiApp::new_headless(settings, rm, sm, sg, io, log_buffer)
}

fn assert_rail_doc_and_settings_toggles(
    app: &mut EguiApp,
    ctx: &egui::Context,
    settings_vp: egui::ViewportId,
) {
    // 4. Activity rail Doc & Cfg toggle open/close cleanly (including dirty Settings confirmation).
    app.gui.settings_dialog.open = false;
    app.gui
        .handle_rail_command(ctx, &app.core, "help.documentation.open");
    assert!(app.gui.documentation_dialog.open);
    app.gui
        .handle_rail_command(ctx, &app.core, "help.documentation.open");
    assert!(!app.gui.documentation_dialog.open);

    app.gui
        .handle_rail_command(ctx, &app.core, "options.settings.open");
    assert!(app.gui.settings_dialog.open);
    // Clean settings closes immediately on second toggle.
    app.gui
        .handle_rail_command(ctx, &app.core, "options.settings.open");
    assert!(!app.gui.settings_dialog.open);

    // Dirty settings pushes DiscardSettingsChanges modal instead of silently closing.
    app.gui
        .handle_rail_command(ctx, &app.core, "options.settings.open");
    assert!(app.gui.settings_dialog.open);
    app.core
        .settings
        .write_settings()
        .plotting
        .tabbed_spectrum_view ^= true;
    app.gui
        .handle_rail_command(ctx, &app.core, "options.settings.open");
    assert!(
        app.gui.settings_dialog.open,
        "dirty Settings dialog must remain open pending DiscardSettingsChanges confirmation"
    );
    assert_eq!(app.gui.modal_stack.len(), 1);
    assert_eq!(
        app.gui.modal_stack.first().expect("discard modal").target,
        settings_vp
    );
}

#[test]
fn rail_toggle_settings_reverts_active_craft_live_preview() {
    use crate::theme_egui::{Density, apply_startup_theme, tokens_from_ctx};

    let dir = std::env::temp_dir().join(format!(
        "luracs_test_rail_toggle_settings_revert_{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&dir));
    let mut app = make_headless_app(&dir);
    let initial_theme_settings = app.core.settings.read_settings().theme.clone();
    let initial_theme_def = app.core.theme_manager().unwrap().current().clone();
    app.gui
        .settings_dialog
        .open_with(&app.core.settings.read_settings());

    let mut harness = Harness::builder()
        .with_context_setup(install_craft_runtime)
        .with_size(egui::vec2(1280.0, 800.0))
        .with_max_steps(10)
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, egui_app: &mut EguiApp| {
                egui_app.render_ui(ui);
            },
            app,
        );

    apply_startup_theme(&harness.ctx, &initial_theme_def, &initial_theme_settings);
    harness.run();
    assert_eq!(tokens_from_ctx(&harness.ctx).density, Density::Comfortable);

    // Trigger a live preview change (UI Density -> Compact).
    harness.get_by_label("Compact").click();
    harness.run();
    assert_eq!(tokens_from_ctx(&harness.ctx).density, Density::Compact);
    assert!(harness.state().gui.settings_dialog.has_live_preview());

    // Toggle Settings from the activity rail -> pushes DiscardSettingsChanges modal.
    {
        let ctx = harness.ctx.clone();
        let egui_app = harness.state_mut();
        egui_app
            .gui
            .handle_rail_command(&ctx, &egui_app.core, "options.settings.open");
    }
    harness.run();
    assert!(harness.state().gui.settings_dialog.open);

    // Confirm discard via OK -> closes dialog and reverts live preview to Comfortable.
    harness.get_by_label("OK").click();
    harness.run();
    assert!(!harness.state().gui.settings_dialog.open);
    assert!(!harness.state().gui.settings_dialog.has_live_preview());
    assert_eq!(tokens_from_ctx(&harness.ctx).density, Density::Comfortable);

    // Also verify handle_confirm_action(DiscardSettingsChanges) fallback arm reverts live preview.
    {
        let egui_app = harness.state_mut();
        egui_app
            .gui
            .settings_dialog
            .open_with(&egui_app.core.settings.read_settings());
    }
    harness.run();
    harness.get_by_label("Compact").click();
    harness.run();
    assert_eq!(tokens_from_ctx(&harness.ctx).density, Density::Compact);
    {
        let ctx = harness.ctx.clone();
        let egui_app = harness.state_mut();
        egui_app.gui.handle_confirm_action(
            &ctx,
            &egui_app.core,
            ConfirmAction::DiscardSettingsChanges,
        );
    }
    assert!(!harness.state().gui.settings_dialog.open);
    assert!(!harness.state().gui.settings_dialog.has_live_preview());
    assert_eq!(tokens_from_ctx(&harness.ctx).density, Density::Comfortable);

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn ribbon_rename_rail_toggles_acquiring_sync_and_settings_viewport_error_modal() {
    let dir = std::env::temp_dir().join(format!(
        "luracs_app_task4_review_fixes_test_{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&dir));
    let mut app = make_headless_app(&dir);
    let ctx = egui::Context::default();

    // 1. Save + Rename user preset via RibbonAction.
    app.gui.handle_ribbon_action(
        &ctx,
        &app.core,
        RibbonAction::SavePresetAs("Draft Layout".into()),
    );
    let user_id = app.gui.workbench.store.active_preset_id().to_owned();
    app.gui.handle_ribbon_action(
        &ctx,
        &app.core,
        RibbonAction::RenameUserPreset {
            id: user_id.clone(),
            new_name: "Renamed Layout".into(),
        },
    );
    assert_eq!(
        app.gui
            .workbench
            .store
            .preset(&user_id)
            .expect("user preset")
            .name,
        "Renamed Layout"
    );

    // 2. ImportLayouts error modal targets Settings viewport when Settings is open.
    app.gui
        .settings_dialog
        .open_with(&app.core.settings.read_settings());
    app.gui.handle_gui_actions(
        &ctx,
        &app.core,
        vec![GuiAction::ImportLayouts(dir.join("missing.json"))],
    );
    let settings_vp = egui::ViewportId::from_hash_of(SettingsDialog::VIEWPORT_ID);
    assert_eq!(app.gui.modal_stack.len(), 1);
    assert_eq!(
        app.gui.modal_stack.first().expect("import modal").target,
        settings_vp,
        "layout import error modal must target Settings viewport when Settings is open"
    );
    app.gui.modal_stack.clear();

    // 3. Per-device Start/Stop and DisconnectAll keep acquiring_devices in sync.
    app.gui.handle_gui_actions(
        &ctx,
        &app.core,
        vec![GuiAction::Command(Box::new(
            AppCommand::SendDeviceCommand {
                name: "DetA".into(),
                command: DeviceCommand::StartAcquisition,
            },
        ))],
    );
    assert!(app.gui.acquiring_devices.contains("DetA"));

    app.gui.handle_gui_actions(
        &ctx,
        &app.core,
        vec![GuiAction::Command(Box::new(
            AppCommand::SendDeviceCommand {
                name: "DetA".into(),
                command: DeviceCommand::StopAcquisition,
            },
        ))],
    );
    assert!(app.gui.acquiring_devices.is_empty());

    app.gui.acquiring_devices.insert("DetB".into());
    app.gui
        .handle_confirm_action(&ctx, &app.core, ConfirmAction::DisconnectAll);
    assert!(app.gui.acquiring_devices.is_empty());

    assert_rail_doc_and_settings_toggles(&mut app, &ctx, settings_vp);

    drop(std::fs::remove_dir_all(&dir));
}

fn seed_modal_shortcut_harness(dir: &Path) -> (Harness<'static, EguiApp>, String, String) {
    // Seed a spectrum ROI and a spectrogram ROI via AppCommands.
    let mut sm = SpectrumManager::new(
        ColorScheme::default(),
        dir.join("app").join("unique_instrument_library"),
        Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../resources/nuclide_data"
        )),
    )
    .expect("spectrum manager");
    sm.create_spectrum("Spec1", 1024, None, false)
        .expect("create spectrum");
    let paths = Paths::with_overrides(
        PathOverrides::default()
            .config(dir.join("cfg"))
            .appdata(dir.join("app"))
            .last_opened_dir(dir.to_path_buf()),
    )
    .expect("build test paths");
    let settings = Arc::new(std::sync::RwLock::new(
        Settings::builder()
            .paths(paths)
            .build()
            .expect("build settings"),
    ));
    let io = IoManager::from_settings(&settings.read_settings());
    let rm = RunManager::new(16, PollConfig::default()).expect("run manager");
    let mut sg = SpectrogramManager::new();
    let sg_roi_tag = sg.add_roi(luracs_core::NewSpectrogramRoi {
        e_region: (100.0_f64, 200.0_f64),
        alias: Some("SgROI".into()),
        emission: None,
    });
    let log_buffer = Arc::new(LogBuffer::new(100));
    let mut app = EguiApp::new_headless(settings, rm, sm, sg, io, log_buffer);

    app.gui
        .pending_commands
        .push(AppCommand::AddRoi(Box::new(luracs_core::NewRoi::new(
            100.0_f64, 200.0_f64,
        ))));
    app.core.tick(&mut app.gui);
    let roi_tag = app
        .core
        .roi_manager()
        .registry()
        .keys()
        .next()
        .expect("seeded spectrum roi")
        .clone();
    app.gui
        .pending_commands
        .push(AppCommand::SelectRoi(Some(roi_tag.clone())));
    app.core.tick(&mut app.gui);
    app.gui.spectrogram_screen.selected_roi = Some(sg_roi_tag.clone());

    let harness = build_app_harness(app, egui::vec2(1280.0, 900.0));
    (harness, roi_tag, sg_roi_tag)
}

#[test]
fn root_modal_blocks_spectrum_and_spectrogram_delete_and_escape_shortcuts() {
    let dir = std::env::temp_dir().join(format!(
        "luracs_app_modal_shortcuts_test_{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&dir));
    let (mut harness, roi_tag, sg_roi_tag) = seed_modal_shortcut_harness(&dir);

    // --- Spectrum screen with open root modal ---
    harness
        .state_mut()
        .gui
        .focus_or_open_panel(PanelId::Spectrum);
    harness
        .state_mut()
        .gui
        .modal_stack
        .push(Modal::root(ModalKind::Confirm(ConfirmModal::new(
            "Confirm",
            "Are you sure?",
            ConfirmAction::ClearAllRois,
        ))));
    harness.run();

    harness.key_press(egui::Key::Delete);
    harness.step();
    assert!(
        harness
            .state()
            .core
            .roi_manager()
            .get_roi(&roi_tag)
            .is_some(),
        "Delete behind an open root modal must not remove the selected spectrum ROI"
    );
    assert_eq!(
        harness.state().core.roi_manager().selected_roi(),
        Some(roi_tag.as_str()),
        "selected spectrum ROI must remain selected while modal is open"
    );

    harness.key_press(egui::Key::Escape);
    harness.step();
    assert!(
        harness.state().gui.modal_stack.is_empty(),
        "Escape should cancel the open root modal"
    );
    assert_eq!(
        harness.state().core.roi_manager().selected_roi(),
        Some(roi_tag.as_str()),
        "Escape closing the modal must not also deselect the spectrum ROI behind it"
    );

    // --- Spectrogram screen with open root modal ---
    harness
        .state_mut()
        .gui
        .focus_or_open_panel(PanelId::Spectrogram);
    harness
        .state_mut()
        .gui
        .modal_stack
        .push(Modal::root(ModalKind::Confirm(ConfirmModal::new(
            "Confirm",
            "Are you sure?",
            ConfirmAction::ClearAllRois,
        ))));
    harness.run();

    harness.key_press(egui::Key::Delete);
    harness.step();
    assert!(
        harness
            .state()
            .core
            .spectrogram_manager()
            .roi_registry
            .contains_key(&sg_roi_tag),
        "Delete behind an open root modal must not remove the selected spectrogram ROI"
    );
    assert_eq!(
        harness
            .state()
            .gui
            .spectrogram_screen
            .selected_roi
            .as_deref(),
        Some(sg_roi_tag.as_str()),
        "selected spectrogram ROI must remain selected while modal is open"
    );

    harness.key_press(egui::Key::Escape);
    harness.step();
    assert!(
        harness.state().gui.modal_stack.is_empty(),
        "Escape should cancel the open root modal on Spectrogram screen"
    );
    assert_eq!(
        harness
            .state()
            .gui
            .spectrogram_screen
            .selected_roi
            .as_deref(),
        Some(sg_roi_tag.as_str()),
        "Escape closing the modal must not clear spectrogram selected_roi behind it"
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn app_si_mode_connections_and_shutdown() {
    let dir = std::env::temp_dir().join("luracs_app_unit_test");
    drop(std::fs::remove_dir_all(&dir));
    let mut app = make_headless_app(&dir);

    assert!(!app.gui.si_mode);
    app.gui.set_si_mode(true);
    assert!(app.gui.si_mode);
    assert!(app.gui.workbench.is_panel_active(PanelId::Measure));
    app.gui.set_si_mode(false);
    assert!(!app.gui.si_mode);

    // Connection requests: unknown BLE/USB push modal; MockGps & DisconnectGps route cleanly.
    app.gui.handle_connection_command(
        &app.core,
        ConnectionCommand::Ble {
            name: "MysteryBLE".into(),
            address: "00:11".into(),
            kind: BleDeviceKind::Auto,
        },
    );
    assert_eq!(app.gui.modal_stack.len(), 1);
    app.gui.modal_stack.clear();

    app.gui.handle_connection_command(
        &app.core,
        ConnectionCommand::Usb {
            vendor_id: 0x1234,
            product_id: 0x5678,
            serial: None,
            product: "UnknownMouse".into(),
            kind: UsbDeviceKind::Auto,
            use_gps: false,
        },
    );
    assert_eq!(app.gui.modal_stack.len(), 1);
    app.gui.modal_stack.clear();

    app.gui.handle_connection_command(
        &app.core,
        ConnectionCommand::Network {
            address: "http://127.0.0.1:9000/api".into(),
            kind: NetworkDeviceKind::DetectiveX,
            use_gps: true,
        },
    );
    assert_eq!(
        app.core.settings.read_settings().session.last_network_ip,
        "http://127.0.0.1:9000/api"
    );

    app.gui
        .handle_connection_command(&app.core, ConnectionCommand::MockGps);
    app.gui
        .handle_connection_command(&app.core, ConnectionCommand::DisconnectGps);

    app.shutdown();
    assert!(app.core.closing);
    app.shutdown(); // idempotent

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn kittest_app_render_ui_all_tabs() {
    let dir = std::env::temp_dir().join("luracs_app_kittest");
    drop(std::fs::remove_dir_all(&dir));
    let app = make_headless_app(&dir);

    let mut harness = build_app_harness(app, egui::vec2(1200.0, 800.0));
    harness.run();

    for panel in [
        PanelId::Spectrum,
        PanelId::Spectrogram,
        PanelId::Map,
        PanelId::Measure,
    ] {
        harness.state_mut().gui.focus_or_open_panel(panel);
        harness.run();
    }
    for panel in [
        PanelId::SpectrumInfo,
        PanelId::SpectrumRois,
        PanelId::SpectrogramRois,
        PanelId::RealTimeValues,
        PanelId::Detectors,
        PanelId::Isotopics,
        PanelId::Console,
        PanelId::SystemLog,
    ] {
        harness.state_mut().gui.focus_or_open_panel(panel);
        harness.run();
    }

    // Si mode renders top_area in CentralPanel without bottom area
    harness.state_mut().gui.set_si_mode(true);
    harness.run();

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn kittest_craft_toast_renders_and_dismisses_on_close_click() {
    let dir = std::env::temp_dir().join(format!("luracs_test_craft_toasts_{}", std::process::id()));
    drop(std::fs::remove_dir_all(&dir));
    let mut app = make_headless_app(&dir);
    app.gui
        .toast_with_tone(ToastTone::Success, "Saved layout cleanly");

    let mut harness = Harness::builder()
        .with_context_setup(install_craft_runtime)
        .with_size(egui::vec2(1280.0, 800.0))
        .build_ui_state(
            |ui, egui_app: &mut EguiApp| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                egui_app.render_ui(ui);
            },
            app,
        );
    install_craft_runtime(&harness.ctx);
    harness.step();
    assert_eq!(harness.state().gui.toasts.len(), 1);
    assert!(harness.query_by_label("Saved layout cleanly").is_some());

    harness.get_by_label("Dismiss").click();
    harness.step();
    assert!(
        harness.state().gui.toasts.is_empty(),
        "clicking toast Dismiss button must remove toast immediately"
    );

    // Long toast wraps within 360 px and keeps Dismiss button inside the card.
    harness.state_mut().gui.toast_with_tone(
        ToastTone::Error,
        "Failed to import calibration file from /very/long/nested/directory/path/that/must/wrap/cleanly/without/clipping/the/dismiss/button.json",
    );
    // Two frames so the anchored Area settles its wrapped height.
    harness.step();
    harness.step();
    let dismiss_rect = harness.get_by_label("Dismiss").rect();
    assert!(
        dismiss_rect.right() <= 1280.0 - 12.0,
        "Dismiss button must remain inside viewport right edge"
    );
    assert!(
        dismiss_rect.left() >= 1280.0 - 12.0 - 360.0,
        "Long toast card must stay within 360 px max width (dismiss left={})",
        dismiss_rect.left()
    );
    harness.get_by_label("Dismiss").click();
    harness.step();
    assert!(harness.state().gui.toasts.is_empty());

    // Verify tone inference helper.
    assert_eq!(
        infer_status_toast_tone("Import failed: bad header"),
        ToastTone::Error
    );
    assert_eq!(
        infer_status_toast_tone("Operation canceled by user"),
        ToastTone::Warning
    );
    assert_eq!(
        infer_status_toast_tone("Saved spectrum to library"),
        ToastTone::Success
    );
    assert_eq!(
        infer_status_toast_tone("Scanning USB bus..."),
        ToastTone::Info
    );

    drop(std::fs::remove_dir_all(&dir));
}

fn assert_pure_global_shortcut_polling() {
    // 1. Pure shortcut polling verifies Ctrl+O, Ctrl+Q, Ctrl+,, and F1 dispatch directly to CommandRegistry IDs.
    let avail = luracs_core::command_registry::AvailabilityContext::default();
    let default_keymap = luracs_core::Keymap::new();
    for (mods, key, expected) in [
        (egui::Modifiers::COMMAND, egui::Key::O, "file.import"),
        (egui::Modifiers::COMMAND, egui::Key::Q, "file.exit"),
        (
            egui::Modifiers::COMMAND,
            egui::Key::Comma,
            "options.settings.open",
        ),
        (
            egui::Modifiers::NONE,
            egui::Key::F1,
            "help.documentation.open",
        ),
    ] {
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            events: vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: mods,
            }],
            ..Default::default()
        };
        ctx.begin_pass(raw);
        let got = poll_global_shortcut_command_id(&ctx, &default_keymap, avail);
        let mut out = ctx.end_pass();
        out.textures_delta.clear();
        assert_eq!(got, Some(expected));
    }

    // Extra modifiers (e.g. Ctrl+Shift+O) must NOT match Ctrl+O.
    {
        let ctx = egui::Context::default();
        let mods = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
        let raw = egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::O,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: mods,
            }],
            ..Default::default()
        };
        ctx.begin_pass(raw);
        let got = poll_global_shortcut_command_id(&ctx, &default_keymap, avail);
        let mut out = ctx.end_pass();
        out.textures_delta.clear();
        assert_eq!(got, None, "Ctrl+Shift+O must not trigger Ctrl+O");
    }
}

#[test]
fn kittest_global_shortcuts_dispatch_and_modal_blocking() {
    let dir = std::env::temp_dir().join(format!(
        "luracs_test_global_shortcuts_{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&dir));
    let app = make_headless_app(&dir);

    assert_pure_global_shortcut_polling();

    // 2. End-to-end EguiApp harness: Ctrl+, opens Settings, F1 opens Documentation,
    //    Ctrl+Q emits ViewportCommand::Close, and all are blocked while a ModalShell is open.
    let mut harness = Harness::builder()
        .with_context_setup(install_craft_runtime)
        .with_size(egui::vec2(1280.0, 800.0))
        .build_ui_state(
            |ui, st: &mut ShortcutTestState| {
                st.app.render_ui(ui);
                let saw_close = ui.ctx().viewport(|viewport| {
                    viewport
                        .commands
                        .iter()
                        .any(|cmd| matches!(cmd, egui::ViewportCommand::Close))
                });
                if saw_close {
                    st.close_cmd_count = st.close_cmd_count.saturating_add(1);
                }
            },
            ShortcutTestState {
                app,
                close_cmd_count: 0,
            },
        );
    harness
        .ctx
        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
    harness.run();
    assert!(!harness.state().app.gui.settings_dialog.open);
    assert!(!harness.state().app.gui.documentation_dialog.open);

    // Block with a root ModalShell -> Ctrl+,, F1, Ctrl+O, Ctrl+Q must not fire.
    harness
        .state_mut()
        .app
        .gui
        .modal_stack
        .push(Modal::root(ModalKind::Info(InfoModal::new(
            "Notice",
            "Blocking modal",
        ))));
    harness.run();
    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Comma);
    harness.step();
    harness.key_press(egui::Key::F1);
    harness.step();
    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::O);
    harness.step();
    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Q);
    harness.step();
    assert!(
        !harness.state().app.gui.settings_dialog.open,
        "Ctrl+, must be blocked while a modal is open"
    );
    assert!(
        !harness.state().app.gui.documentation_dialog.open,
        "F1 must be blocked while a modal is open"
    );
    assert!(
        !harness.state().app.gui.menu_file_dialog.slot.is_pending(),
        "Ctrl+O must be blocked while a modal is open"
    );
    assert_eq!(
        harness.state().close_cmd_count,
        0,
        "Ctrl+Q must be blocked while a modal is open"
    );

    // Clear modal -> Ctrl+, opens Settings and F1 opens Documentation.
    harness.state_mut().app.gui.modal_stack.clear();
    harness.run();

    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Comma);
    harness.step();
    assert!(
        harness.state().app.gui.settings_dialog.open,
        "Ctrl+, must open Settings dialog"
    );
    harness.state_mut().app.gui.settings_dialog.open = false;
    harness.run();

    harness.key_press(egui::Key::F1);
    harness.step();
    assert!(
        harness.state().app.gui.documentation_dialog.open,
        "F1 must open Documentation dialog"
    );
    harness.state_mut().app.gui.documentation_dialog.open = false;
    harness.run();

    // Ctrl+Q sends ViewportCommand::Close.
    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Q);
    harness.step();
    assert_eq!(
        harness.state().close_cmd_count,
        1,
        "Ctrl+Q must send ViewportCommand::Close"
    );

    drop(std::fs::remove_dir_all(&dir));
}

fn assert_conflict_override_wins_over_default() {
    // Overridden binding wins over unedited default on conflict.
    let mut conflict_km = luracs_core::Keymap::new();
    conflict_km.set_override(
        "panel.console.focus",
        luracs_core::KeyChord::parse("Ctrl+O"),
    );
    let avail = luracs_core::command_registry::AvailabilityContext::default();
    let ctx = egui::Context::default();
    let raw = egui::RawInput {
        events: vec![egui::Event::Key {
            key: egui::Key::O,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        }],
        ..Default::default()
    };
    let mut out = ctx.run_ui(raw, |_ui| {
        let winner = poll_global_shortcut_command_id(&ctx, &conflict_km, avail);
        assert_eq!(
            winner,
            Some("panel.console.focus"),
            "explicit user override must win over unedited default on conflict"
        );
    });
    out.textures_delta.clear();
}

#[test]
fn kittest_remapped_keymap_dispatches_dynamically_and_updates_menu_and_palette() {
    let dir = std::env::temp_dir().join(format!(
        "luracs_test_remapped_keymap_{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&dir));
    let mut app = make_headless_app(&dir);

    // Remap help.documentation.open from F1 -> Ctrl+Shift+H,
    // file.import from Ctrl+O -> Ctrl+Shift+I,
    // and bind panel.console.focus -> Alt+9.
    app.gui.keymap.set_override(
        "help.documentation.open",
        luracs_core::KeyChord::parse("Ctrl+Shift+H"),
    );
    app.gui
        .keymap
        .set_override("file.import", luracs_core::KeyChord::parse("Ctrl+Shift+I"));
    app.gui
        .keymap
        .set_override("panel.console.focus", luracs_core::KeyChord::parse("Alt+9"));

    let mut harness = build_app_harness(app, egui::vec2(1280.0, 800.0));
    harness.step();

    // Old default F1 must no longer open Documentation.
    harness.key_press(egui::Key::F1);
    harness.step();
    assert!(
        !harness.state().gui.documentation_dialog.open,
        "remapped F1 must no longer open Documentation"
    );

    // New shortcut Ctrl+Shift+H opens Documentation.
    harness.key_press_modifiers(
        egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
        egui::Key::H,
    );
    harness.step();
    assert!(
        harness.state().gui.documentation_dialog.open,
        "remapped Ctrl+Shift+H must open Documentation"
    );
    harness.state_mut().gui.documentation_dialog.open = false;
    harness.step();

    // Remapped panel shortcut Alt+9 focuses Console panel.
    harness.key_press_modifiers(egui::Modifiers::ALT, egui::Key::Num9);
    harness.step();
    assert!(
        harness
            .state()
            .gui
            .workbench
            .is_panel_open(PanelId::Console),
        "bound panel shortcut Alt+9 must open/focus Console panel"
    );

    // File menu reflects live remapped shortcut for Import via AccessKit keyboard_shortcut.
    harness.get_by_label("File").click();
    harness.run_steps(2);
    let expected_import_hint = harness
        .state()
        .gui
        .keymap
        .effective_label("file.import", cfg!(target_os = "macos"))
        .unwrap();
    let import_shortcut = harness
        .get_by_label("Import")
        .accesskit_node()
        .data()
        .keyboard_shortcut()
        .map(str::to_owned);
    assert_eq!(
        import_shortcut.as_deref(),
        Some(expected_import_hint.as_str()),
        "File menu must display Import item with live remapped shortcut {expected_import_hint:?}"
    );

    // Command Palette also lists the Import command with the live remapped shortcut.
    harness.key_press(egui::Key::Escape);
    harness.run_steps(2);
    harness.state_mut().gui.command_palette.open();
    harness
        .state_mut()
        .gui
        .command_palette
        .set_query_for_test("File: Import");
    harness.run_steps(2);
    assert!(
        harness.query_by_label("File: Import").is_some(),
        "Command Palette must display matching File: Import row"
    );

    // Ribbon Search button tooltip updates dynamically when palette shortcut is remapped.
    harness.state_mut().gui.command_palette.close();
    harness.state_mut().gui.keymap.set_override(
        "options.command_palette.open",
        luracs_core::KeyChord::parse("Ctrl+Shift+P"),
    );
    harness.step();
    let expected_palette_label = harness
        .state()
        .gui
        .keymap
        .effective_label("options.command_palette.open", cfg!(target_os = "macos"))
        .unwrap();
    assert!(
        harness
            .query_by_label(&format!(
                "Search commands & panels ({expected_palette_label})"
            ))
            .is_some(),
        "Ribbon Search button tooltip must reflect remapped Command Palette shortcut"
    );

    assert_conflict_override_wins_over_default();

    drop(std::fs::remove_dir_all(&dir));
}

fn assert_view_submenu_checkbox_state(
    harness: &mut Harness<'static, EguiApp>,
    submenu: &str,
    item: &str,
    expected: egui::accesskit::Toggled,
) {
    if harness.query_by_label(item).is_none() {
        harness.get_by_label("View").click();
        harness.run_steps(2);
        harness
            .get_by_role_and_label(egui::accesskit::Role::MenuItem, submenu)
            .click();
        harness.run_steps(2);
    }
    assert_eq!(
        harness.get_by_label(item).accesskit_node().toggled(),
        Some(expected),
        "MenuBarViewState must reflect {expected:?} for View -> {submenu} -> {item}"
    );
}

#[test]
fn kittest_view_menu_gated_checkbox_roundtrip_updates_live_and_next_frame_state() {
    let dir = std::env::temp_dir().join(format!(
        "luracs_test_view_checkbox_roundtrip_{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&dir));
    let app = make_headless_app(&dir);

    let mut harness = build_app_harness(app, egui::vec2(1280.0, 800.0));
    harness.run();

    // 1. Toggle View -> Spectrogram ROIs -> Compact View (false -> true -> false).
    assert!(!harness.state().gui.view_spectrogram_rois_compact);
    assert_view_submenu_checkbox_state(
        &mut harness,
        "Spectrogram ROIs",
        "Compact View",
        egui::accesskit::Toggled::False,
    );
    harness.get_by_label("Compact View").click();
    harness.run_steps(2);
    assert!(
        harness.state().gui.view_spectrogram_rois_compact,
        "clicking View -> Spectrogram ROIs -> Compact View must toggle live state via execute_command_id"
    );
    assert_view_submenu_checkbox_state(
        &mut harness,
        "Spectrogram ROIs",
        "Compact View",
        egui::accesskit::Toggled::True,
    );

    // 2. Toggle View -> Spectrum -> Show ROI Labels (true -> false) persisted in settings.temp.
    assert!(
        harness
            .state()
            .core
            .settings
            .read_settings()
            .temp
            .spectrum_view_show_roi_labels
    );
    harness
        .get_by_role_and_label(egui::accesskit::Role::MenuItem, "Spectrum")
        .click();
    harness.run_steps(2);
    assert_eq!(
        harness
            .get_by_label("Show ROI Labels")
            .accesskit_node()
            .toggled(),
        Some(egui::accesskit::Toggled::True)
    );
    harness.get_by_label("Show ROI Labels").click();
    harness.run_steps(2);
    assert!(
        !harness
            .state()
            .core
            .settings
            .read_settings()
            .temp
            .spectrum_view_show_roi_labels,
        "clicking View -> Spectrum -> Show ROI Labels must toggle settings.temp.spectrum_view_show_roi_labels"
    );
    assert_view_submenu_checkbox_state(
        &mut harness,
        "Spectrum",
        "Show ROI Labels",
        egui::accesskit::Toggled::False,
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn device_error_and_connection_lost_events_surface_error_toasts() {
    let dir = std::env::temp_dir().join(format!(
        "luracs_app_device_error_toast_test_{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&dir));
    let mut app = make_headless_app(&dir);

    app.gui.apply_core_events(
        &app.core,
        &[
            AppEvent::Run(RunManagerEvent::DeviceError {
                name: "RC-410".into(),
                error: "BLE link lost".into(),
            }),
            AppEvent::Run(RunManagerEvent::DeviceStateUpdated {
                name: "RC-410".into(),
                state: DeviceState::ConnectionLost,
            }),
        ],
    );

    assert!(
        app.gui.toasts.iter().any(|toast| {
            toast.tone == ToastTone::Error
                && toast.text.contains("RC-410")
                && toast.text.contains("BLE link lost")
        }),
        "DeviceError event must push an Error toast visible to the user, got: {:?}",
        app.gui.toasts
    );
    assert!(
        app.gui.toasts.iter().any(|toast| {
            toast.tone == ToastTone::Error
                && toast.text.contains("RC-410")
                && toast.text.contains("Connection lost")
        }),
        "DeviceState::ConnectionLost must push an Error toast, got: {:?}",
        app.gui.toasts
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn top_chrome_keeps_opaque_panel_fill_when_modal_open() {
    let dir = std::env::temp_dir().join(format!(
        "luracs_app_modal_top_chrome_opaque_test_{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&dir));
    let mut app = make_headless_app(&dir);
    let ctx = egui::Context::default();
    install_craft_runtime(&ctx);

    let latte = luracs_core::theme::catppuccin_latte();
    crate::theme_egui::apply_appearance(
        &ctx,
        &latte,
        crate::theme_egui::CraftAppearance::default(),
        14.0,
    );
    let chrome_fill = crate::theme_egui::tokens_from_ctx(&ctx).colors.surface.chrome;
    assert_eq!(chrome_fill.a(), 255);

    app.gui
        .modal_stack
        .push(Modal::root(ModalKind::Info(InfoModal::new(
            "Modal",
            "Blocking modal",
        ))));

    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1024.0, 600.0),
        )),
        ..Default::default()
    };
    let mut output = ctx.run_ui(input, |ui| {
        app.gui.render(ui, &app.core);
    });
    output.textures_delta.clear();

    let opaque_top_chrome_rects: Vec<egui::Rect> = output
        .shapes
        .iter()
        .filter_map(|clipped| {
            if let egui::Shape::Rect(rect_shape) = &clipped.shape
                && rect_shape.fill == chrome_fill
                && rect_shape.rect.width() >= 900.0
                && rect_shape.rect.height() <= 60.0
                && rect_shape.rect.top() < 80.0
            {
                Some(rect_shape.rect)
            } else {
                None
            }
        })
        .collect();

    assert!(
        opaque_top_chrome_rects.len() >= 2,
        "menu_bar and options_bar must each paint an opaque surface.chrome backdrop when a modal disables their controls, found {opaque_top_chrome_rects:?}"
    );

    drop(std::fs::remove_dir_all(&dir));
}
