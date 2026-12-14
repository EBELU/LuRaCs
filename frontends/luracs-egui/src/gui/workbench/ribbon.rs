//! Unified top instrument telemetry ribbon and bottom status strip.

use eframe::egui;

use crate::gui::workbench::WorkspacePreset;
use crate::gui::{MenuBarCommand, MenuBarViewState, draw_menu_items};

/// Actions emitted by [`render_ribbon`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RibbonAction {
    Menu(MenuBarCommand),
    SelectPreset(String),
    SavePresetAs(String),
    ResetActivePreset,
    DeleteUserPreset(String),
    OpenCommandPalette,
    ToggleConnectionsHub,
    ToggleAcquisition,
}

/// Live instrument telemetry displayed on the right side of the ribbon.
#[derive(Debug, Clone, Default)]
pub struct RibbonTelemetry {
    pub connected_devices: Vec<String>,
    pub cps: Option<f64>,
    pub dose_rate_usv_h: Option<f64>,
    pub gps_connected: bool,
    pub acquiring: bool,
}

/// Persistent UI state for interactive controls inside the ribbon (e.g. Save Preset As input).
#[derive(Debug, Clone, Default)]
pub struct RibbonState {
    pub save_as_name: String,
}

/// Summary fields rendered in the slim bottom status strip.
#[derive(Debug, Clone, Default)]
pub struct StatusStripInfo {
    pub spectrum_summary: String,
    pub calibration_status: String,
    pub active_layout_name: String,
    pub locked: bool,
}

/// Renders the unified top instrument ribbon:
/// - Left: compact `≡ LuRaCs` menu (all 8 menus / 35 commands), workspace preset pills, `+` layout menu.
/// - Center: Command Palette trigger (`Command…  Ctrl+K`).
/// - Right: live telemetry pills (device badge, CPS / μSv/h, GPS dot, Start/Stop toggle).
pub fn render_ribbon(
    ui: &mut egui::Ui,
    menu_state: &mut MenuBarViewState,
    presets: &[WorkspacePreset],
    active_preset_id: &str,
    active_locked: bool,
    telemetry: &RibbonTelemetry,
    ribbon_state: &mut RibbonState,
) -> Vec<RibbonAction> {
    let mut actions = Vec::new();
    let total_width = ui.available_width();
    let compact = total_width < 960.0;

    egui::MenuBar::new().ui(ui, |ui| {
        if compact {
            ui.spacing_mut().item_spacing.x = 4.0;
        }

        // --- Left cluster: App Menu + Workspace Preset pills + '+' menu ---
        ui.menu_button(egui::RichText::new("LuRaCs").strong(), |ui| {
            for cmd in draw_menu_items(ui, menu_state) {
                actions.push(RibbonAction::Menu(cmd));
            }
        });

        ui.separator();

        if active_locked {
            ui.label(
                egui::RichText::new("SI Mode")
                    .strong()
                    .color(ui.visuals().warn_fg_color),
            );
            if ui.button("Exit SI Mode…").clicked() {
                actions.push(RibbonAction::Menu(MenuBarCommand::ToggleSiMode(false)));
            }
        } else {
            for preset in presets.iter().filter(|p| !p.locked) {
                let selected = preset.id == active_preset_id;
                let resp = ui.selectable_label(selected, &preset.name);
                if resp.clicked() && !selected {
                    actions.push(RibbonAction::SelectPreset(preset.id.clone()));
                }
            }

            let active_is_builtin = presets
                .iter()
                .find(|p| p.id == active_preset_id)
                .is_some_and(|p| p.built_in);

            ui.menu_button("+", |ui| {
                ui.set_min_width(210.0);
                ui.strong("Save Current Layout As…");
                ui.horizontal(|ui| {
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut ribbon_state.save_as_name)
                            .desired_width(135.0)
                            .hint_text("Layout name…"),
                    );
                    let enter_pressed =
                        edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let can_save = !ribbon_state.save_as_name.trim().is_empty();
                    if ui.add_enabled(can_save, egui::Button::new("Save")).clicked()
                        || (enter_pressed && can_save)
                    {
                        let name = ribbon_state.save_as_name.trim().to_owned();
                        ribbon_state.save_as_name.clear();
                        actions.push(RibbonAction::SavePresetAs(name));
                        ui.close();
                    }
                });

                ui.separator();

                if ui
                    .add_enabled(active_is_builtin, egui::Button::new("Reset Active Preset"))
                    .clicked()
                {
                    actions.push(RibbonAction::ResetActivePreset);
                    ui.close();
                }

                let user_presets: Vec<&WorkspacePreset> =
                    presets.iter().filter(|p| !p.built_in).collect();
                if !user_presets.is_empty() {
                    ui.separator();
                    ui.label(egui::RichText::new("User Presets").small().weak());
                    for preset in user_presets {
                        ui.horizontal(|ui| {
                            ui.label(&preset.name);
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.small_button("Delete").clicked() {
                                        actions
                                            .push(RibbonAction::DeleteUserPreset(preset.id.clone()));
                                        ui.close();
                                    }
                                },
                            );
                        });
                    }
                }
            })
            .response
            .on_hover_text("Manage workspace layouts");
        }

        ui.separator();

        // --- Center trigger: Command Palette ---
        let cmd_label = if compact {
            "Ctrl+K"
        } else {
            "Command…  Ctrl+K"
        };
        if ui
            .button(cmd_label)
            .on_hover_text("Open Command Palette (Ctrl+K)")
            .clicked()
        {
            actions.push(RibbonAction::OpenCommandPalette);
        }

        // --- Right cluster: Telemetry pills + Start/Stop ---
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if compact {
                ui.spacing_mut().item_spacing.x = 4.0;
            }

            // Start / Stop acquisition toggle (rightmost)
            let acq_label = if telemetry.acquiring { "Stop" } else { "Start" };
            let acq_tooltip = if telemetry.acquiring {
                "Stop acquisition on all connected detectors"
            } else {
                "Start acquisition on all connected detectors"
            };
            if ui.button(acq_label).on_hover_text(acq_tooltip).clicked() {
                actions.push(RibbonAction::ToggleAcquisition);
            }

            // GPS status indicator dot
            let gps_color = if telemetry.gps_connected {
                egui::Color32::from_rgb(0x3c, 0xc8, 0x6e)
            } else {
                ui.visuals().weak_text_color()
            };
            let gps_tip = if telemetry.gps_connected {
                "GPS connected"
            } else {
                "GPS disconnected"
            };
            ui.label(egui::RichText::new("GPS").small())
                .on_hover_text(gps_tip);
            let (dot_rect, dot_resp) =
                ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
            ui.painter()
                .circle_filled(dot_rect.center(), 3.5, gps_color);
            dot_resp.on_hover_text(gps_tip);

            // Live CPS / μSv/h readout (when available)
            if let Some((display_text, full_text)) = format_telemetry_readout(telemetry, compact) {
                ui.separator();
                ui.label(egui::RichText::new(display_text).monospace().small())
                    .on_hover_text(full_text);
            }

            // Connected device badge -> ToggleConnectionsHub
            ui.separator();
            let (dev_label, dev_tip) = format_device_badge(&telemetry.connected_devices, compact);
            if ui.button(dev_label).on_hover_text(dev_tip).clicked() {
                actions.push(RibbonAction::ToggleConnectionsHub);
            }
        });
    });

    actions
}

/// Renders the slim bottom status strip (26 px).
pub fn render_status_strip(ui: &mut egui::Ui, info: &StatusStripInfo) {
    ui.horizontal_centered(|ui| {
        ui.label(egui::RichText::new(&info.spectrum_summary).small());
        ui.separator();
        ui.label(egui::RichText::new(&info.calibration_status).small().weak());

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let layout_label = if info.locked {
                format!("Layout: {} (Locked)", info.active_layout_name)
            } else {
                format!("Layout: {}", info.active_layout_name)
            };
            ui.label(egui::RichText::new(layout_label).small().weak());
        });
    });
}

fn format_device_badge(devices: &[String], compact: bool) -> (String, String) {
    match devices.len() {
        0 => {
            let label = if compact { "0 dev" } else { "No device" };
            (
                label.to_owned(),
                "No detectors connected — click to open Connections".to_owned(),
            )
        }
        1 => {
            let name = &devices[0];
            let label = if compact {
                "1 dev".to_owned()
            } else if name.chars().count() > 16 {
                let truncated: String = name.chars().take(15).collect();
                format!("{truncated}…")
            } else {
                name.clone()
            };
            (label, format!("Connected: {name}"))
        }
        n => {
            let label = if compact {
                format!("{n} dev")
            } else {
                format!("{n} devices")
            };
            (label, format!("Connected: {}", devices.join(", ")))
        }
    }
}

fn format_telemetry_readout(telemetry: &RibbonTelemetry, compact: bool) -> Option<(String, String)> {
    let cps = telemetry.cps.filter(|v| v.is_finite());
    let dr = telemetry.dose_rate_usv_h.filter(|v| v.is_finite());
    match (cps, dr) {
        (Some(c), Some(d)) => {
            let full = format!("{c:.1} CPS · {d:.2} μSv/h");
            let display = if compact {
                format!("{c:.0} CPS")
            } else {
                full.clone()
            };
            Some((display, full))
        }
        (Some(c), None) => {
            let full = format!("{c:.1} CPS");
            let display = if compact {
                format!("{c:.0} CPS")
            } else {
                full.clone()
            };
            Some((display, full))
        }
        (None, Some(d)) => {
            let full = format!("{d:.2} μSv/h");
            Some((full.clone(), full))
        }
        (None, None) => None,
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;
    use crate::gui::workbench::LayoutStore;

    #[test]
    fn ribbon_preserves_all_menu_commands_switches_presets_and_shows_telemetry() {
        struct State {
            store: LayoutStore,
            menu_state: MenuBarViewState,
            ribbon_state: RibbonState,
            telemetry: RibbonTelemetry,
            actions: Vec<RibbonAction>,
            last_ribbon_rect: egui::Rect,
        }

        for size in [egui::vec2(1280.0, 800.0), egui::vec2(800.0, 600.0)] {
            let mut harness = Harness::builder()
                .with_size(size)
                .with_accessibility_check(false)
                .build_ui_state(
                    |ui, st: &mut State| {
                        let resp = egui::Panel::top("instrument_ribbon")
                            .resizable(false)
                            .show(ui, |ui| {
                                let locked = st.store.active_preset().locked;
                                let active_id = st.store.active_preset_id().to_owned();
                                let emitted = render_ribbon(
                                    ui,
                                    &mut st.menu_state,
                                    st.store.presets(),
                                    &active_id,
                                    locked,
                                    &st.telemetry,
                                    &mut st.ribbon_state,
                                );
                                st.actions.extend(emitted);
                            });
                        st.last_ribbon_rect = resp.response.rect;
                        egui::CentralPanel::default().show(ui, |_| {});
                    },
                    State {
                        store: LayoutStore::default(),
                        menu_state: MenuBarViewState {
                            recent_connections: vec!["RadiaCode-102".into()],
                            ..Default::default()
                        },
                        ribbon_state: RibbonState::default(),
                        telemetry: RibbonTelemetry {
                            connected_devices: vec!["RadiaCode-102".into()],
                            cps: Some(142.5),
                            dose_rate_usv_h: Some(0.18),
                            gps_connected: true,
                            acquiring: false,
                        },
                        actions: Vec::new(),
                        last_ribbon_rect: egui::Rect::NOTHING,
                    },
                );

            harness.run();

            assert!(
                harness.state().last_ribbon_rect.right() <= size.x + 1.0,
                "ribbon must not overflow viewport width {} (got {})",
                size.x,
                harness.state().last_ribbon_rect.right()
            );

            // Preset pill switches preset.
            harness.get_by_label("Survey").click();
            harness.run();
            assert!(
                harness
                    .state()
                    .actions
                    .contains(&RibbonAction::SelectPreset("survey".into())),
                "clicking Survey pill must emit SelectPreset(\"survey\")"
            );

            // Command palette trigger & Connections badge & Start/Stop telemetry controls.
            let cmd_label = if size.x < 960.0 {
                "Ctrl+K"
            } else {
                "Command…  Ctrl+K"
            };
            harness.get_by_label(cmd_label).click();
            harness.run();
            assert!(
                harness
                    .state()
                    .actions
                    .contains(&RibbonAction::OpenCommandPalette),
                "clicking command palette trigger must emit OpenCommandPalette"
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
                "clicking device badge must emit ToggleConnectionsHub"
            );

            harness.get_by_label("Start").click();
            harness.run();
            assert!(
                harness
                    .state()
                    .actions
                    .contains(&RibbonAction::ToggleAcquisition),
                "clicking Start must emit ToggleAcquisition"
            );

            // App menu contains all 8 menus and routes MenuBarCommand.
            harness.get_by_label("LuRaCs").click();
            harness.run();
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
                    "App menu must expose {menu_name} at size {size:?}"
                );
            }
            harness.get_by_label("Help").hover();
            harness.run();
            harness.get_by_label("About").click();
            harness.run();
            assert!(
                harness
                    .state()
                    .actions
                    .contains(&RibbonAction::Menu(MenuBarCommand::ShowAbout)),
                "App menu Help -> About must emit RibbonAction::Menu(ShowAbout)"
            );
        }
    }

    #[test]
    fn ribbon_locked_si_mode_hides_preset_pills_and_shows_exit_button() {
        struct State {
            store: LayoutStore,
            menu_state: MenuBarViewState,
            ribbon_state: RibbonState,
            telemetry: RibbonTelemetry,
            actions: Vec<RibbonAction>,
        }

        let mut store = LayoutStore::default();
        assert!(store.select_preset("si_mode"));

        let mut harness = Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    egui::Panel::top("instrument_ribbon")
                        .resizable(false)
                        .show(ui, |ui| {
                            let locked = st.store.active_preset().locked;
                            let active_id = st.store.active_preset_id().to_owned();
                            st.actions.extend(render_ribbon(
                                ui,
                                &mut st.menu_state,
                                st.store.presets(),
                                &active_id,
                                locked,
                                &st.telemetry,
                                &mut st.ribbon_state,
                            ));
                        });
                    egui::CentralPanel::default().show(ui, |_| {});
                },
                State {
                    store,
                    menu_state: MenuBarViewState {
                        si_mode: true,
                        ..Default::default()
                    },
                    ribbon_state: RibbonState::default(),
                    telemetry: RibbonTelemetry::default(),
                    actions: Vec::new(),
                },
            );

        harness.run();
        assert!(harness.query_by_label("Analysis").is_none());
        assert!(harness.query_by_label("Survey").is_none());
        assert!(harness.query_by_label("SI Mode").is_some());

        harness.get_by_label("Exit SI Mode…").click();
        harness.run();
        assert_eq!(
            harness.state().actions.last(),
            Some(&RibbonAction::Menu(MenuBarCommand::ToggleSiMode(false)))
        );
    }
}
