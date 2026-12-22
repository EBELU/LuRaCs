//! Detectors bottom tab displaying connected detectors, live telemetry, and
//! per-device acquisition and disconnect actions.

use std::collections::HashMap;

use craft_behavior::{
    ColumnKey, ColumnWidth, DisplayOrder, ItemSource, Selection, SelectionChange,
};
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

use luracs_clients::{DeviceCommand, DeviceState, WrappedStatusPackage};
use luracs_core::{AppCommand, RunManager};
use luracs_egui_kit::widgets::IconId;
use luracs_egui_kit::widgets::form_grid::MISSING_VALUE;
use luracs_egui_kit::widgets::table_sort::{SortDir, cmp_bool, cmp_opt_f64, cmp_str_ci};

const COL_ACTIONS: ColumnKey = ColumnKey::new("actions");
const COL_BATTERY: ColumnKey = ColumnKey::new("battery");
const COL_CHARGING: ColumnKey = ColumnKey::new("charging");
const COL_CONNECTION: ColumnKey = ColumnKey::new("connection");
const COL_DETECTOR: ColumnKey = ColumnKey::new("detector");
const COL_STATUS: ColumnKey = ColumnKey::new("status");
const COL_TEMPERATURE: ColumnKey = ColumnKey::new("temperature");
const COL_TYPE: ColumnKey = ColumnKey::new("type");
const COL_VOLTAGE: ColumnKey = ColumnKey::new("voltage");

/// Sortable table of connected detectors with live status badges and device actions.
pub struct DetectorsTab {
    /// Outbound UI actions and device commands queued from row interactions.
    pub gui_actions: luracs_egui_kit::GuiActionQueue,
    open_menu: Option<String>,
    rows: HashMap<String, DetectorRowState>,
    selected_device: Option<String>,
    sort: ColumnSort,
}

impl std::fmt::Debug for DetectorsTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DetectorsTab")
            .field("open_menu", &self.open_menu)
            .field("rows", &self.rows)
            .field("selected_device", &self.selected_device)
            .field("sort", &self.sort)
            .finish_non_exhaustive()
    }
}

impl DetectorsTab {
    fn apply_collection_events<E>(&mut self, events: Vec<CollectionEvent<String, E>>) {
        let mut newly_selected: Option<String> = None;
        for event in events {
            if let CollectionEvent::Column(ColumnEvent::Sort {
                key, descending, ..
            }) = event
            {
                self.sort = ColumnSort::new(key, descending);
            } else if let CollectionEvent::Selection {
                change: SelectionChange::Set(keys),
                ..
            } = event
            {
                if let Some(key) = keys.into_iter().next() {
                    newly_selected = Some(key);
                }
            } else if let CollectionEvent::Selection {
                change: SelectionChange::Toggle(key),
                ..
            }
            | CollectionEvent::Picked { key, .. } = event
            {
                newly_selected = Some(key);
            }
        }

        if let Some(dev_name) = newly_selected {
            self.selected_device = Some(dev_name.clone());
            self.gui_actions
                .push(luracs_egui_kit::GuiAction::SetSelection(
                    luracs_egui_kit::SelectionContext::Detector(dev_name),
                ));
        }
    }

    /// Returns the cached connection state and latest status packet for `name`.
    #[must_use]
    pub fn device_telemetry(
        &self,
        name: &str,
    ) -> (Option<DeviceState>, Option<&WrappedStatusPackage>) {
        self.rows
            .get(name)
            .map_or((None, None), |row| (row.state, row.status.as_ref()))
    }

    /// Creates an empty detectors tab sorted by detector name ascending.
    #[must_use]
    pub fn new() -> Self {
        Self {
            gui_actions: luracs_egui_kit::GuiActionQueue::new(),
            open_menu: None,
            rows: HashMap::new(),
            selected_device: None,
            sort: ColumnSort::ascending(COL_DETECTOR),
        }
    }

    /// Marks `name` as [`DeviceState::Connected`] in the telemetry table.
    pub fn on_device_connected(&mut self, name: &str) {
        self.rows.entry(name.to_owned()).or_default().state = Some(DeviceState::Connected);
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
        self.rows.entry(name.to_owned()).or_default();
    }

    /// Updates the cached [`DeviceState`] for detector `name`.
    pub fn on_state_updated(&mut self, name: &str, state: DeviceState) {
        self.rows.entry(name.to_owned()).or_default().state = Some(state);
    }

    /// Updates the cached status packet (and state, if present) for detector `name`.
    pub fn on_status_updated(&mut self, name: &str, status: &WrappedStatusPackage) {
        let entry = self.rows.entry(name.to_owned()).or_default();
        if let Some(st) = status.device_state {
            entry.state = Some(st);
        }
        entry.status = Some(status.clone());
    }

    /// Renders the sortable connected-detectors table and per-device action menus.
    pub fn render(&mut self, ui: &mut egui::Ui, run_manager: &RunManager) {
        let mut names = run_manager.list_devices();
        sort_detector_names(&mut names, &self.sort, &self.rows, run_manager);

        if names.is_empty() {
            crate::render_empty_table(ui, "No detectors connected.");
            return;
        }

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
                build_detector_row(
                    name,
                    icx,
                    run_manager,
                    rows_map,
                    &clicked_menu_dev,
                    &menu_anchors,
                )
            });

        let clicked_menu = clicked_menu_dev.into_inner();
        let anchors = menu_anchors.into_inner();
        self.apply_collection_events(out.events);

        if let Some(dev) = clicked_menu {
            self.open_menu = if self.open_menu.as_deref() == Some(dev.as_str()) {
                None
            } else {
                Some(dev)
            };
        }

        self.render_open_menu(ui, &anchors);
    }

    fn render_open_menu(&mut self, ui: &mut egui::Ui, anchors: &[(String, egui::Response)]) {
        let Some(active_dev) = self.open_menu.clone() else {
            return;
        };
        let Some((_, anchor)) = anchors.iter().find(|(dev_key, _)| *dev_key == active_dev) else {
            self.open_menu = None;
            return;
        };

        let mut open = true;
        let mut ran_action = false;
        let mut disconnect_target: Option<String> = None;
        let mut open_settings_for: Option<String> = None;
        let mut pending_cmds: Vec<AppCommand> = Vec::new();

        Popover::new("Detector Actions", Bind::bound(&mut open))
            .opened_by(anchor)
            .show(ui, |popover_ui, _| {
                Menu::inline("Detector Actions").show(popover_ui, |menu_ui, _| {
                    if MenuItem::new("Settings…").show(menu_ui).ran {
                        open_settings_for = Some(active_dev.clone());
                        ran_action = true;
                    }
                    if MenuItem::new("Disconnect").show(menu_ui).ran {
                        disconnect_target = Some(active_dev.clone());
                        ran_action = true;
                    }
                    Divider::horizontal().show(menu_ui);
                    for (label, command) in [
                        ("Reset Spectrum", DeviceCommand::ResetSpectrum),
                        ("Start Acquisition", DeviceCommand::StartAcquisition),
                        ("Stop Acquisition", DeviceCommand::StopAcquisition),
                    ] {
                        if MenuItem::new(label).show(menu_ui).ran {
                            pending_cmds.push(AppCommand::SendDeviceCommand {
                                name: active_dev.clone(),
                                command,
                            });
                            ran_action = true;
                        }
                    }
                });
            });

        if !open || ran_action {
            self.open_menu = None;
        }
        for cmd in pending_cmds {
            self.gui_actions.push_cmd(cmd);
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

#[derive(Debug, Clone, Default)]
struct DetectorRowState {
    state: Option<DeviceState>,
    status: Option<WrappedStatusPackage>,
}

struct DetectorSource<'slice>(&'slice [String]);

impl DisplayOrder<String> for DetectorSource<'_> {
    fn index_of(&self, key: &String) -> Option<usize> {
        self.0.iter().position(|name| name == key)
    }

    fn key(&self, at: usize) -> String {
        self.0.get(at).cloned().unwrap_or_default()
    }

    fn len(&self) -> usize {
        self.0.len()
    }

    fn text(&self, at: usize) -> Option<std::borrow::Cow<'_, str>> {
        self.0
            .get(at)
            .map(|name| std::borrow::Cow::Borrowed(name.as_str()))
    }
}

impl ItemSource<String> for DetectorSource<'_> {}

fn build_detector_row<'row>(
    name: &str,
    icx: &craft_ui_contract::contract::ItemCx<'_, 'row, String>,
    run_manager: &RunManager,
    rows_map: &HashMap<String, DetectorRowState>,
    clicked_menu_ref: &'row std::cell::RefCell<Option<String>>,
    menu_anchors_ref: &'row std::cell::RefCell<Vec<(String, egui::Response)>>,
) -> ListRow<'row> {
    let row_state = icx.row.clone();
    let Some(dev) = run_manager.get_device(name) else {
        return ListRow::new(name.to_owned())
            .cells(icx.cells())
            .state(row_state);
    };
    let row = rows_map.get(name);
    let status = row.and_then(|entry| entry.status.as_ref());

    let temp = status
        .filter(|pkg| pkg.temperature.is_finite())
        .map_or_else(
            || MISSING_VALUE.to_owned(),
            |pkg| format!("{:.1}°C", pkg.temperature),
        );
    let battery = status
        .and_then(|pkg| pkg.battery)
        .map_or_else(|| MISSING_VALUE.to_owned(), |pct| format!("{pct}%"));
    let charging = status.map_or_else(|| MISSING_VALUE.to_owned(), |pkg| pkg.charging.to_string());
    let voltage = status.filter(|pkg| pkg.voltage.is_finite()).map_or_else(
        || MISSING_VALUE.to_owned(),
        |pkg| format!("{:.1}V", pkg.voltage),
    );
    let state = row
        .and_then(|entry| entry.state)
        .unwrap_or(DeviceState::Connecting);
    let tone = match state {
        DeviceState::Connected => Tone::Good,
        DeviceState::Connecting | DeviceState::Stopping => Tone::Warn,
        DeviceState::ConnectionFailed | DeviceState::ConnectionLost | DeviceState::Error => {
            Tone::Bad
        }
        DeviceState::Stopped | DeviceState::Uninitialized => Tone::Neutral,
    };
    let dev_name_for_menu = name.to_owned();
    ListRow::new(name.to_owned())
        .cells(icx.cells())
        .state(row_state)
        .cell(COL_TEMPERATURE, temp)
        .cell(COL_BATTERY, battery)
        .cell(COL_CHARGING, charging)
        .cell(COL_VOLTAGE, voltage)
        .cell_status(COL_STATUS, CellStatus::new(tone, format!("{state:?}")))
        .cell(COL_TYPE, dev.model)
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
}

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

fn sort_detector_names(
    names: &mut [String],
    sort: &ColumnSort,
    rows: &HashMap<String, DetectorRowState>,
    run_manager: &RunManager,
) {
    sort_rows(names, Some(sort), |lhs, rhs, col| {
        let dev_a = run_manager.get_device(lhs);
        let dev_b = run_manager.get_device(rhs);
        let row_a = rows.get(lhs);
        let row_b = rows.get(rhs);
        let status_a = row_a.and_then(|entry| entry.status.as_ref());
        let status_b = row_b.and_then(|entry| entry.status.as_ref());

        let ord = match col {
            key if *key == COL_DETECTOR => cmp_str_ci(lhs, rhs, SortDir::Asc),
            key if *key == COL_TEMPERATURE => cmp_opt_f64(
                status_a.map(|pkg| pkg.temperature),
                status_b.map(|pkg| pkg.temperature),
                SortDir::Asc,
            ),
            key if *key == COL_BATTERY => cmp_opt_f64(
                status_a.and_then(|pkg| pkg.battery).map(f64::from),
                status_b.and_then(|pkg| pkg.battery).map(f64::from),
                SortDir::Asc,
            ),
            key if *key == COL_CHARGING => {
                match (
                    status_a.map(|pkg| pkg.charging),
                    status_b.map(|pkg| pkg.charging),
                ) {
                    (Some(ca), Some(cb)) => cmp_bool(ca, cb, SortDir::Asc),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => std::cmp::Ordering::Equal,
                }
            }
            key if *key == COL_VOLTAGE => cmp_opt_f64(
                status_a.map(|pkg| pkg.voltage),
                status_b.map(|pkg| pkg.voltage),
                SortDir::Asc,
            ),
            key if *key == COL_STATUS => {
                let st_a = format!(
                    "{:?}",
                    row_a
                        .and_then(|entry| entry.state)
                        .unwrap_or(DeviceState::Connecting)
                );
                let st_b = format!(
                    "{:?}",
                    row_b
                        .and_then(|entry| entry.state)
                        .unwrap_or(DeviceState::Connecting)
                );
                cmp_str_ci(&st_a, &st_b, SortDir::Asc)
            }
            key if *key == COL_TYPE => cmp_str_ci(
                dev_a.as_ref().map_or("", |dev| dev.model.as_str()),
                dev_b.as_ref().map_or("", |dev| dev.model.as_str()),
                SortDir::Asc,
            ),
            key if *key == COL_CONNECTION => {
                let conn_a =
                    dev_a.map_or_else(String::new, |dev| format!("{:?}", dev.connection_type));
                let conn_b =
                    dev_b.map_or_else(String::new, |dev| format!("{:?}", dev.connection_type));
                cmp_str_ci(&conn_a, &conn_b, SortDir::Asc)
            }
            _ => std::cmp::Ordering::Equal,
        };
        ord.then_with(|| lhs.cmp(rhs))
    });
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;
    use luracs_clients::link::MockLink;
    use luracs_clients::{
        ConnectedDriver, ConnectionType, DeviceAddress, DeviceDriver, DeviceError, DeviceInfo,
        PollConfig, register_driver,
    };

    use super::*;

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

        async fn read_spectrum(
            &self,
        ) -> Result<luracs_clients::WrappedSpectrumPackage, DeviceError> {
            Ok(luracs_clients::WrappedSpectrumPackage::default())
        }

        async fn read_status(&self) -> Result<WrappedStatusPackage, DeviceError> {
            Ok(WrappedStatusPackage::default())
        }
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

    #[test]
    fn detectors_tab_empty_populated_status_and_menu_actions() {
        register_det_tab_driver();
        let run_mgr = RunManager::new(8, PollConfig::default()).unwrap();
        let tab = DetectorsTab::default();

        // 1. Empty state
        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .build_ui_state(
                |ui, (tab_state, mgr): &mut (DetectorsTab, RunManager)| {
                    tab_state.render(ui, mgr);
                },
                (tab, run_mgr),
            );
        harness.run();
        assert!(harness.query_by_label("No detectors connected.").is_some());

        // 2. Add device and update status
        let dev_name = add_dummy_device(&mut harness.state_mut().1);
        populate_device_status(&mut harness.state_mut().0, &dev_name);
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
        assert_queued_device_actions(&queued, &dev_name);

        harness.state_mut().0.on_device_removed(&dev_name);
        assert!(harness.state().0.rows.is_empty());
    }

    fn add_dummy_device(run_mgr: &mut RunManager) -> String {
        let jh = run_mgr.add_device(
            DeviceAddress::Other("det_1".into()),
            luracs_clients::DeviceKind::Custom("DetTabDummy".into()),
            ConnectionType::Network,
        );
        run_mgr.runtime_handle().block_on(jh).unwrap();
        run_mgr.list_devices().into_iter().next().unwrap()
    }

    fn assert_queued_device_actions(queued: &[luracs_egui_kit::GuiAction], dev_name: &str) {
        let cmds: Vec<&AppCommand> = queued
            .iter()
            .filter_map(|action| match action {
                luracs_egui_kit::GuiAction::Command(cmd) => Some(cmd.as_ref()),
                luracs_egui_kit::GuiAction::SetSelection(_)
                | luracs_egui_kit::GuiAction::OpenSpectrumEdit(_)
                | luracs_egui_kit::GuiAction::OpenDataLibrary(_)
                | luracs_egui_kit::GuiAction::OpenUsbConnect
                | luracs_egui_kit::GuiAction::OpenDetectorSettings(_)
                | luracs_egui_kit::GuiAction::SelectSpectrogram(_)
                | luracs_egui_kit::GuiAction::FocusOrOpenPanel(_)
                | luracs_egui_kit::GuiAction::OpenImportDialog
                | luracs_egui_kit::GuiAction::OpenImportBackgroundDialog(_)
                | luracs_egui_kit::GuiAction::EditRoi { .. }
                | luracs_egui_kit::GuiAction::Spectrogram(_)
                | luracs_egui_kit::GuiAction::Connection(_)
                | luracs_egui_kit::GuiAction::SettingsApplied(_)
                | luracs_egui_kit::GuiAction::ResetBuiltInLayouts
                | luracs_egui_kit::GuiAction::ExportLayouts(_)
                | luracs_egui_kit::GuiAction::ImportLayouts(_)
                | luracs_egui_kit::GuiAction::AutoSetIsotopicEmissions => None,
            })
            .collect();
        assert_eq!(cmds.len(), 4);
        assert!(matches!(
            cmds.first(),
            Some(AppCommand::SendDeviceCommand { name, command: DeviceCommand::ResetSpectrum })
                if name == dev_name
        ));
        assert!(matches!(
            cmds.get(1),
            Some(AppCommand::SendDeviceCommand { name, command: DeviceCommand::StartAcquisition })
                if name == dev_name
        ));
        assert!(matches!(
            cmds.get(2),
            Some(AppCommand::SendDeviceCommand { name, command: DeviceCommand::StopAcquisition })
                if name == dev_name
        ));
        assert!(matches!(
            cmds.get(3),
            Some(AppCommand::DisconnectDevice { name, remove_spectrum: false })
                if name == dev_name
        ));
    }

    fn populate_device_status(tab: &mut DetectorsTab, dev_name: &str) {
        tab.on_device_wrapped(dev_name);
        tab.on_state_updated(dev_name, DeviceState::Connecting);
        tab.on_device_connected(dev_name);
        tab.on_status_updated(
            dev_name,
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

    fn register_det_tab_driver() {
        register_driver("DetTabDummy", |addr, conn| {
            let name = match addr {
                DeviceAddress::Other(label) => label,
                DeviceAddress::Usb { .. }
                | DeviceAddress::Ble { .. }
                | DeviceAddress::Network { .. }
                | DeviceAddress::Serial { .. } => "DetTabDummy".into(),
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
    }
}
