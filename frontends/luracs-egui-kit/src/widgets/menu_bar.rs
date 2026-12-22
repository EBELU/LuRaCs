//! Top-level desktop menu bar (`File`, `View`, `Detector`, `Devices`, `Gamma Tools`,
//! `Tools`, `Options`, `Help`), modelled and rendered directly with [`craft_menu`].
//!
//! Static menu items emit canonical [`CommandRegistry`] IDs via
//! [`MenuAction::Command`], gated by [`AvailabilityContext`] via
//! [`craft_menu::apply_state`] and annotated with active keymap shortcuts via
//! [`craft_menu::apply_keymap`]; dynamic history entries emit
//! [`MenuAction::OpenRecentFile`] and [`MenuAction::RetryBluetooth`].

use craft_keymap::CommandRef;
use craft_menu::{
    Item, ItemRole, ItemState, Menu, MenuBar, MenuBarUi, MenuRole, Node, apply_keymap, apply_state,
};
use craft_ui_contract::contract::{ShowContainer as _, Tracked};
use craft_ui_contract::runtime::commands::FireSource;
use craft_ui_contract::runtime::frame;
use craft_ui_widgets::layout_components::Stack;
use eframe::egui;
use luracs_core::command_registry::{AvailabilityContext, CommandRegistry};

const RECENT_FILE_CMD: &str = "file.recent.open";
const RETRY_BLE_CMD: &str = "devices.ble.retry";
const NORM_ROI_CMD: &str = "view.spectrum.norm_roi";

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
    /// Sets or clears ROI-peak normalization (`Photofraction`) on the active spectrum plot.
    SetNormRoi(Option<String>),
}

/// Spectrum overlay visibility flags for [`MenuBarViewState`].
#[derive(Debug, Clone, Copy, Default)]
pub struct MenuBarSpectrumFlags {
    /// Whether spectrum cursor mode shows matched nuclide emission lines.
    pub show_cursor_emissions: bool,
    /// Whether spectrum plots draw ROI text labels.
    pub show_roi_labels: bool,
    /// Whether spectrum plots draw a shaded per-channel Poisson uncertainty band.
    pub show_uncertainty_band: bool,
}

/// View-mode toggle flags for [`MenuBarViewState`].
#[derive(Debug, Clone, Copy, Default)]
pub struct MenuBarViewFlags {
    /// Whether spectra are displayed in tabbed mode (`true`) or combined mode (`false`).
    pub tabbed_spectrum_view: bool,
    /// Whether the Real-Time Values plot overlays running average lines.
    pub view_realtime_avg_line: bool,
    /// Whether the Spectrogram ROIs table uses compact row layout.
    pub view_spectrogram_rois_compact: bool,
}

/// Read-only UI snapshot consumed when rendering the top menu bar.
#[derive(Debug, Clone, Default)]
pub struct MenuBarViewState {
    /// Currently active ROI tag for Photofraction normalization (`None` = `"No Norm"`).
    pub active_norm_roi: Option<String>,
    /// Live availability flags enabling or disabling commands with hover reasons.
    pub availability: AvailabilityContext,
    /// Active keymap used to display shortcut hints beside menu items.
    pub keymap: luracs_core::Keymap,
    /// Available `(Option<roi_tag>, label)` options for `View -> Photofraction`.
    pub norm_roi_options: Vec<(Option<String>, String)>,
    /// Recently connected Bluetooth detector names for `Retry Last Connection`.
    pub recent_connections: Vec<String>,
    /// Recently opened file paths for `File -> Recent Files`.
    pub recent_files: Vec<std::path::PathBuf>,
    /// Whether the Inspector dock panel is currently open.
    pub show_inspector: bool,
    /// Whether locked SI Mode is active.
    pub si_mode: bool,
    /// Spectrum overlay visibility flags (`cursor_emissions`, `roi_labels`, `uncertainty_band`).
    pub spectrum_flags: MenuBarSpectrumFlags,
    /// Whether map view currently tracks live GPS coordinates.
    pub track_current_location: bool,
    /// Plot and table view-mode toggle flags (`tabbed_spectrum_view`, `view_realtime_avg_line`, `view_spectrogram_rois_compact`).
    pub view_flags: MenuBarViewFlags,
}

/// Async file-dialog slot owned by `Gui` for menu bar import/export operations.
#[derive(Debug, Default)]
pub struct MenuFileDialog {
    /// Pending background OS file dialog receiver.
    pub slot: crate::widgets::PendingFileSlot<MenuFileResult>,
}

/// Completed result from an asynchronous menu bar OS file dialog.
#[derive(Debug)]
pub enum MenuFileResult {
    /// Destination `.zip` path for exporting the data library (`None` if cancelled).
    ExportLibrary(Option<std::path::PathBuf>),
    /// Selected background spectrum file to attach to `target_name` (`None` if cancelled).
    ImportBackgroundFile {
        /// Selected file path, or `None` if cancelled.
        path: Option<std::path::PathBuf>,
        /// Target spectrum name receiving the background.
        target_name: String,
    },
    /// Selected third-party driver files to install (`None` if cancelled).
    ImportDrivers(Option<Vec<std::path::PathBuf>>),
    /// Selected spectrum, spectrogram, ROI, or instrument files to import (`None` if cancelled).
    ImportFiles(Option<Vec<std::path::PathBuf>>),
    /// Source `.zip` path for importing a data library (`None` if cancelled).
    ImportLibrary(Option<std::path::PathBuf>),
    /// Selected ROI XML file to import into the spectrogram (`None` if cancelled).
    ImportSpectrogramRois(Option<std::path::PathBuf>),
}

impl MenuFileDialog {
    /// Creates an idle [`MenuFileDialog`] with no active file picker.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            slot: crate::widgets::PendingFileSlot::new(),
        }
    }
}

/// Builds the canonical [`craft_menu::MenuBar`] tree for `LuRaCs`, applying active
/// keymap shortcuts via [`craft_menu::apply_keymap`] and live availability/checked
/// state via [`craft_menu::apply_state`].
#[must_use]
pub fn build_craft_menu_bar(state: &MenuBarViewState) -> MenuBar {
    build_tracked_menu_bar(state).into_inner()
}

/// Draws all 8 `LuRaCs` menu groups (`File`, `View`, `Detector`, `Devices`,
/// `Gamma Tools`, `Tools`, `Options`, `Help`) directly through
/// [`craft_menu::MenuBarUi`], folding overflowing titles into `…` automatically.
pub fn draw_menu_items(ui: &mut egui::Ui, state: &MenuBarViewState) -> Vec<MenuAction> {
    let bar = cached_tracked_menu_bar(ui, state);
    let keyboard_enabled = ui.is_enabled();
    if let Ok(bar_guard) = bar.lock() {
        Stack::new().fill_width().show(ui, |ui, _| {
            MenuBarUi::new(&bar_guard)
                .keyboard(keyboard_enabled)
                .icons(false)
                .show(ui);
        });
    }
    frame::take_output(ui.ctx())
        .fired
        .into_iter()
        .filter(|fired| fired.source == FireSource::Menu)
        .filter_map(|fired| action_for_command(&fired.command, state))
        .collect()
}

/// Draws the standalone `craft-menu` bar containing all 8 `LuRaCs` menu groups.
pub fn draw_menus(ui: &mut egui::Ui, state: &MenuBarViewState) -> Vec<MenuAction> {
    draw_menu_items(ui, state)
}

fn action_for_command(command: &CommandRef, state: &MenuBarViewState) -> Option<MenuAction> {
    match command.id.as_str() {
        RECENT_FILE_CMD => {
            let idx = usize::try_from(command.params.get("index")?.as_u64()?).ok()?;
            state
                .recent_files
                .get(idx)
                .cloned()
                .map(MenuAction::OpenRecentFile)
        }
        RETRY_BLE_CMD => {
            let name = command.params.get("name")?.as_str()?.to_owned();
            Some(MenuAction::RetryBluetooth(name))
        }
        NORM_ROI_CMD => {
            let tag = command
                .params
                .get("tag")
                .and_then(|val| val.as_str())
                .map(str::to_owned);
            Some(MenuAction::SetNormRoi(tag))
        }
        id => CommandRegistry::find(id).map(|spec| MenuAction::Command(spec.id)),
    }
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
            command_item("devices.serial.open", None, state).into(),
            command_item("devices.serial_gps.open", None, state).into(),
        ],
    )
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
                    .and_then(|name| name.to_str())
                    .map_or_else(|| path.display().to_string(), str::to_owned);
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

fn build_gamma_tools_menu(state: &MenuBarViewState) -> Menu {
    Menu::new(
        "Gamma Tools",
        [
            "gamma.calibration.open",
            "gamma.deconvolution.open",
            "gamma.efficiency.open",
            "gamma.peak_features.open",
            "gamma.resolution.open",
            "gamma.snip.open",
        ]
        .into_iter()
        .map(|id| command_item(id, None, state).into())
        .collect(),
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
                .radio(!state.view_flags.tabbed_spectrum_view)
                .into(),
            command_item("view.spectrum.tabbed", None, state)
                .radio(state.view_flags.tabbed_spectrum_view)
                .into(),
        ],
    )
}

fn build_photofraction_submenu(state: &MenuBarViewState) -> Node {
    let items = if state.norm_roi_options.is_empty() {
        vec![
            Item::new(
                CommandRef::with_params(
                    NORM_ROI_CMD,
                    serde_json::json!({ "tag": serde_json::Value::Null }),
                ),
                "No Norm",
            )
            .check(state.active_norm_roi.is_none())
            .into(),
        ]
    } else {
        state
            .norm_roi_options
            .iter()
            .map(|(tag, label)| {
                Item::new(
                    CommandRef::with_params(NORM_ROI_CMD, serde_json::json!({ "tag": tag })),
                    label.clone(),
                )
                .check(state.active_norm_roi == *tag)
                .into()
            })
            .collect()
    };
    Node::submenu("Photofraction", items)
}

fn build_tools_menu(state: &MenuBarViewState) -> Menu {
    Menu::new(
        "Tools",
        vec![
            command_item("tools.spectrum_edit.open", None, state).into(),
            command_item("tools.calc_roi.add", None, state).into(),
        ],
    )
}

fn build_tracked_menu_bar(state: &MenuBarViewState) -> Tracked<MenuBar> {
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
        if cmd.id == NORM_ROI_CMD {
            let tag = cmd
                .params
                .get("tag")
                .and_then(|val| val.as_str())
                .map(str::to_owned);
            return ItemState::default()
                .enabled(true)
                .checked(Some(state.active_norm_roi == tag));
        }
        let enabled = CommandRegistry::find(&cmd.id)
            .is_none_or(|spec| CommandRegistry::is_enabled(spec, &state.availability));
        let checked = match cmd.id.as_str() {
            "view.map.track_location" => Some(state.track_current_location),
            "view.real_time.mark_average" => Some(state.view_flags.view_realtime_avg_line),
            "view.spectrogram_rois.compact" => Some(state.view_flags.view_spectrogram_rois_compact),
            "view.spectrum.cursor_emissions" => Some(state.spectrum_flags.show_cursor_emissions),
            "view.spectrum.roi_labels" => Some(state.spectrum_flags.show_roi_labels),
            "view.spectrum.uncertainty_band" => Some(state.spectrum_flags.show_uncertainty_band),
            "view.inspector.toggle" => Some(state.show_inspector),
            "options.si_mode.toggle" => Some(state.si_mode),
            "view.spectrum.combined" => Some(!state.view_flags.tabbed_spectrum_view),
            "view.spectrum.tabbed" => Some(state.view_flags.tabbed_spectrum_view),
            _ => None,
        };
        ItemState::default().enabled(enabled).checked(checked)
    });

    bar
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
                        .check(state.view_flags.view_realtime_avg_line)
                        .into(),
                ],
            ),
            Node::submenu(
                "Spectrogram ROIs",
                vec![
                    command_item("view.spectrogram_rois.compact", Some("Compact View"), state)
                        .check(state.view_flags.view_spectrogram_rois_compact)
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
                    .check(state.spectrum_flags.show_cursor_emissions)
                    .into(),
                    command_item("view.spectrum.roi_labels", Some("Show ROI Labels"), state)
                        .check(state.spectrum_flags.show_roi_labels)
                        .into(),
                    command_item(
                        "view.spectrum.uncertainty_band",
                        Some("Show Uncertainty Band"),
                        state,
                    )
                    .check(state.spectrum_flags.show_uncertainty_band)
                    .into(),
                ],
            ),
            build_photofraction_submenu(state),
            Node::Separator,
            command_item("view.inspector.toggle", Some("Show Inspector"), state)
                .check(state.show_inspector)
                .into(),
        ],
    )
    .role(MenuRole::View)
}

fn cached_tracked_menu_bar(
    ui: &egui::Ui,
    state: &MenuBarViewState,
) -> std::sync::Arc<std::sync::Mutex<Tracked<MenuBar>>> {
    let next = build_craft_menu_bar(state);
    let cache_id = ui.scope_id().with("luracs_craft_menu_bar_cache");
    let shared = ui.data_mut(|data| {
        std::sync::Arc::clone(data.get_temp_mut_or_insert_with(cache_id, || {
            std::sync::Arc::new(std::sync::Mutex::new(Tracked::new(next.clone())))
        }))
    });
    if let Ok(mut tracked) = shared.lock()
        && **tracked != next
    {
        tracked.edit(|inner| *inner = next);
    }
    shared
}

fn command_item(
    command_id: &'static str,
    label_override: Option<&str>,
    state: &MenuBarViewState,
) -> Item {
    let spec = CommandRegistry::find(command_id);
    let label = label_override.unwrap_or_else(|| spec.map_or(command_id, |entry| entry.label));
    let mut item = Item::new(command_id, label);
    if let Some(reason) =
        spec.and_then(|entry| CommandRegistry::disabled_reason(entry, &state.availability))
    {
        item = item.disabled_reason(reason);
    }
    item
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;

    use super::*;

    struct MenuHarnessState {
        cmds: Vec<MenuAction>,
        ui_state: MenuBarViewState,
    }

    fn click_path_and_assert(
        harness: &mut Harness<'_, MenuHarnessState>,
        labels: &[&str],
        expected: &MenuAction,
    ) {
        for label in labels {
            harness.get_by_label(label).click();
            harness.run_steps(2);
        }
        assert_eq!(harness.state().cmds.last(), Some(expected));
    }

    fn fills_in(shapes: &[egui::epaint::ClippedShape], row: egui::Rect) -> Vec<egui::Color32> {
        fn collect(shape: &egui::Shape, row: egui::Rect, out: &mut Vec<egui::Color32>) {
            if let egui::Shape::Rect(rect) = shape {
                if rect.fill.a() > 0
                    && row.expand(1.0).contains_rect(rect.rect)
                    && rect.rect.height() > row.height() * 0.5
                    && rect.rect.width() > row.width() * 0.5
                {
                    out.push(rect.fill);
                }
            } else if let egui::Shape::Vec(inner) = shape {
                for item in inner {
                    collect(item, row, out);
                }
            }
        }
        let mut out = Vec::new();
        for clipped in shapes {
            collect(&clipped.shape, row, &mut out);
        }
        out
    }

    #[test]
    fn craft_menu_bar_model_and_help_entries() {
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
            entries
                .iter()
                .any(|entry| entry.command().id == "file.import"),
            "craft_menu help_entries must include File -> Import"
        );
        assert!(
            entries
                .iter()
                .any(|entry| entry.command().id == "gamma.calibration.open"),
            "craft_menu help_entries must include Gamma Tools -> Calibration"
        );
    }

    #[test]
    fn kittest_menu_bar_all_menus_and_commands() {
        let mut harness = Harness::builder()
            .with_context_setup(crate::install_craft_runtime)
            .with_size(egui::vec2(900.0, 400.0))
            .build_ui_state(
                |ui, state: &mut MenuHarnessState| {
                    let actions = draw_menus(ui, &state.ui_state);
                    state.cmds.extend(actions);
                },
                MenuHarnessState {
                    cmds: Vec::new(),
                    ui_state: MenuBarViewState {
                        recent_connections: vec!["RadiaCode-102".into()],
                        availability: AvailabilityContext {
                            has_spectrum: true,
                            has_detector: true,
                            si_mode: false,
                        },
                        ..Default::default()
                    },
                },
            );
        harness.run();

        click_path_and_assert(
            &mut harness,
            &["File", "Data Library"],
            &MenuAction::Command("file.data_library.open"),
        );
        click_path_and_assert(
            &mut harness,
            &["Detector", "Start Acquisition"],
            &MenuAction::Command("detector.acquisition.start"),
        );
        click_path_and_assert(
            &mut harness,
            &["Devices", "Connect USB"],
            &MenuAction::Command("devices.usb.open"),
        );
        click_path_and_assert(
            &mut harness,
            &["Gamma Tools", "Calibration"],
            &MenuAction::Command("gamma.calibration.open"),
        );
        click_path_and_assert(
            &mut harness,
            &["Tools", "Add Calc ROI"],
            &MenuAction::Command("tools.calc_roi.add"),
        );
        click_path_and_assert(
            &mut harness,
            &["Options", "Toggle Si-Mode"],
            &MenuAction::Command("options.si_mode.toggle"),
        );
        if harness.query_by_label("Tabbed Spectrum View").is_none() {
            harness.get_by_label("Options").click();
            harness.run_steps(2);
        }
        click_path_and_assert(
            &mut harness,
            &["Tabbed Spectrum View"],
            &MenuAction::Command("view.spectrum.tabbed"),
        );
        click_path_and_assert(
            &mut harness,
            &["View", "Real Time Data", "Mark Average"],
            &MenuAction::Command("view.real_time.mark_average"),
        );
        click_path_and_assert(
            &mut harness,
            &["Help", "About"],
            &MenuAction::Command("help.about.show"),
        );
    }

    #[test]
    fn menu_file_dialog_and_result_construct() {
        let dialog = MenuFileDialog::new();
        assert!(!dialog.slot.is_pending());
        let results = [
            MenuFileResult::ExportLibrary(None),
            MenuFileResult::ImportBackgroundFile {
                path: None,
                target_name: "spec".to_owned(),
            },
            MenuFileResult::ImportDrivers(None),
            MenuFileResult::ImportFiles(None),
            MenuFileResult::ImportLibrary(None),
            MenuFileResult::ImportSpectrogramRois(None),
        ];
        assert_eq!(results.len(), 6);
    }

    #[test]
    fn recent_ble_submenu_paints_hover_highlight() {
        let mut harness = Harness::builder()
            .with_context_setup(|ctx| {
                crate::install_craft_runtime(ctx);
                let tm = luracs_core::theme::ThemeManager::in_memory(None);
                crate::theme_egui::apply_appearance(
                    ctx,
                    tm.current(),
                    crate::theme_egui::CraftAppearance::default(),
                    14.0,
                );
            })
            .with_size(egui::vec2(900.0, 400.0))
            .build_ui_state(
                |ui, state: &mut MenuHarnessState| {
                    let actions = draw_menus(ui, &state.ui_state);
                    state.cmds.extend(actions);
                },
                MenuHarnessState {
                    cmds: Vec::new(),
                    ui_state: MenuBarViewState {
                        recent_connections: vec![
                            "RadiaCode-103#RC-103-011143".into(),
                            "RadiaCode-110#RC-110-005340".into(),
                        ],
                        availability: AvailabilityContext {
                            has_spectrum: true,
                            has_detector: true,
                            si_mode: false,
                        },
                        ..Default::default()
                    },
                },
            );
        harness.run();

        harness.get_by_label("Devices").click();
        harness.run_steps(2);

        let usb_rect = harness.get_by_label("Connect USB").rect();
        harness.hover_at(usb_rect.center());
        harness.step();
        let usb_fills = fills_in(&harness.output().shapes, usb_rect);

        let retry_rect = harness.get_by_label("Retry Last Connection").rect();
        harness.hover_at(retry_rect.center());
        harness.run_steps(5);

        let rc103_rect = harness.get_by_label("RadiaCode-103#RC-103-011143").rect();
        let rc110_rect = harness.get_by_label("RadiaCode-110#RC-110-005340").rect();

        harness.hover_at(rc103_rect.center());
        harness.step();
        let sub_shapes = harness.output().shapes.clone();
        let rc103_fills = fills_in(&sub_shapes, rc103_rect);
        let rc110_fills = fills_in(&sub_shapes, rc110_rect);

        assert!(
            !usb_fills.is_empty(),
            "top-level menu item 'Connect USB' must paint a hover highlight"
        );
        assert!(
            !rc103_fills.is_empty(),
            "hovered recent BT item must paint a hover highlight (usb={usb_fills:?}, rc103={rc103_fills:?})"
        );
        assert!(
            rc110_fills.is_empty(),
            "unhovered sibling recent BT item must not paint a hover highlight, got fills={rc110_fills:?}"
        );

        harness.get_by_label("RadiaCode-103#RC-103-011143").click();
        harness.run_steps(2);
        assert_eq!(
            harness.state().cmds.last(),
            Some(&MenuAction::RetryBluetooth(
                "RadiaCode-103#RC-103-011143".into()
            ))
        );
    }
}
