//! Per-detector-type, per-connected-device settings pane rendered inside
//! [`SettingsDialog`](super::SettingsDialog).
//!
//! State is tracked independently per connected device instance (`device_name`),
//! while the rendered controls and physical limits are driven by the detector's
//! [`DeviceInfo::kind`] and driver-declared [`DeviceInfo::settings_schema`].

use std::collections::HashMap;

use eframe::egui;
use crate::gui::GuiActionQueue;
use luracs_clients::{
    DeviceCommand, DeviceInfo, DeviceKind, DeviceState, SettingDescriptor, SettingKind,
    SettingValue,
};
use luracs_core::{AppCommand, RunManager};

/// Per-connected-device draft state for hardware settings.
#[derive(Debug, Clone, Default)]
pub struct DeviceSettingsDraft {
    /// Staged setting values keyed by descriptor ID.
    pub values: HashMap<String, SettingValue>,
    /// Monotonic version of the last hardware readback merged into [`Self::values`].
    pub last_synced_version: u64,
    /// Whether an initial `RefreshSettings` command has already been requested.
    pub requested_initial_refresh: bool,
    /// Optional inline feedback note shown in the detector settings pane.
    pub local_note: Option<String>,
}

impl DeviceSettingsDraft {
    /// Populates missing schema defaults and merges newer hardware readbacks into [`Self::values`].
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

/// Renders the hardware settings pane for a single connected detector instance.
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

    // ---- Header & Identity ----
    ui.horizontal(|ui| {
        ui.heading(&dev.name);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !dev.settings_schema.is_empty() && ui.button("Refresh").clicked() {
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

    // ---- Live Telemetry Strip ----
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.label(format!("State: {state:?}"));
        if let Some(s) = &status {
            if s.voltage.is_finite() {
                ui.separator();
                ui.label(format!("HV: {:.1} V", s.voltage));
            }
            if s.temperature.is_finite() {
                ui.separator();
                ui.label(format!("Temp: {:.1} °C", s.temperature));
            }
            if let Some(b) = s.battery {
                ui.separator();
                ui.label(format!("Battery: {b}%"));
            }
        }
    });

    // ---- Acquisition Controls ----
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        if ui.button("Start Acquisition").clicked() {
            gui_actions.push_cmd(AppCommand::SendDeviceCommand {
                name: dev.name.clone(),
                command: DeviceCommand::StartAcquisition,
            });
            draft.local_note = Some("Sent Start Acquisition.".to_string());
        }
        if ui.button("Stop Acquisition").clicked() {
            gui_actions.push_cmd(AppCommand::SendDeviceCommand {
                name: dev.name.clone(),
                command: DeviceCommand::StopAcquisition,
            });
            draft.local_note = Some("Sent Stop Acquisition.".to_string());
        }
        if ui.button("Reset Spectrum").clicked() {
            gui_actions.push_cmd(AppCommand::SendDeviceCommand {
                name: dev.name.clone(),
                command: DeviceCommand::ResetSpectrum,
            });
            draft.local_note = Some("Sent Reset Spectrum.".to_string());
        }
    });

    ui.separator();

    // ---- Hardware Settings Grouped by Descriptor Group ----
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

            ui.add_space(4.0);
            ui.strong(group);
            egui::Grid::new(("det_settings_group", &dev.name, group))
                .num_columns(3)
                .spacing([10.0, 6.0])
                .show(ui, |ui| {
                    for desc in group_descs {
                        render_setting_row(ui, &dev.name, desc, draft, gui_actions);
                    }
                });
        }
    }

    // ---- Status / Hardware Feedback Banner ----
    let hw_feedback = run_manager.device_setting_feedback(&dev.name);
    if let Some((id, res)) = hw_feedback {
        ui.add_space(6.0);
        ui.separator();
        match res {
            Ok(()) => {
                ui.weak(format!("Applied '{id}' successfully."));
            }
            Err(err) => {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    format!("Setting '{id}' failed: {err}"),
                );
            }
        }
    } else if let Some(note) = &draft.local_note {
        ui.add_space(6.0);
        ui.separator();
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
            if ui.checkbox(flag, text).changed() {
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
            let mut dv = egui::DragValue::new(num).speed(*step).range(*min..=*max);
            if !unit.is_empty() {
                dv = dv.suffix(format!(" {unit}"));
            }
            ui.add(dv);
            if ui.button("Set").clicked() {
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
            let mut dv = egui::DragValue::new(num).speed(1.0).range(*min..=*max);
            if !unit.is_empty() {
                dv = dv.suffix(format!(" {unit}"));
            }
            ui.add(dv);
            if ui.button("Set").clicked() {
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
            egui::ComboBox::from_id_salt(("det_setting_choice", device_name, desc.id))
                .selected_text(selected.as_str())
                .show_ui(ui, |ui| {
                    for opt in options {
                        ui.selectable_value(selected, opt.clone(), opt);
                    }
                });
            if ui.button("Set").clicked() {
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
                for (i, c) in coeffs.iter_mut().take(needed).enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(format!("a{i}:"));
                        ui.add(egui::DragValue::new(c).speed(0.01).max_decimals(6));
                    });
                }
            });
            if ui.button("Write").clicked() {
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
        _ => {}
    }
}
