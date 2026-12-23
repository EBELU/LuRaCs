//! Per-detector-type, per-connected-device settings pane rendered inside
//! [`SettingsDialog`](super::SettingsDialog).
//!
//! State is tracked independently per connected device instance (`device_name`),
//! while the rendered controls and physical limits are driven by the detector's
//! [`DeviceInfo::kind`] and driver-declared [`DeviceInfo::settings_schema`].

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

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
use luracs_egui_kit::GuiActionQueue;

/// Maximum duration an optimistic setting write shields `DeviceSettingsDraft::values`
/// against older in-flight `SettingsSnapshot` updates before deferring to hardware readback.
///
/// Sized for slow BLE and RS-232 serial round-trips (including multi-register ORTEC readbacks).
const PENDING_WRITE_TTL: Duration = Duration::from_millis(10_000_u64);

/// Per-connected-device draft state for hardware settings.
#[derive(Debug, Clone, Default)]
pub struct DeviceSettingsDraft {
    /// Last authoritative hardware/schema values keyed by [`SettingDescriptor::id`],
    /// used to roll back rejected writes even when omitted from partial snapshots.
    confirmed_values: HashMap<String, SettingValue>,
    /// Setting IDs with unsubmitted user edits (non-`live_apply` controls), shielded from
    /// being overwritten by background hardware snapshots until submitted or refreshed.
    dirty_keys: HashSet<String>,
    /// Number of `RefreshSettings` / `SetSetting` snapshots currently queued ahead of `last_synced_version`.
    in_flight_snapshots: u64,
    /// Monotonic `setting_feedback_version` last processed by [`render_detector_settings_pane`].
    last_handled_feedback_version: u64,
    /// Monotonically increasing hardware snapshot version last merged into `values`.
    pub last_synced_version: u64,
    /// Local status note displayed until superseded by hardware command feedback.
    pub local_note: Option<String>,
    /// Armed destructive action ID awaiting a second confirmation click (e.g. `"power_off"`).
    pub pending_confirm_action: Option<String>,
    /// Optimistic writes currently in flight, preventing older queued snapshots from
    /// momentarily reverting controls when the user toggles multiple options quickly.
    pending_writes: HashMap<String, PendingWrite>,
    /// Whether an initial `RefreshSettings` command has already been dispatched.
    pub requested_initial_refresh: bool,
    /// Draft setting values keyed by [`SettingDescriptor::id`].
    pub values: HashMap<String, SettingValue>,
}

#[derive(Debug, Clone)]
struct PendingWrite {
    expected: SettingValue,
    sent_at: Instant,
    target_version: u64,
}

#[derive(Default)]
struct SettingRowOutcome {
    edited: bool,
    note: Option<String>,
    pending_write: Option<SettingValue>,
}

impl DeviceSettingsDraft {
    /// Clears all in-flight optimistic write shields and unsubmitted local edits
    /// (for example, on explicit `"Refresh"`).
    pub fn clear_all_pending_writes(&mut self) {
        self.dirty_keys.clear();
        self.pending_writes.clear();
        self.in_flight_snapshots = 0_u64;
    }

    /// Releases the optimistic write shield for a single setting and rolls `self.values`
    /// back to the last confirmed hardware/default value (for example, on `Err` feedback).
    pub fn clear_pending_write(&mut self, id: &str) {
        self.dirty_keys.remove(id);
        if self.pending_writes.remove(id).is_some() {
            self.in_flight_snapshots = self.in_flight_snapshots.saturating_sub(1_u64);
        }
        if let Some(confirmed) = self.confirmed_values.get(id) {
            self.values.insert(id.to_owned(), confirmed.clone());
        }
    }

    /// Promotes an in-flight write's expected value into `confirmed_values` once the hardware
    /// acknowledges `SettingApplyResult::Ok(())`, preventing slow post-write `read_settings()`
    /// round-trips or TTL expiration from graphically reverting an accepted write.
    pub fn confirm_pending_write(&mut self, id: &str) {
        if let Some(pending) = self.pending_writes.get_mut(id) {
            self.confirmed_values
                .insert(id.to_owned(), pending.expected.clone());
            pending.sent_at = Instant::now();
        }
    }

    fn expire_stale_pending_writes(&mut self) {
        let mut expired_keys = Vec::new();
        self.pending_writes.retain(|key, pending| {
            let alive = pending.sent_at.elapsed() < PENDING_WRITE_TTL;
            if !alive {
                expired_keys.push(key.clone());
            }
            alive
        });
        for expired in expired_keys {
            self.in_flight_snapshots = self.in_flight_snapshots.saturating_sub(1_u64);
            if let Some(confirmed) = self.confirmed_values.get(&expired) {
                self.values.insert(expired, confirmed.clone());
            }
        }
    }

    /// Marks `id` as having an unsubmitted local edit so background snapshots do not clobber it.
    pub fn mark_dirty(&mut self, id: &str) {
        self.dirty_keys.insert(id.to_owned());
    }

    fn merge_hw_snapshot(&mut self, version: u64, hw: &HashMap<String, SettingValue>) {
        let delta = version.saturating_sub(self.last_synced_version);
        self.in_flight_snapshots = self.in_flight_snapshots.saturating_sub(delta);
        let mut hw_keys: Vec<&String> = hw.keys().collect();
        hw_keys.sort();
        for key in hw_keys {
            let Some(val) = hw.get(key) else {
                continue;
            };
            self.confirmed_values.insert(key.clone(), val.clone());
            if let Some(pending) = self.pending_writes.get(key) {
                if setting_values_approx_eq(val, &pending.expected)
                    || version >= pending.target_version
                {
                    self.pending_writes.remove(key);
                    self.values.insert(key.clone(), val.clone());
                }
            } else if !self.dirty_keys.contains(key) {
                self.values.insert(key.clone(), val.clone());
            }
        }
        self.last_synced_version = version;
    }

    /// Records that a `RefreshSettings` snapshot has been requested ahead of `last_synced_version`.
    pub const fn note_refresh_dispatched(&mut self) {
        self.in_flight_snapshots = self.in_flight_snapshots.saturating_add(1_u64);
    }

    /// Records an optimistic in-flight [`SettingValue`] write so older queued hardware snapshots
    /// do not momentarily revert the UI control before the write completes.
    pub fn record_pending_write(&mut self, id: &str, value: SettingValue) {
        self.dirty_keys.remove(id);
        self.in_flight_snapshots = self.in_flight_snapshots.saturating_add(1_u64);
        let target_version = self
            .last_synced_version
            .saturating_add(self.in_flight_snapshots);
        self.pending_writes.insert(
            id.to_owned(),
            PendingWrite {
                expected: value,
                sent_at: Instant::now(),
                target_version,
            },
        );
    }

    /// Marks this draft to fetch a fresh hardware snapshot the next time the pane renders
    /// (for example, when reopening the Settings dialog).
    pub fn request_refresh(&mut self) {
        self.requested_initial_refresh = false;
        self.dirty_keys.clear();
        self.pending_writes.clear();
        self.in_flight_snapshots = 0_u64;
    }

    fn seed_initial_hv(&mut self, volts: f64) {
        if !self.dirty_keys.contains("hv_volts")
            && let Some(SettingValue::Float(cur)) = self.values.get_mut("hv_volts")
            && *cur == 0.0_f64
            && volts > 0.0_f64
        {
            *cur = volts;
        }
        if !self.dirty_keys.contains("hv_enabled")
            && let Some(SettingValue::Bool(enabled)) = self.values.get_mut("hv_enabled")
            && !*enabled
            && volts > 1.0_f64
        {
            *enabled = true;
        }
    }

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
                .entry(desc.id.to_owned())
                .or_insert_with(|| desc.default_value.clone());
            self.confirmed_values
                .entry(desc.id.to_owned())
                .or_insert_with(|| desc.default_value.clone());
        }
        self.expire_stale_pending_writes();

        // If the device disconnected and reconnected while the dialog was closed,
        // `RunManager`'s snapshot version resets to `0`/`1`, which is `< last_synced_version`.
        // Reset local version tracking so the reconnected device's snapshots are never dropped.
        if let Some((version, _)) = hw_snapshot
            && version < self.last_synced_version
        {
            self.last_synced_version = 0_u64;
            self.in_flight_snapshots = 0_u64;
            self.pending_writes.clear();
            self.dirty_keys.clear();
        }

        // INVARIANT: `last_synced_version` increases monotonically so only fresh
        // hardware readback snapshots overwrite `values`, preserving in-progress
        // user edits across frames between refreshes.
        if let Some((version, hw)) = hw_snapshot
            && version > self.last_synced_version
            && !hw.is_empty()
        {
            self.merge_hw_snapshot(version, hw);
        } else if self.last_synced_version == 0_u64
            && let Some(volts) = live_voltage.filter(|val| val.is_finite() && *val >= 0.0_f64)
        {
            self.seed_initial_hv(volts);
        }
    }
}

fn device_kind_label(kind: &DeviceKind) -> String {
    match kind {
        DeviceKind::DigiBase => "ORTEC digiBASE".to_owned(),
        DeviceKind::DigiDart => "ORTEC digiDART".to_owned(),
        DeviceKind::Radiacode => "RadiaCode".to_owned(),
        DeviceKind::Raysid => "RaySID".to_owned(),
        DeviceKind::DetectiveX => "ORTEC Detective-X".to_owned(),
        DeviceKind::Identifinder400 => "FLIR identiFINDER R400".to_owned(),
        DeviceKind::Mock => "Mock Detector".to_owned(),
        DeviceKind::Custom(name) => format!("Custom ({name})"),
    }
}

fn push_set_setting(
    device_name: &str,
    desc: &SettingDescriptor,
    sent_val: SettingValue,
    draft: &mut DeviceSettingsDraft,
    gui_actions: &mut GuiActionQueue,
) {
    draft.record_pending_write(desc.id, sent_val.clone());
    gui_actions.push_cmd(AppCommand::SendDeviceCommand {
        name: device_name.to_owned(),
        command: DeviceCommand::SetSetting {
            id: desc.id.to_owned(),
            value: sent_val,
        },
    });
}

fn render_acquisition_buttons(
    ui: &mut egui::Ui,
    dev_name: &str,
    draft: &mut DeviceSettingsDraft,
    gui_actions: &mut GuiActionQueue,
) {
    ui.horizontal(|ui| {
        if Button::new("Start Acquisition")
            .variant(Variant::PRIMARY)
            .show(ui)
            .clicked()
        {
            gui_actions.push_cmd(AppCommand::SendDeviceCommand {
                name: dev_name.to_owned(),
                command: DeviceCommand::StartAcquisition,
            });
            draft.local_note = Some("Sent Start Acquisition.".to_owned());
        }
        if Button::new("Stop Acquisition")
            .variant(Variant::SECONDARY)
            .show(ui)
            .clicked()
        {
            gui_actions.push_cmd(AppCommand::SendDeviceCommand {
                name: dev_name.to_owned(),
                command: DeviceCommand::StopAcquisition,
            });
            draft.local_note = Some("Sent Stop Acquisition.".to_owned());
        }
        if Button::new("Reset Spectrum")
            .variant(Variant::SECONDARY)
            .show(ui)
            .clicked()
        {
            gui_actions.push_cmd(AppCommand::SendDeviceCommand {
                name: dev_name.to_owned(),
                command: DeviceCommand::ResetSpectrum,
            });
            draft.local_note = Some("Sent Reset Spectrum.".to_owned());
        }
    });
}

fn render_action_setting_row(
    ui: &mut egui::Ui,
    device_name: &str,
    desc: &SettingDescriptor,
    draft: &mut DeviceSettingsDraft,
    gui_actions: &mut GuiActionQueue,
) {
    ui.label(format!("{}:", desc.label));
    let is_destructive = matches!(desc.id, "power_off" | "factory_reset_settings");
    if is_destructive {
        render_destructive_action_controls(ui, device_name, desc, draft, gui_actions);
    } else {
        if Button::new("Trigger")
            .id_salt(("det_setting_action", device_name, desc.id))
            .variant(Variant::SECONDARY)
            .show(ui)
            .clicked()
        {
            draft.pending_confirm_action = None;
            gui_actions.push_cmd(AppCommand::SendDeviceCommand {
                name: device_name.to_owned(),
                command: DeviceCommand::SetSetting {
                    id: desc.id.to_owned(),
                    value: SettingValue::Action,
                },
            });
            draft.local_note = Some(format!("Triggered {}.", desc.label));
        }
        ui.label("");
    }
    ui.end_row();
}

fn render_bool_setting_row(
    ui: &mut egui::Ui,
    device_name: &str,
    desc: &SettingDescriptor,
    flag: &mut bool,
    out: &mut SettingRowOutcome,
) {
    ui.label(format!("{}:", desc.label));
    let text = if *flag { "Enabled" } else { "Disabled" };
    let toggled = Checkbox::new(Bind::bound(flag))
        .id_salt(("det_setting_bool", device_name, desc.id))
        .label(text)
        .show(ui)
        .value()
        .is_some();
    let should_send = if desc.live_apply {
        ui.label("");
        toggled
    } else {
        if toggled {
            out.edited = true;
        }
        Button::new("Set")
            .id_salt(("det_setting_set", device_name, desc.id))
            .variant(Variant::SECONDARY)
            .show(ui)
            .clicked()
    };
    if should_send {
        let next = *flag;
        out.pending_write = Some(SettingValue::Bool(next));
        out.note = Some(format!(
            "Sent {} = {}.",
            desc.label,
            if next { "On" } else { "Off" }
        ));
    }
    ui.end_row();
}

fn render_cal_poly_setting_row(
    ui: &mut egui::Ui,
    device_name: &str,
    desc: &SettingDescriptor,
    degree: usize,
    coeffs: &mut Vec<f64>,
    out: &mut SettingRowOutcome,
) {
    let needed = degree.saturating_add(1);
    if coeffs.len() < needed {
        coeffs.resize(needed, 0.0_f64);
    }
    ui.label(format!("{}:", desc.label));
    ui.vertical(|ui| {
        let em_scale = ui_em_scale(ui);
        // NOTE: `SettingValue::CalibrationPoly` stores coefficients in canonical
        // descending degree order `[a_degree, ..., a_1, a_0]`, while the UI displays
        // `a0:` .. `a{degree}:` in ascending power order.
        for power in 0..needed {
            let coeff_idx = degree.saturating_sub(power);
            if let Some(coeff) = coeffs.get_mut(coeff_idx) {
                ui.horizontal(|ui| {
                    ui.label(format!("a{power}:"));
                    if luracs_egui_kit::widgets::NumberField::new(coeff)
                        .id_salt(("det_setting_cal_poly", device_name, desc.id, power))
                        .speed(0.01_f64)
                        .decimals(6)
                        .width(120.0_f32 * em_scale)
                        .show(ui)
                        .changed()
                    {
                        out.edited = true;
                    }
                });
            }
        }
    });
    if Button::new("Write")
        .id_salt(("det_setting_write", device_name, desc.id))
        .variant(Variant::PRIMARY)
        .show(ui)
        .clicked()
    {
        let vec: Vec<f64> = coeffs.iter().take(needed).copied().collect();
        out.pending_write = Some(SettingValue::CalibrationPoly(vec));
        out.note = Some("Sent energy calibration coefficients.".to_owned());
    }
    ui.end_row();
}

fn render_choice_setting_row(
    ui: &mut egui::Ui,
    device_name: &str,
    desc: &SettingDescriptor,
    options: &[String],
    selected: &mut String,
    out: &mut SettingRowOutcome,
) {
    ui.label(format!("{}:", desc.label));
    let select_resp = luracs_egui_kit::widgets::CraftSelect::pairs(
        ("det_setting_choice", device_name, desc.id),
        selected,
        options.iter().map(|opt| (opt.clone(), opt.as_str())),
    )
    .a11y_label(desc.label)
    .show(ui);
    let should_send = if desc.live_apply {
        ui.label("");
        select_resp.changed()
    } else {
        if select_resp.changed() {
            out.edited = true;
        }
        Button::new("Set")
            .id_salt(("det_setting_set", device_name, desc.id))
            .variant(Variant::SECONDARY)
            .show(ui)
            .clicked()
    };
    if should_send {
        let chosen = selected.clone();
        out.pending_write = Some(SettingValue::Choice(chosen.clone()));
        out.note = Some(format!("Sent {} = {chosen}.", desc.label));
    }
    ui.end_row();
}

fn render_destructive_action_controls(
    ui: &mut egui::Ui,
    device_name: &str,
    desc: &SettingDescriptor,
    draft: &mut DeviceSettingsDraft,
    gui_actions: &mut GuiActionQueue,
) {
    let is_confirming = draft.pending_confirm_action.as_deref() == Some(desc.id);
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
            .variant(Variant::look(Emphasis::Outline, Tone::Bad))
            .show(ui)
            .clicked()
        {
            draft.pending_confirm_action = None;
            gui_actions.push_cmd(AppCommand::SendDeviceCommand {
                name: device_name.to_owned(),
                command: DeviceCommand::SetSetting {
                    id: desc.id.to_owned(),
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
            .variant(Variant::look(Emphasis::Outline, Tone::Bad))
            .show(ui)
            .clicked()
        {
            draft.pending_confirm_action = Some(desc.id.to_owned());
            draft.local_note = Some(format!(
                "Click '{confirm_label}' to confirm {}.",
                desc.label
            ));
        }
        ui.label("");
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
        .or_else(|| status.as_ref().and_then(|st| st.device_state))
        .unwrap_or(DeviceState::Connected);
    let hw_feedback = sync_hardware_state(dev, draft, run_manager, gui_actions, status.as_ref());

    render_device_header(ui, dev, draft, gui_actions);

    ui.horizontal_wrapped(|ui| {
        ui.weak(format!(
            "{}  |  Model: {}  |  {} ch  |  {:?}",
            device_kind_label(&dev.kind),
            dev.model,
            dev.channels,
            dev.connection_type
        ));
    });

    ui.add_space(4.0_f32);
    render_device_status_row(ui, state, status.as_ref());

    ui.add_space(6.0_f32);
    render_acquisition_buttons(ui, &dev.name, draft, gui_actions);

    ui.add_space(4.0_f32);
    craft_ui_widgets::display::Divider::horizontal().show(ui);
    ui.add_space(4.0_f32);

    render_settings_schema_groups(ui, dev, draft, gui_actions);
    render_feedback_footer(ui, hw_feedback.as_ref(), draft.local_note.as_deref());
}

fn render_device_header(
    ui: &mut egui::Ui,
    dev: &DeviceInfo,
    draft: &mut DeviceSettingsDraft,
    gui_actions: &mut GuiActionQueue,
) {
    ui.horizontal(|ui| {
        ui.heading(&dev.name);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !dev.settings_schema.is_empty()
                && Button::new("Refresh")
                    .variant(Variant::SECONDARY)
                    .show(ui)
                    .clicked()
            {
                draft.clear_all_pending_writes();
                draft.note_refresh_dispatched();
                draft.local_note = Some("Requested hardware settings refresh.".to_owned());
                gui_actions.push_cmd(AppCommand::SendDeviceCommand {
                    name: dev.name.clone(),
                    command: DeviceCommand::RefreshSettings,
                });
            }
        });
    });
}

fn render_device_status_row(
    ui: &mut egui::Ui,
    state: DeviceState,
    status: Option<&luracs_clients::WrappedStatusPackage>,
) {
    ui.horizontal_wrapped(|ui| {
        ui.label(format!("State: {state:?}"));
        if let Some(dev_status) = status {
            if dev_status.voltage.is_finite() {
                craft_ui_widgets::display::Divider::vertical().show(ui);
                ui.label(format!("HV: {:.1} V", dev_status.voltage));
            }
            if dev_status.temperature.is_finite() {
                craft_ui_widgets::display::Divider::vertical().show(ui);
                ui.label(format!("Temp: {:.1} °C", dev_status.temperature));
            }
            if let Some(battery) = dev_status.battery {
                craft_ui_widgets::display::Divider::vertical().show(ui);
                ui.label(format!("Battery: {battery}%"));
            }
        }
    });
}

fn render_feedback_footer(
    ui: &mut egui::Ui,
    hw_feedback: Option<&(String, Result<(), String>)>,
    local_note: Option<&str>,
) {
    if let Some((id, res)) = hw_feedback {
        ui.add_space(6.0_f32);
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
    } else if let Some(note) = local_note {
        ui.add_space(6.0_f32);
        craft_ui_widgets::display::Divider::horizontal().show(ui);
        ui.weak(note);
    }
}

fn render_float_setting_row(
    ui: &mut egui::Ui,
    device_name: &str,
    desc: &SettingDescriptor,
    num: &mut f64,
    out: &mut SettingRowOutcome,
) {
    let SettingKind::Float {
        min,
        max,
        step,
        unit,
    } = &desc.kind
    else {
        return;
    };
    ui.label(format!("{}:", desc.label));
    let em_scale = ui_em_scale(ui);
    let mut field = luracs_egui_kit::widgets::NumberField::new(num)
        .id_salt(("det_setting_float", device_name, desc.id))
        .speed(*step)
        .range(*min..=*max)
        .width(120.0_f32 * em_scale);
    if !unit.is_empty() {
        field = field.suffix(format!(" {unit}"));
    }
    let (nf_resp, submitted) = field.show_with_submit(ui);
    if nf_resp.changed() {
        out.edited = true;
    }
    let clicked = Button::new("Set")
        .id_salt(("det_setting_set", device_name, desc.id))
        .variant(Variant::SECONDARY)
        .show(ui)
        .clicked();
    if submitted || clicked {
        let val = *num;
        out.pending_write = Some(SettingValue::Float(val));
        out.note = Some(if unit.is_empty() {
            format!("Sent {} = {val:.3}.", desc.label)
        } else {
            format!("Sent {} = {val:.3} {unit}.", desc.label)
        });
    }
    ui.end_row();
}

fn render_int_setting_row(
    ui: &mut egui::Ui,
    device_name: &str,
    desc: &SettingDescriptor,
    num: &mut i64,
    out: &mut SettingRowOutcome,
) {
    let SettingKind::Int { min, max, unit } = &desc.kind else {
        return;
    };
    ui.label(format!("{}:", desc.label));
    let em_scale = ui_em_scale(ui);
    let mut field = luracs_egui_kit::widgets::NumberField::new(num)
        .id_salt(("det_setting_int", device_name, desc.id))
        .speed(1.0_f64)
        .range(*min..=*max)
        .width(120.0_f32 * em_scale);
    if !unit.is_empty() {
        field = field.suffix(format!(" {unit}"));
    }
    let (nf_resp, submitted) = field.show_with_submit(ui);
    if nf_resp.changed() {
        out.edited = true;
    }
    let clicked = Button::new("Set")
        .id_salt(("det_setting_set", device_name, desc.id))
        .variant(Variant::SECONDARY)
        .show(ui)
        .clicked();
    if submitted || clicked {
        let val = *num;
        out.pending_write = Some(SettingValue::Int(val));
        out.note = Some(if unit.is_empty() {
            format!("Sent {} = {val}.", desc.label)
        } else {
            format!("Sent {} = {val} {unit}.", desc.label)
        });
    }
    ui.end_row();
}

fn render_setting_row(
    ui: &mut egui::Ui,
    device_name: &str,
    desc: &SettingDescriptor,
    draft: &mut DeviceSettingsDraft,
    gui_actions: &mut GuiActionQueue,
) {
    if matches!(desc.kind, SettingKind::Action) {
        render_action_setting_row(ui, device_name, desc, draft, gui_actions);
        return;
    }

    let mut out = SettingRowOutcome::default();

    {
        let val = draft
            .values
            .entry(desc.id.to_owned())
            .or_insert_with(|| desc.default_value.clone());

        match (&desc.kind, val) {
            (SettingKind::Bool, SettingValue::Bool(flag)) => {
                render_bool_setting_row(ui, device_name, desc, flag, &mut out);
            }
            (SettingKind::Float { .. }, SettingValue::Float(num)) => {
                render_float_setting_row(ui, device_name, desc, num, &mut out);
            }
            (SettingKind::Int { .. }, SettingValue::Int(num)) => {
                render_int_setting_row(ui, device_name, desc, num, &mut out);
            }
            (SettingKind::Choice { options }, SettingValue::Choice(selected)) => {
                render_choice_setting_row(ui, device_name, desc, options, selected, &mut out);
            }
            (SettingKind::CalibrationPoly { degree }, SettingValue::CalibrationPoly(coeffs)) => {
                render_cal_poly_setting_row(ui, device_name, desc, *degree, coeffs, &mut out);
            }
            _ => {}
        }
    }

    if let Some(sent_val) = out.pending_write {
        push_set_setting(device_name, desc, sent_val, draft, gui_actions);
    } else if out.edited {
        draft.mark_dirty(desc.id);
    }
    if let Some(note) = out.note {
        draft.local_note = Some(note);
    }
}

fn render_settings_schema_groups(
    ui: &mut egui::Ui,
    dev: &DeviceInfo,
    draft: &mut DeviceSettingsDraft,
    gui_actions: &mut GuiActionQueue,
) {
    if dev.settings_schema.is_empty() {
        ui.weak(
            "This detector type exposes no writable hardware settings. \
             Use the acquisition controls above.",
        );
        return;
    }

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
            .filter(|desc| desc.group == group)
            .collect();

        craft_ui_panels::sections::Section::new(group).show(ui, |ui, _| {
            egui::Grid::new(("det_settings_group", &dev.name, group))
                .num_columns(3)
                .spacing([10.0_f32, 6.0_f32])
                .show(ui, |ui| {
                    for &desc in &group_descs {
                        render_setting_row(ui, &dev.name, desc, draft, gui_actions);
                    }
                });
        });
    }
}

fn setting_values_approx_eq(lhs: &SettingValue, rhs: &SettingValue) -> bool {
    match (lhs, rhs) {
        (SettingValue::Float(val_a), SettingValue::Float(val_b)) => {
            (val_a - val_b).abs() <= 1e-3_f64
        }
        (SettingValue::CalibrationPoly(xs), SettingValue::CalibrationPoly(ys)) => {
            xs.len() == ys.len()
                && xs
                    .iter()
                    .zip(ys)
                    .all(|(val_a, val_b)| (val_a - val_b).abs() <= 1e-6_f64)
        }
        _ => lhs == rhs,
    }
}

fn sync_hardware_state(
    dev: &DeviceInfo,
    draft: &mut DeviceSettingsDraft,
    run_manager: &RunManager,
    gui_actions: &mut GuiActionQueue,
    status: Option<&luracs_clients::WrappedStatusPackage>,
) -> Option<(String, Result<(), String>)> {
    let live_voltage = status.and_then(|st| {
        st.desired_voltage
            .is_finite()
            .then_some(st.desired_voltage)
            .filter(|&volts| volts > 0.0_f64)
            .or_else(|| st.voltage.is_finite().then_some(st.voltage))
    });

    if !draft.requested_initial_refresh && !dev.settings_schema.is_empty() {
        gui_actions.push_cmd(AppCommand::SendDeviceCommand {
            name: dev.name.clone(),
            command: DeviceCommand::RefreshSettings,
        });
        draft.requested_initial_refresh = true;
        draft.note_refresh_dispatched();
    }

    let hw_feedback_versioned = run_manager.device_setting_feedback_versioned(&dev.name);
    if let Some((fb_ver, setting_id, res)) = &hw_feedback_versioned
        && *fb_ver > draft.last_handled_feedback_version
    {
        draft.last_handled_feedback_version = *fb_ver;
        if res.is_err() {
            draft.clear_pending_write(setting_id);
        } else {
            draft.confirm_pending_write(setting_id);
        }
    }
    let hw_feedback = hw_feedback_versioned.map(|(_, id, res)| (id, res));

    let hw_snapshot = run_manager.device_settings(&dev.name);
    draft.sync_with(
        dev,
        hw_snapshot.as_ref().map(|(ver, map)| (*ver, map)),
        live_voltage,
    );
    hw_feedback
}

fn ui_em_scale(ui: &egui::Ui) -> f32 {
    (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
        .typography
        .body
        / 13.5_f32)
        .max(1.0_f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT as _, Queryable as _};

    fn make_raysid_clicks_test_device() -> DeviceInfo {
        use luracs_clients::ConnectionType;

        DeviceInfo {
            name: "Raysid_09CF".to_owned(),
            model: "RaySID".to_owned(),
            kind: DeviceKind::Raysid,
            channels: 1800,
            connection_type: ConnectionType::Ble,
            supported_settings: Vec::new(),
            settings_schema: vec![
                SettingDescriptor {
                    id: "ticks_enabled",
                    group: "Count Clicks",
                    label: "Clicks Enabled",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(true),
                    live_apply: true,
                },
                SettingDescriptor {
                    id: "ticks_led",
                    group: "Count Clicks",
                    label: "Tick LED Flash",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(true),
                    live_apply: true,
                },
            ],
        }
    }

    fn sync_ticks_snapshot(
        draft: &mut DeviceSettingsDraft,
        dev: &DeviceInfo,
        version: u64,
        ticks_enabled: bool,
        ticks_led: bool,
    ) {
        let mut map = HashMap::new();
        map.insert(
            "ticks_enabled".to_owned(),
            SettingValue::Bool(ticks_enabled),
        );
        map.insert("ticks_led".to_owned(), SettingValue::Bool(ticks_led));
        draft.sync_with(dev, Some((version, &map)), None);
    }

    #[test]
    fn calibration_poly_maps_a0_to_constant_offset_and_a2_to_quadratic_term() {
        struct State {
            actions: GuiActionQueue,
            desc: SettingDescriptor,
            draft: DeviceSettingsDraft,
        }

        let desc = SettingDescriptor {
            id: "calibration_poly",
            group: "Calibration",
            label: "Energy Calibration",
            kind: SettingKind::CalibrationPoly { degree: 2 },
            // Canonical descending order: [a2, a1, a0] = [0.002, 3.1, -5.5]
            default_value: SettingValue::CalibrationPoly(vec![0.002_f64, 3.1_f64, -5.5_f64]),
            live_apply: false,
        };
        let mut draft = DeviceSettingsDraft::default();
        draft.values.insert(
            "calibration_poly".into(),
            SettingValue::CalibrationPoly(vec![0.002_f64, 3.1_f64, -5.5_f64]),
        );

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(500.0_f32, 300.0_f32))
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
                    actions: GuiActionQueue::default(),
                    desc,
                    draft,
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
            .min_by(|lhs, rhs| lhs.rect().center().y.total_cmp(&rhs.rect().center().y))
            .unwrap();
        let bottom_input = inputs
            .iter()
            .max_by(|lhs, rhs| lhs.rect().center().y.total_cmp(&rhs.rect().center().y))
            .unwrap();

        let top_num = top_input.accesskit_node().numeric_value().unwrap();
        let bottom_num = bottom_input.accesskit_node().numeric_value().unwrap();
        assert!(
            (top_num - (-5.5_f64)).abs() < 1e-6_f64,
            "a0 (top input) must edit constant offset -5.5 (coeffs[2]), got {top_num}"
        );
        assert!(
            (bottom_num - 0.002_f64).abs() < 1e-6_f64,
            "a2 (bottom input) must edit quadratic term 0.002 (coeffs[0]), got {bottom_num}"
        );
    }

    #[test]
    fn action_setting_triggers_immediately_while_power_off_requires_two_step_confirmation() {
        struct State {
            actions: GuiActionQueue,
            beep_desc: SettingDescriptor,
            draft: DeviceSettingsDraft,
            power_desc: SettingDescriptor,
        }

        let beep_desc = SettingDescriptor {
            id: "locate_beep",
            group: "Device Actions",
            label: "Find Device (Beep / Vibrate)",
            kind: SettingKind::Action,
            default_value: SettingValue::Action,
            live_apply: false,
        };
        let power_desc = SettingDescriptor {
            id: "power_off",
            group: "Device Actions",
            label: "Power Off Detector",
            kind: SettingKind::Action,
            default_value: SettingValue::Action,
            live_apply: false,
        };

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(520.0_f32, 240.0_f32))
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
                    actions: GuiActionQueue::default(),
                    beep_desc,
                    draft: DeviceSettingsDraft::default(),
                    power_desc,
                },
            );

        harness.run();

        // 1. Clicking non-destructive action ("Trigger") sends SetSetting(locate_beep, Action) immediately
        harness.get_by_label("Trigger").click();
        harness.run_steps(2);
        let trigger_cmds = harness.state_mut().actions.drain();
        assert_eq!(trigger_cmds.len(), 1);
        assert!(matches!(
            trigger_cmds.first(),
            Some(luracs_egui_kit::GuiAction::Command(cmd))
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
        let confirm_cmds = harness.state_mut().actions.drain();
        assert_eq!(confirm_cmds.len(), 1);
        assert!(matches!(
            confirm_cmds.first(),
            Some(luracs_egui_kit::GuiAction::Command(cmd))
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
            actions: GuiActionQueue,
            desc: SettingDescriptor,
            draft: DeviceSettingsDraft,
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
            live_apply: false,
        };
        let draft = DeviceSettingsDraft::default();

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(480.0_f32, 160.0_f32))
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
                    actions: GuiActionQueue::default(),
                    desc,
                    draft,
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

    #[test]
    fn rapid_checkbox_toggles_do_not_flicker_back_on_when_intermediate_snapshot_arrives() {
        struct State {
            actions: GuiActionQueue,
            dev: DeviceInfo,
            draft: DeviceSettingsDraft,
        }

        let dev = make_raysid_clicks_test_device();
        let mut draft = DeviceSettingsDraft::default();
        sync_ticks_snapshot(&mut draft, &dev, 1, true, true);

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(520.0_f32, 220.0_f32))
            .build_ui_state(
                |ui, st: &mut State| {
                    egui::Grid::new("rapid_bool_grid")
                        .num_columns(3)
                        .show(ui, |ui| {
                            for desc in &st.dev.settings_schema {
                                render_setting_row(
                                    ui,
                                    &st.dev.name,
                                    desc,
                                    &mut st.draft,
                                    &mut st.actions,
                                );
                            }
                        });
                },
                State {
                    actions: GuiActionQueue::default(),
                    dev,
                    draft,
                },
            );

        harness.run();

        // User rapidly clicks both checkboxes off before the runner finishes SetSetting #1:
        harness
            .query_all_by_role(egui::accesskit::Role::CheckBox)
            .next()
            .expect("first checkbox")
            .click();
        harness.run_steps(2);
        harness
            .query_all_by_role(egui::accesskit::Role::CheckBox)
            .nth(1)
            .expect("second checkbox")
            .click();
        harness.run_steps(2);

        assert_eq!(
            harness.state().draft.values.get("ticks_enabled"),
            Some(&SettingValue::Bool(false))
        );
        assert_eq!(
            harness.state().draft.values.get("ticks_led"),
            Some(&SettingValue::Bool(false))
        );

        // Intermediate snapshot (version 2) arrives from SetSetting("ticks_enabled") BEFORE
        // SetSetting("ticks_led") executes, so snapshot still carries stale `ticks_led = true`.
        {
            let st = harness.state_mut();
            sync_ticks_snapshot(&mut st.draft, &st.dev, 2, false, true);
        }
        assert_eq!(
            harness.state().draft.values.get("ticks_led"),
            Some(&SettingValue::Bool(false)),
            "in-flight second checkbox toggle must not flicker back to true on intermediate snapshot"
        );

        // Once snapshot version 3 confirms `ticks_led = false`, pending guard clears so later
        // external hardware changes (`version 4`, `ticks_led = true`) update normally.
        {
            let st = harness.state_mut();
            sync_ticks_snapshot(&mut st.draft, &st.dev, 3, false, false);
            sync_ticks_snapshot(&mut st.draft, &st.dev, 4, false, true);
        }
        assert_eq!(
            harness.state().draft.values.get("ticks_led"),
            Some(&SettingValue::Bool(true)),
            "once pending write converged, subsequent hardware snapshots must update normally"
        );

        // If a pending write fails on hardware (`clear_pending_write`), the next snapshot reverts immediately:
        {
            let st = harness.state_mut();
            st.draft
                .values
                .insert("ticks_led".to_owned(), SettingValue::Bool(false));
            st.draft
                .record_pending_write("ticks_led", SettingValue::Bool(false));
            st.draft.clear_pending_write("ticks_led");
            sync_ticks_snapshot(&mut st.draft, &st.dev, 5, false, true);
        }
        assert_eq!(
            harness.state().draft.values.get("ticks_led"),
            Some(&SettingValue::Bool(true)),
            "clearing pending write on hardware error must allow immediate rollback to hardware snapshot"
        );
    }

    #[test]
    fn quantized_hardware_readback_adopts_actual_value_immediately_and_failed_write_rolls_back() {
        use luracs_clients::ConnectionType;

        let dev = DeviceInfo {
            name: "digiBASE-1".to_owned(),
            model: "digiBASE".to_owned(),
            kind: DeviceKind::DigiBase,
            channels: 1024,
            connection_type: ConnectionType::Usb,
            supported_settings: Vec::new(),
            settings_schema: vec![
                SettingDescriptor {
                    id: "pulse_width_us",
                    group: "Shaping",
                    label: "Pulse Width",
                    kind: SettingKind::Float {
                        min: 0.42_f64,
                        max: 2.58_f64,
                        step: 0.08_f64,
                        unit: "us",
                    },
                    default_value: SettingValue::Float(0.98_f64),
                    live_apply: false,
                },
                SettingDescriptor {
                    id: "zdt_enabled",
                    group: "Acquisition",
                    label: "Zero Dead-Time",
                    kind: SettingKind::Bool,
                    default_value: SettingValue::Bool(false),
                    live_apply: true,
                },
            ],
        };

        let mut draft = DeviceSettingsDraft::default();
        let mut init_hw = HashMap::new();
        init_hw.insert("pulse_width_us".to_owned(), SettingValue::Float(0.98_f64));
        draft.sync_with(&dev, Some((1, &init_hw)), None);

        // 1. User writes `1.00 us`; MCB hardware quantizes to nearest 0.08 us step (`0.98 us`)
        //    and emits post-write SettingsSnapshot version 2.
        draft
            .values
            .insert("pulse_width_us".to_owned(), SettingValue::Float(1.00_f64));
        draft.record_pending_write("pulse_width_us", SettingValue::Float(1.00_f64));

        let mut post_write_hw = HashMap::new();
        post_write_hw.insert("pulse_width_us".to_owned(), SettingValue::Float(0.98_f64));
        draft.sync_with(&dev, Some((2, &post_write_hw)), None);

        assert_eq!(
            draft.values.get("pulse_width_us"),
            Some(&SettingValue::Float(0.98_f64)),
            "post-write snapshot for quantized setting must adopt hardware value immediately instead of sticking and jumping later"
        );

        // 2. User toggles read-only/unsupported `zdt_enabled` (`false -> true`), hardware rejects
        //    with `Err`, and `read_settings()` omits `"zdt_enabled"` from snapshots.
        //    `clear_pending_write` must immediately roll `values["zdt_enabled"]` back to `false`!
        draft
            .values
            .insert("zdt_enabled".to_owned(), SettingValue::Bool(true));
        draft.record_pending_write("zdt_enabled", SettingValue::Bool(true));
        draft.clear_pending_write("zdt_enabled");

        assert_eq!(
            draft.values.get("zdt_enabled"),
            Some(&SettingValue::Bool(false)),
            "rejected write must immediately roll back to last confirmed/default value even when omitted from snapshots"
        );
    }

    #[test]
    fn live_apply_choice_hides_set_button_while_non_live_choice_keeps_set_button() {
        struct State {
            actions: GuiActionQueue,
            draft: DeviceSettingsDraft,
            guarded_desc: SettingDescriptor,
            live_desc: SettingDescriptor,
        }

        let live_desc = SettingDescriptor {
            id: "averaging_level",
            group: "Acquisition",
            label: "Sensitivity / Accuracy",
            kind: SettingKind::Choice {
                options: vec!["High Sensitivity".into(), "Medium".into()],
            },
            default_value: SettingValue::Choice("Medium".into()),
            live_apply: true,
        };
        let guarded_desc = SettingDescriptor {
            id: "energy_range",
            group: "Acquisition",
            label: "Energy Range",
            kind: SettingKind::Choice {
                options: vec!["3 MeV".into(), "7 MeV".into()],
            },
            default_value: SettingValue::Choice("3 MeV".into()),
            live_apply: false,
        };

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(520.0_f32, 220.0_f32))
            .build_ui_state(
                |ui, st: &mut State| {
                    egui::Grid::new("choice_live_grid")
                        .num_columns(3)
                        .show(ui, |ui| {
                            render_setting_row(
                                ui,
                                "Raysid_09CF",
                                &st.live_desc,
                                &mut st.draft,
                                &mut st.actions,
                            );
                            render_setting_row(
                                ui,
                                "Raysid_09CF",
                                &st.guarded_desc,
                                &mut st.draft,
                                &mut st.actions,
                            );
                        });
                },
                State {
                    actions: GuiActionQueue::default(),
                    draft: DeviceSettingsDraft::default(),
                    guarded_desc,
                    live_desc,
                },
            );

        harness.run();

        assert_eq!(
            harness.query_all_by_label("Set").count(),
            1,
            "only the non-live_apply choice (energy_range) should render a Set button"
        );
    }

    #[test]
    fn numeric_setting_submits_on_enter_key() {
        struct State {
            actions: GuiActionQueue,
            desc: SettingDescriptor,
            draft: DeviceSettingsDraft,
        }

        let desc = SettingDescriptor {
            id: "ticks_scale",
            group: "Count Clicks",
            label: "Clicks Divider",
            kind: SettingKind::Int {
                min: 1,
                max: 250,
                unit: "cnt",
            },
            default_value: SettingValue::Int(20),
            live_apply: false,
        };

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(520.0_f32, 160.0_f32))
            .build_ui_state(
                |ui, st: &mut State| {
                    egui::Grid::new("num_enter_grid")
                        .num_columns(3)
                        .show(ui, |ui| {
                            render_setting_row(
                                ui,
                                "Raysid_09CF",
                                &st.desc,
                                &mut st.draft,
                                &mut st.actions,
                            );
                        });
                },
                State {
                    actions: GuiActionQueue::default(),
                    desc,
                    draft: DeviceSettingsDraft::default(),
                },
            );

        harness.run();
        harness
            .query_all_by_role(egui::accesskit::Role::SpinButton)
            .next()
            .expect("numeric SpinButton")
            .click();
        harness.run_steps(2);
        harness.key_press(egui::Key::Enter);
        harness.run_steps(2);

        let cmds = harness.state_mut().actions.drain();
        assert_eq!(
            cmds.len(),
            1,
            "pressing Enter inside a numeric setting field should dispatch SetSetting"
        );
        assert!(matches!(
            cmds.first(),
            Some(luracs_egui_kit::GuiAction::Command(cmd))
                if matches!(
                    cmd.as_ref(),
                    AppCommand::SendDeviceCommand {
                        name,
                        command: DeviceCommand::SetSetting { id, value: SettingValue::Int(20) },
                    } if name == "Raysid_09CF" && id == "ticks_scale"
                )
        ));
    }

    #[test]
    fn confirm_pending_write_prevents_ttl_revert_after_ok_feedback() {
        let dev = make_raysid_clicks_test_device();
        let mut draft = DeviceSettingsDraft::default();
        let mut init_hw = HashMap::new();
        init_hw.insert("ticks_enabled".to_owned(), SettingValue::Bool(true));
        draft.sync_with(&dev, Some((1_u64, &init_hw)), None);

        // User unchecks `ticks_enabled` and hardware acknowledges `Ok(())`.
        draft
            .values
            .insert("ticks_enabled".to_owned(), SettingValue::Bool(false));
        draft.record_pending_write("ticks_enabled", SettingValue::Bool(false));
        draft.confirm_pending_write("ticks_enabled");

        // Even if the post-write snapshot never arrives and TTL expires, value stays `false`.
        if let Some(pending) = draft.pending_writes.get_mut("ticks_enabled") {
            pending.sent_at = Instant::now()
                .checked_sub(PENDING_WRITE_TTL.saturating_add(Duration::from_secs(1_u64)))
                .unwrap_or_else(Instant::now);
        }
        draft.sync_with(&dev, Some((1_u64, &init_hw)), None);
        assert_eq!(
            draft.values.get("ticks_enabled"),
            Some(&SettingValue::Bool(false)),
            "hardware-confirmed write must not revert graphically when TTL expires"
        );
    }

    #[test]
    fn reconnect_version_reset_resyncs_from_hardware_instead_of_dropping_snapshots() {
        let dev = make_raysid_clicks_test_device();
        let mut draft = DeviceSettingsDraft::default();
        let mut first_hw = HashMap::new();
        first_hw.insert("ticks_enabled".to_owned(), SettingValue::Bool(true));
        draft.sync_with(&dev, Some((5_u64, &first_hw)), None);
        assert_eq!(draft.last_synced_version, 5_u64);

        // Device disconnected and reconnected while dialog was closed; new session starts at v1.
        let mut reconnected_hw = HashMap::new();
        reconnected_hw.insert("ticks_enabled".to_owned(), SettingValue::Bool(false));
        draft.sync_with(&dev, Some((1_u64, &reconnected_hw)), None);

        assert_eq!(draft.last_synced_version, 1_u64);
        assert_eq!(
            draft.values.get("ticks_enabled"),
            Some(&SettingValue::Bool(false)),
            "reconnected device snapshot with lower version must not be dropped"
        );
    }

    #[test]
    fn dirty_non_live_edit_is_preserved_across_background_snapshots_until_refreshed() {
        let dev = make_raysid_clicks_test_device();
        let mut draft = DeviceSettingsDraft::default();
        let mut init_hw = HashMap::new();
        init_hw.insert("ticks_enabled".to_owned(), SettingValue::Bool(true));
        draft.sync_with(&dev, Some((1_u64, &init_hw)), None);

        // User edits a field without clicking Set yet.
        draft
            .values
            .insert("ticks_enabled".to_owned(), SettingValue::Bool(false));
        draft.mark_dirty("ticks_enabled");

        // A background hardware snapshot arrives (v2) with old `true` — must not clobber edit.
        draft.sync_with(&dev, Some((2_u64, &init_hw)), None);
        assert_eq!(
            draft.values.get("ticks_enabled"),
            Some(&SettingValue::Bool(false)),
            "unsubmitted user edit must survive background hardware snapshots"
        );

        // Reopening dialog / clicking Refresh clears dirty flag and adopts hardware value.
        draft.request_refresh();
        draft.sync_with(&dev, Some((3_u64, &init_hw)), None);
        assert_eq!(
            draft.values.get("ticks_enabled"),
            Some(&SettingValue::Bool(true)),
            "explicit refresh must reload authoritative hardware value"
        );
    }
}
