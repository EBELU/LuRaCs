//! Top-level desktop menu bar (`File`, `View`, `Detector`, `Devices`, `Gamma Tools`,
//! `Tools`, `Options`, `Help`), modelled with [`craft_menu::MenuBar`].
//!
//! Static menu items emit canonical [`CommandRegistry`] IDs via
//! [`MenuAction::Command`], gated by [`AvailabilityContext`] via
//! [`craft_menu::apply_state`] and annotated with active keymap shortcuts via
//! [`craft_menu::apply_keymap`]; dynamic history entries emit
//! [`MenuAction::OpenRecentFile`] and [`MenuAction::RetryBluetooth`].

use craft_keymap::CommandRef;
use craft_menu::{
    Item, ItemKind, ItemRole, ItemState, Menu, MenuBar, MenuRole, Node, apply_keymap, apply_state,
};
use craft_ui_contract::contract::Tracked;
use eframe::egui;
use luracs_core::command_registry::{AvailabilityContext, CommandRegistry};

const RECENT_FILE_CMD: &str = "file.recent.open";
const RETRY_BLE_CMD: &str = "devices.ble.retry";

/// Action emitted by the top menu bar.
///
/// Every static menu item emits its canonical [`CommandRegistry`] ID directly;
/// only dynamic history entries (`Recent Files`, `Retry Last Connection`) carry
/// runtime payloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuAction {
    /// Static command ID from [`CommandRegistry`].
    Command(&'static str),
    /// Imports a recently opened file path.
    OpenRecentFile(std::path::PathBuf),
    /// Retries connecting to a recently paired Bluetooth detector by name.
    RetryBluetooth(String),
}

/// Read-only UI snapshot consumed when rendering the top menu bar.
#[derive(Debug, Clone, Default)]
pub struct MenuBarViewState {
    /// Whether map view currently tracks live GPS coordinates.
    pub track_current_location: bool,
    /// Whether the Real-Time Values plot overlays running average lines.
    pub view_realtime_avg_line: bool,
    /// Whether the Spectrogram ROIs table uses compact row layout.
    pub view_spectrogram_rois_compact: bool,
    /// Whether spectrum cursor mode shows matched nuclide emission lines.
    pub show_cursor_emissions: bool,
    /// Whether spectrum plots draw ROI text labels.
    pub show_roi_labels: bool,
    /// Recently connected Bluetooth detector names for `Retry Last Connection`.
    pub recent_connections: Vec<String>,
    /// Whether locked SI Mode is active.
    pub si_mode: bool,
    /// Whether spectra are displayed in tabbed mode (`true`) or combined mode (`false`).
    pub tabbed_spectrum_view: bool,
    /// Recently opened file paths for `File -> Recent Files`.
    pub recent_files: Vec<std::path::PathBuf>,
    /// Live availability flags enabling or disabling commands with hover reasons.
    pub availability: AvailabilityContext,
    /// Active keymap used to display shortcut hints beside menu items.
    pub keymap: luracs_core::Keymap,
}

/// Async file-dialog slot owned by `Gui` for menu bar import/export operations.
#[derive(Default)]
pub struct MenuFileDialog {
    /// Pending background OS file dialog receiver.
    pub slot: crate::gui::PendingFileSlot<MenuFileResult>,
}

/// Completed result from an asynchronous menu bar OS file dialog.
pub enum MenuFileResult {
    /// Destination `.zip` path for exporting the data library (`None` if cancelled).
    ExportLibrary(Option<std::path::PathBuf>),
    /// Source `.zip` path for importing a data library (`None` if cancelled).
    ImportLibrary(Option<std::path::PathBuf>),
    /// Selected third-party driver files to install (`None` if cancelled).
    ImportDrivers(Option<Vec<std::path::PathBuf>>),
    /// Selected spectrum, spectrogram, ROI, or instrument files to import (`None` if cancelled).
    ImportFiles(Option<Vec<std::path::PathBuf>>),
    /// Selected ROI XML file to import into the spectrogram (`None` if cancelled).
    ImportSpectrogramRois(Option<std::path::PathBuf>),
}

fn command_item(
    command_id: &'static str,
    label_override: Option<&str>,
    state: &MenuBarViewState,
) -> Item {
    let spec = CommandRegistry::find(command_id);
    let label = label_override.unwrap_or_else(|| spec.map_or(command_id, |s| s.label));
    let mut item = Item::new(command_id, label);
    if let Some(reason) = spec.and_then(|s| CommandRegistry::disabled_reason(s, &state.availability))
    {
        item = item.disabled_reason(reason);
    }
    item
}

fn build_file_menu(state: &MenuBarViewState) -> Menu {
    let recent_children: Vec<Node> = if state.recent_files.is_empty() {
        vec![Node::Heading("No recent files".to_owned())]
    } else {
        let mut nodes: Vec<Node> = state
            .recent_files
            .iter()
            .enumerate()
            .map(|(idx, path)| {
                let label = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map_or_else(|| path.display().to_string(), str::to_string);
                Item::new(
                    CommandRef::with_params(RECENT_FILE_CMD, serde_json::json!({ "index": idx })),
                    label,
                )
                .tooltip(path.display().to_string())
                .into()
            })
            .collect();
        nodes.push(Node::Separator);
        nodes.push(command_item("file.recent.clear", Some("Clear Recent"), state).into());
        nodes
    };

    Menu::new(
        "File",
        vec![
            command_item("file.import", None, state).into(),
            Node::submenu("Recent Files", recent_children),
            Node::Separator,
            command_item("file.data_library.open", None, state).into(),
            command_item("file.data_library.export", None, state).into(),
            command_item("file.data_library.import", None, state).into(),
            command_item("file.location.show", Some("File Location"), state).into(),
            Node::Separator,
            command_item("file.drivers.import", None, state).into(),
            command_item("file.drivers.open", None, state).into(),
            Node::Separator,
            command_item("file.exit", None, state)
                .role(ItemRole::Quit)
                .into(),
        ],
    )
    .role(MenuRole::File)
}

fn build_view_menu(state: &MenuBarViewState) -> Menu {
    Menu::new(
        "View",
        vec![
            Node::submenu(
                "Map",
                vec![
                    command_item(
                        "view.map.track_location",
                        Some("Track Current Location"),
                        state,
                    )
                    .check(state.track_current_location)
                    .into(),
                    command_item(
                        "view.map.move_current",
                        Some("Move to Current Location"),
                        state,
                    )
                    .into(),
                    command_item("view.map.move_start", Some("Move to Track Start"), state).into(),
                    command_item("view.map.move_end", Some("Move to Track End"), state).into(),
                ],
            ),
            Node::submenu(
                "Real Time Data",
                vec![
                    command_item("view.real_time.mark_average", Some("Mark Average"), state)
                        .check(state.view_realtime_avg_line)
                        .into(),
                ],
            ),
            Node::submenu(
                "Spectrogram ROIs",
                vec![
                    command_item(
                        "view.spectrogram_rois.compact",
                        Some("Compact View"),
                        state,
                    )
                    .check(state.view_spectrogram_rois_compact)
                    .into(),
                ],
            ),
            Node::submenu(
                "Spectrum",
                vec![
                    command_item(
                        "view.spectrum.cursor_emissions",
                        Some("Show Cursor Emissions"),
                        state,
                    )
                    .check(state.show_cursor_emissions)
                    .into(),
                    command_item("view.spectrum.roi_labels", Some("Show ROI Labels"), state)
                        .check(state.show_roi_labels)
                        .into(),
                ],
            ),
        ],
    )
    .role(MenuRole::View)
}

fn build_detector_menu(state: &MenuBarViewState) -> Menu {
    Menu::new(
        "Detector",
        [
            "detector.acquisition.start",
            "detector.acquisition.stop",
            "detector.reset_all",
            "detector.disconnect_all",
        ]
        .into_iter()
        .map(|id| command_item(id, None, state).into())
        .collect(),
    )
}

fn build_devices_menu(state: &MenuBarViewState) -> Menu {
    let retry_children: Vec<Node> = if state.recent_connections.is_empty() {
        vec![Node::Heading("(no previous connections)".to_owned())]
    } else {
        state
            .recent_connections
            .iter()
            .map(|name| {
                Item::new(
                    CommandRef::with_params(RETRY_BLE_CMD, serde_json::json!({ "name": name })),
                    name.clone(),
                )
                .into()
            })
            .collect()
    };

    Menu::new(
        "Devices",
        vec![
            command_item("devices.ble.open", None, state).into(),
            Node::submenu("Retry Last Connection", retry_children),
            command_item("devices.usb.open", None, state).into(),
            command_item("devices.network.open", None, state).into(),
            command_item("devices.serial_gps.open", None, state).into(),
        ],
    )
}

fn build_gamma_tools_menu(state: &MenuBarViewState) -> Menu {
    Menu::new(
        "Gamma Tools",
        [
            "gamma.calibration.open",
            "gamma.deconvolution.open",
            "gamma.efficiency.open",
            "gamma.peak_features.open",
            "gamma.resolution.open",
        ]
        .into_iter()
        .map(|id| command_item(id, None, state).into())
        .collect(),
    )
}

fn build_tools_menu(state: &MenuBarViewState) -> Menu {
    Menu::new(
        "Tools",
        vec![command_item("tools.calc_roi.add", None, state).into()],
    )
}

fn build_options_menu(state: &MenuBarViewState) -> Menu {
    Menu::new(
        "Options",
        vec![
            command_item("options.settings.open", None, state)
                .role(ItemRole::Settings)
                .into(),
            Node::Separator,
            command_item("options.si_mode.toggle", Some("Toggle Si-Mode"), state)
                .check(state.si_mode)
                .into(),
            Node::Separator,
            command_item("view.spectrum.combined", None, state)
                .radio(!state.tabbed_spectrum_view)
                .into(),
            command_item("view.spectrum.tabbed", None, state)
                .radio(state.tabbed_spectrum_view)
                .into(),
        ],
    )
}

fn build_help_menu(state: &MenuBarViewState) -> Menu {
    Menu::new(
        "Help",
        vec![
            command_item("help.documentation.open", None, state).into(),
            command_item("help.bibliography.open", None, state).into(),
            command_item("help.about.show", Some("About"), state)
                .role(ItemRole::About)
                .into(),
        ],
    )
    .role(MenuRole::Help)
}

/// Builds the canonical [`craft_menu::MenuBar`] tree for `LuRaCs`, applying active
/// keymap shortcuts via [`craft_menu::apply_keymap`] and live availability/checked
/// state via [`craft_menu::apply_state`].
#[must_use]
pub fn build_craft_menu_bar(state: &MenuBarViewState) -> MenuBar {
    let mut bar = Tracked::new(MenuBar::new(vec![
        build_file_menu(state),
        build_view_menu(state),
        build_detector_menu(state),
        build_devices_menu(state),
        build_gamma_tools_menu(state),
        build_tools_menu(state),
        build_options_menu(state),
        build_help_menu(state),
    ]));

    apply_keymap(&mut bar, state.keymap.as_craft());
    apply_state(&mut bar, |cmd| {
        if cmd.id == RECENT_FILE_CMD || cmd.id == RETRY_BLE_CMD {
            return ItemState::default().enabled(true);
        }
        let enabled = CommandRegistry::find(&cmd.id)
            .is_none_or(|spec| CommandRegistry::is_enabled(spec, &state.availability));
        let checked = match cmd.id.as_str() {
            "view.map.track_location" => Some(state.track_current_location),
            "view.real_time.mark_average" => Some(state.view_realtime_avg_line),
            "view.spectrogram_rois.compact" => Some(state.view_spectrogram_rois_compact),
            "view.spectrum.cursor_emissions" => Some(state.show_cursor_emissions),
            "view.spectrum.roi_labels" => Some(state.show_roi_labels),
            "options.si_mode.toggle" => Some(state.si_mode),
            "view.spectrum.combined" => Some(!state.tabbed_spectrum_view),
            "view.spectrum.tabbed" => Some(state.tabbed_spectrum_view),
            _ => None,
        };
        ItemState::default().enabled(enabled).checked(checked)
    });

    bar.into_inner()
}

fn action_for_item(item: &Item, state: &MenuBarViewState) -> Option<MenuAction> {
    match item.command.id.as_str() {
        RECENT_FILE_CMD => {
            let idx = item.command.params.get("index")?.as_u64()? as usize;
            state
                .recent_files
                .get(idx)
                .cloned()
                .map(MenuAction::OpenRecentFile)
        }
        RETRY_BLE_CMD => {
            let name = item.command.params.get("name")?.as_str()?.to_owned();
            Some(MenuAction::RetryBluetooth(name))
        }
        id => CommandRegistry::find(id).map(|spec| MenuAction::Command(spec.id)),
    }
}

fn render_node(
    ui: &mut egui::Ui,
    node: &Node,
    state: &MenuBarViewState,
    platform: craft_keymap::Platform,
    cmds: &mut Vec<MenuAction>,
) {
    match node {
        Node::Separator => menu_divider(ui),
        Node::Heading(text) => {
            ui.label(text);
        }
        Node::Submenu {
            label, children, ..
        } => {
            ui.menu_button(label, |ui| {
                for child in children {
                    render_node(ui, child, state, platform, cmds);
                }
            });
        }
        Node::Item(item) => {
            let shortcut = item.shortcut.map(|c| c.display(platform));
            let activated = match item.kind {
                ItemKind::Plain => {
                    let mut button = egui::Button::new(&item.label);
                    if let Some(sc) = shortcut {
                        button = button.shortcut_text(sc);
                    }
                    let mut resp = ui.add_enabled(item.enabled, button);
                    if let Some(tip) = &item.tooltip {
                        resp = resp.on_hover_text(tip);
                    }
                    if let Some(reason) = &item.disabled_reason {
                        resp = resp.on_disabled_hover_text(reason);
                    }
                    resp.clicked()
                }
                ItemKind::Check(_) | ItemKind::Mixed => {
                    let mut value = matches!(item.kind, ItemKind::Check(true) | ItemKind::Mixed);
                    let display_label = shortcut.map_or_else(
                        || item.label.clone(),
                        |sc| format!("{} ({sc})", item.label),
                    );
                    let mut resp = ui.add_enabled(
                        item.enabled,
                        egui::Checkbox::new(&mut value, display_label),
                    );
                    if let Some(reason) = &item.disabled_reason {
                        resp = resp.on_disabled_hover_text(reason);
                    }
                    resp.changed()
                }
                ItemKind::Radio(selected) => {
                    let display_label = shortcut.map_or_else(
                        || item.label.clone(),
                        |sc| format!("{} ({sc})", item.label),
                    );
                    let mut resp = ui.add_enabled(
                        item.enabled,
                        egui::RadioButton::new(selected, display_label),
                    );
                    if let Some(reason) = &item.disabled_reason {
                        resp = resp.on_disabled_hover_text(reason);
                    }
                    resp.clicked() && !selected
                }
                _ => false,
            };
            if activated && let Some(action) = action_for_item(item, state) {
                cmds.push(action);
            }
        }
        _ => {}
    }
}

fn render_menu(
    ui: &mut egui::Ui,
    menu: &Menu,
    state: &MenuBarViewState,
    platform: craft_keymap::Platform,
    cmds: &mut Vec<MenuAction>,
) {
    ui.menu_button(&menu.title, |ui| {
        for node in &menu.children {
            render_node(ui, node, state, platform, cmds);
        }
    });
}

/// Draws all 8 `LuRaCs` menu groups (`File`, `View`, `Detector`, `Devices`,
/// `Gamma Tools`, `Tools`, `Options`, `Help`) directly into the current menu bar.
pub fn draw_menu_items(ui: &mut egui::Ui, state: &MenuBarViewState) -> Vec<MenuAction> {
    let platform = craft_keymap::egui::platform(ui.ctx());
    let bar = build_craft_menu_bar(state);
    let mut cmds = Vec::new();
    for menu in &bar.menus {
        render_menu(ui, menu, state, platform, &mut cmds);
    }
    cmds
}

/// Draws a compact menu bar for very narrow large-font viewports: keeps `File`,
/// `View`, `Options`, and `Help` directly visible while folding `Detector`,
/// `Devices`, `Gamma Tools`, and `Tools` into an overflow `...` menu.
pub fn draw_menu_items_compact(ui: &mut egui::Ui, state: &MenuBarViewState) -> Vec<MenuAction> {
    let platform = craft_keymap::egui::platform(ui.ctx());
    let bar = build_craft_menu_bar(state);
    let mut cmds = Vec::new();
    let overflow_titles = ["Detector", "Devices", "Gamma Tools", "Tools"];
    let mut overflow_rendered = false;

    for menu in &bar.menus {
        if overflow_titles.contains(&menu.title.as_str()) {
            if !overflow_rendered {
                overflow_rendered = true;
                ui.menu_button("...", |ui| {
                    for folded in bar
                        .menus
                        .iter()
                        .filter(|m| overflow_titles.contains(&m.title.as_str()))
                    {
                        render_menu(ui, folded, state, platform, &mut cmds);
                    }
                });
            }
        } else {
            render_menu(ui, menu, state, platform, &mut cmds);
        }
    }
    cmds
}

/// Draws a standalone `egui::MenuBar` containing all 8 `LuRaCs` menu groups.
pub fn draw_menus(ui: &mut egui::Ui, state: &MenuBarViewState) -> Vec<MenuAction> {
    let mut cmds = Vec::new();
    egui::MenuBar::new().ui(ui, |ui| {
        cmds.extend(draw_menu_items(ui, state));
    });
    cmds
}

fn menu_divider(ui: &mut egui::Ui) {
    ui.add_space(2.0);
    crate::gui::widgets::Divider::horizontal().show(ui);
    ui.add_space(2.0);
}

impl MenuFileDialog {
    /// Creates an idle [`MenuFileDialog`] with no active file picker.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            slot: crate::gui::PendingFileSlot::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;

    #[test]
    fn test_craft_menu_bar_model_and_help_entries() {
        let state = MenuBarViewState {
            availability: AvailabilityContext {
                has_spectrum: true,
                has_detector: true,
                si_mode: false,
            },
            ..Default::default()
        };
        let bar = build_craft_menu_bar(&state);
        assert_eq!(bar.menus.len(), 8);
        let entries = bar.help_entries(
            craft_menu::Target::current(),
            &craft_menu::LayoutOptions::new("LuRaCs"),
        );
        assert!(
            entries.iter().any(|e| e.command().id == "file.import"),
            "craft_menu help_entries must include File -> Import"
        );
        assert!(
            entries
                .iter()
                .any(|e| e.command().id == "gamma.calibration.open"),
            "craft_menu help_entries must include Gamma Tools -> Calibration"
        );
    }

    #[test]
    fn test_kittest_menu_bar_all_menus_and_commands() {
        struct State {
            ui_state: MenuBarViewState,
            cmds: Vec<MenuAction>,
        }
        let mut harness = Harness::builder().with_context_setup(crate::app::install_craft_runtime)
            .with_size(egui::vec2(900.0, 400.0))
            .build_ui_state(
                |ui, st: &mut State| {
                    let c = draw_menus(ui, &st.ui_state);
                    st.cmds.extend(c);
                },
                State {
                    ui_state: MenuBarViewState {
                        recent_connections: vec!["RadiaCode-102".into()],
                        availability: AvailabilityContext {
                            has_spectrum: true,
                            has_detector: true,
                            si_mode: false,
                        },
                        ..Default::default()
                    },
                    cmds: Vec::new(),
                },
            );
        harness.run();

        // File -> Data Library & About in Help
        harness.get_by_label("File").click();
        harness.run();
        harness.get_by_label("Data Library").click();
        harness.run();
        assert_eq!(
            harness.state().cmds.last(),
            Some(&MenuAction::Command("file.data_library.open"))
        );

        // Detector -> Start Acquisition
        harness.get_by_label("Detector").click();
        harness.run();
        harness.get_by_label("Start Acquisition").click();
        harness.run();
        assert_eq!(
            harness.state().cmds.last(),
            Some(&MenuAction::Command("detector.acquisition.start"))
        );

        // Devices -> Connect USB
        harness.get_by_label("Devices").click();
        harness.run();
        harness.get_by_label("Connect USB").click();
        harness.run();
        assert_eq!(
            harness.state().cmds.last(),
            Some(&MenuAction::Command("devices.usb.open"))
        );

        // Gamma Tools -> Calibration
        harness.get_by_label("Gamma Tools").click();
        harness.run();
        harness.get_by_label("Calibration").click();
        harness.run();
        assert_eq!(
            harness.state().cmds.last(),
            Some(&MenuAction::Command("gamma.calibration.open"))
        );

        // Tools -> Add Calc ROI
        harness.get_by_label("Tools").click();
        harness.run();
        harness.get_by_label("Add Calc ROI").click();
        harness.run();
        assert_eq!(
            harness.state().cmds.last(),
            Some(&MenuAction::Command("tools.calc_roi.add"))
        );

        // Options -> Toggle Si-Mode & Tabbed Spectrum View
        harness.get_by_label("Options").click();
        harness.run();
        harness.get_by_label("Toggle Si-Mode").click();
        harness.run();
        assert_eq!(
            harness.state().cmds.last(),
            Some(&MenuAction::Command("options.si_mode.toggle"))
        );
        if harness.query_by_label("Tabbed Spectrum View").is_none() {
            harness.get_by_label("Options").click();
            harness.run();
        }
        harness.get_by_label("Tabbed Spectrum View").click();
        harness.run();
        assert_eq!(
            harness.state().cmds.last(),
            Some(&MenuAction::Command("view.spectrum.tabbed"))
        );

        // View -> Real Time Data -> Mark Average emits canonical CommandRegistry ID
        harness.get_by_label("View").click();
        harness.run();
        harness.get_by_label("Real Time Data").hover();
        harness.run();
        harness.get_by_label("Mark Average").click();
        harness.run();
        assert_eq!(
            harness.state().cmds.last(),
            Some(&MenuAction::Command("view.real_time.mark_average"))
        );

        // Help -> About
        harness.get_by_label("Help").click();
        harness.run();
        harness.get_by_label("About").click();
        harness.run();
        assert_eq!(
            harness.state().cmds.last(),
            Some(&MenuAction::Command("help.about.show"))
        );
    }
}
