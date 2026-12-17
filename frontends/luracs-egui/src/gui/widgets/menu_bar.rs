//! Top-level desktop menu bar (`File`, `View`, `Detector`, `Devices`, `Gamma Tools`,
//! `Tools`, `Options`, `Help`).
//!
//! Static menu items emit canonical [`CommandRegistry`] IDs via
//! [`MenuAction::Command`], gated by [`AvailabilityContext`] and annotated with
//! active keymap shortcuts; dynamic history entries emit
//! [`MenuAction::OpenRecentFile`] and [`MenuAction::RetryBluetooth`].

use eframe::egui;
use luracs_core::command_registry::{AvailabilityContext, CommandRegistry};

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
}

fn draw_detector_menu(ui: &mut egui::Ui, state: &MenuBarViewState, cmds: &mut Vec<MenuAction>) {
    ui.menu_button("Detector", |ui| {
        for id in [
            "detector.acquisition.start",
            "detector.acquisition.stop",
            "detector.reset_all",
            "detector.disconnect_all",
        ] {
            if let Some(cmd) = gated_button(ui, id, None, state) {
                cmds.push(MenuAction::Command(cmd));
            }
        }
    });
}

fn draw_devices_menu(ui: &mut egui::Ui, state: &MenuBarViewState, cmds: &mut Vec<MenuAction>) {
    ui.menu_button("Devices", |ui| {
        if let Some(id) = gated_button(ui, "devices.ble.open", None, state) {
            cmds.push(MenuAction::Command(id));
        }
        ui.menu_button("Retry Last Connection", |ui| {
            if state.recent_connections.is_empty() {
                ui.label("(no previous connections)");
            } else {
                for name in &state.recent_connections {
                    if ui.button(name).clicked() {
                        cmds.push(MenuAction::RetryBluetooth(name.clone()));
                    }
                }
            }
        });
        for id in [
            "devices.usb.open",
            "devices.network.open",
            "devices.serial_gps.open",
        ] {
            if let Some(cmd) = gated_button(ui, id, None, state) {
                cmds.push(MenuAction::Command(cmd));
            }
        }
    });
}

fn draw_file_menu(ui: &mut egui::Ui, state: &MenuBarViewState, cmds: &mut Vec<MenuAction>) {
    ui.menu_button("File", |ui| {
        if let Some(id) = gated_button(ui, "file.import", None, state) {
            cmds.push(MenuAction::Command(id));
        }
        ui.menu_button("Recent Files", |ui| {
            if state.recent_files.is_empty() {
                ui.label("No recent files");
            } else {
                for path in &state.recent_files {
                    let label = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map_or_else(|| path.display().to_string(), str::to_string);
                    if ui
                        .button(label)
                        .on_hover_text(path.display().to_string())
                        .clicked()
                    {
                        cmds.push(MenuAction::OpenRecentFile(path.clone()));
                    }
                }
                menu_divider(ui);
                if let Some(id) = gated_button(ui, "file.recent.clear", Some("Clear Recent"), state)
                {
                    cmds.push(MenuAction::Command(id));
                }
            }
        });
        menu_divider(ui);
        for (id, label_override) in [
            ("file.data_library.open", None),
            ("file.data_library.export", None),
            ("file.data_library.import", None),
            ("file.location.show", Some("File Location")),
        ] {
            if let Some(cmd) = gated_button(ui, id, label_override, state) {
                cmds.push(MenuAction::Command(cmd));
            }
        }
        menu_divider(ui);
        for id in ["file.drivers.import", "file.drivers.open"] {
            if let Some(cmd) = gated_button(ui, id, None, state) {
                cmds.push(MenuAction::Command(cmd));
            }
        }
        menu_divider(ui);
        if let Some(id) = gated_button(ui, "file.exit", None, state) {
            cmds.push(MenuAction::Command(id));
        }
    });
}

fn draw_gamma_tools_menu(ui: &mut egui::Ui, state: &MenuBarViewState, cmds: &mut Vec<MenuAction>) {
    ui.menu_button("Gamma Tools", |ui| {
        for id in [
            "gamma.calibration.open",
            "gamma.deconvolution.open",
            "gamma.efficiency.open",
            "gamma.peak_features.open",
            "gamma.resolution.open",
        ] {
            if let Some(cmd) = gated_button(ui, id, None, state) {
                cmds.push(MenuAction::Command(cmd));
            }
        }
    });
}

fn draw_help_menu(ui: &mut egui::Ui, state: &MenuBarViewState, cmds: &mut Vec<MenuAction>) {
    ui.menu_button("Help", |ui| {
        for (id, label_override) in [
            ("help.documentation.open", None),
            ("help.bibliography.open", None),
            ("help.about.show", Some("About")),
        ] {
            if let Some(cmd) = gated_button(ui, id, label_override, state) {
                cmds.push(MenuAction::Command(cmd));
            }
        }
    });
}

/// Draws all 8 `LuRaCs` menu groups (`File`, `View`, `Detector`, `Devices`,
/// `Gamma Tools`, `Tools`, `Options`, `Help`) directly into the current menu bar.
pub fn draw_menu_items(ui: &mut egui::Ui, state: &MenuBarViewState) -> Vec<MenuAction> {
    let mut cmds = Vec::new();
    draw_file_menu(ui, state, &mut cmds);
    draw_view_menu(ui, state, &mut cmds);
    draw_detector_menu(ui, state, &mut cmds);
    draw_devices_menu(ui, state, &mut cmds);
    draw_gamma_tools_menu(ui, state, &mut cmds);
    draw_tools_menu(ui, state, &mut cmds);
    draw_options_menu(ui, state, &mut cmds);
    draw_help_menu(ui, state, &mut cmds);
    cmds
}

/// Draws a compact menu bar for very narrow large-font viewports: keeps `File`,
/// `View`, `Options`, and `Help` directly visible while folding `Detector`,
/// `Devices`, `Gamma Tools`, and `Tools` into an overflow `...` menu.
pub fn draw_menu_items_compact(ui: &mut egui::Ui, state: &MenuBarViewState) -> Vec<MenuAction> {
    let mut cmds = Vec::new();
    draw_file_menu(ui, state, &mut cmds);
    draw_view_menu(ui, state, &mut cmds);
    ui.menu_button("...", |ui| {
        draw_detector_menu(ui, state, &mut cmds);
        draw_devices_menu(ui, state, &mut cmds);
        draw_gamma_tools_menu(ui, state, &mut cmds);
        draw_tools_menu(ui, state, &mut cmds);
    });
    draw_options_menu(ui, state, &mut cmds);
    draw_help_menu(ui, state, &mut cmds);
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

fn draw_options_menu(ui: &mut egui::Ui, state: &MenuBarViewState, cmds: &mut Vec<MenuAction>) {
    ui.menu_button("Options", |ui| {
        if let Some(id) = gated_button(ui, "options.settings.open", None, state) {
            cmds.push(MenuAction::Command(id));
        }
        menu_divider(ui);
        if let Some(id) = gated_checkbox(
            ui,
            state.si_mode,
            "options.si_mode.toggle",
            Some("Toggle Si-Mode"),
            state,
        ) {
            cmds.push(MenuAction::Command(id));
        }
        menu_divider(ui);
        if let Some(id) = gated_radio(
            ui,
            !state.tabbed_spectrum_view,
            "view.spectrum.combined",
            state,
        ) {
            cmds.push(MenuAction::Command(id));
        }
        if let Some(id) = gated_radio(
            ui,
            state.tabbed_spectrum_view,
            "view.spectrum.tabbed",
            state,
        ) {
            cmds.push(MenuAction::Command(id));
        }
    });
}

fn draw_tools_menu(ui: &mut egui::Ui, state: &MenuBarViewState, cmds: &mut Vec<MenuAction>) {
    ui.menu_button("Tools", |ui| {
        if let Some(id) = gated_button(ui, "tools.calc_roi.add", None, state) {
            cmds.push(MenuAction::Command(id));
        }
    });
}

fn draw_view_menu(ui: &mut egui::Ui, state: &MenuBarViewState, cmds: &mut Vec<MenuAction>) {
    ui.menu_button("View", |ui| {
        ui.menu_button("Map", |ui| {
            if let Some(id) = gated_checkbox(
                ui,
                state.track_current_location,
                "view.map.track_location",
                Some("Track Current Location"),
                state,
            ) {
                cmds.push(MenuAction::Command(id));
            }
            for (id, label) in [
                ("view.map.move_current", "Move to Current Location"),
                ("view.map.move_start", "Move to Track Start"),
                ("view.map.move_end", "Move to Track End"),
            ] {
                if let Some(cmd) = gated_button(ui, id, Some(label), state) {
                    cmds.push(MenuAction::Command(cmd));
                }
            }
        });
        ui.menu_button("Real Time Data", |ui| {
            if let Some(id) = gated_checkbox(
                ui,
                state.view_realtime_avg_line,
                "view.real_time.mark_average",
                Some("Mark Average"),
                state,
            ) {
                cmds.push(MenuAction::Command(id));
            }
        });
        ui.menu_button("Spectrogram ROIs", |ui| {
            if let Some(id) = gated_checkbox(
                ui,
                state.view_spectrogram_rois_compact,
                "view.spectrogram_rois.compact",
                Some("Compact View"),
                state,
            ) {
                cmds.push(MenuAction::Command(id));
            }
        });
        ui.menu_button("Spectrum", |ui| {
            if let Some(id) = gated_checkbox(
                ui,
                state.show_cursor_emissions,
                "view.spectrum.cursor_emissions",
                Some("Show Cursor Emissions"),
                state,
            ) {
                cmds.push(MenuAction::Command(id));
            }
            if let Some(id) = gated_checkbox(
                ui,
                state.show_roi_labels,
                "view.spectrum.roi_labels",
                Some("Show ROI Labels"),
                state,
            ) {
                cmds.push(MenuAction::Command(id));
            }
        });
    });
}

fn gated_button(
    ui: &mut egui::Ui,
    command_id: &'static str,
    label_override: Option<&str>,
    state: &MenuBarViewState,
) -> Option<&'static str> {
    let spec = CommandRegistry::find(command_id);
    let label = label_override.unwrap_or_else(|| spec.map_or(command_id, |s| s.label));
    let enabled = spec.is_none_or(|s| CommandRegistry::is_enabled(s, &state.availability));
    let reason = spec.and_then(|s| CommandRegistry::disabled_reason(s, &state.availability));
    let mut button = egui::Button::new(label);
    if let Some(shortcut) = state
        .keymap
        .effective_label(command_id, cfg!(target_os = "macos"))
    {
        button = button.shortcut_text(shortcut);
    }
    let mut resp = ui.add_enabled(enabled, button);
    if let Some(text) = reason {
        resp = resp.on_disabled_hover_text(text);
    }
    resp.clicked().then_some(command_id)
}

fn gated_checkbox(
    ui: &mut egui::Ui,
    checked: bool,
    command_id: &'static str,
    label_override: Option<&str>,
    state: &MenuBarViewState,
) -> Option<&'static str> {
    let spec = CommandRegistry::find(command_id);
    let label = label_override.unwrap_or_else(|| spec.map_or(command_id, |s| s.label));
    let enabled = spec.is_none_or(|s| CommandRegistry::is_enabled(s, &state.availability));
    let reason = spec.and_then(|s| CommandRegistry::disabled_reason(s, &state.availability));
    let display_label = state
        .keymap
        .effective_label(command_id, cfg!(target_os = "macos"))
        .map_or_else(|| label.to_owned(), |sc| format!("{label} ({sc})"));
    let mut value = checked;
    let mut resp = ui.add_enabled(enabled, egui::Checkbox::new(&mut value, display_label));
    if let Some(text) = reason {
        resp = resp.on_disabled_hover_text(text);
    }
    resp.changed().then_some(command_id)
}

fn gated_radio(
    ui: &mut egui::Ui,
    selected: bool,
    command_id: &'static str,
    state: &MenuBarViewState,
) -> Option<&'static str> {
    let spec = CommandRegistry::find(command_id);
    let label = spec.map_or(command_id, |s| s.label);
    let enabled = spec.is_none_or(|s| CommandRegistry::is_enabled(s, &state.availability));
    let reason = spec.and_then(|s| CommandRegistry::disabled_reason(s, &state.availability));
    let display_label = state
        .keymap
        .effective_label(command_id, cfg!(target_os = "macos"))
        .map_or_else(|| label.to_owned(), |sc| format!("{label} ({sc})"));
    let mut resp = ui.add_enabled(enabled, egui::RadioButton::new(selected, display_label));
    if let Some(text) = reason {
        resp = resp.on_disabled_hover_text(text);
    }
    (resp.clicked() && !selected).then_some(command_id)
}

fn menu_divider(ui: &mut egui::Ui) {
    ui.add_space(2.0);
    luracs_ui_kit::Divider::horizontal().show(ui);
    ui.add_space(2.0);
}

impl MenuFileDialog {
    /// Creates an idle [`MenuFileDialog`] with no active file picker.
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
    fn test_kittest_menu_bar_all_menus_and_commands() {
        struct State {
            ui_state: MenuBarViewState,
            cmds: Vec<MenuAction>,
        }
        let mut harness = Harness::builder()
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
