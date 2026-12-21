//! Detectors bottom tab displaying connected detectors, live telemetry, and
//! per-device acquisition and disconnect actions.

use std::collections::HashMap;

use craft_behavior::{ColumnKey, ColumnWidth, DisplayOrder, ItemSource, Selection, SelectionChange};
use craft_theme::{Variant, variant::Tone};
use craft_ui_contract::contract::{
    Bind, CollectionEvent, ColumnAlign, ColumnEvent, ColumnSort, ColumnSpec, Props as _,
    SelectMode, Show as _, ShowCollection as _, ShowContainer as _,
};
use craft_ui_widgets::buttons::IconButton;
use craft_ui_widgets::display::Divider;
use craft_ui_widgets::list::{CellStatus, ListRow};
use craft_ui_widgets::menu::{Menu, MenuItem};
use craft_ui_widgets::popover::Popover;
use craft_ui_widgets::table::{Table, sort_rows};
use eframe::egui;

use luracs_egui_kit::widgets::IconId;
use luracs_egui_kit::widgets::form_grid::MISSING_VALUE;
use luracs_egui_kit::widgets::table_sort::{SortDir, cmp_bool, cmp_opt_f64, cmp_str_ci};
use luracs_clients::{DeviceCommand, DeviceState, WrappedStatusPackage};
use luracs_core::{AppCommand, RunManager};

const COL_DETECTOR: ColumnKey = ColumnKey::new("detector");
const COL_TEMPERATURE: ColumnKey = ColumnKey::new("temperature");
const COL_BATTERY: ColumnKey = ColumnKey::new("battery");
const COL_CHARGING: ColumnKey = ColumnKey::new("charging");
const COL_VOLTAGE: ColumnKey = ColumnKey::new("voltage");
const COL_STATUS: ColumnKey = ColumnKey::new("status");
const COL_TYPE: ColumnKey = ColumnKey::new("type");
const COL_CONNECTION: ColumnKey = ColumnKey::new("connection");
const COL_ACTIONS: ColumnKey = ColumnKey::new("actions");

#[derive(Debug, Clone, Default)]
struct DetectorRowState {
    state: Option<DeviceState>,
    status: Option<WrappedStatusPackage>,
}

struct DetectorSource<'a>(&'a [String]);

impl DisplayOrder<String> for DetectorSource<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn key(&self, at: usize) -> String {
        self.0[at].clone()
    }

    fn index_of(&self, key: &String) -> Option<usize> {
        self.0.iter().position(|name| name == key)
    }

    fn text(&self, at: usize) -> Option<std::borrow::Cow<'_, str>> {
        self.0
            .get(at)
            .map(|name| std::borrow::Cow::Borrowed(name.as_str()))
    }
}

impl ItemSource<String> for DetectorSource<'_> {}

fn detector_columns() -> Vec<ColumnSpec> {
    vec![
        ColumnSpec::new(COL_DETECTOR, "Detector", ColumnWidth::Content)
            .at_least(72.0)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_TEMPERATURE, "Temperature", ColumnWidth::Content)
            .at_least(84.0)
            .numeric()
            .align(ColumnAlign::Start)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_BATTERY, "Battery", ColumnWidth::Content)
            .at_least(64.0)
            .numeric()
            .align(ColumnAlign::Start)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_CHARGING, "Charging", ColumnWidth::Content)
            .at_least(68.0)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_VOLTAGE, "Voltage", ColumnWidth::Content)
            .at_least(64.0)
            .numeric()
            .align(ColumnAlign::Start)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_STATUS, "Status", ColumnWidth::Content)
            .at_least(72.0)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_TYPE, "Type", ColumnWidth::Content)
            .at_least(56.0)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_CONNECTION, "Connection", ColumnWidth::Content)
            .at_least(80.0)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_ACTIONS, "", ColumnWidth::Controls(1.6)),
    ]
}

/// Sortable table of connected detectors with live status badges and device actions.
pub struct DetectorsTab {
    rows: HashMap<String, DetectorRowState>,
    sort: ColumnSort,
    selected_device: Option<String>,
    open_menu: Option<String>,
    /// Outbound UI actions and device commands queued from row interactions.
    pub gui_actions: luracs_egui_kit::GuiActionQueue,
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
            sort: ColumnSort::ascending(COL_DETECTOR),
            selected_device: None,
            open_menu: None,
            gui_actions: luracs_egui_kit::GuiActionQueue::new(),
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

        sort_rows(&mut names, Some(&self.sort), |a, b, col| {
            let da = run_manager.get_device(a);
            let db = run_manager.get_device(b);
            let ra = self.rows.get(a);
            let rb = self.rows.get(b);
            let sa = ra.and_then(|r| r.status.as_ref());
            let sb = rb.and_then(|r| r.status.as_ref());

            let ord = match col {
                c if *c == COL_DETECTOR => cmp_str_ci(a, b, SortDir::Asc),
                c if *c == COL_TEMPERATURE => cmp_opt_f64(
                    sa.map(|s| s.temperature),
                    sb.map(|s| s.temperature),
                    SortDir::Asc,
                ),
                c if *c == COL_BATTERY => cmp_opt_f64(
                    sa.and_then(|s| s.battery).map(f64::from),
                    sb.and_then(|s| s.battery).map(f64::from),
                    SortDir::Asc,
                ),
                c if *c == COL_CHARGING => match (sa.map(|s| s.charging), sb.map(|s| s.charging)) {
                    (Some(ca), Some(cb)) => cmp_bool(ca, cb, SortDir::Asc),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => std::cmp::Ordering::Equal,
                },
                c if *c == COL_VOLTAGE => {
                    cmp_opt_f64(sa.map(|s| s.voltage), sb.map(|s| s.voltage), SortDir::Asc)
                }
                c if *c == COL_STATUS => {
                    let sta = format!(
                        "{:?}",
                        ra.and_then(|r| r.state).unwrap_or(DeviceState::Connecting)
                    );
                    let stb = format!(
                        "{:?}",
                        rb.and_then(|r| r.state).unwrap_or(DeviceState::Connecting)
                    );
                    cmp_str_ci(&sta, &stb, SortDir::Asc)
                }
                c if *c == COL_TYPE => cmp_str_ci(
                    da.as_ref().map_or("", |d| d.model.as_str()),
                    db.as_ref().map_or("", |d| d.model.as_str()),
                    SortDir::Asc,
                ),
                c if *c == COL_CONNECTION => {
                    let ca = da.map_or_else(String::new, |d| format!("{:?}", d.connection_type));
                    let cb = db.map_or_else(String::new, |d| format!("{:?}", d.connection_type));
                    cmp_str_ci(&ca, &cb, SortDir::Asc)
                }
                _ => std::cmp::Ordering::Equal,
            };
            ord.then_with(|| a.cmp(b))
        });

        if names.is_empty() {
            crate::render_empty_table(ui, "No detectors connected.");
            return;
        }

        let mut disconnect_target: Option<String> = None;
        let mut open_settings_for: Option<String> = None;
        let mut newly_selected: Option<String> = None;
        let mut pending_cmds: Vec<AppCommand> = Vec::new();
        let clicked_menu_dev: std::cell::RefCell<Option<String>> = std::cell::RefCell::new(None);
        let menu_anchors: std::cell::RefCell<Vec<(String, egui::Response)>> =
            std::cell::RefCell::new(Vec::new());

        let mut selection = self
            .selected_device
            .clone()
            .filter(|name| names.contains(name))
            .map_or_else(Selection::default, Selection::single);

        let rows_map = &self.rows;
        let source = DetectorSource(&names);
        let out = Table::<String>::new("Detectors", detector_columns())
            .select(SelectMode::Single)
            .striped(true)
            .sort(Some(self.sort.clone()))
            .empty("No detectors connected.")
            .selection(Bind::bound(&mut selection))
            .show_items(ui, &source, &mut |name, icx| {
                let row_state = icx.row.clone();
                let Some(dev) = run_manager.get_device(name) else {
                    return ListRow::new(name.clone()).cells(icx.cells()).state(row_state);
                };
                let row = rows_map.get(name);
                let status = row.and_then(|r| r.status.as_ref());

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
                let tone = match state {
                    DeviceState::Connected => Tone::Good,
                    DeviceState::Connecting | DeviceState::Stopping => Tone::Warn,
                    DeviceState::ConnectionFailed
                    | DeviceState::ConnectionLost
                    | DeviceState::Error => Tone::Bad,
                    DeviceState::Stopped | DeviceState::Uninitialized => Tone::Neutral,
                };
                let dev_name_for_menu = name.clone();
                let clicked_menu_ref = &clicked_menu_dev;
                let menu_anchors_ref = &menu_anchors;
                ListRow::new(name.clone())
                    .cells(icx.cells())
                    .state(row_state)
                    .cell(COL_TEMPERATURE, temp)
                    .cell(COL_BATTERY, battery)
                    .cell(COL_CHARGING, charging)
                    .cell(COL_VOLTAGE, voltage)
                    .cell_status(COL_STATUS, CellStatus::new(tone, format!("{state:?}")))
                    .cell(COL_TYPE, dev.model.clone())
                    .cell(COL_CONNECTION, format!("{:?}", dev.connection_type))
                    .cell_field(
                        COL_ACTIONS,
                        IconButton::new(IconId::MoreHorizontal.spec())
                            .label("...")
                            .variant(Variant::SECONDARY),
                        move |resp| {
                            if resp.clicked() {
                                *clicked_menu_ref.borrow_mut() = Some(dev_name_for_menu.clone());
                            }
                            menu_anchors_ref
                                .borrow_mut()
                                .push((dev_name_for_menu, resp.response));
                        },
                    )
            });

        let clicked_menu_dev = clicked_menu_dev.into_inner();
        let menu_anchors = menu_anchors.into_inner();

        for event in out.events {
            match event {
                CollectionEvent::Column(ColumnEvent::Sort {
                    key, descending, ..
                }) => {
                    self.sort = ColumnSort::new(key, descending);
                }
                CollectionEvent::Selection {
                    change: SelectionChange::Set(keys),
                    ..
                } => {
                    if let Some(key) = keys.into_iter().next() {
                        newly_selected = Some(key);
                    }
                }
                CollectionEvent::Selection {
                    change: SelectionChange::Toggle(key),
                    ..
                }
                | CollectionEvent::Picked { key, .. } => {
                    newly_selected = Some(key);
                }
                _ => {}
            }
        }

        if let Some(dev) = clicked_menu_dev {
            self.open_menu = if self.open_menu.as_deref() == Some(dev.as_str()) {
                None
            } else {
                Some(dev)
            };
        }

        if let Some(active_dev) = self.open_menu.clone() {
            if let Some((_, anchor)) = menu_anchors.iter().find(|(k, _)| *k == active_dev) {
                let mut open = true;
                let mut ran_action = false;
                Popover::new("Detector Actions", Bind::bound(&mut open))
                    .opened_by(anchor)
                    .show(ui, |ui, _| {
                        Menu::inline("Detector Actions").show(ui, |ui, _| {
                            if MenuItem::new("Settings…").show(ui).ran {
                                open_settings_for = Some(active_dev.clone());
                                ran_action = true;
                            }
                            if MenuItem::new("Disconnect").show(ui).ran {
                                disconnect_target = Some(active_dev.clone());
                                ran_action = true;
                            }
                            Divider::horizontal().show(ui);
                            if MenuItem::new("Reset Spectrum").show(ui).ran {
                                pending_cmds.push(AppCommand::SendDeviceCommand {
                                    name: active_dev.clone(),
                                    command: DeviceCommand::ResetSpectrum,
                                });
                                ran_action = true;
                            }
                            if MenuItem::new("Start Acquisition").show(ui).ran {
                                pending_cmds.push(AppCommand::SendDeviceCommand {
                                    name: active_dev.clone(),
                                    command: DeviceCommand::StartAcquisition,
                                });
                                ran_action = true;
                            }
                            if MenuItem::new("Stop Acquisition").show(ui).ran {
                                pending_cmds.push(AppCommand::SendDeviceCommand {
                                    name: active_dev.clone(),
                                    command: DeviceCommand::StopAcquisition,
                                });
                                ran_action = true;
                            }
                        });
                    });
                if !open || ran_action {
                    self.open_menu = None;
                }
            } else {
                self.open_menu = None;
            }
        }

        for cmd in pending_cmds {
            self.gui_actions.push_cmd(cmd);
        }

        if let Some(dev_name) = newly_selected {
            self.selected_device = Some(dev_name.clone());
            self.gui_actions.push(luracs_egui_kit::GuiAction::SetSelection(
                luracs_egui_kit::SelectionContext::Detector(dev_name),
            ));
        }

        if let Some(dev_name) = open_settings_for {
            self.gui_actions
                .push(luracs_egui_kit::GuiAction::OpenDetectorSettings(dev_name));
        }

        if let Some(name) = disconnect_target {
            self.gui_actions.push_cmd(AppCommand::DisconnectDevice {
                name,
                remove_spectrum: false,
            });
        }
    }

    /// Returns the currently selected detector name, if any.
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
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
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
        assert!(
            harness
                .query_by_role_and_label(egui::accesskit::Role::ListItem, dev_name.as_str())
                .is_some()
        );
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
            luracs_egui_kit::GuiAction::Command(cmd)
                if matches!(
                    cmd.as_ref(),
                    AppCommand::SendDeviceCommand { name, command: DeviceCommand::ResetSpectrum }
                        if name == &dev_name
                )
        ));
        assert!(matches!(
            &queued[1],
            luracs_egui_kit::GuiAction::Command(cmd)
                if matches!(
                    cmd.as_ref(),
                    AppCommand::SendDeviceCommand { name, command: DeviceCommand::StartAcquisition }
                        if name == &dev_name
                )
        ));
        assert!(matches!(
            &queued[2],
            luracs_egui_kit::GuiAction::Command(cmd)
                if matches!(
                    cmd.as_ref(),
                    AppCommand::SendDeviceCommand { name, command: DeviceCommand::StopAcquisition }
                        if name == &dev_name
                )
        ));
        assert!(matches!(
            &queued[3],
            luracs_egui_kit::GuiAction::Command(cmd)
                if matches!(
                    cmd.as_ref(),
                    AppCommand::DisconnectDevice { name, remove_spectrum: false }
                        if name == &dev_name
                )
        ));

        harness.state_mut().0.on_device_removed(&dev_name);
        assert!(harness.state().0.rows.is_empty());
    }

    #[test]
    fn detector_columns_are_resizable_content_and_left_aligned() {
        for col in detector_columns() {
            assert_eq!(
                col.align,
                ColumnAlign::Start,
                "column {:?} must be left-aligned",
                col.key
            );
            if col.resizable {
                assert!(
                    matches!(col.width, ColumnWidth::Content | ColumnWidth::Fill { .. }),
                    "resizable column {:?} must use Content or Fill width so Craft honors drag-resizing",
                    col.key
                );
            }
        }
    }
}
