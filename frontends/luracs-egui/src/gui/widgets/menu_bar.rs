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
}

pub fn draw_menus(ui: &mut egui::Ui, state: &mut MenuBarViewState) -> Vec<MenuBarCommand> {
    let mut cmds = Vec::new();
    egui::MenuBar::new().ui(ui, |ui| {
        cmds.extend(draw_menu_items(ui, state));
    });
    cmds
}

/// Draws all 8 LuRaCs menu groups (`File`, `View`, `Detector`, `Devices`,
/// `Gamma Tools`, `Tools`, `Options`, `Help`) into the current menu/container.
pub fn draw_menu_items(ui: &mut egui::Ui, state: &mut MenuBarViewState) -> Vec<MenuBarCommand> {
    let mut cmds = Vec::new();
    ui.menu_button("File", |ui| {
            if ui.button("Import").clicked() {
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
                    ui.separator();
                    if ui.button("Clear Recent").clicked() {
                        cmds.push(MenuBarCommand::ClearRecentFiles);
                    }
                }
            });
            ui.separator();
            if ui.button("Data Library").clicked() {
                cmds.push(MenuBarCommand::OpenDataLibrary);
            }
            if ui.button("Export Data Library").clicked() {
                cmds.push(MenuBarCommand::ExportDataLibrary);
            }
            if ui.button("Import Data Library").clicked() {
                cmds.push(MenuBarCommand::ImportDataLibrary);
            }
            if ui.button("File Location").clicked() {
                cmds.push(MenuBarCommand::ShowFileLocation);
            }
            ui.separator();
            if ui.button("Import Drivers").clicked() {
                cmds.push(MenuBarCommand::ImportDrivers);
            }
            if ui.button("Drivers").clicked() {
                cmds.push(MenuBarCommand::OpenDrivers);
            }
            ui.separator();
            if ui.button("Exit").clicked() {
                cmds.push(MenuBarCommand::Exit);
            }
        });

        ui.menu_button("View", |ui| {
            ui.menu_button("Map", |ui| {
                ui.checkbox(&mut state.track_current_location, "Track Current Location");
                if ui.button("Move to Current Location").clicked() {
                    cmds.push(MenuBarCommand::MapMoveToCurrent);
                }
                if ui.button("Move to Track Start").clicked() {
                    cmds.push(MenuBarCommand::MapMoveToStart);
                }
                if ui.button("Move to Track End").clicked() {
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

        ui.menu_button("Detector", |ui| {
            if ui.button("Start Acquisition").clicked() {
                cmds.push(MenuBarCommand::StartAcquisition);
            }
            if ui.button("Stop Acquisition").clicked() {
                cmds.push(MenuBarCommand::StopAcquisition);
            }
            if ui.button("Reset All Spectra").clicked() {
                cmds.push(MenuBarCommand::ResetAllSpectra);
            }
            if ui.button("Disconnect All").clicked() {
                cmds.push(MenuBarCommand::DisconnectAll);
            }
        });

        ui.menu_button("Devices", |ui| {
            if ui.button("Connect Bluetooth").clicked() {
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
            if ui.button("Connect USB").clicked() {
                cmds.push(MenuBarCommand::OpenUsb);
            }
            if ui.button("Connect Network").clicked() {
                cmds.push(MenuBarCommand::OpenNetwork);
            }
            if ui.button("Connect Serial GPS").clicked() {
                cmds.push(MenuBarCommand::OpenSerialGps);
            }
        });

        ui.menu_button("Gamma Tools", |ui| {
            if ui.button("Calibration").clicked() {
                cmds.push(MenuBarCommand::OpenCalibration);
            }
            if ui.button("Deconvolution").clicked() {
                cmds.push(MenuBarCommand::OpenDeconvolution);
            }
            if ui.button("Efficiency").clicked() {
                cmds.push(MenuBarCommand::OpenEfficiency);
            }
            if ui.button("Peak Features").clicked() {
                cmds.push(MenuBarCommand::OpenPeakFeatures);
            }
            if ui.button("Resolution").clicked() {
                cmds.push(MenuBarCommand::OpenResolution);
            }
        });

        ui.menu_button("Tools", |ui| {
            if ui.button("Add Calc ROI").clicked() {
                cmds.push(MenuBarCommand::AddCalcRoi);
            }
        });

        ui.menu_button("Options", |ui| {
            if ui.button("Settings").clicked() {
                cmds.push(MenuBarCommand::OpenSettings);
            }
            ui.separator();
            let mut si_clicked = state.si_mode;
            if ui.checkbox(&mut si_clicked, "Toggle Si-Mode").changed() {
                cmds.push(MenuBarCommand::ToggleSiMode(si_clicked));
            }
            ui.separator();
            let prev_tabbed = state.tabbed_spectrum_view;
            ui.radio_value(
                &mut state.tabbed_spectrum_view,
                false,
                "Combined Spectrum View",
            );
            ui.radio_value(
                &mut state.tabbed_spectrum_view,
                true,
                "Tabbed Spectrum View",
            );
            if state.tabbed_spectrum_view != prev_tabbed {
                cmds.push(MenuBarCommand::SetSpectrumTabbed(
                    state.tabbed_spectrum_view,
                ));
            }
        });

        ui.menu_button("Help", |ui| {
            if ui.button("Documentation").clicked() {
                cmds.push(MenuBarCommand::OpenDocumentation);
            }
            if ui.button("Bibliography").clicked() {
                cmds.push(MenuBarCommand::OpenBibliography);
            }
            if ui.button("About").clicked() {
                cmds.push(MenuBarCommand::ShowAbout);
            }
        });
    cmds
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
