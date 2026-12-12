//! Detectors bottom tab: connected detectors table with live status and
//! per-device acquisition / disconnect actions.
//!
//! Ported from `luracs/gui/tabs/devices_tab.py`.

use std::collections::HashMap;

use eframe::egui;

use crate::gui::widgets::table_sort::{
    SortDir, SortState, cmp_bool, cmp_opt_f64, cmp_str_ci,
};
use luracs_clients::{DeviceCommand, DeviceState, SupportedSetting, WrappedStatusPackage};
use luracs_core::RunManager;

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

#[derive(Debug, Clone)]
struct DetectorSettingsDialog {
    device_name: String,
    hv_enabled: bool,
    hv_volts: f64,
    fine_gain: f64,
    lld: f64,
    uld: f64,
    cal_coeffs: [f64; 3],
    status_msg: String,
}

impl DetectorSettingsDialog {
    fn new(device_name: String, channels: usize, status: Option<&WrappedStatusPackage>) -> Self {
        let initial_v = status
            .map(|s| s.voltage)
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(0.0);
        Self {
            device_name,
            hv_enabled: initial_v > 1.0,
            hv_volts: initial_v,
            fine_gain: 1.0,
            lld: 0.0,
            uld: channels.max(1) as f64,
            cal_coeffs: [0.0, 1.0, 0.0],
            status_msg: String::new(),
        }
    }
}

pub struct DetectorsTab {
    rows: HashMap<String, DetectorRowState>,
    sort: SortState<DetectorCol>,
    settings_dialog: Option<DetectorSettingsDialog>,
}

impl Default for DetectorsTab {
    fn default() -> Self {
        Self::new()
    }
}

impl DetectorsTab {
    pub fn new() -> Self {
        Self {
            rows: HashMap::new(),
            sort: SortState::new(DetectorCol::Detector, SortDir::Asc),
            settings_dialog: None,
        }
    }

    pub fn on_device_wrapped(&mut self, name: &str) {
        self.rows.entry(name.to_string()).or_default();
    }

    pub fn on_state_updated(&mut self, name: &str, state: DeviceState) {
        self.rows.entry(name.to_string()).or_default().state = Some(state);
    }

    pub fn on_device_connected(&mut self, name: &str) {
        self.rows.entry(name.to_string()).or_default().state = Some(DeviceState::Connected);
    }

    pub fn on_device_removed(&mut self, name: &str) {
        self.rows.remove(name);
        if self
            .settings_dialog
            .as_ref()
            .is_some_and(|d| d.device_name == name)
        {
            self.settings_dialog = None;
        }
    }

    pub fn on_status_updated(&mut self, name: &str, status: &WrappedStatusPackage) {
        let entry = self.rows.entry(name.to_string()).or_default();
        if let Some(st) = status.device_state {
            entry.state = Some(st);
        }
        entry.status = Some(status.clone());
    }

    pub fn render(&mut self, ui: &mut egui::Ui, run_manager: &RunManager) {
        let mut names = run_manager.list_devices();

        if names.is_empty() {
            ui.centered_and_justified(|ui| {
                ui.label("No detectors connected.");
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
                DetectorCol::Voltage => cmp_opt_f64(
                    sa.map(|s| s.voltage),
                    sb.map(|s| s.voltage),
                    sort.dir,
                ),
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
        let mut open_settings_for: Option<(String, usize)> = None;

        egui::ScrollArea::vertical()
            .id_salt("detectors_tab_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Grid::new("detectors_tab_grid")
                    .num_columns(9)
                    .spacing([12.0, 4.0])
                    .striped(true)
                    .show(ui, |ui| {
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
                                if !dev.supported_settings.is_empty()
                                    && ui.button("Settings…").clicked()
                                {
                                    open_settings_for = Some((name.clone(), dev.channels));
                                    ui.close();
                                }
                                if ui.button("Disconnect").clicked() {
                                    disconnect_target = Some(name.clone());
                                    ui.close();
                                }
                                ui.separator();
                                if ui.button("Reset Spectrum").clicked() {
                                    run_manager.send_device_command(
                                        name,
                                        DeviceCommand::ResetSpectrum,
                                    );
                                    ui.close();
                                }
                                if ui.button("Start Acquisition").clicked() {
                                    run_manager.send_device_command(
                                        name,
                                        DeviceCommand::StartAcquisition,
                                    );
                                    ui.close();
                                }
                                if ui.button("Stop Acquisition").clicked() {
                                    run_manager.send_device_command(
                                        name,
                                        DeviceCommand::StopAcquisition,
                                    );
                                    ui.close();
                                }
                            });

                            ui.label(name);

                            let temp = status.map_or_else(
                                || "None".to_string(),
                                |s| {
                                    if s.temperature.is_finite() {
                                        format!("{:.1}°C", s.temperature)
                                    } else {
                                        "nan".to_string()
                                    }
                                },
                            );
                            let battery = status.map_or_else(
                                || "None".to_string(),
                                |s| {
                                    s.battery
                                        .map_or_else(|| "nan".to_string(), |b| format!("{b}%"))
                                },
                            );
                            let charging = status
                                .map_or_else(|| "None".to_string(), |s| s.charging.to_string());
                            let voltage = status.map_or_else(
                                || "None".to_string(),
                                |s| {
                                    if s.voltage.is_finite() {
                                        format!("{:.1}V", s.voltage)
                                    } else {
                                        "nan".to_string()
                                    }
                                },
                            );
                            let state =
                                row.and_then(|r| r.state).unwrap_or(DeviceState::Connecting);

                            ui.label(temp);
                            ui.label(battery);
                            ui.label(charging);
                            ui.label(voltage);
                            ui.label(format!("{state:?}"));
                            ui.label(&dev.model);
                            ui.label(format!("{:?}", dev.connection_type));
                            ui.end_row();
                        }
                    });
            });

        if let Some((dev_name, channels)) = open_settings_for {
            let status = self.rows.get(&dev_name).and_then(|r| r.status.as_ref());
            self.settings_dialog = Some(DetectorSettingsDialog::new(dev_name, channels, status));
        }

        self.render_settings_dialog(ui.ctx(), run_manager);

        if let Some(name) = disconnect_target {
            if self
                .settings_dialog
                .as_ref()
                .is_some_and(|d| d.device_name == name)
            {
                self.settings_dialog = None;
            }
            run_manager.remove_device(name, false);
        }
    }

    fn render_settings_dialog(&mut self, ctx: &egui::Context, run_manager: &RunManager) {
        let Some(mut dlg) = self.settings_dialog.take() else {
            return;
        };
        let Some(dev) = run_manager.get_device(&dlg.device_name) else {
            return;
        };

        let live_voltage = self
            .rows
            .get(&dlg.device_name)
            .and_then(|r| r.status.as_ref())
            .map(|s| s.voltage)
            .filter(|v| v.is_finite());

        let has_hv = dev.supported_settings.contains(&SupportedSetting::HvAndAmp);
        let has_cal = dev
            .supported_settings
            .contains(&SupportedSetting::Calibration);
        let max_ch = dev.channels.max(1) as f64;

        let mut open = true;
        egui::Window::new(format!("Detector Settings — {}", dlg.device_name))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                if has_hv {
                    ui.strong("High Voltage & Amplifier");
                    egui::Grid::new("detector_hv_settings_grid")
                        .num_columns(3)
                        .spacing([10.0, 6.0])
                        .show(ui, |ui| {
                            ui.label("HV Power:");
                            let hv_label = if dlg.hv_enabled { "HV On" } else { "HV Off" };
                            if ui.checkbox(&mut dlg.hv_enabled, hv_label).changed() {
                                run_manager.send_device_command(
                                    &dlg.device_name,
                                    DeviceCommand::SetHvEnabled(dlg.hv_enabled),
                                );
                                dlg.status_msg = if dlg.hv_enabled {
                                    "Sent HV ON command.".to_string()
                                } else {
                                    "Sent HV OFF command.".to_string()
                                };
                            }
                            if let Some(v) = live_voltage {
                                ui.weak(format!("Measured: {v:.1} V"));
                            } else {
                                ui.label("");
                            }
                            ui.end_row();

                            ui.label("Target HV:");
                            ui.add(
                                egui::DragValue::new(&mut dlg.hv_volts)
                                    .speed(1.0)
                                    .range(0.0..=2000.0)
                                    .suffix(" V"),
                            );
                            if ui.button("Set HV").clicked() {
                                run_manager.send_device_command(
                                    &dlg.device_name,
                                    DeviceCommand::SetHv(dlg.hv_volts),
                                );
                                dlg.status_msg = format!("Set HV target to {:.1} V.", dlg.hv_volts);
                            }
                            ui.end_row();

                            ui.label("Fine Gain:");
                            ui.add(
                                egui::DragValue::new(&mut dlg.fine_gain)
                                    .speed(0.01)
                                    .range(0.0..=4.0)
                                    .max_decimals(4),
                            );
                            if ui.button("Set Gain").clicked() {
                                run_manager.send_device_command(
                                    &dlg.device_name,
                                    DeviceCommand::SetFineGain(dlg.fine_gain),
                                );
                                dlg.status_msg = format!("Set fine gain to {:.4}.", dlg.fine_gain);
                            }
                            ui.end_row();

                            ui.label("LLD:");
                            ui.add(
                                egui::DragValue::new(&mut dlg.lld)
                                    .speed(1.0)
                                    .range(0.0..=max_ch)
                                    .suffix(" ch"),
                            );
                            if ui.button("Set LLD").clicked() {
                                run_manager.send_device_command(
                                    &dlg.device_name,
                                    DeviceCommand::SetLld(dlg.lld),
                                );
                                dlg.status_msg = format!("Set LLD to {:.0} ch.", dlg.lld);
                            }
                            ui.end_row();

                            ui.label("ULD:");
                            ui.add(
                                egui::DragValue::new(&mut dlg.uld)
                                    .speed(1.0)
                                    .range(0.0..=max_ch)
                                    .suffix(" ch"),
                            );
                            if ui.button("Set ULD").clicked() {
                                run_manager.send_device_command(
                                    &dlg.device_name,
                                    DeviceCommand::SetUld(dlg.uld),
                                );
                                dlg.status_msg = format!("Set ULD to {:.0} ch.", dlg.uld);
                            }
                            ui.end_row();
                        });
                }

                if has_cal {
                    if has_hv {
                        ui.separator();
                    }
                    ui.strong("Device Energy Calibration");
                    egui::Grid::new("detector_cal_settings_grid")
                        .num_columns(2)
                        .spacing([10.0, 6.0])
                        .show(ui, |ui| {
                            for (i, coeff) in dlg.cal_coeffs.iter_mut().enumerate() {
                                ui.label(format!("a{i}:"));
                                ui.add(
                                    egui::DragValue::new(coeff)
                                        .speed(0.01)
                                        .max_decimals(6),
                                );
                                ui.end_row();
                            }
                        });
                    if ui.button("Write Calibration").clicked() {
                        run_manager.send_device_command(
                            &dlg.device_name,
                            DeviceCommand::SetCalibration(dlg.cal_coeffs.to_vec()),
                        );
                        dlg.status_msg = "Sent calibration coefficients.".to_string();
                    }
                }

                if !dlg.status_msg.is_empty() {
                    ui.separator();
                    ui.weak(&dlg.status_msg);
                }
            });

        if open {
            self.settings_dialog = Some(dlg);
        }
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
                    channels: 16,
                    connection_type: conn,
                    supported_settings: Vec::new(),
                })),
                link: Box::new(MockLink::usb_mock("MOCK:DetTab")),
            })
        });

        let rm = RunManager::new(8, PollConfig::default()).unwrap();
        let tab = DetectorsTab::default();

        // 1. Empty state
        let mut harness = Harness::new_ui_state(
            |ui, (tab, rm): &mut (DetectorsTab, RunManager)| {
                tab.render(ui, rm);
            },
            (tab, rm),
        );
        harness.run();
        assert!(harness.query_by_label("No detectors connected.").is_some());

        // 2. Add device and update status
        {
            let rm = &harness.state().1;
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
        assert!(harness.query_all_by_label("nan").next().is_some());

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

        harness.state_mut().0.on_device_removed(&dev_name);
        assert!(harness.state().0.rows.is_empty());
    }
}
