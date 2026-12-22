//! UI integration and unit tests for the workbench ribbon and bottom status strip.

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable as _};

use super::telemetry::device_badge_tone;
use super::*;
use crate::gui::workbench::LayoutStore;

#[derive(Clone, Copy)]
enum RibbonPanelKind {
    CombinedTop,
    MenuAndOptionsPanels,
    MenuOnly,
    OptionsOnly,
}

struct RibbonTestState {
    actions: Vec<RibbonAction>,
    bar_height: f32,
    last_ribbon_rect: egui::Rect,
    menu: MenuBarViewState,
    ribbon: RibbonState,
    store: LayoutStore,
    telemetry: RibbonTelemetry,
}

impl Default for RibbonTestState {
    fn default() -> Self {
        Self {
            actions: Vec::new(),
            bar_height: 0.0,
            last_ribbon_rect: egui::Rect::NOTHING,
            menu: MenuBarViewState::default(),
            ribbon: RibbonState::default(),
            store: LayoutStore::default(),
            telemetry: RibbonTelemetry::default(),
        }
    }
}

fn build_ribbon_harness(
    size: egui::Vec2,
    panel_kind: RibbonPanelKind,
    font_24: bool,
    state: RibbonTestState,
) -> Harness<'static, RibbonTestState> {
    Harness::builder()
        .with_context_setup(crate::app::install_craft_runtime)
        .with_size(size)
        .with_accessibility_check(false)
        .build_ui_state(
            move |ui, st: &mut RibbonTestState| {
                if font_24 {
                    let tokens = tokens_from_ctx(ui.ctx());
                    crate::theme_egui::apply_tokens_to_ctx(ui.ctx(), &tokens, 24.0);
                }
                let locked = st.store.active_preset().locked;
                let active_id = st.store.active_preset_id().to_owned();
                match panel_kind {
                    RibbonPanelKind::MenuAndOptionsPanels => {
                        egui::Panel::top("menu_bar")
                            .resizable(false)
                            .frame(egui::Frame::NONE)
                            .show(ui, |ui| {
                                st.actions.extend(render_menu_bar(ui, &st.menu));
                            });
                        egui::Panel::top("options_bar")
                            .resizable(false)
                            .frame(egui::Frame::NONE)
                            .show(ui, |ui| {
                                st.actions.extend(render_options_bar(
                                    ui,
                                    st.store.presets(),
                                    &active_id,
                                    locked,
                                    &st.telemetry,
                                    &mut st.ribbon,
                                ));
                            });
                    }
                    RibbonPanelKind::MenuOnly => {
                        egui::Panel::top("menu_bar")
                            .resizable(false)
                            .frame(egui::Frame::NONE)
                            .show(ui, |ui| {
                                st.actions.extend(render_menu_bar(ui, &st.menu));
                            });
                    }
                    RibbonPanelKind::CombinedTop => {
                        let resp = egui::Panel::top("instrument_ribbon").resizable(false).show(
                            ui,
                            |ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                st.actions.extend(render_menu_bar(ui, &st.menu));
                                st.actions.extend(render_options_bar(
                                    ui,
                                    st.store.presets(),
                                    &active_id,
                                    locked,
                                    &st.telemetry,
                                    &mut st.ribbon,
                                ));
                            },
                        );
                        st.last_ribbon_rect = resp.response.rect;
                    }
                    RibbonPanelKind::OptionsOnly => {
                        let resp = egui::Panel::top("options_bar")
                            .resizable(false)
                            .frame(egui::Frame::NONE)
                            .show(ui, |ui| {
                                st.actions.extend(render_options_bar(
                                    ui,
                                    st.store.presets(),
                                    &active_id,
                                    locked,
                                    &st.telemetry,
                                    &mut st.ribbon,
                                ));
                            });
                        st.bar_height = resp.response.rect.height();
                    }
                }
                egui::CentralPanel::default().show(ui, |_| {});
            },
            state,
        )
}

fn assert_ribbon_commands_and_menus_for_size(size: egui::Vec2) {
    let state = RibbonTestState {
        menu: MenuBarViewState {
            recent_connections: vec!["RadiaCode-102".into()],
            ..Default::default()
        },
        telemetry: RibbonTelemetry {
            connected_devices: vec!["RadiaCode-102".into()],
            cps: Some(142.5_f64),
            dose_rate_usv_h: Some(0.18_f64),
            gps_connected: true,
            latest_gps: None,
            acquiring: false,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut harness = build_ribbon_harness(size, RibbonPanelKind::CombinedTop, false, state);
    harness.run();

    assert!(
        harness.state().last_ribbon_rect.right() <= size.x + 1.0,
        "ribbon must not overflow viewport width {} (got {})",
        size.x,
        harness.state().last_ribbon_rect.right()
    );

    // Workspace Switcher dropdown selects built-in preset.
    harness.get_by_label("Choose a Workspace").click();
    harness.run();
    harness.get_by_label("Survey").click();
    harness.run();
    assert!(
        harness
            .state()
            .actions
            .contains(&RibbonAction::SelectPreset("survey".into())),
        "selecting Survey in Workspace Switcher must emit SelectPreset(\"survey\")"
    );

    // Command palette Search button & Connections StatusPill.
    harness
        .get_by_label("Search commands & panels (Ctrl+K)")
        .click();
    harness.run();
    assert!(
        harness
            .state()
            .actions
            .contains(&RibbonAction::Command("options.command_palette.open")),
        "clicking Search button must emit Command(\"options.command_palette.open\")"
    );

    let dev_label = if size.x < 960.0 {
        "1 dev"
    } else {
        "RadiaCode-102"
    };
    harness.get_by_label(dev_label).click();
    harness.run();
    assert!(
        harness
            .state()
            .actions
            .contains(&RibbonAction::ToggleConnectionsHub),
        "clicking device StatusPill must emit ToggleConnectionsHub"
    );

    // All 8 top-level menus are directly visible in Row 1 (no "LuRaCs" hamburger).
    assert!(
        harness.query_by_label("LuRaCs").is_none(),
        "top menu bar must not hide menus behind a 'LuRaCs' hamburger button"
    );
    for menu_name in [
        "File",
        "View",
        "Detector",
        "Devices",
        "Gamma Tools",
        "Tools",
        "Options",
        "Help",
    ] {
        assert!(
            harness.query_by_label(menu_name).is_some(),
            "Menu bar must directly expose {menu_name} at size {size:?}"
        );
    }
    harness.get_by_label("Help").click();
    harness.run_steps(2);
    harness.get_by_label("About").click();
    harness.run_steps(2);
    assert!(
        harness
            .state()
            .actions
            .contains(&RibbonAction::Command("help.about.show")),
        "Menu bar Help -> About must emit RibbonAction::Command(\"help.about.show\")"
    );
}

fn assert_workspace_rename_and_delete(
    harness: &mut Harness<'static, RibbonTestState>,
    user_id: String,
) {
    // Rename first user preset inline (duplicate check + Escape + Apply)
    harness.get_by_label("Choose a Workspace").click();
    harness.run();
    harness
        .get_all_by_label("Rename")
        .next()
        .expect("Rename button for user preset")
        .click();
    harness.run();
    // Duplicate against sibling user preset disables Apply.
    harness.state_mut().ribbon.rename_buffer = "night shift".into();
    harness.run();
    assert!(
        harness.get_by_label("Apply").accesskit_node().is_disabled(),
        "Apply must be disabled when rename duplicates another preset"
    );
    // Escape cancels inline rename cleanly while keeping the popup open.
    harness.key_press(egui::Key::Escape);
    harness.step();
    harness.run();
    assert!(
        harness.state().ribbon.renaming_preset_id.is_none(),
        "Escape must cancel inline rename"
    );
    assert_eq!(
        harness.query_all_by_label("Rename").count(),
        2,
        "Escape during inline rename must keep Workspace Switcher popup open"
    );

    // Re-enter Rename and apply a valid unique name.
    harness
        .get_all_by_label("Rename")
        .next()
        .expect("Rename button for user preset")
        .click();
    harness.run();
    harness.state_mut().ribbon.rename_buffer = "Field Survey 2".into();
    harness.run();
    harness.get_by_label("Apply").click();
    harness.run();
    assert!(
        harness
            .state()
            .actions
            .contains(&RibbonAction::RenameUserPreset {
                id: user_id.clone(),
                new_name: "Field Survey 2".into(),
            })
    );

    // Delete first user preset.
    harness.get_by_label("Choose a Workspace").click();
    harness.run();
    harness
        .get_all_by_label("Delete")
        .next()
        .expect("Delete button for user preset")
        .click();
    harness.run();
    assert!(
        harness
            .state()
            .actions
            .contains(&RibbonAction::DeleteUserPreset(user_id))
    );
}

#[test]
fn menu_bar_800x600_font24_overflows_middle_menus_cleanly() {
    let size = egui::vec2(800.0, 600.0);
    let mut harness = build_ribbon_harness(
        size,
        RibbonPanelKind::MenuAndOptionsPanels,
        true,
        RibbonTestState::default(),
    );
    harness.run();

    for label in [
        "File",
        "View",
        "Options",
        "Help",
        "0 dev",
        "Search commands & panels (Ctrl+K)",
        "Choose a Workspace",
    ] {
        let rect = harness.get_by_label(label).rect();
        assert!(
            rect.max.x <= size.x + 1.0 && rect.min.x >= -1.0,
            "800x600@24pt control '{label}' ({rect:?}) must remain inside viewport"
        );
    }
    let gps_rect = harness.get_by_label("GPS").rect();
    let search_rect = harness
        .get_by_label("Search commands & panels (Ctrl+K)")
        .rect();
    let ws_rect = harness.get_by_label("Choose a Workspace").rect();
    assert!(
        gps_rect.max.x <= search_rect.min.x + 1.0,
        "GPS ({gps_rect:?}) must not overlap Search ({search_rect:?})"
    );
    assert!(
        search_rect.max.x <= ws_rect.min.x + 1.0,
        "Search ({search_rect:?}) must not overlap Workspace Switcher ({ws_rect:?})"
    );

    // On a very narrow viewport (320px), craft_menu::MenuBarUi automatically folds
    // overflowing trailing titles into the '…' overflow menu.
    let mut narrow = build_ribbon_harness(
        egui::vec2(320.0, 400.0),
        RibbonPanelKind::MenuOnly,
        false,
        RibbonTestState::default(),
    );
    narrow.run();
    narrow.get_by_label("…").click();
    narrow.run_steps(2);
    assert!(
        narrow.query_by_label("Help").is_some(),
        "narrow craft_menu overflow '…' menu must expose folded Help menu"
    );
}

#[test]
fn options_bar_800x600_font24_with_live_telemetry_and_long_user_preset_no_overlap() {
    let long_name = "Super Long Gamma Field Survey Configuration 2026";
    let mut store = LayoutStore::default();
    let long_id = store.save_current_as(long_name);
    assert!(store.select_preset(&long_id));

    let size = egui::vec2(800.0, 600.0);
    let state = RibbonTestState {
        store,
        telemetry: RibbonTelemetry {
            connected_devices: vec!["RadiaCode-102".into()],
            cps: Some(1234.5_f64),
            dose_rate_usv_h: Some(0.42_f64),
            gps_connected: true,
            latest_gps: None,
            acquiring: false,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut harness =
        build_ribbon_harness(size, RibbonPanelKind::MenuAndOptionsPanels, true, state);
    harness.run();

    for label in [
        "1 dev",
        "GPS",
        "Search commands & panels (Ctrl+K)",
        "Choose a Workspace",
    ] {
        let rect = harness.get_by_label(label).rect();
        assert!(
            rect.max.x <= size.x + 1.0 && rect.min.x >= -1.0,
            "800x600@24pt live telemetry control '{label}' ({rect:?}) must remain inside viewport"
        );
    }
    let gps_rect = harness.get_by_label("GPS").rect();
    let search_rect = harness
        .get_by_label("Search commands & panels (Ctrl+K)")
        .rect();
    let ws_rect = harness.get_by_label("Choose a Workspace").rect();
    assert!(
        gps_rect.max.x <= search_rect.min.x + 1.0,
        "GPS ({gps_rect:?}) must not overlap Search ({search_rect:?}) with live telemetry"
    );
    assert!(
        search_rect.max.x <= ws_rect.min.x + 1.0,
        "Search ({search_rect:?}) must not overlap Workspace Switcher ({ws_rect:?})"
    );

    // Open Workspace Switcher popup at 24 pt and verify long preset name does not collide with Rename/Delete.
    harness.get_by_label("Choose a Workspace").click();
    harness.run();
    let preset_rect = harness.get_by_label(long_name).rect();
    let rename_rect = harness.get_by_label("Rename").rect();
    let delete_rect = harness.get_by_label("Delete").rect();
    assert!(
        preset_rect.max.x <= rename_rect.min.x + 1.0,
        "long preset name ({preset_rect:?}) must not overlap Rename ({rename_rect:?}) at 24 pt"
    );
    assert!(
        rename_rect.max.x <= delete_rect.min.x + 1.0,
        "Rename ({rename_rect:?}) must not overlap Delete ({delete_rect:?}) at 24 pt"
    );
}

#[test]
fn ribbon_locked_si_mode_hides_preset_pills_and_shows_exit_button() {
    let mut store = LayoutStore::default();
    assert!(store.select_preset("si_mode"));

    let state = RibbonTestState {
        store,
        menu: MenuBarViewState {
            si_mode: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut harness = build_ribbon_harness(
        egui::vec2(1280.0, 800.0),
        RibbonPanelKind::CombinedTop,
        false,
        state,
    );

    harness.run();
    assert!(harness.query_by_label("Choose a Workspace").is_none());
    assert!(harness.query_by_label("Analysis").is_none());
    assert!(harness.query_by_label("Survey").is_none());
    assert!(harness.query_by_label("SI Mode").is_some());

    harness.get_by_label("Exit SI Mode…").click();
    harness.run();
    assert_eq!(
        harness.state().actions.last(),
        Some(&RibbonAction::Command("options.si_mode.toggle"))
    );
}

#[test]
fn ribbon_preserves_all_menu_commands_switches_presets_and_shows_telemetry() {
    for size in [egui::vec2(1280.0, 800.0), egui::vec2(800.0, 600.0)] {
        assert_ribbon_commands_and_menus_for_size(size);
    }
}

#[test]
fn ribbon_workspace_switcher_select_save_rename_delete_and_reset() {
    let mut store = LayoutStore::default();
    let user_id = store.save_current_as("Field Run");
    let _second_user_id = store.save_current_as("Night Shift");
    assert!(store.select_preset("analysis"));

    let state = RibbonTestState {
        store,
        telemetry: RibbonTelemetry {
            connected_devices: vec!["RadiaCode-102".into()],
            cps: Some(95.0_f64),
            dose_rate_usv_h: Some(0.11_f64),
            gps_connected: false,
            latest_gps: None,
            acquiring: false,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut harness = build_ribbon_harness(
        egui::vec2(800.0, 600.0),
        RibbonPanelKind::CombinedTop,
        false,
        state,
    );

    harness.run();
    assert!(
        harness.state().last_ribbon_rect.right() <= 801.0,
        "ribbon with many user presets must stay within 800px via Workspace Switcher dropdown"
    );

    // Workspace Switcher dropdown selects user preset cleanly.
    harness.get_by_label("Choose a Workspace").click();
    harness.run();
    harness.get_by_label("Field Run").click();
    harness.run();
    assert!(
        harness
            .state()
            .actions
            .contains(&RibbonAction::SelectPreset(user_id.clone()))
    );

    // New Workspace… duplicate validation + Save.
    harness.get_by_label("Choose a Workspace").click();
    harness.run();
    harness.state_mut().ribbon.save_as_name = "survey".into();
    harness.run();
    assert!(
        harness.get_by_label("Save").accesskit_node().is_disabled(),
        "Save must be disabled when name duplicates built-in preset case-insensitively"
    );
    assert!(harness.query_by_label("Name already exists").is_some());

    harness.state_mut().ribbon.save_as_name = "Lab Bench".into();
    harness.run();
    harness.get_by_label("Save").click();
    harness.run();
    assert!(
        harness
            .state()
            .actions
            .contains(&RibbonAction::SavePresetAs("Lab Bench".into()))
    );

    // Reset Active Preset (built-in analysis is active).
    harness.get_by_label("Choose a Workspace").click();
    harness.run();
    harness.get_by_label("Reset Active Preset").click();
    harness.run();
    assert!(
        harness
            .state()
            .actions
            .contains(&RibbonAction::Command("workspace.preset.reset"))
    );

    assert_workspace_rename_and_delete(&mut harness, user_id);
}

#[test]
fn status_strip_renders_locked_unlocked_and_multi_spectrum_summary() {
    let mut harness = Harness::builder()
        .with_context_setup(crate::app::install_craft_runtime)
        .with_size(egui::vec2(800.0, 200.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, info: &mut StatusStripInfo| {
                egui::Panel::bottom("status_strip")
                    .exact_size(26.0)
                    .resizable(false)
                    .show(ui, |ui| {
                        render_status_strip(ui, info);
                    });
                egui::CentralPanel::default().show(ui, |_| {});
            },
            StatusStripInfo {
                spectrum_summary: "Cs137 (+2 more) · 12345 cts".into(),
                calibration_status: "Calibrated".into(),
                active_layout_name: "Analysis".into(),
                locked: false,
            },
        );

    harness.run();
    assert!(
        harness
            .query_by_label("Cs137 (+2 more) · 12345 cts")
            .is_some()
    );
    assert!(harness.query_by_label("Calibrated").is_some());
    assert!(harness.query_by_label("Layout: Analysis").is_some());

    harness.state_mut().active_layout_name = "SI Mode".into();
    harness.state_mut().locked = true;
    harness.run();
    assert!(harness.query_by_label("Layout: SI Mode (Locked)").is_some());
}

#[test]
fn ribbon_gps_pill_shows_live_coordinates_and_emits_click_action() {
    let state = RibbonTestState {
        telemetry: RibbonTelemetry {
            gps_connected: true,
            latest_gps: Some(luracs_clients::GpsData {
                latitude: Some(59.3293_f64),
                longitude: Some(18.0686_f64),
                satellites: 9,
                valid: true,
                ..Default::default()
            }),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut harness = build_ribbon_harness(
        egui::vec2(1280.0, 200.0),
        RibbonPanelKind::OptionsOnly,
        false,
        state,
    );

    harness.run();
    let pill = harness.get_by_label("GPS 59.3293, 18.0686 (9 sat)");
    pill.click();
    harness.run();
    assert!(
        harness
            .state()
            .actions
            .contains(&RibbonAction::GpsStatusClicked),
        "clicking live GPS pill must emit RibbonAction::GpsStatusClicked"
    );
}

#[test]
fn ribbon_connection_lost_disables_start_hides_stale_rates_and_uses_bad_tone() {
    let telemetry = RibbonTelemetry {
        connected_devices: vec!["RadiaCode Zero#RC-410-000400".into()],
        device_states: vec![(
            "RadiaCode Zero#RC-410-000400".into(),
            luracs_clients::DeviceState::ConnectionLost,
        )],
        cps: Some(1.0_f64),
        dose_rate_usv_h: Some(0.0_f64),
        gps_connected: false,
        latest_gps: None,
        acquiring: false,
    };
    assert_eq!(
        device_badge_tone(&telemetry),
        Some(Tone::Bad),
        "ConnectionLost detector must render Tone::Bad (red dot) instead of Tone::Good (green dot)"
    );

    let state = RibbonTestState {
        telemetry,
        ..Default::default()
    };
    let mut harness = build_ribbon_harness(
        egui::vec2(1280.0, 200.0),
        RibbonPanelKind::OptionsOnly,
        false,
        state,
    );

    harness.run();
    assert!(
        harness.query_by_label("Start").is_none(),
        "Start/Stop acquisition button must not be shown in the top ribbon"
    );
    assert!(
        harness.query_by_label("1.0 CPS · 0.00 μSv/h").is_none(),
        "top ribbon must not display stale live rates when no detector is Connected"
    );
}

#[test]
fn options_bar_stays_slim_inside_top_panel() {
    let mut harness = Harness::builder()
        .with_context_setup(|ctx| {
            luracs_egui_kit::install_craft_runtime(ctx);
            crate::theme_egui::apply_appearance(
                ctx,
                &luracs_core::theme::catppuccin_mocha(),
                crate::theme_egui::CraftAppearance::default(),
                14.0,
            );
        })
        .with_size(egui::vec2(1280.0, 400.0))
        .build_ui_state(
            |ui, st: &mut RibbonTestState| {
                let active_id = st.store.active_preset_id().to_owned();
                let active_locked = st.store.active_preset().locked;
                let resp = egui::Panel::top("options_bar")
                    .resizable(false)
                    .frame(egui::Frame::NONE)
                    .show(ui, |ui| {
                        drop(render_options_bar(
                            ui,
                            st.store.presets(),
                            &active_id,
                            active_locked,
                            &RibbonTelemetry::default(),
                            &mut st.ribbon,
                        ));
                    });
                st.bar_height = resp.response.rect.height();
                egui::CentralPanel::default().show(ui, |_| {});
            },
            RibbonTestState::default(),
        );

    harness.run();
    let height = harness.state().bar_height;
    assert!(
        (28.0..=36.0).contains(&height),
        "options_bar inside Panel::top must stay slim (~32px), got {height:.1}px"
    );
}
