//! Craft 2-row top chrome (Row 1: Menu Bar, Row 2: Options & Telemetry Bar) and bottom Craft
//! status bar.

use eframe::egui;
use luracs_ui_kit::{
    Badge, BadgeTone, Bar, BarKind, Divider, IconButton, IconId, Segmented, StatusPill,
    StatusReadout,
};
use luracs_ui_theme::tokens_from_ctx;

use crate::gui::workbench::WorkspacePreset;
use crate::gui::{MenuBarCommand, MenuBarViewState, draw_menu_items, draw_menu_items_compact};

/// Actions emitted by [`render_menu_bar`], [`render_options_bar`], and [`render_ribbon`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RibbonAction {
    Menu(MenuBarCommand),
    SelectPreset(String),
    SavePresetAs(String),
    RenameUserPreset { id: String, new_name: String },
    ResetActivePreset,
    DeleteUserPreset(String),
    OpenCommandPalette,
    ToggleConnectionsHub,
    ToggleAcquisition,
}

/// Live instrument telemetry displayed on the right side of the options bar.
#[derive(Debug, Clone, Default)]
pub struct RibbonTelemetry {
    pub connected_devices: Vec<String>,
    pub cps: Option<f64>,
    pub dose_rate_usv_h: Option<f64>,
    pub gps_connected: bool,
    pub acquiring: bool,
}

/// Persistent UI state for interactive controls inside the options bar (Save As & inline rename).
#[derive(Debug, Clone, Default)]
pub struct RibbonState {
    pub save_as_name: String,
    pub renaming_preset_id: Option<String>,
    pub rename_buffer: String,
}

/// Summary fields rendered in the slim bottom status strip.
#[derive(Debug, Clone, Default)]
pub struct StatusStripInfo {
    pub spectrum_summary: String,
    pub calibration_status: String,
    pub active_layout_name: String,
    pub locked: bool,
}

const MAX_INLINE_PRESETS: usize = 4;

fn apply_flat_menu_bar_style(
    ui: &mut egui::Ui,
    tokens: &luracs_ui_theme::Tokens,
    ultra_compact: bool,
) {
    let style = ui.style_mut();
    style.spacing.button_padding = if ultra_compact {
        egui::vec2(5.0, 2.0)
    } else {
        egui::vec2(7.0, 2.0)
    };
    style.spacing.item_spacing.x = if ultra_compact { 2.0 } else { 4.0 };
    let w = &mut style.visuals.widgets;
    w.inactive.bg_fill = egui::Color32::TRANSPARENT;
    w.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
    w.inactive.bg_stroke = egui::Stroke::NONE;
    w.hovered.bg_fill = tokens.colors.state.hover;
    w.hovered.weak_bg_fill = tokens.colors.state.hover;
    w.hovered.bg_stroke = egui::Stroke::NONE;
    w.active.bg_fill = tokens.colors.state.pressed;
    w.active.weak_bg_fill = tokens.colors.state.pressed;
    w.active.bg_stroke = egui::Stroke::NONE;
    w.open.bg_fill = tokens.colors.accent.selected;
    w.open.weak_bg_fill = tokens.colors.accent.selected;
    w.open.bg_stroke = egui::Stroke::NONE;
}

/// Renders Row 1: the Craft desktop Menu Bar (`BarKind::Menu`):
/// - Left: all 8 top-level menus (`File`, `View`, `Detector`, `Devices`, `Gamma Tools`,
///   `Tools`, `Options`, `Help`) directly visible with flat Craft styling (folding middle
///   menus into `...` only on very narrow large-font viewports so `File`, `View`, `Options`,
///   `Help`, and `Ctrl+K` never clip).
/// - Right: compact `Command…  Ctrl+K` (or `Ctrl+K`) palette trigger.
pub fn render_menu_bar(
    ui: &mut egui::Ui,
    menu_state: &mut MenuBarViewState,
) -> Vec<RibbonAction> {
    let mut actions = Vec::new();
    let tokens = tokens_from_ctx(ui.ctx());
    let total_width = ui.available_width();
    let em = ui.text_style_height(&egui::TextStyle::Body);
    let compact = total_width < 960.0 || em >= 18.0;
    let ultra_compact = total_width < (em * 42.0).max(580.0);

    let bar = Bar::new("top_menu_bar", BarKind::Menu);
    let btn_h = (bar.height(&tokens) - 4.0).max(20.0);

    bar.show(ui, |ui| {
        egui::MenuBar::new().ui(ui, |ui| {
            apply_flat_menu_bar_style(ui, &tokens, ultra_compact);

            let cmds = if ultra_compact {
                draw_menu_items_compact(ui, menu_state)
            } else {
                draw_menu_items(ui, menu_state)
            };
            for cmd in cmds {
                actions.push(RibbonAction::Menu(cmd));
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let cmd_label = if compact {
                    "Ctrl+K"
                } else {
                    "Command…  Ctrl+K"
                };
                if IconButton::new(IconId::Search)
                    .label(cmd_label)
                    .size(btn_h)
                    .tooltip("Open Command Palette (Ctrl+K)")
                    .show(ui)
                    .clicked()
                {
                    actions.push(RibbonAction::OpenCommandPalette);
                }
            });
        });
    });

    actions
}

/// Renders Row 2: the slim Craft Options & Instrument Telemetry Bar (`BarKind::Options`):
/// - Left: workspace preset switcher (`Segmented` pills + `More…` overflow + `+` layout
///   manager menu), or `SI Mode` warning badge + `Exit SI Mode…` button when locked.
/// - Right: live instrument telemetry cluster (device/connections badge, CPS / μSv/h readout,
///   GPS status pill, and `Start`/`Stop` acquisition button).
pub fn render_options_bar(
    ui: &mut egui::Ui,
    presets: &[WorkspacePreset],
    active_preset_id: &str,
    active_locked: bool,
    telemetry: &RibbonTelemetry,
    ribbon_state: &mut RibbonState,
) -> Vec<RibbonAction> {
    let mut actions = Vec::new();
    let tokens = tokens_from_ctx(ui.ctx());
    let total_width = ui.available_width();
    let em = ui.text_style_height(&egui::TextStyle::Body);
    let compact = total_width < 960.0 || em >= 18.0;
    let max_inline_presets = if total_width < 960.0 && em >= 18.0 {
        1
    } else if compact {
        2
    } else {
        MAX_INLINE_PRESETS
    };

    let bar = Bar::new("top_options_bar", BarKind::Options);
    let ctrl_h = (bar.height(&tokens) - 8.0).max(24.0);

    bar.show(ui, |ui| {
        if compact {
            ui.spacing_mut().item_spacing.x = 4.0;
        }

        // --- Left cluster: Workspace Preset pills + '+' menu (or SI Mode lock controls) ---
        if active_locked {
            if ribbon_state.renaming_preset_id.is_some() {
                ribbon_state.renaming_preset_id = None;
                ribbon_state.rename_buffer.clear();
            }
            Badge::new("SI Mode").tone(BadgeTone::Warning).show(ui);
            if IconButton::new(IconId::SiMode)
                .label("Exit SI Mode…")
                .size(ctrl_h)
                .show(ui)
                .clicked()
            {
                actions.push(RibbonAction::Menu(MenuBarCommand::ToggleSiMode(false)));
            }
        } else {
            let unlocked: Vec<&WorkspacePreset> = presets.iter().filter(|p| !p.locked).collect();
            let inline_count = unlocked.len().min(max_inline_presets);
            let inline_presets = &unlocked[..inline_count];
            if !inline_presets.is_empty() {
                let mut current_idx = inline_presets
                    .iter()
                    .position(|p| p.id == active_preset_id);
                let items: Vec<(Option<usize>, &str)> = inline_presets
                    .iter()
                    .enumerate()
                    .map(|(idx, p)| (Some(idx), p.name.as_str()))
                    .collect();
                let seg_resp = Segmented::new("workbench_preset_pills")
                    .height(ctrl_h)
                    .show(ui, &mut current_idx, &items);
                if seg_resp.changed()
                    && let Some(idx) = current_idx
                    && let Some(preset) = inline_presets.get(idx)
                {
                    actions.push(RibbonAction::SelectPreset(preset.id.clone()));
                }
            }

            if unlocked.len() > inline_count {
                let overflow = &unlocked[inline_count..];
                let overflow_active = overflow.iter().any(|p| p.id == active_preset_id);
                let more_label = if overflow_active {
                    egui::RichText::new("More…").strong()
                } else {
                    egui::RichText::new("More…")
                };
                ui.menu_button(more_label, |ui| {
                    for preset in overflow {
                        let selected = preset.id == active_preset_id;
                        if ui.selectable_label(selected, &preset.name).clicked() {
                            if !selected {
                                actions.push(RibbonAction::SelectPreset(preset.id.clone()));
                            }
                            ui.close();
                        }
                    }
                })
                .response
                .on_hover_text("Additional workspace presets");
            }

            let active_is_builtin = presets
                .iter()
                .find(|p| p.id == active_preset_id)
                .is_some_and(|p| p.built_in);

            let mut plus_menu_rendered = false;
            egui::containers::menu::MenuButton::new("+")
                .config(
                    egui::containers::menu::MenuConfig::new()
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside),
                )
                .ui(ui, |ui| {
                    plus_menu_rendered = true;
                    ui.set_min_width(240.0);
                    ui.strong("Save Current Layout As…");
                    ui.horizontal(|ui| {
                        let edit = ui.add(
                            egui::TextEdit::singleline(&mut ribbon_state.save_as_name)
                                .desired_width(150.0)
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

                    Divider::horizontal().show(ui);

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
                        Divider::horizontal().show(ui);
                        ui.label(egui::RichText::new("User Presets").small().weak());
                        for preset in user_presets {
                            let is_renaming = ribbon_state.renaming_preset_id.as_deref()
                                == Some(preset.id.as_str());
                            ui.horizontal(|ui| {
                                if is_renaming {
                                    let edit = ui.add(
                                        egui::TextEdit::singleline(
                                            &mut ribbon_state.rename_buffer,
                                        )
                                        .desired_width(115.0)
                                        .hint_text("New name…"),
                                    );
                                    let enter_pressed = edit.lost_focus()
                                        && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                    let can_apply = !ribbon_state.rename_buffer.trim().is_empty();
                                    if ui
                                        .add_enabled(can_apply, egui::Button::new("Apply").small())
                                        .clicked()
                                        || (enter_pressed && can_apply)
                                    {
                                        let new_name = ribbon_state.rename_buffer.trim().to_owned();
                                        ribbon_state.renaming_preset_id = None;
                                        ribbon_state.rename_buffer.clear();
                                        actions.push(RibbonAction::RenameUserPreset {
                                            id: preset.id.clone(),
                                            new_name,
                                        });
                                        ui.close();
                                    }
                                    if ui.small_button("Cancel").clicked() {
                                        ribbon_state.renaming_preset_id = None;
                                        ribbon_state.rename_buffer.clear();
                                    }
                                } else {
                                    ui.label(&preset.name);
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if ui.small_button("Delete").clicked() {
                                                if ribbon_state.renaming_preset_id.as_deref()
                                                    == Some(preset.id.as_str())
                                                {
                                                    ribbon_state.renaming_preset_id = None;
                                                    ribbon_state.rename_buffer.clear();
                                                }
                                                actions.push(RibbonAction::DeleteUserPreset(
                                                    preset.id.clone(),
                                                ));
                                                ui.close();
                                            }
                                            if ui.small_button("Rename").clicked() {
                                                ribbon_state.renaming_preset_id =
                                                    Some(preset.id.clone());
                                                ribbon_state.rename_buffer = preset.name.clone();
                                            }
                                        },
                                    );
                                }
                            });
                        }
                    }
                })
                .0
                .on_hover_text("Manage workspace layouts");
            if !plus_menu_rendered && ribbon_state.renaming_preset_id.is_some() {
                ribbon_state.renaming_preset_id = None;
                ribbon_state.rename_buffer.clear();
            }
        }

        // --- Right cluster: Telemetry pills + Start/Stop ---
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if compact {
                ui.spacing_mut().item_spacing.x = 4.0;
            }

            // Start / Stop acquisition toggle (rightmost; disabled with no connected devices)
            let has_devices = !telemetry.connected_devices.is_empty();
            let acq_label = if telemetry.acquiring { "Stop" } else { "Start" };
            let acq_icon = if telemetry.acquiring {
                IconId::Stop
            } else {
                IconId::Play
            };
            let acq_tooltip = if !has_devices {
                "Connect a detector to start acquisition"
            } else if telemetry.acquiring {
                "Stop acquisition on all connected detectors"
            } else {
                "Start acquisition on all connected detectors"
            };
            if IconButton::new(acq_icon)
                .label(acq_label)
                .accent(has_devices && !telemetry.acquiring)
                .danger(telemetry.acquiring)
                .enabled(has_devices)
                .size(ctrl_h)
                .tooltip(acq_tooltip)
                .show(ui)
                .clicked()
            {
                actions.push(RibbonAction::ToggleAcquisition);
            }

            // GPS status indicator pill
            let gps_color = if telemetry.gps_connected {
                tokens.colors.status.success
            } else {
                tokens.colors.text.disabled
            };
            let gps_tip = if telemetry.gps_connected {
                "GPS connected"
            } else {
                "GPS disconnected"
            };
            StatusPill::new("GPS")
                .dot(gps_color)
                .show(ui)
                .on_hover_text(gps_tip);

            // Live CPS / μSv/h readout (when available)
            if let Some((display_text, full_text)) = format_telemetry_readout(telemetry, compact) {
                Divider::vertical().show(ui);
                StatusReadout::new("", display_text)
                    .show(ui)
                    .on_hover_text(full_text);
            }

            // Connected device badge -> ToggleConnectionsHub
            Divider::vertical().show(ui);
            let (dev_label, dev_tip) = format_device_badge(&telemetry.connected_devices, compact);
            if IconButton::new(IconId::Detectors)
                .label(dev_label)
                .active(has_devices)
                .size(ctrl_h)
                .tooltip(dev_tip)
                .show(ui)
                .clicked()
            {
                actions.push(RibbonAction::ToggleConnectionsHub);
            }
        });
    });

    actions
}

/// Renders both top Craft chrome rows vertically (Row 1: [`render_menu_bar`], Row 2:
/// [`render_options_bar`]) with zero gap between them.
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
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        actions.extend(render_menu_bar(ui, menu_state));
        actions.extend(render_options_bar(
            ui,
            presets,
            active_preset_id,
            active_locked,
            telemetry,
            ribbon_state,
        ));
    });
    actions
}

/// Renders the slim Craft bottom status bar (`24 px`).
pub fn render_status_strip(ui: &mut egui::Ui, info: &StatusStripInfo) {
    Bar::new("bottom_status_bar", BarKind::Status).show(ui, |ui| {
        StatusReadout::new("", &info.spectrum_summary).show(ui);
        Divider::vertical().show(ui);
        StatusPill::new(&info.calibration_status).show(ui);

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let layout_value = if info.locked {
                format!("{} (Locked)", info.active_layout_name)
            } else {
                info.active_layout_name.clone()
            };
            StatusReadout::new("Layout", layout_value).show(ui);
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
    use egui_kittest::kittest::{NodeT, Queryable};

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
            harness.run();
            harness.get_by_label("About").click();
            harness.run();
            assert!(
                harness
                    .state()
                    .actions
                    .contains(&RibbonAction::Menu(MenuBarCommand::ShowAbout)),
                "Menu bar Help -> About must emit RibbonAction::Menu(ShowAbout)"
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

        // Start button must be disabled when no detectors are connected.
        assert!(
            harness.get_by_label("Start").accesskit_node().is_disabled(),
            "Start must be disabled when connected_devices is empty"
        );

        harness.get_by_label("Exit SI Mode…").click();
        harness.run();
        assert_eq!(
            harness.state().actions.last(),
            Some(&RibbonAction::Menu(MenuBarCommand::ToggleSiMode(false)))
        );
    }

    #[test]
    fn ribbon_plus_menu_save_rename_delete_reset_and_overflow_presets() {
        struct State {
            store: LayoutStore,
            menu_state: MenuBarViewState,
            ribbon_state: RibbonState,
            telemetry: RibbonTelemetry,
            actions: Vec<RibbonAction>,
            last_ribbon_rect: egui::Rect,
        }

        let mut store = LayoutStore::default();
        let user_id = store.save_current_as("Field Run");
        let _second_user_id = store.save_current_as("Night Shift");
        assert!(store.select_preset("analysis"));

        let mut harness = Harness::builder()
            .with_size(egui::vec2(800.0, 600.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    let resp = egui::Panel::top("instrument_ribbon")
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
                    st.last_ribbon_rect = resp.response.rect;
                    egui::CentralPanel::default().show(ui, |_| {});
                },
                State {
                    store,
                    menu_state: MenuBarViewState::default(),
                    ribbon_state: RibbonState::default(),
                    telemetry: RibbonTelemetry {
                        connected_devices: vec!["RadiaCode-102".into()],
                        cps: Some(95.0),
                        dose_rate_usv_h: Some(0.11),
                        gps_connected: false,
                        acquiring: false,
                    },
                    actions: Vec::new(),
                    last_ribbon_rect: egui::Rect::NOTHING,
                },
            );

        harness.run();
        assert!(
            harness.state().last_ribbon_rect.right() <= 801.0,
            "ribbon with many user presets must stay within 800px via overflow dropdown"
        );

        // Overflow "More…" dropdown selects user preset cleanly.
        harness.get_by_label("More…").click();
        harness.run();
        harness.get_by_label("Field Run").click();
        harness.run();
        assert!(
            harness
                .state()
                .actions
                .contains(&RibbonAction::SelectPreset(user_id.clone()))
        );

        // '+' menu: Save Current Layout As…
        harness.state_mut().ribbon_state.save_as_name = "Lab Bench".into();
        harness.get_by_label("+").click();
        harness.run();
        harness.get_by_label("Save").click();
        harness.run();
        assert!(
            harness
                .state()
                .actions
                .contains(&RibbonAction::SavePresetAs("Lab Bench".into()))
        );

        // '+' menu: Reset Active Preset (built-in analysis is active)
        harness.get_by_label("+").click();
        harness.run();
        harness.get_by_label("Reset Active Preset").click();
        harness.run();
        assert!(
            harness
                .state()
                .actions
                .contains(&RibbonAction::ResetActivePreset)
        );

        // '+' menu: Rename first user preset inline
        harness.get_by_label("+").click();
        harness.run();
        harness
            .get_all_by_label("Rename")
            .next()
            .expect("Rename button for user preset")
            .click();
        harness.run();
        harness.state_mut().ribbon_state.rename_buffer = "Field Survey 2".into();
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

        // '+' menu: Delete first user preset
        harness.get_by_label("+").click();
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
    fn status_strip_renders_locked_unlocked_and_multi_spectrum_summary() {
        let mut harness = Harness::builder()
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
        assert!(harness.query_by_label("Cs137 (+2 more) · 12345 cts").is_some());
        assert!(harness.query_by_label("Calibrated").is_some());
        assert!(harness.query_by_label("Layout: Analysis").is_some());

        harness.state_mut().active_layout_name = "SI Mode".into();
        harness.state_mut().locked = true;
        harness.run();
        assert!(harness.query_by_label("Layout: SI Mode (Locked)").is_some());
    }

    #[test]
    fn menu_bar_800x600_font24_overflows_middle_menus_cleanly() {
        struct State {
            store: LayoutStore,
            menu_state: MenuBarViewState,
            ribbon_state: RibbonState,
            telemetry: RibbonTelemetry,
            actions: Vec<RibbonAction>,
        }

        let size = egui::vec2(800.0, 600.0);
        let mut harness = Harness::builder()
            .with_size(size)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    let tokens = luracs_ui_theme::tokens_from_ctx(ui.ctx());
                    luracs_ui_theme::apply_tokens_to_ctx(ui.ctx(), &tokens, 24.0);
                    egui::Panel::top("menu_bar")
                        .resizable(false)
                        .frame(egui::Frame::NONE)
                        .show(ui, |ui| {
                            st.actions.extend(render_menu_bar(ui, &mut st.menu_state));
                        });
                    egui::Panel::top("options_bar")
                        .resizable(false)
                        .frame(egui::Frame::NONE)
                        .show(ui, |ui| {
                            let locked = st.store.active_preset().locked;
                            let active_id = st.store.active_preset_id().to_owned();
                            st.actions.extend(render_options_bar(
                                ui,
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
                    store: LayoutStore::default(),
                    menu_state: MenuBarViewState::default(),
                    ribbon_state: RibbonState::default(),
                    telemetry: RibbonTelemetry::default(),
                    actions: Vec::new(),
                },
            );

        harness.run();

        for label in ["File", "View", "...", "Options", "Help", "Ctrl+K", "0 dev", "Start"] {
            let rect = harness.get_by_label(label).rect();
            assert!(
                rect.max.x <= size.x + 1.0 && rect.min.x >= -1.0,
                "800x600@24pt control '{label}' ({rect:?}) must remain inside viewport"
            );
        }
        let help_rect = harness.get_by_label("Help").rect();
        let ctrl_k_rect = harness.get_by_label("Ctrl+K").rect();
        assert!(
            help_rect.max.x <= ctrl_k_rect.min.x + 1.0,
            "Help ({help_rect:?}) must not overlap Ctrl+K ({ctrl_k_rect:?})"
        );

        // Overflow '...' menu exposes all 4 folded instrument menus.
        harness.get_by_label("...").click();
        harness.run();
        for menu_name in ["Detector", "Devices", "Gamma Tools", "Tools"] {
            assert!(
                harness.query_by_label(menu_name).is_some(),
                "overflow '...' menu must expose {menu_name}"
            );
        }
    }
}
