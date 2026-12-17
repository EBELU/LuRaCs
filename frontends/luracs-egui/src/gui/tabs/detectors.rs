//! Detectors bottom tab displaying connected detectors, live telemetry, and
//! per-device acquisition and disconnect actions.

use std::collections::HashMap;

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Props as _, Show as _};
use craft_ui_widgets::buttons::Button;
use eframe::egui;

use crate::gui::widgets::form_grid::{MISSING_VALUE, data_table};
use crate::gui::widgets::table_sort::{SortDir, SortState, cmp_bool, cmp_opt_f64, cmp_str_ci};
use luracs_clients::{DeviceCommand, DeviceState, WrappedStatusPackage};
use luracs_core::{AppCommand, RunManager};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DetectorCol {
    Detector,
    Temperature,
    Battery,
    Charging,
    Voltage,
    Status,
    Type,
    Connection,
}

#[derive(Debug, Clone, Default)]
struct DetectorRowState {
    state: Option<DeviceState>,
    status: Option<WrappedStatusPackage>,
}

/// Sortable table of connected detectors with live status badges and device actions.
pub struct DetectorsTab {
    rows: HashMap<String, DetectorRowState>,
    sort: SortState<DetectorCol>,
    selected_device: Option<String>,
    /// Outbound UI actions and device commands queued from row interactions.
    pub gui_actions: crate::gui::GuiActionQueue,
}

impl DetectorsTab {
    /// Returns the cached connection state and latest status packet for `name`.
    #[must_use]
    pub fn device_telemetry(
        &self,
        name: &str,
    ) -> (Option<DeviceState>, Option<&WrappedStatusPackage>) {
        self.rows
            .get(name)
            .map_or((None, None), |r| (r.state, r.status.as_ref()))
    }

    /// Creates an empty detectors tab sorted by detector name ascending.
    pub fn new() -> Self {
        Self {
            rows: HashMap::new(),
            sort: SortState::new(DetectorCol::Detector, SortDir::Asc),
            selected_device: None,
            gui_actions: crate::gui::GuiActionQueue::new(),
        }
    }

    /// Marks `name` as [`DeviceState::Connected`] in the telemetry table.
    pub fn on_device_connected(&mut self, name: &str) {
        self.rows.entry(name.to_string()).or_default().state = Some(DeviceState::Connected);
    }

    /// Removes `name` from the telemetry table and clears selection if it was selected.
    pub fn on_device_removed(&mut self, name: &str) {
        self.rows.remove(name);
        if self.selected_device.as_deref() == Some(name) {
            self.selected_device = None;
        }
    }

    /// Ensures a telemetry row exists for a newly wrapped detector `name`.
    pub fn on_device_wrapped(&mut self, name: &str) {
        self.rows.entry(name.to_string()).or_default();
    }

    /// Updates the cached [`DeviceState`] for detector `name`.
    pub fn on_state_updated(&mut self, name: &str, state: DeviceState) {
        self.rows.entry(name.to_string()).or_default().state = Some(state);
    }

    /// Updates the cached status packet (and state, if present) for detector `name`.
    pub fn on_status_updated(&mut self, name: &str, status: &WrappedStatusPackage) {
        let entry = self.rows.entry(name.to_string()).or_default();
        if let Some(st) = status.device_state {
            entry.state = Some(st);
        }
        entry.status = Some(status.clone());
    }

    /// Renders the sortable connected-detectors table and per-device action menus.
    pub fn render(&mut self, ui: &mut egui::Ui, run_manager: &RunManager) {
        let mut names = run_manager.list_devices();

        if names.is_empty() {
            let tokens = crate::theme_egui::tokens_from_ctx(ui.ctx());
            ui.centered_and_justified(|ui| {
                ui.label(
                    egui::RichText::new("No detectors connected.").color(tokens.colors.text.muted),
                );
            });
            return;
        }

        let sort = self.sort;
        names.sort_by(|a, b| {
            let da = run_manager.get_device(a);
            let db = run_manager.get_device(b);
            let ra = self.rows.get(a);
            let rb = self.rows.get(b);
            let sa = ra.and_then(|r| r.status.as_ref());
            let sb = rb.and_then(|r| r.status.as_ref());

            let ord = match sort.column {
                DetectorCol::Detector => cmp_str_ci(a, b, sort.dir),
                DetectorCol::Temperature => cmp_opt_f64(
                    sa.map(|s| s.temperature),
                    sb.map(|s| s.temperature),
                    sort.dir,
                ),
                DetectorCol::Battery => cmp_opt_f64(
                    sa.and_then(|s| s.battery).map(f64::from),
                    sb.and_then(|s| s.battery).map(f64::from),
                    sort.dir,
                ),
                DetectorCol::Charging => match (sa.map(|s| s.charging), sb.map(|s| s.charging)) {
                    (Some(ca), Some(cb)) => cmp_bool(ca, cb, sort.dir),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => std::cmp::Ordering::Equal,
                },
                DetectorCol::Voltage => {
                    cmp_opt_f64(sa.map(|s| s.voltage), sb.map(|s| s.voltage), sort.dir)
                }
                DetectorCol::Status => {
                    let sta = format!(
                        "{:?}",
                        ra.and_then(|r| r.state).unwrap_or(DeviceState::Connecting)
                    );
                    let stb = format!(
                        "{:?}",
                        rb.and_then(|r| r.state).unwrap_or(DeviceState::Connecting)
                    );
                    cmp_str_ci(&sta, &stb, sort.dir)
                }
                DetectorCol::Type => cmp_str_ci(
                    da.as_ref().map_or("", |d| d.model.as_str()),
                    db.as_ref().map_or("", |d| d.model.as_str()),
                    sort.dir,
                ),
                DetectorCol::Connection => {
                    let ca = da.map_or_else(String::new, |d| format!("{:?}", d.connection_type));
                    let cb = db.map_or_else(String::new, |d| format!("{:?}", d.connection_type));
                    cmp_str_ci(&ca, &cb, sort.dir)
                }
            };
            ord.then_with(|| a.cmp(b))
        });

        let mut disconnect_target: Option<String> = None;
        let mut open_settings_for: Option<String> = None;
        let mut newly_selected: Option<String> = None;
        let mut pending_cmds: Vec<AppCommand> = Vec::new();

        data_table(ui, "detectors_tab_table", None, |ui| {
            ui.strong("");
            self.sort.header(ui, DetectorCol::Detector, "Detector");
            self.sort
                .header(ui, DetectorCol::Temperature, "Temperature");
            self.sort.header(ui, DetectorCol::Battery, "Battery");
            self.sort.header(ui, DetectorCol::Charging, "Charging");
            self.sort.header(ui, DetectorCol::Voltage, "Voltage");
            self.sort.header(ui, DetectorCol::Status, "Status");
            self.sort.header(ui, DetectorCol::Type, "Type");
            self.sort.header(ui, DetectorCol::Connection, "Connection");
            ui.end_row();

            for name in &names {
                let Some(dev) = run_manager.get_device(name) else {
                    continue;
                };
                let row = self.rows.get(name);
                let status = row.and_then(|r| r.status.as_ref());

                ui.menu_button("...", |ui| {
                    if Button::new("Settings…")
                        .variant(Variant::SECONDARY)
                        .show(ui)
                        .clicked()
                    {
                        open_settings_for = Some(name.clone());
                        ui.close();
                    }
                    if Button::new("Disconnect")
                        .variant(Variant::look(Emphasis::Soft, Tone::Bad))
                        .show(ui)
                        .clicked()
                    {
                        disconnect_target = Some(name.clone());
                        ui.close();
                    }
                    crate::gui::widgets::Divider::horizontal().show(ui);
                    if Button::new("Reset Spectrum")
                        .variant(Variant::SECONDARY)
                        .show(ui)
                        .clicked()
                    {
                        pending_cmds.push(AppCommand::SendDeviceCommand {
                            name: name.clone(),
                            command: DeviceCommand::ResetSpectrum,
                        });
                        ui.close();
                    }
                    if Button::new("Start Acquisition")
                        .variant(Variant::PRIMARY)
                        .show(ui)
                        .clicked()
                    {
                        pending_cmds.push(AppCommand::SendDeviceCommand {
                            name: name.clone(),
                            command: DeviceCommand::StartAcquisition,
                        });
                        ui.close();
                    }
                    if Button::new("Stop Acquisition")
                        .variant(Variant::SECONDARY)
                        .show(ui)
                        .clicked()
                    {
                        pending_cmds.push(AppCommand::SendDeviceCommand {
                            name: name.clone(),
                            command: DeviceCommand::StopAcquisition,
                        });
                        ui.close();
                    }
                });

                let is_selected = self.selected_device.as_deref() == Some(name.as_str());
                if Button::new(name.clone())
                    .variant(if is_selected {
                        Variant::look(Emphasis::Soft, Tone::Accent)
                    } else {
                        Variant::GHOST
                    })
                    .show(ui)
                    .clicked()
                {
                    newly_selected = Some(name.clone());
                }

                let temp = status.filter(|s| s.temperature.is_finite()).map_or_else(
                    || MISSING_VALUE.to_string(),
                    |s| format!("{:.1}°C", s.temperature),
                );
                let battery = status
                    .and_then(|s| s.battery)
                    .map_or_else(|| MISSING_VALUE.to_string(), |b| format!("{b}%"));
                let charging =
                    status.map_or_else(|| MISSING_VALUE.to_string(), |s| s.charging.to_string());
                let voltage = status.filter(|s| s.voltage.is_finite()).map_or_else(
                    || MISSING_VALUE.to_string(),
                    |s| format!("{:.1}V", s.voltage),
                );
                let state = row.and_then(|r| r.state).unwrap_or(DeviceState::Connecting);
                let badge_tone = match state {
                    DeviceState::Connected => crate::gui::widgets::BadgeTone::Success,
                    DeviceState::Connecting | DeviceState::Stopping => {
                        crate::gui::widgets::BadgeTone::Warning
                    }
                    DeviceState::ConnectionFailed
                    | DeviceState::ConnectionLost
                    | DeviceState::Error => crate::gui::widgets::BadgeTone::Error,
                    DeviceState::Stopped | DeviceState::Uninitialized => {
                        crate::gui::widgets::BadgeTone::Neutral
                    }
                };

                ui.label(temp);
                ui.label(battery);
                ui.label(charging);
                ui.label(voltage);
                crate::gui::widgets::Badge::new(format!("{state:?}"))
                    .tone(badge_tone)
                    .show(ui);
                ui.label(&dev.model);
                ui.label(format!("{:?}", dev.connection_type));
                ui.end_row();
            }
        });

        for cmd in pending_cmds {
            self.gui_actions.push_cmd(cmd);
        }

        if let Some(dev_name) = newly_selected {
            self.selected_device = Some(dev_name.clone());
            self.gui_actions.push(crate::gui::GuiAction::SetSelection(
                crate::gui::workbench::SelectionContext::Detector(dev_name),
            ));
        }

        if let Some(dev_name) = open_settings_for {
            self.gui_actions
                .push(crate::gui::GuiAction::OpenDetectorSettings(dev_name));
        }

        if let Some(name) = disconnect_target {
            self.gui_actions.push_cmd(AppCommand::DisconnectDevice {
                name,
                remove_spectrum: false,
            });
        }
    }

    /// Returns the currently selected detector name, if any.
    #[cfg(test)]
    #[must_use]
    pub fn selected_device(&self) -> Option<&str> {
        self.selected_device.as_deref()
    }

    /// Synchronizes the highlighted detector row with the workbench selection.
    pub fn set_selected_device(&mut self, name: Option<&str>) {
        if self.selected_device.as_deref() != name {
            self.selected_device = name.map(str::to_owned);
        }
    }
}

impl Default for DetectorsTab {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use luracs_clients::link::MockLink;
    use luracs_clients::{
        ConnectedDriver, ConnectionType, DeviceAddress, DeviceDriver, DeviceError, DeviceInfo,
        PollConfig, register_driver,
    };

    #[test]
    fn test_detectors_tab_empty_populated_status_and_menu_actions() {
        struct DetTabDriver(DeviceInfo);
        #[async_trait::async_trait]
        impl DeviceDriver for DetTabDriver {
            fn info(&self) -> DeviceInfo {
                self.0.clone()
            }
            async fn read_realtime(
                &self,
            ) -> Result<luracs_clients::WrappedRealTimePackage, DeviceError> {
                Ok(luracs_clients::WrappedRealTimePackage::default())
            }
            async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
                Ok(WrappedStatusPackage::default())
            }
            async fn read_spectrum(
                &self,
            ) -> Result<luracs_clients::WrappedSpectrumPackage, DeviceError> {
                Ok(luracs_clients::WrappedSpectrumPackage::default())
            }
        }
        register_driver("DetTabDummy", |addr, conn| {
            let name = match addr {
                DeviceAddress::Other(s) => s,
                _ => "DetTabDummy".into(),
            };
            Ok(ConnectedDriver {
                driver: Box::new(DetTabDriver(DeviceInfo {
                    name,
                    model: "DetTabDummy".into(),
                    kind: luracs_clients::DeviceKind::Mock,
                    channels: 16,
                    connection_type: conn,
                    supported_settings: Vec::new(),
                    settings_schema: Vec::new(),
                })),
                link: Box::new(MockLink::usb_mock("MOCK:DetTab")),
            })
        });

        let rm = RunManager::new(8, PollConfig::default()).unwrap();
        let tab = DetectorsTab::default();

        // 1. Empty state
        let mut harness = Harness::builder()
            .with_context_setup(crate::app::install_craft_runtime)
            .build_ui_state(
                |ui, (tab, rm): &mut (DetectorsTab, RunManager)| {
                    tab.render(ui, rm);
                },
                (tab, rm),
            );
        harness.run();
        assert!(harness.query_by_label("No detectors connected.").is_some());

        // 2. Add device and update status
        {
            let rm = &mut harness.state_mut().1;
            let jh = rm.add_device(
                DeviceAddress::Other("det_1".into()),
                luracs_clients::DeviceKind::Custom("DetTabDummy".into()),
                ConnectionType::Network,
            );
            rm.runtime_handle().block_on(jh).unwrap();
        }
        let dev_name = harness.state().1.list_devices().into_iter().next().unwrap();
        {
            let tab = &mut harness.state_mut().0;
            tab.on_device_wrapped(&dev_name);
            tab.on_state_updated(&dev_name, DeviceState::Connecting);
            tab.on_device_connected(&dev_name);
            tab.on_status_updated(
                &dev_name,
                &WrappedStatusPackage {
                    temperature: 25.5,
                    battery: Some(88),
                    charging: true,
                    voltage: 3.7,
                    device_state: Some(DeviceState::Connected),
                    ..Default::default()
                },
            );
        }
        harness.run();
        assert!(harness.query_by_label(dev_name.as_str()).is_some());
        assert!(harness.query_by_label("25.5°C").is_some());
        assert!(harness.query_by_label("88%").is_some());
        assert!(harness.query_by_label("3.7V").is_some());

        // Non-finite temperature/voltage and None battery
        harness.state_mut().0.on_status_updated(
            &dev_name,
            &WrappedStatusPackage {
                temperature: f64::NAN,
                battery: None,
                charging: false,
                voltage: f64::NAN,
                device_state: None,
                ..Default::default()
            },
        );
        harness.run();
        assert!(harness.query_all_by_label(MISSING_VALUE).next().is_some());

        // Open "..." menu and trigger acquisition + disconnect actions
        for action in [
            "Reset Spectrum",
            "Start Acquisition",
            "Stop Acquisition",
            "Disconnect",
        ] {
            harness.get_by_label("...").click();
            harness.run();
            harness.get_by_label(action).click();
            harness.run();
        }

        let queued = harness.state_mut().0.gui_actions.drain();
        assert_eq!(queued.len(), 4);
        assert!(matches!(
            &queued[0],
            crate::gui::GuiAction::Command(cmd)
                if matches!(
                    cmd.as_ref(),
                    AppCommand::SendDeviceCommand { name, command: DeviceCommand::ResetSpectrum }
                        if name == &dev_name
                )
        ));
        assert!(matches!(
            &queued[1],
            crate::gui::GuiAction::Command(cmd)
                if matches!(
                    cmd.as_ref(),
                    AppCommand::SendDeviceCommand { name, command: DeviceCommand::StartAcquisition }
                        if name == &dev_name
                )
        ));
        assert!(matches!(
            &queued[2],
            crate::gui::GuiAction::Command(cmd)
                if matches!(
                    cmd.as_ref(),
                    AppCommand::SendDeviceCommand { name, command: DeviceCommand::StopAcquisition }
                        if name == &dev_name
                )
        ));
        assert!(matches!(
            &queued[3],
            crate::gui::GuiAction::Command(cmd)
                if matches!(
                    cmd.as_ref(),
                    AppCommand::DisconnectDevice { name, remove_spectrum: false }
                        if name == &dev_name
                )
        ));

        harness.state_mut().0.on_device_removed(&dev_name);
        assert!(harness.state().0.rows.is_empty());
    }
}
