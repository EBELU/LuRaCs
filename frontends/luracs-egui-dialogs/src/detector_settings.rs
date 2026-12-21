//! Per-detector-type, per-connected-device settings pane rendered inside
//! [`SettingsDialog`](super::SettingsDialog).
//!
//! State is tracked independently per connected device instance (`device_name`),
//! while the rendered controls and physical limits are driven by the detector's
//! [`DeviceInfo::kind`] and driver-declared [`DeviceInfo::settings_schema`].

use std::collections::HashMap;

use luracs_egui_kit::GuiActionQueue;
use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _, ShowContainer as _};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::Checkbox;
use eframe::egui;
use luracs_clients::{
    DeviceCommand, DeviceInfo, DeviceKind, DeviceState, SettingDescriptor, SettingKind,
    SettingValue,
};
use luracs_core::{AppCommand, RunManager};

/// Per-connected-device draft state for hardware settings.
#[derive(Debug, Clone, Default)]
pub struct DeviceSettingsDraft {
    /// Draft setting values keyed by [`SettingDescriptor::id`].
    pub values: HashMap<String, SettingValue>,
    /// Monotonically increasing hardware snapshot version last merged into `values`.
    pub last_synced_version: u64,
    /// Whether an initial `RefreshSettings` command has already been dispatched.
    pub requested_initial_refresh: bool,
    /// Local status note displayed until superseded by hardware command feedback.
    pub local_note: Option<String>,
    /// Armed destructive action ID awaiting a second confirmation click (e.g. `"power_off"`).
    pub pending_confirm_action: Option<String>,
}

fn device_kind_label(kind: &DeviceKind) -> String {
    match kind {
        DeviceKind::DigiBase => "ORTEC digiBASE".to_string(),
        DeviceKind::DigiDart => "ORTEC digiDART".to_string(),
        DeviceKind::Radiacode => "RadiaCode".to_string(),
        DeviceKind::Raysid => "RaySID".to_string(),
        DeviceKind::DetectiveX => "ORTEC Detective-X".to_string(),
        DeviceKind::Identifinder400 => "FLIR identiFINDER R400".to_string(),
        DeviceKind::Mock => "Mock Detector".to_string(),
        DeviceKind::Custom(name) => format!("Custom ({name})"),
    }
}

/// Renders the hardware settings pane for one connected detector instance.
pub fn render_detector_settings_pane(
    ui: &mut egui::Ui,
    dev: &DeviceInfo,
    draft: &mut DeviceSettingsDraft,
    run_manager: &RunManager,
    gui_actions: &mut GuiActionQueue,
) {
    let status = run_manager.device_status(&dev.name);
    let state = run_manager
        .device_state(&dev.name)
        .or_else(|| status.as_ref().and_then(|s| s.device_state))
        .unwrap_or(DeviceState::Connected);
    let live_voltage = status.as_ref().map(|s| s.voltage).filter(|v| v.is_finite());

    if !draft.requested_initial_refresh && !dev.settings_schema.is_empty() {
        gui_actions.push_cmd(AppCommand::SendDeviceCommand {
            name: dev.name.clone(),
            command: DeviceCommand::RefreshSettings,
        });
        draft.requested_initial_refresh = true;
    }

    let hw_snapshot = run_manager.device_settings(&dev.name);
    draft.sync_with(
        dev,
        hw_snapshot.as_ref().map(|(ver, map)| (*ver, map)),
        live_voltage,
    );

    ui.horizontal(|ui| {
        ui.heading(&dev.name);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !dev.settings_schema.is_empty()
                && Button::new("Refresh")
                    .variant(Variant::SECONDARY)
                    .show(ui)
                    .clicked()
            {
                draft.local_note = Some("Requested hardware settings refresh.".to_string());
                gui_actions.push_cmd(AppCommand::SendDeviceCommand {
                    name: dev.name.clone(),
                    command: DeviceCommand::RefreshSettings,
                });
            }
        });
    });

    ui.horizontal_wrapped(|ui| {
        ui.weak(format!(
            "{}  |  Model: {}  |  {} ch  |  {:?}",
            device_kind_label(&dev.kind),
            dev.model,
            dev.channels,
            dev.connection_type
        ));
    });

    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.label(format!("State: {state:?}"));
        if let Some(s) = &status {
            if s.voltage.is_finite() {
                craft_ui_widgets::display::Divider::vertical().show(ui);
                ui.label(format!("HV: {:.1} V", s.voltage));
            }
            if s.temperature.is_finite() {
                craft_ui_widgets::display::Divider::vertical().show(ui);
                ui.label(format!("Temp: {:.1} °C", s.temperature));
            }
            if let Some(b) = s.battery {
                craft_ui_widgets::display::Divider::vertical().show(ui);
                ui.label(format!("Battery: {b}%"));
            }
        }
    });

    ui.add_space(6.0);
    ui.horizontal(|ui| {
        if Button::new("Start Acquisition")
            .variant(Variant::PRIMARY)
            .show(ui)
            .clicked()
        {
            gui_actions.push_cmd(AppCommand::SendDeviceCommand {
                name: dev.name.clone(),
                command: DeviceCommand::StartAcquisition,
            });
            draft.local_note = Some("Sent Start Acquisition.".to_string());
        }
        if Button::new("Stop Acquisition")
            .variant(Variant::SECONDARY)
            .show(ui)
            .clicked()
        {
            gui_actions.push_cmd(AppCommand::SendDeviceCommand {
                name: dev.name.clone(),
                command: DeviceCommand::StopAcquisition,
            });
            draft.local_note = Some("Sent Stop Acquisition.".to_string());
        }
        if Button::new("Reset Spectrum")
            .variant(Variant::SECONDARY)
            .show(ui)
            .clicked()
        {
            gui_actions.push_cmd(AppCommand::SendDeviceCommand {
                name: dev.name.clone(),
                command: DeviceCommand::ResetSpectrum,
            });
            draft.local_note = Some("Sent Reset Spectrum.".to_string());
        }
    });

    ui.add_space(4.0);
    craft_ui_widgets::display::Divider::horizontal().show(ui);
    ui.add_space(4.0);

    if dev.settings_schema.is_empty() {
        ui.weak(
            "This detector type exposes no writable hardware settings. \
             Use the acquisition controls above.",
        );
    } else {
        let mut group_order: Vec<&'static str> = Vec::new();
        for desc in &dev.settings_schema {
            if !group_order.contains(&desc.group) {
                group_order.push(desc.group);
            }
        }

        for group in group_order {
            let group_descs: Vec<&SettingDescriptor> = dev
                .settings_schema
                .iter()
                .filter(|d| d.group == group)
                .collect();

            craft_ui_panels::sections::Section::new(group).show(ui, |ui, _| {
                egui::Grid::new(("det_settings_group", &dev.name, group))
                    .num_columns(3)
                    .spacing([10.0, 6.0])
                    .show(ui, |ui| {
                        for &desc in &group_descs {
                            render_setting_row(ui, &dev.name, desc, draft, gui_actions);
                        }
                    });
            });
        }
    }

    let hw_feedback = run_manager.device_setting_feedback(&dev.name);
    if let Some((id, res)) = hw_feedback {
        ui.add_space(6.0);
        craft_ui_widgets::display::Divider::horizontal().show(ui);
        match res {
            Ok(()) => {
                let msg = format!("Applied '{id}' successfully.");
                luracs_egui_kit::chrome::render_status_strip(
                    ui,
                    luracs_egui_kit::chrome::StatusMessage::info(&msg),
                );
            }
            Err(err) => {
                let msg = format!("Setting '{id}' failed: {err}");
                luracs_egui_kit::chrome::render_status_strip(
                    ui,
                    luracs_egui_kit::chrome::StatusMessage::error(&msg),
                );
            }
        }
    } else if let Some(note) = &draft.local_note {
        ui.add_space(6.0);
        craft_ui_widgets::display::Divider::horizontal().show(ui);
        ui.weak(note);
    }
}

fn render_setting_row(
    ui: &mut egui::Ui,
    device_name: &str,
    desc: &SettingDescriptor,
    draft: &mut DeviceSettingsDraft,
    gui_actions: &mut GuiActionQueue,
) {
    let val = draft
        .values
        .entry(desc.id.to_string())
        .or_insert_with(|| desc.default_value.clone());

    match (&desc.kind, val) {
        (SettingKind::Bool, SettingValue::Bool(flag)) => {
            ui.label(format!("{}:", desc.label));
            let text = if *flag { "Enabled" } else { "Disabled" };
            if Checkbox::new(Bind::bound(flag))
                .id_salt(("det_setting_bool", device_name, desc.id))
                .label(text)
                .show(ui)
                .value()
                .is_some()
            {
                let next = *flag;
                gui_actions.push_cmd(AppCommand::SendDeviceCommand {
                    name: device_name.to_string(),
                    command: DeviceCommand::SetSetting {
                        id: desc.id.to_string(),
                        value: SettingValue::Bool(next),
                    },
                });
                draft.local_note = Some(format!(
                    "Sent {} = {}.",
                    desc.label,
                    if next { "On" } else { "Off" }
                ));
            }
            ui.label("");
            ui.end_row();
        }
        (
            SettingKind::Float {
                min,
                max,
                step,
                unit,
            },
            SettingValue::Float(num),
        ) => {
            ui.label(format!("{}:", desc.label));
            let em = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
            let mut nf = luracs_egui_kit::widgets::NumberField::new(num)
                .id_salt(("det_setting_float", device_name, desc.id))
                .speed(*step)
                .range(*min..=*max)
                .width(120.0 * em);
            if !unit.is_empty() {
                nf = nf.suffix(format!(" {unit}"));
            }
            nf.show(ui);
            if Button::new("Set")
                .id_salt(("det_setting_set", device_name, desc.id))
                .variant(Variant::SECONDARY)
                .show(ui)
                .clicked()
            {
                let v = *num;
                gui_actions.push_cmd(AppCommand::SendDeviceCommand {
                    name: device_name.to_string(),
                    command: DeviceCommand::SetSetting {
                        id: desc.id.to_string(),
                        value: SettingValue::Float(v),
                    },
                });
                draft.local_note = Some(if unit.is_empty() {
                    format!("Sent {} = {v:.3}.", desc.label)
                } else {
                    format!("Sent {} = {v:.3} {unit}.", desc.label)
                });
            }
            ui.end_row();
        }
        (SettingKind::Int { min, max, unit }, SettingValue::Int(num)) => {
            ui.label(format!("{}:", desc.label));
            let em = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
            let mut nf = luracs_egui_kit::widgets::NumberField::new(num)
                .id_salt(("det_setting_int", device_name, desc.id))
                .speed(1.0)
                .range(*min..=*max)
                .width(120.0 * em);
            if !unit.is_empty() {
                nf = nf.suffix(format!(" {unit}"));
            }
            nf.show(ui);
            if Button::new("Set")
                .id_salt(("det_setting_set", device_name, desc.id))
                .variant(Variant::SECONDARY)
                .show(ui)
                .clicked()
            {
                let v = *num;
                gui_actions.push_cmd(AppCommand::SendDeviceCommand {
                    name: device_name.to_string(),
                    command: DeviceCommand::SetSetting {
                        id: desc.id.to_string(),
                        value: SettingValue::Int(v),
                    },
                });
                draft.local_note = Some(if unit.is_empty() {
                    format!("Sent {} = {v}.", desc.label)
                } else {
                    format!("Sent {} = {v} {unit}.", desc.label)
                });
            }
            ui.end_row();
        }
        (SettingKind::Choice { options }, SettingValue::Choice(selected)) => {
            ui.label(format!("{}:", desc.label));
            luracs_egui_kit::widgets::CraftSelect::pairs(
                ("det_setting_choice", device_name, desc.id),
                selected,
                options.iter().map(|opt| (opt.clone(), opt.as_str())),
            )
            .a11y_label(desc.label)
            .show(ui);
            if Button::new("Set")
                .id_salt(("det_setting_set", device_name, desc.id))
                .variant(Variant::SECONDARY)
                .show(ui)
                .clicked()
            {
                let chosen = selected.clone();
                gui_actions.push_cmd(AppCommand::SendDeviceCommand {
                    name: device_name.to_string(),
                    command: DeviceCommand::SetSetting {
                        id: desc.id.to_string(),
                        value: SettingValue::Choice(chosen.clone()),
                    },
                });
                draft.local_note = Some(format!("Sent {} = {chosen}.", desc.label));
            }
            ui.end_row();
        }
        (SettingKind::CalibrationPoly { degree }, SettingValue::CalibrationPoly(coeffs)) => {
            let needed = degree + 1;
            if coeffs.len() < needed {
                coeffs.resize(needed, 0.0);
            }
            ui.label(format!("{}:", desc.label));
            ui.vertical(|ui| {
                let em =
                    (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
                // NOTE: `SettingValue::CalibrationPoly` stores coefficients in canonical
                // descending degree order `[a_degree, ..., a_1, a_0]`, while the UI displays
                // `a0:` .. `a{degree}:` in ascending power order.
                for power in 0..needed {
                    let coeff_idx = degree - power;
                    ui.horizontal(|ui| {
                        ui.label(format!("a{power}:"));
                        luracs_egui_kit::widgets::NumberField::new(&mut coeffs[coeff_idx])
                            .id_salt(("det_setting_cal_poly", device_name, desc.id, power))
                            .speed(0.01)
                            .decimals(6)
                            .width(120.0 * em)
                            .show(ui);
                    });
                }
            });
            if Button::new("Write")
                .id_salt(("det_setting_write", device_name, desc.id))
                .variant(Variant::PRIMARY)
                .show(ui)
                .clicked()
            {
                let vec = coeffs[..needed].to_vec();
                gui_actions.push_cmd(AppCommand::SendDeviceCommand {
                    name: device_name.to_string(),
                    command: DeviceCommand::SetSetting {
                        id: desc.id.to_string(),
                        value: SettingValue::CalibrationPoly(vec),
                    },
                });
                draft.local_note = Some("Sent energy calibration coefficients.".to_string());
            }
            ui.end_row();
        }
        (SettingKind::Action, _) => {
            ui.label(format!("{}:", desc.label));
            let is_destructive = matches!(desc.id, "power_off" | "factory_reset_settings");
            if is_destructive {
                let is_confirming =
                    draft.pending_confirm_action.as_deref() == Some(desc.id);
                let confirm_label = if desc.id == "power_off" {
                    "Confirm Power Off"
                } else {
                    "Confirm Factory Reset"
                };
                let arm_label = if desc.id == "power_off" {
                    "Power Off"
                } else {
                    "Factory Reset"
                };
                if is_confirming {
                    if Button::new(confirm_label)
                        .id_salt(("det_setting_action_confirm", device_name, desc.id))
                        .variant(Variant::look(Emphasis::Soft, Tone::Bad))
                        .show(ui)
                        .clicked()
                    {
                        draft.pending_confirm_action = None;
                        gui_actions.push_cmd(AppCommand::SendDeviceCommand {
                            name: device_name.to_string(),
                            command: DeviceCommand::SetSetting {
                                id: desc.id.to_string(),
                                value: SettingValue::Action,
                            },
                        });
                        draft.local_note = Some(format!("Sent {}.", desc.label));
                    }
                    if Button::new("Cancel")
                        .id_salt(("det_setting_action_cancel", device_name, desc.id))
                        .variant(Variant::SECONDARY)
                        .show(ui)
                        .clicked()
                    {
                        draft.pending_confirm_action = None;
                        draft.local_note = None;
                    }
                } else {
                    if Button::new(arm_label)
                        .id_salt(("det_setting_action", device_name, desc.id))
                        .variant(Variant::look(Emphasis::Soft, Tone::Bad))
                        .show(ui)
                        .clicked()
                    {
                        draft.pending_confirm_action = Some(desc.id.to_string());
                        draft.local_note = Some(format!(
                            "Click '{confirm_label}' to confirm {}.",
                            desc.label
                        ));
                    }
                    ui.label("");
                }
            } else {
                if Button::new("Trigger")
                    .id_salt(("det_setting_action", device_name, desc.id))
                    .variant(Variant::SECONDARY)
                    .show(ui)
                    .clicked()
                {
                    draft.pending_confirm_action = None;
                    gui_actions.push_cmd(AppCommand::SendDeviceCommand {
                        name: device_name.to_string(),
                        command: DeviceCommand::SetSetting {
                            id: desc.id.to_string(),
                            value: SettingValue::Action,
                        },
                    });
                    draft.local_note = Some(format!("Triggered {}.", desc.label));
                }
                ui.label("");
            }
            ui.end_row();
        }
        _ => {}
    }
}

impl DeviceSettingsDraft {
    /// Ensures every descriptor in `dev.settings_schema` has an entry in
    /// `self.values`, merging hardware readback only when a newer snapshot arrives.
    pub fn sync_with(
        &mut self,
        dev: &DeviceInfo,
        hw_snapshot: Option<(u64, &HashMap<String, SettingValue>)>,
        live_voltage: Option<f64>,
    ) {
        for desc in &dev.settings_schema {
            self.values
                .entry(desc.id.to_string())
                .or_insert_with(|| desc.default_value.clone());
        }
        // INVARIANT: `last_synced_version` increases monotonically so only fresh
        // hardware readback snapshots overwrite `values`, preserving in-progress
        // user edits across frames between refreshes.
        if let Some((version, hw)) = hw_snapshot
            && version > self.last_synced_version
            && !hw.is_empty()
        {
            for (k, v) in hw {
                self.values.insert(k.clone(), v.clone());
            }
            self.last_synced_version = version;
        } else if self.last_synced_version == 0
            && let Some(v) = live_voltage.filter(|v| v.is_finite() && *v >= 0.0)
        {
            if let Some(SettingValue::Float(cur)) = self.values.get_mut("hv_volts")
                && *cur == 0.0
                && v > 0.0
            {
                *cur = v;
            }
            if let Some(SettingValue::Bool(enabled)) = self.values.get_mut("hv_enabled")
                && !*enabled
                && v > 1.0
            {
                *enabled = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};

    #[test]
    fn calibration_poly_maps_a0_to_constant_offset_and_a2_to_quadratic_term() {
        struct State {
            desc: SettingDescriptor,
            draft: DeviceSettingsDraft,
            actions: GuiActionQueue,
        }

        let desc = SettingDescriptor {
            id: "calibration_poly",
            group: "Calibration",
            label: "Energy Calibration",
            kind: SettingKind::CalibrationPoly { degree: 2 },
            // Canonical descending order: [a2, a1, a0] = [0.002, 3.1, -5.5]
            default_value: SettingValue::CalibrationPoly(vec![0.002, 3.1, -5.5]),
        };
        let mut draft = DeviceSettingsDraft::default();
        draft.values.insert(
            "calibration_poly".into(),
            SettingValue::CalibrationPoly(vec![0.002, 3.1, -5.5]),
        );

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(500.0, 300.0))
            .build_ui_state(
                |ui, st: &mut State| {
                    egui::Grid::new("cal_test_grid")
                        .num_columns(3)
                        .show(ui, |ui| {
                            render_setting_row(
                                ui,
                                "RadiaCode-102",
                                &st.desc,
                                &mut st.draft,
                                &mut st.actions,
                            );
                        });
                },
                State {
                    desc,
                    draft,
                    actions: GuiActionQueue::default(),
                },
            );

        harness.run();

        // Check vertical Y order: `a0:` is top, `a1:` middle, `a2:` bottom.
        // The input next to `a0:` (top row) must hold `-5.5` (`coeffs[2]`), and the input next
        // to `a2:` (bottom row) must hold `0.002` (`coeffs[0]`).
        let a0_y = harness.get_by_label("a0:").rect().center().y;
        let a2_y = harness.get_by_label("a2:").rect().center().y;
        assert!(a0_y < a2_y);

        let inputs: Vec<_> = harness
            .query_all_by_role(egui::accesskit::Role::SpinButton)
            .collect();
        assert_eq!(inputs.len(), 3, "expected 3 coefficient fields");
        let top_input = inputs
            .iter()
            .min_by(|a, b| a.rect().center().y.total_cmp(&b.rect().center().y))
            .unwrap();
        let bottom_input = inputs
            .iter()
            .max_by(|a, b| a.rect().center().y.total_cmp(&b.rect().center().y))
            .unwrap();

        let top_num = top_input.accesskit_node().numeric_value().unwrap();
        let bottom_num = bottom_input.accesskit_node().numeric_value().unwrap();
        assert!(
            (top_num - (-5.5)).abs() < 1e-6,
            "a0 (top input) must edit constant offset -5.5 (coeffs[2]), got {top_num}"
        );
        assert!(
            (bottom_num - 0.002).abs() < 1e-6,
            "a2 (bottom input) must edit quadratic term 0.002 (coeffs[0]), got {bottom_num}"
        );
    }

    #[test]
    fn action_setting_triggers_immediately_while_power_off_requires_two_step_confirmation() {
        struct State {
            beep_desc: SettingDescriptor,
            power_desc: SettingDescriptor,
            draft: DeviceSettingsDraft,
            actions: GuiActionQueue,
        }

        let beep_desc = SettingDescriptor {
            id: "locate_beep",
            group: "Device Actions",
            label: "Find Device (Beep / Vibrate)",
            kind: SettingKind::Action,
            default_value: SettingValue::Action,
        };
        let power_desc = SettingDescriptor {
            id: "power_off",
            group: "Device Actions",
            label: "Power Off Detector",
            kind: SettingKind::Action,
            default_value: SettingValue::Action,
        };

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(520.0, 240.0))
            .build_ui_state(
                |ui, st: &mut State| {
                    egui::Grid::new("action_test_grid")
                        .num_columns(3)
                        .show(ui, |ui| {
                            render_setting_row(
                                ui,
                                "RadiaCode-110",
                                &st.beep_desc,
                                &mut st.draft,
                                &mut st.actions,
                            );
                            render_setting_row(
                                ui,
                                "RadiaCode-110",
                                &st.power_desc,
                                &mut st.draft,
                                &mut st.actions,
                            );
                        });
                },
                State {
                    beep_desc,
                    power_desc,
                    draft: DeviceSettingsDraft::default(),
                    actions: GuiActionQueue::default(),
                },
            );

        harness.run();

        // 1. Clicking non-destructive action ("Trigger") sends SetSetting(locate_beep, Action) immediately
        harness.get_by_label("Trigger").click();
        harness.run_steps(2);
        let cmds = harness.state_mut().actions.drain();
        assert_eq!(cmds.len(), 1);
        assert!(matches!(
            &cmds[0],
            luracs_egui_kit::GuiAction::Command(cmd)
                if matches!(
                    cmd.as_ref(),
                    AppCommand::SendDeviceCommand {
                        name,
                        command: DeviceCommand::SetSetting { id, value: SettingValue::Action },
                    } if name == "RadiaCode-110" && id == "locate_beep"
                )
        ));

        // 2. Clicking "Power Off" once arms confirmation instead of immediately powering off
        harness.get_by_label("Power Off").click();
        harness.run_steps(2);
        assert!(
            harness.state_mut().actions.drain().is_empty(),
            "first click on Power Off must arm confirmation without dispatching"
        );

        // 3. Clicking "Confirm Power Off" dispatches SetSetting(power_off, Action)
        harness.get_by_label("Confirm Power Off").click();
        harness.run_steps(2);
        let cmds = harness.state_mut().actions.drain();
        assert_eq!(cmds.len(), 1);
        assert!(matches!(
            &cmds[0],
            luracs_egui_kit::GuiAction::Command(cmd)
                if matches!(
                    cmd.as_ref(),
                    AppCommand::SendDeviceCommand {
                        name,
                        command: DeviceCommand::SetSetting { id, value: SettingValue::Action },
                    } if name == "RadiaCode-110" && id == "power_off"
                )
        ));
    }

    #[test]
    fn out_of_range_hardware_snapshot_clamps_on_first_frame_without_flicker() {
        struct State {
            desc: SettingDescriptor,
            draft: DeviceSettingsDraft,
            actions: GuiActionQueue,
        }

        let desc = SettingDescriptor {
            id: "display_brightness",
            group: "Display",
            label: "Brightness",
            kind: SettingKind::Int {
                min: 0,
                max: 9,
                unit: "",
            },
            default_value: SettingValue::Int(5),
        };
        let draft = DeviceSettingsDraft::default();

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(480.0, 160.0))
            .build_ui_state(
                |ui, st: &mut State| {
                    egui::Grid::new("clamp_test_grid")
                        .num_columns(3)
                        .show(ui, |ui| {
                            render_setting_row(
                                ui,
                                "RadiaCode-110",
                                &st.desc,
                                &mut st.draft,
                                &mut st.actions,
                            );
                        });
                },
                State {
                    desc,
                    draft,
                    actions: GuiActionQueue::default(),
                },
            );

        // Simulate an out-of-bounds readback arriving from hardware on the next live frame (`59 > max 9`)
        harness
            .state_mut()
            .draft
            .values
            .insert("display_brightness".into(), SettingValue::Int(59));

        // Single step: must already render clamped `"9"` on THAT frame, never `"59"` for 1 frame!
        harness.step();
        let spin = harness
            .query_all_by_role(egui::accesskit::Role::SpinButton)
            .next()
            .expect("expected brightness SpinButton");
        let rendered_text = spin.accesskit_node().value().unwrap_or_default();
        assert_eq!(
            rendered_text, "9",
            "first frame after out-of-range snapshot must display clamped '9' without 1-frame flicker to '59'"
        );
    }
}
