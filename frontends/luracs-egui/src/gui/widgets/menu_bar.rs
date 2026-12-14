//! Main menu bar.
//!
//! Port of `luracs.gui.main_menu_bar.MainMenuBar`. Every Qt signal becomes a
//! direct call into `Gui` or a modal push, and every `QAction` becomes
//! a `ui.button` / `ui.checkbox` / `ui.menu_button`.
//!
//! ## Patterns
//!
//! - **Confirmations** go through `modals` (`ConfirmModal` + `ConfirmAction`).
//!   Si-mode uses `EnterSiMode` / `ExitSiMode`, which route through
//!   `App::set_si_mode` so the tab switch happens too.
//! - **Info dialogs** go through `modals` (`InfoModal`).
//! - **Settings toggles** write to `settings.temp.*` (cursor emissions, ROI
//!   labels) so they persist, and to `App::view_*` for the two that don't.
//!
//! ## Signals replaced
//!
//! - `sigSetSpectrumViewToTabs` / `ToCombined` → write
//!   `settings.appearance.tabbed_spectrum_view` then call
//!   `spectrum_screen.set_mode(...)` when the real SpectrumScreen is ported.
//!   For now, only the settings write happens.
//! - `sigUpdateSetting` → direct `settings.write().unwrap().temp.* = value`.
//! - `sigToggleSiMode` → push `ConfirmAction::EnterSiMode` / `ExitSiMode`.

use eframe::egui;
use luracs_core::command_registry::{AvailabilityContext, CommandRegistry};

// ===========================================================================
// Entry
// ===========================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuBarCommand {
    Import,
    OpenRecentFile(std::path::PathBuf),
    ClearRecentFiles,
    OpenDataLibrary,
    ExportDataLibrary,
    ImportDataLibrary,
    ShowFileLocation,
    ImportDrivers,
    OpenDrivers,
    Exit,
    MapMoveToCurrent,
    MapMoveToStart,
    MapMoveToEnd,
    StartAcquisition,
    StopAcquisition,
    ResetAllSpectra,
    DisconnectAll,
    OpenBluetooth,
    RetryBluetooth(String),
    OpenUsb,
    OpenNetwork,
    OpenSerialGps,
    OpenCalibration,
    OpenDeconvolution,
    OpenEfficiency,
    OpenPeakFeatures,
    OpenResolution,
    AddCalcRoi,
    OpenSettings,
    ToggleSiMode(bool),
    SetSpectrumTabbed(bool),
    OpenDocumentation,
    OpenBibliography,
    ShowAbout,
}

#[derive(Debug, Clone, Default)]
pub struct MenuBarViewState {
    pub track_current_location: bool,
    pub view_realtime_avg_line: bool,
    pub view_spectrogram_rois_compact: bool,
    pub show_cursor_emissions: bool,
    pub show_roi_labels: bool,
    pub recent_connections: Vec<String>,
    pub si_mode: bool,
    pub tabbed_spectrum_view: bool,
    pub recent_files: Vec<std::path::PathBuf>,
    pub availability: AvailabilityContext,
}

fn format_shortcut_display(shortcut: &str) -> String {
    if cfg!(target_os = "macos") {
        shortcut.replace("Ctrl+", "⌘")
    } else {
        shortcut.to_string()
    }
}

fn menu_divider(ui: &mut egui::Ui) {
    ui.add_space(2.0);
    luracs_ui_kit::Divider::horizontal().show(ui);
    ui.add_space(2.0);
}

fn gated_button(
    ui: &mut egui::Ui,
    label: &str,
    command_id: &str,
    availability: &AvailabilityContext,
) -> bool {
    let spec = CommandRegistry::find(command_id);
    let enabled = spec.is_none_or(|s| CommandRegistry::is_enabled(s, availability));
    let reason = spec.and_then(|s| CommandRegistry::disabled_reason(s, availability));
    let mut button = egui::Button::new(label);
    if let Some(shortcut) = spec.and_then(|s| s.shortcut) {
        button = button.shortcut_text(format_shortcut_display(shortcut));
    }
    let mut resp = ui.add_enabled(enabled, button);
    if let Some(text) = reason {
        resp = resp.on_disabled_hover_text(text);
    }
    resp.clicked()
}

fn gated_radio(
    ui: &mut egui::Ui,
    current: &mut bool,
    target: bool,
    label: &str,
    command_id: &str,
    availability: &AvailabilityContext,
) {
    let spec = CommandRegistry::find(command_id);
    let enabled = spec.is_none_or(|s| CommandRegistry::is_enabled(s, availability));
    let reason = spec.and_then(|s| CommandRegistry::disabled_reason(s, availability));
    let mut resp = ui.add_enabled(enabled, egui::RadioButton::new(*current == target, label));
    if let Some(text) = reason {
        resp = resp.on_disabled_hover_text(text);
    }
    if resp.clicked() {
        *current = target;
    }
}

pub fn draw_menus(ui: &mut egui::Ui, state: &mut MenuBarViewState) -> Vec<MenuBarCommand> {
    let mut cmds = Vec::new();
    egui::MenuBar::new().ui(ui, |ui| {
        cmds.extend(draw_menu_items(ui, state));
    });
    cmds
}

/// Draws all 8 LuRaCs menu groups (`File`, `View`, `Detector`, `Devices`,
/// `Gamma Tools`, `Tools`, `Options`, `Help`) directly into the current menu bar.
pub fn draw_menu_items(ui: &mut egui::Ui, state: &mut MenuBarViewState) -> Vec<MenuBarCommand> {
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
pub fn draw_menu_items_compact(
    ui: &mut egui::Ui,
    state: &mut MenuBarViewState,
) -> Vec<MenuBarCommand> {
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

fn draw_file_menu(ui: &mut egui::Ui, state: &MenuBarViewState, cmds: &mut Vec<MenuBarCommand>) {
    ui.menu_button("File", |ui| {
        if gated_button(ui, "Import", "file.import", &state.availability) {
            cmds.push(MenuBarCommand::Import);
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
                        cmds.push(MenuBarCommand::OpenRecentFile(path.clone()));
                    }
                }
                menu_divider(ui);
                if gated_button(
                    ui,
                    "Clear Recent",
                    "file.recent.clear",
                    &state.availability,
                ) {
                    cmds.push(MenuBarCommand::ClearRecentFiles);
                }
            }
        });
        menu_divider(ui);
        if gated_button(
            ui,
            "Data Library",
            "file.data_library.open",
            &state.availability,
        ) {
            cmds.push(MenuBarCommand::OpenDataLibrary);
        }
        if gated_button(
            ui,
            "Export Data Library",
            "file.data_library.export",
            &state.availability,
        ) {
            cmds.push(MenuBarCommand::ExportDataLibrary);
        }
        if gated_button(
            ui,
            "Import Data Library",
            "file.data_library.import",
            &state.availability,
        ) {
            cmds.push(MenuBarCommand::ImportDataLibrary);
        }
        if gated_button(
            ui,
            "File Location",
            "file.location.show",
            &state.availability,
        ) {
            cmds.push(MenuBarCommand::ShowFileLocation);
        }
        menu_divider(ui);
        if gated_button(
            ui,
            "Import Drivers",
            "file.drivers.import",
            &state.availability,
        ) {
            cmds.push(MenuBarCommand::ImportDrivers);
        }
        if gated_button(ui, "Drivers", "file.drivers.open", &state.availability) {
            cmds.push(MenuBarCommand::OpenDrivers);
        }
        menu_divider(ui);
        if gated_button(ui, "Exit", "file.exit", &state.availability) {
            cmds.push(MenuBarCommand::Exit);
        }
    });
}

fn draw_view_menu(ui: &mut egui::Ui, state: &mut MenuBarViewState, cmds: &mut Vec<MenuBarCommand>) {
    ui.menu_button("View", |ui| {
        ui.menu_button("Map", |ui| {
            ui.checkbox(&mut state.track_current_location, "Track Current Location");
            if gated_button(
                ui,
                "Move to Current Location",
                "view.map.move_current",
                &state.availability,
            ) {
                cmds.push(MenuBarCommand::MapMoveToCurrent);
            }
            if gated_button(
                ui,
                "Move to Track Start",
                "view.map.move_start",
                &state.availability,
            ) {
                cmds.push(MenuBarCommand::MapMoveToStart);
            }
            if gated_button(
                ui,
                "Move to Track End",
                "view.map.move_end",
                &state.availability,
            ) {
                cmds.push(MenuBarCommand::MapMoveToEnd);
            }
        });
        ui.menu_button("Real Time Data", |ui| {
            ui.checkbox(&mut state.view_realtime_avg_line, "Mark Average");
        });
        ui.menu_button("Spectrogram ROIs", |ui| {
            ui.checkbox(&mut state.view_spectrogram_rois_compact, "Compact View");
        });
        ui.menu_button("Spectrum", |ui| {
            ui.checkbox(&mut state.show_cursor_emissions, "Show Cursor Emissions");
            ui.checkbox(&mut state.show_roi_labels, "Show ROI Labels");
        });
    });
}

fn draw_detector_menu(ui: &mut egui::Ui, state: &MenuBarViewState, cmds: &mut Vec<MenuBarCommand>) {
    ui.menu_button("Detector", |ui| {
        if gated_button(
            ui,
            "Start Acquisition",
            "detector.acquisition.start",
            &state.availability,
        ) {
            cmds.push(MenuBarCommand::StartAcquisition);
        }
        if gated_button(
            ui,
            "Stop Acquisition",
            "detector.acquisition.stop",
            &state.availability,
        ) {
            cmds.push(MenuBarCommand::StopAcquisition);
        }
        if gated_button(
            ui,
            "Reset All Spectra",
            "detector.reset_all",
            &state.availability,
        ) {
            cmds.push(MenuBarCommand::ResetAllSpectra);
        }
        if gated_button(
            ui,
            "Disconnect All",
            "detector.disconnect_all",
            &state.availability,
        ) {
            cmds.push(MenuBarCommand::DisconnectAll);
        }
    });
}

fn draw_devices_menu(ui: &mut egui::Ui, state: &MenuBarViewState, cmds: &mut Vec<MenuBarCommand>) {
    ui.menu_button("Devices", |ui| {
        if gated_button(
            ui,
            "Connect Bluetooth",
            "devices.ble.open",
            &state.availability,
        ) {
            cmds.push(MenuBarCommand::OpenBluetooth);
        }
        ui.menu_button("Retry Last Connection", |ui| {
            if state.recent_connections.is_empty() {
                ui.label("(no previous connections)");
            } else {
                for name in &state.recent_connections {
                    if ui.button(name).clicked() {
                        cmds.push(MenuBarCommand::RetryBluetooth(name.clone()));
                    }
                }
            }
        });
        if gated_button(ui, "Connect USB", "devices.usb.open", &state.availability) {
            cmds.push(MenuBarCommand::OpenUsb);
        }
        if gated_button(
            ui,
            "Connect Network",
            "devices.network.open",
            &state.availability,
        ) {
            cmds.push(MenuBarCommand::OpenNetwork);
        }
        if gated_button(
            ui,
            "Connect Serial GPS",
            "devices.serial_gps.open",
            &state.availability,
        ) {
            cmds.push(MenuBarCommand::OpenSerialGps);
        }
    });
}

fn draw_gamma_tools_menu(
    ui: &mut egui::Ui,
    state: &MenuBarViewState,
    cmds: &mut Vec<MenuBarCommand>,
) {
    ui.menu_button("Gamma Tools", |ui| {
        if gated_button(
            ui,
            "Calibration",
            "gamma.calibration.open",
            &state.availability,
        ) {
            cmds.push(MenuBarCommand::OpenCalibration);
        }
        if gated_button(
            ui,
            "Deconvolution",
            "gamma.deconvolution.open",
            &state.availability,
        ) {
            cmds.push(MenuBarCommand::OpenDeconvolution);
        }
        if gated_button(
            ui,
            "Efficiency",
            "gamma.efficiency.open",
            &state.availability,
        ) {
            cmds.push(MenuBarCommand::OpenEfficiency);
        }
        if gated_button(
            ui,
            "Peak Features",
            "gamma.peak_features.open",
            &state.availability,
        ) {
            cmds.push(MenuBarCommand::OpenPeakFeatures);
        }
        if gated_button(
            ui,
            "Resolution",
            "gamma.resolution.open",
            &state.availability,
        ) {
            cmds.push(MenuBarCommand::OpenResolution);
        }
    });
}

fn draw_tools_menu(ui: &mut egui::Ui, state: &MenuBarViewState, cmds: &mut Vec<MenuBarCommand>) {
    ui.menu_button("Tools", |ui| {
        if gated_button(
            ui,
            "Add Calc ROI",
            "tools.calc_roi.add",
            &state.availability,
        ) {
            cmds.push(MenuBarCommand::AddCalcRoi);
        }
    });
}

fn draw_options_menu(
    ui: &mut egui::Ui,
    state: &mut MenuBarViewState,
    cmds: &mut Vec<MenuBarCommand>,
) {
    ui.menu_button("Options", |ui| {
        if gated_button(
            ui,
            "Settings",
            "options.settings.open",
            &state.availability,
        ) {
            cmds.push(MenuBarCommand::OpenSettings);
        }
        menu_divider(ui);
        let mut si_clicked = state.si_mode;
        if ui.checkbox(&mut si_clicked, "Toggle Si-Mode").changed() {
            cmds.push(MenuBarCommand::ToggleSiMode(si_clicked));
        }
        menu_divider(ui);
        let prev_tabbed = state.tabbed_spectrum_view;
        gated_radio(
            ui,
            &mut state.tabbed_spectrum_view,
            false,
            "Combined Spectrum View",
            "view.spectrum.combined",
            &state.availability,
        );
        gated_radio(
            ui,
            &mut state.tabbed_spectrum_view,
            true,
            "Tabbed Spectrum View",
            "view.spectrum.tabbed",
            &state.availability,
        );
        if state.tabbed_spectrum_view != prev_tabbed {
            cmds.push(MenuBarCommand::SetSpectrumTabbed(
                state.tabbed_spectrum_view,
            ));
        }
    });
}

fn draw_help_menu(ui: &mut egui::Ui, state: &MenuBarViewState, cmds: &mut Vec<MenuBarCommand>) {
    ui.menu_button("Help", |ui| {
        if gated_button(
            ui,
            "Documentation",
            "help.documentation.open",
            &state.availability,
        ) {
            cmds.push(MenuBarCommand::OpenDocumentation);
        }
        if gated_button(
            ui,
            "Bibliography",
            "help.bibliography.open",
            &state.availability,
        ) {
            cmds.push(MenuBarCommand::OpenBibliography);
        }
        if gated_button(ui, "About", "help.about.show", &state.availability) {
            cmds.push(MenuBarCommand::ShowAbout);
        }
    });
}

pub enum MenuFileResult {
    ExportLibrary(Option<std::path::PathBuf>),
    ImportLibrary(Option<std::path::PathBuf>),
    ImportDrivers(Option<Vec<std::path::PathBuf>>),
    ImportFiles(Option<Vec<std::path::PathBuf>>),
}

#[derive(Default)]
pub struct MenuFileDialog {
    pub slot: crate::gui::PendingFileSlot<MenuFileResult>,
}

impl MenuFileDialog {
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
            cmds: Vec<MenuBarCommand>,
        }
        let mut harness = Harness::builder()
            .with_size(egui::vec2(900.0, 400.0))
            .build_ui_state(
                |ui, st: &mut State| {
                    let c = draw_menus(ui, &mut st.ui_state);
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
            Some(&MenuBarCommand::OpenDataLibrary)
        );

        // Detector -> Start Acquisition
        harness.get_by_label("Detector").click();
        harness.run();
        harness.get_by_label("Start Acquisition").click();
        harness.run();
        assert_eq!(
            harness.state().cmds.last(),
            Some(&MenuBarCommand::StartAcquisition)
        );

        // Devices -> Retry Last Connection -> RadiaCode-102
        harness.get_by_label("Devices").click();
        harness.run();
        harness.get_by_label("Connect USB").click();
        harness.run();
        assert_eq!(harness.state().cmds.last(), Some(&MenuBarCommand::OpenUsb));

        // Gamma Tools -> Calibration
        harness.get_by_label("Gamma Tools").click();
        harness.run();
        harness.get_by_label("Calibration").click();
        harness.run();
        assert_eq!(
            harness.state().cmds.last(),
            Some(&MenuBarCommand::OpenCalibration)
        );

        // Tools -> Add Calc ROI
        harness.get_by_label("Tools").click();
        harness.run();
        harness.get_by_label("Add Calc ROI").click();
        harness.run();
        assert_eq!(
            harness.state().cmds.last(),
            Some(&MenuBarCommand::AddCalcRoi)
        );

        // Options -> Toggle Si-Mode & Tabbed Spectrum View
        harness.get_by_label("Options").click();
        harness.run();
        harness.get_by_label("Toggle Si-Mode").click();
        harness.run();
        assert_eq!(
            harness.state().cmds.last(),
            Some(&MenuBarCommand::ToggleSiMode(true))
        );
        if harness.query_by_label("Tabbed Spectrum View").is_none() {
            harness.get_by_label("Options").click();
            harness.run();
        }
        harness.get_by_label("Tabbed Spectrum View").click();
        harness.run();
        assert_eq!(
            harness.state().cmds.last(),
            Some(&MenuBarCommand::SetSpectrumTabbed(true))
        );

        // View -> Real Time Data -> Mark Average
        harness.get_by_label("View").click();
        harness.run();
        harness.get_by_label("Real Time Data").hover();
        harness.run();
        harness.get_by_label("Mark Average").click();
        harness.run();
        assert!(harness.state().ui_state.view_realtime_avg_line);

        // Help -> About
        harness.get_by_label("Help").click();
        harness.run();
        harness.get_by_label("About").click();
        harness.run();
        assert_eq!(
            harness.state().cmds.last(),
            Some(&MenuBarCommand::ShowAbout)
        );
    }
}
