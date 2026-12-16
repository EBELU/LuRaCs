//! Main application menu bar.
//!
//! Renders top-level menus (`File`, `View`, `Detector`, `Devices`, `Gamma Tools`,
//! `Tools`, `Options`, `Help`), mutates toggle flags in [`MenuBarViewState`],
//! and returns discrete [`MenuBarCommand`] values for [`crate::Gui`] to dispatch.

use eframe::egui;

/// Discrete action emitted when the user activates an item in the main menu bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuBarCommand {
    /// Opens the file picker to import spectra, spectrograms, ROIs, or instruments.
    Import,
    /// Re-opens a recently imported file by path.
    OpenRecentFile(std::path::PathBuf),
    /// Clears the recent-files list in session settings.
    ClearRecentFiles,
    /// Opens the floating data library window.
    OpenDataLibrary,
    /// Opens a save dialog to export the data library as a `.zip` archive.
    ExportDataLibrary,
    /// Opens a file picker to import a zipped data library archive.
    ImportDataLibrary,
    /// Displays an info modal showing the application data directory path.
    ShowFileLocation,
    /// Opens a file picker to copy third-party driver files into the driver library.
    ImportDrivers,
    /// Opens the floating third-party driver library window.
    OpenDrivers,
    /// Requests closing the main application window.
    Exit,
    /// Centers the map viewport on the current GPS position.
    MapMoveToCurrent,
    /// Centers the map viewport on the start of the active track.
    MapMoveToStart,
    /// Centers the map viewport on the end of the active track.
    MapMoveToEnd,
    /// Starts spectrum acquisition on all connected detectors.
    StartAcquisition,
    /// Stops spectrum acquisition on all connected detectors.
    StopAcquisition,
    /// Prompts to reset accumulated spectra on all connected detectors.
    ResetAllSpectra,
    /// Prompts to disconnect all active detectors.
    DisconnectAll,
    /// Opens the Bluetooth device discovery window and begins scanning.
    OpenBluetooth,
    /// Retries connecting to a previously paired Bluetooth detector by name.
    RetryBluetooth(String),
    /// Opens the USB detector discovery window and begins scanning.
    OpenUsb,
    /// Opens the network detector connection window.
    OpenNetwork,
    /// Opens the serial GPS connection window and scans serial ports.
    OpenSerialGps,
    /// Opens the energy calibration tool window.
    OpenCalibration,
    /// Opens the spectrum deconvolution tool window.
    OpenDeconvolution,
    /// Opens the detector efficiency calibration tool window.
    OpenEfficiency,
    /// Opens the peak-features calculator window.
    OpenPeakFeatures,
    /// Opens the energy resolution calibration tool window.
    OpenResolution,
    /// Adds a calculated ROI row to the spectrogram ROI tab and focuses that tab.
    AddCalcRoi,
    /// Opens the floating application settings dialog.
    OpenSettings,
    /// Requests entering (`true`) or exiting (`false`) simplified Si-mode.
    ToggleSiMode(bool),
    /// Switches the spectrum screen between tabbed (`true`) and combined (`false`) mode.
    SetSpectrumTabbed(bool),
    /// Opens the built-in documentation viewer window.
    OpenDocumentation,
    /// Opens the built-in bibliography viewer window.
    OpenBibliography,
    /// Displays the About modal dialog.
    ShowAbout,
}

/// Snapshot of view flags and dynamic menu lists read and mutated by [`draw_menus`].
#[derive(Debug, Clone, Default)]
pub struct MenuBarViewState {
    /// Whether the map automatically follows incoming GPS fixes.
    pub track_current_location: bool,
    /// Whether the real-time values tab overlays running mean lines.
    pub view_realtime_avg_line: bool,
    /// Whether the spectrogram ROI tab uses compact layout mode.
    pub view_spectrogram_rois_compact: bool,
    /// Whether hovering the spectrum cursor displays matching nuclide emission lines.
    pub show_cursor_emissions: bool,
    /// Whether ROI labels are drawn on the spectrum plot.
    pub show_roi_labels: bool,
    /// Recently used Bluetooth detector names shown under "Retry Last Connection".
    pub recent_connections: Vec<String>,
    /// Whether simplified Si-mode is currently active.
    pub si_mode: bool,
    /// Whether the spectrum screen displays one tab per spectrum (`true`) or overlays them (`false`).
    pub tabbed_spectrum_view: bool,
    /// Recently opened file paths shown under "Recent Files".
    pub recent_files: Vec<std::path::PathBuf>,
}

/// Renders the main application menu bar and returns any triggered [`MenuBarCommand`]s.
pub fn draw_menus(ui: &mut egui::Ui, state: &mut MenuBarViewState) -> Vec<MenuBarCommand> {
    let mut cmds = Vec::new();
    egui::MenuBar::new().ui(ui, |ui| {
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
    });
    cmds
}

/// Result produced by a background native file dialog spawned from the menu bar.
pub enum MenuFileResult {
    /// Destination archive path chosen for exporting the data library.
    ExportLibrary(Option<std::path::PathBuf>),
    /// Source archive path chosen for importing a data library.
    ImportLibrary(Option<std::path::PathBuf>),
    /// Driver files selected for import into the driver library.
    ImportDrivers(Option<Vec<std::path::PathBuf>>),
    /// Spectrum, spectrogram, ROI, or instrument files selected for import.
    ImportFiles(Option<Vec<std::path::PathBuf>>),
}

/// Async file dialog slot owned by [`crate::Gui`] for menu-bar file pickers.
#[derive(Default)]
pub struct MenuFileDialog {
    /// Underlying single-slot background dialog receiver.
    pub slot: crate::gui::PendingFileSlot<MenuFileResult>,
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
