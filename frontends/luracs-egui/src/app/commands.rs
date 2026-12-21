//! Exhaustive `CommandRegistry` dispatch and UI action/ribbon/rail handlers for [`Gui`].

use eframe::egui;
use luracs_clients::{DeviceCommand, DeviceState};
use luracs_core::settings::SharedSettingsExt;
use luracs_core::{AppCommand, AppCore};

use super::{DOCK_PANELS, Gui, SCREEN_PANELS, ToastTone};
use crate::gui::workbench::{
    ConnectionTab, LayoutStore, PaletteCommand, PanelId, RibbonAction, SelectionContext,
};
use crate::gui::{
    ConfirmAction, ConfirmModal, DataLibraryTab, GuiAction, InfoModal, MenuFileResult, Modal,
    ModalKind, SettingsDialog, build_export_library_dialog, build_import_library_dialog,
    format_match_result,
};

/// Single exhaustive dispatch table for every [`CommandRegistry`](luracs_core::command_registry::CommandRegistry) ID.
///
/// When `target` is `Some((gui, ctx, core))`, executes the command and returns `true`.
/// When `target` is `None` (tests), checks whether `command_id` is handled without side effects.
// INVARIANT: Every ID registered in `CommandRegistry::all()` must have a match
// arm here; unit tests verify exhaustiveness via `is_command_id_handled`.
fn dispatch_command_id(
    target: Option<(&mut Gui, &egui::Context, &AppCore)>,
    command_id: &str,
) -> bool {
    match command_id {
        // File
        "file.import" => {
            if let Some((gui, ctx, core)) = target {
                gui.open_import_dialog(ctx, core);
            }
        }
        "file.data_library.open" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::DataLibrary);
            }
        }
        "file.data_library.export" => {
            if let Some((gui, ctx, core)) = target {
                let dlg = build_export_library_dialog(&core.io_manager().exporter.last_opened_dir);
                gui.menu_file_dialog
                    .slot
                    .ask_save(ctx, dlg, MenuFileResult::ExportLibrary);
            }
        }
        "file.data_library.import" => {
            if let Some((gui, ctx, core)) = target {
                let dlg = build_import_library_dialog(&core.io_manager().importer.last_opened_dir);
                gui.menu_file_dialog
                    .slot
                    .ask_file(ctx, dlg, MenuFileResult::ImportLibrary);
            }
        }
        "file.location.show" => {
            if let Some((gui, _, core)) = target {
                let path = core.settings.read_settings().paths.appdata.clone();
                gui.modal_stack
                    .push(Modal::root(ModalKind::Info(InfoModal::new(
                        "File Location",
                        format!("Application data directory:\n{}", path.display()),
                    ))));
            }
        }
        "file.drivers.import" => {
            if let Some((gui, ctx, _)) = target {
                let dlg = crate::gui::FileDialog::open_many().title("Import driver files");
                gui.menu_file_dialog
                    .slot
                    .ask_files(ctx, dlg, MenuFileResult::ImportDrivers);
            }
        }
        "file.drivers.open" => {
            if let Some((gui, ctx, core)) = target {
                gui.open_connections_hub(ctx, core, ConnectionTab::Drivers);
            }
        }
        "file.recent.clear" => {
            if let Some((_, _, core)) = target {
                core.settings.write_settings().session.recent_files.clear();
            }
        }
        "file.exit" => {
            if let Some((_, ctx, _)) = target {
                craft_quit::on_menu_event(ctx, craft_quit::QUIT_MENU_ID);
            }
        }
        // View
        "view.map.track_location" => {
            if let Some((gui, _, _)) = target {
                gui.map_screen.track_current_location = !gui.map_screen.track_current_location;
            }
        }
        "view.map.move_current" => {
            if let Some((gui, _, _)) = target {
                gui.map_screen.move_to_current();
            }
        }
        "view.map.move_start" => {
            if let Some((gui, _, _)) = target {
                gui.map_screen.move_to_start();
            }
        }
        "view.map.move_end" => {
            if let Some((gui, _, _)) = target {
                gui.map_screen.move_to_end();
            }
        }
        "view.real_time.mark_average" => {
            if let Some((gui, _, _)) = target {
                gui.view_realtime_avg_line = !gui.view_realtime_avg_line;
            }
        }
        "view.spectrogram_rois.compact" => {
            if let Some((gui, _, _)) = target {
                gui.view_spectrogram_rois_compact = !gui.view_spectrogram_rois_compact;
            }
        }
        "view.spectrum.cursor_emissions" => {
            if let Some((_, _, core)) = target {
                let mut s = core.settings.write_settings();
                s.temp.spectrum_view_emission_lines_to_cursor =
                    !s.temp.spectrum_view_emission_lines_to_cursor;
            }
        }
        "view.spectrum.roi_labels" => {
            if let Some((_, _, core)) = target {
                let mut s = core.settings.write_settings();
                s.temp.spectrum_view_show_roi_labels = !s.temp.spectrum_view_show_roi_labels;
            }
        }
        "view.spectrum.uncertainty_band" => {
            if let Some((_, _, core)) = target {
                let mut s = core.settings.write_settings();
                s.temp.spectrum_view_show_uncertainty_band =
                    !s.temp.spectrum_view_show_uncertainty_band;
            }
        }
        "view.spectrum.tabbed" => {
            if let Some((gui, _, core)) = target {
                gui.set_spectrum_tabbed(core, true);
            }
        }
        "view.spectrum.combined" => {
            if let Some((gui, _, core)) = target {
                gui.set_spectrum_tabbed(core, false);
            }
        }
        // Detector
        "detector.acquisition.start" => {
            if let Some((gui, _, core)) = target {
                let active: Vec<String> = core
                    .run_manager()
                    .list_devices()
                    .into_iter()
                    .filter(|name| {
                        core.run_manager().device_state(name) == Some(DeviceState::Connected)
                    })
                    .collect();
                if !active.is_empty() {
                    gui.acquiring_devices.extend(active);
                    gui.pending_commands.push(AppCommand::StartAcquisitionAll);
                }
            }
        }
        "detector.acquisition.stop" => {
            if let Some((gui, _, _)) = target {
                gui.acquiring_devices.clear();
                gui.pending_commands.push(AppCommand::StopAcquisitionAll);
            }
        }
        "detector.reset_all" => {
            if let Some((gui, _, _)) = target {
                gui.modal_stack
                    .push(Modal::root(ModalKind::Confirm(ConfirmModal::new(
                        "Confirm",
                        "Reset the accumulated spectrum of all connected devices?",
                        ConfirmAction::ResetAllSpectra,
                    ))));
            }
        }
        "detector.disconnect_all" => {
            if let Some((gui, _, _)) = target {
                gui.modal_stack
                    .push(Modal::root(ModalKind::Confirm(ConfirmModal::new(
                        "Confirm",
                        "Disconnect all devices?",
                        ConfirmAction::DisconnectAll,
                    ))));
            }
        }
        // Devices
        "devices.usb.open" => {
            if let Some((gui, ctx, core)) = target {
                gui.open_connections_hub(ctx, core, ConnectionTab::Usb);
            }
        }
        "devices.ble.open" => {
            if let Some((gui, ctx, core)) = target {
                gui.open_connections_hub(ctx, core, ConnectionTab::Ble);
            }
        }
        "devices.network.open" => {
            if let Some((gui, ctx, core)) = target {
                gui.open_connections_hub(ctx, core, ConnectionTab::Network);
            }
        }
        "devices.serial.open" => {
            if let Some((gui, ctx, core)) = target {
                gui.open_connections_hub(ctx, core, ConnectionTab::Serial);
            }
        }
        "devices.serial_gps.open" => {
            if let Some((gui, ctx, core)) = target {
                gui.open_connections_hub(ctx, core, ConnectionTab::SerialGps);
            }
        }
        // Gamma Tools
        "gamma.calibration.open" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::Calibration);
            }
        }
        "gamma.resolution.open" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::Resolution);
            }
        }
        "gamma.efficiency.open" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::Efficiency);
            }
        }
        "gamma.deconvolution.open" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::Deconvolution);
            }
        }
        "gamma.peak_features.open" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::PeakFeatures);
            }
        }
        "gamma.snip.open" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::Snip);
            }
        }
        "tools.spectrum_edit.open" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::SpectrumEdit);
            }
        }
        // Tools
        "tools.calc_roi.add" => {
            if let Some((gui, _, _)) = target
                && !gui.workbench.is_locked()
            {
                gui.spectrogram_roi_tab.add_calc_roi();
                let dock_leaf = gui.workbench.find_first_leaf_with_any(&DOCK_PANELS);
                gui.workbench
                    .focus_or_open_in_leaf(PanelId::SpectrogramRois, dock_leaf);
                gui.workbench.save_if_dirty();
            }
        }
        // Panels
        "panel.spectrum.focus" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::Spectrum);
            }
        }
        "panel.spectrogram.focus" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::Spectrogram);
            }
        }
        "panel.map.focus" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::Map);
            }
        }
        "panel.measure.focus" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::Measure);
            }
        }
        "panel.isotopics.focus" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::Isotopics);
            }
        }
        "panel.derivatives.focus" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::SpectrumDerivatives);
            }
        }
        "panel.spectrum_rois.focus" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::SpectrumRois);
            }
        }
        "panel.spectrogram_rois.focus" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::SpectrogramRois);
            }
        }
        "panel.spectrum_info.focus" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::SpectrumInfo);
            }
        }
        "panel.data_library.focus" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::DataLibrary);
            }
        }
        "panel.calibration.focus" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::Calibration);
            }
        }
        "panel.resolution.focus" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::Resolution);
            }
        }
        "panel.efficiency.focus" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::Efficiency);
            }
        }
        "panel.deconvolution.focus" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::Deconvolution);
            }
        }
        "panel.peak_features.focus" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::PeakFeatures);
            }
        }
        "panel.snip.focus" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::Snip);
            }
        }
        "panel.spectrum_edit.focus" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::SpectrumEdit);
            }
        }
        "panel.real_time.focus" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::RealTimeValues);
            }
        }
        "panel.detectors.focus" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::Detectors);
            }
        }
        "panel.console.focus" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::Console);
            }
        }
        "panel.system_log.focus" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::SystemLog);
            }
        }
        "panel.inspector.focus" => {
            if let Some((gui, _, _)) = target {
                gui.focus_or_open_panel(PanelId::Inspector);
            }
        }
        // Workspace presets
        "workspace.preset.analysis" => {
            if let Some((gui, ctx, _)) = target {
                gui.select_workspace_preset(ctx, "analysis");
            }
        }
        "workspace.preset.survey" => {
            if let Some((gui, ctx, _)) = target {
                gui.select_workspace_preset(ctx, "survey");
            }
        }
        "workspace.preset.calibration" => {
            if let Some((gui, ctx, _)) = target {
                gui.select_workspace_preset(ctx, "calibration");
            }
        }
        "workspace.preset.measure" => {
            if let Some((gui, ctx, _)) = target {
                gui.select_workspace_preset(ctx, "measure");
            }
        }
        "workspace.preset.reset" => {
            if let Some((gui, ctx, _)) = target {
                gui.reset_active_workspace_preset(ctx);
            }
        }
        // Options
        "options.settings.open" => {
            if let Some((gui, _, core)) = target
                && !gui.settings_dialog.open
            {
                gui.settings_dialog
                    .open_with(&core.settings.read_settings());
            }
        }
        "options.si_mode.toggle" => {
            if let Some((gui, _, _)) = target {
                let (message, action) = if !gui.si_mode {
                    (
                        "Are you sure you want to enter Si-mode?",
                        ConfirmAction::EnterSiMode,
                    )
                } else {
                    (
                        "Are you sure you want to exit Si-mode?",
                        ConfirmAction::ExitSiMode,
                    )
                };
                gui.modal_stack
                    .push(Modal::root(ModalKind::Confirm(ConfirmModal::new(
                        "Confirm", message, action,
                    ))));
            }
        }
        "options.command_palette.open" => {
            if let Some((gui, ctx, _)) = target {
                egui::Popup::close_all(ctx);
                gui.command_palette.toggle();
                if gui.command_palette.is_open() {
                    gui.close_connections_hub();
                }
            }
        }
        // Help
        "help.documentation.open" => {
            if let Some((gui, _, _)) = target {
                gui.documentation_dialog.open();
            }
        }
        "help.bibliography.open" => {
            if let Some((gui, _, _)) = target {
                gui.bibliography_dialog.open();
            }
        }
        "help.about.show" => {
            if let Some((gui, _, _)) = target {
                gui.modal_stack
                    .push(Modal::root(ModalKind::Info(InfoModal::new(
                        "About",
                        "LuRaCs - Lund University radiation computing suite\n\n\
                         A free and open source tool for measuring and analysing \
                         radiation spectra.\n\n\
                         Created by Erik Ewald & Malte Axner\n\n\
                         Source code licenced under GPL-3.0\n\
                         Documentation & Images licenced under CC BY-SA 4.0",
                    ))));
            }
        }
        other => {
            debug_assert!(
                false,
                "unhandled CommandRegistry id in Gui::execute_command_id: {other}"
            );
            return false;
        }
    }
    true
}

#[cfg(test)]
pub fn is_command_id_handled(command_id: &str) -> bool {
    dispatch_command_id(None, command_id)
}

impl Gui {
    pub(crate) fn execute_command_id(
        &mut self,
        ctx: &egui::Context,
        core: &AppCore,
        command_id: &str,
    ) -> bool {
        dispatch_command_id(Some((self, ctx, core)), command_id)
    }

    pub(super) fn execute_palette_command(
        &mut self,
        ctx: &egui::Context,
        core: &AppCore,
        cmd: PaletteCommand,
    ) {
        match cmd {
            PaletteCommand::Command(command_id) => {
                self.execute_command_id(ctx, core, command_id);
            }
            PaletteCommand::SelectUserPreset(id) => {
                self.select_workspace_preset(ctx, &id);
            }
            PaletteCommand::OpenRecentFile(path) => {
                self.pending_commands
                    .push(AppCommand::ImportPaths { paths: vec![path] });
            }
            PaletteCommand::RetryBluetooth(name) => {
                self.pending_commands
                    .push(AppCommand::RetryBluetooth { name });
            }
        }
    }

    pub(super) fn handle_confirm_action(
        &mut self,
        ctx: &egui::Context,
        core: &AppCore,
        action: ConfirmAction,
    ) {
        match action {
            ConfirmAction::ResetAllSpectra => {
                self.pending_commands.push(AppCommand::ResetAllSpectra);
            }
            ConfirmAction::DisconnectAll => {
                self.acquiring_devices.clear();
                self.pending_commands.push(AppCommand::DisconnectAllDevices);
            }
            ConfirmAction::ClearAllRois => {
                self.pending_commands.push(AppCommand::ClearAllRois);
            }
            ConfirmAction::EnterSiMode => self.set_si_mode(true),
            ConfirmAction::ExitSiMode => self.set_si_mode(false),
            ConfirmAction::DiscardSettingsChanges => {
                if let Some(tm) = core.theme_manager() {
                    self.settings_dialog.discard_and_close(ctx, tm.registry());
                } else {
                    self.settings_dialog.open = false;
                }
            }
            ConfirmAction::MapOnlineSource {
                url,
                is_vector,
                ctx,
            } => {
                self.map_screen.set_online_source(&url, is_vector, &ctx);
            }
            ConfirmAction::MeasureChangeDetector(new_det) => {
                self.measure_screen.reset_all_measurements();
                self.measure_screen.set_detector(new_det);
            }
            ConfirmAction::MeasureStartWithoutTimeLimit => {
                self.measure_screen.start_measuring();
            }
            ConfirmAction::MeasureClear => {
                self.measure_screen.clear_active_measurement();
            }
            ConfirmAction::ConfirmQuit => {
                if let Some(guard) = &mut self.close_guard {
                    let mut step = guard.answer_all(craft_quit::CloseAnswer::DontSave);
                    while let craft_quit::GuardStep::Discard(_) = step {
                        step = guard.discarded();
                    }
                }
                self.close_guard = None;
                self.close_confirmed = true;
                let devices: Vec<String> = self.acquiring_devices.drain().collect();
                for name in devices {
                    self.pending_commands.push(AppCommand::SendDeviceCommand {
                        name,
                        command: DeviceCommand::StopAcquisition,
                    });
                }
                if !craft_quit::quit() {
                    ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
                }
            }
        }
    }

    pub(crate) fn handle_gui_actions(
        &mut self,
        ctx: &egui::Context,
        core: &AppCore,
        actions: Vec<GuiAction>,
    ) {
        let mut app_commands: Vec<AppCommand> = Vec::new();
        for action in actions {
            match action {
                GuiAction::OpenImportDialog => self.open_import_dialog(ctx, core),
                GuiAction::OpenImportBackgroundDialog(target_name) => {
                    self.open_import_background_dialog(ctx, core, target_name);
                }
                GuiAction::OpenSpectrumEdit(spectrum_name) => {
                    self.spectrum_edit_window.open_for_spectrum(spectrum_name);
                    self.focus_or_open_panel(PanelId::SpectrumEdit);
                }
                GuiAction::OpenDataLibrary(None) => {
                    self.focus_or_open_panel(PanelId::DataLibrary);
                }
                GuiAction::OpenDataLibrary(Some(tab)) => {
                    if self.workbench.is_locked() {
                        continue;
                    }
                    let idx = match tab {
                        DataLibraryTab::Spectrum => 0,
                        DataLibraryTab::Spectrogram => 1,
                        DataLibraryTab::Roi => 2,
                        DataLibraryTab::UniqueInstruments => 3,
                        DataLibraryTab::GenericInstruments => 4,
                    };
                    self.data_library.open_tab(idx);
                    self.workbench.focus_or_open(PanelId::DataLibrary);
                    self.workbench.save_if_dirty();
                }
                GuiAction::OpenUsbConnect => {
                    self.open_connections_hub(ctx, core, ConnectionTab::Usb);
                }
                GuiAction::OpenDetectorSettings(name) => {
                    self.settings_dialog
                        .open_for_device(&core.settings.read_settings(), name);
                }
                GuiAction::SelectSpectrogram(name) => {
                    if self.workbench.is_locked() {
                        continue;
                    }
                    self.workbench.selection = SelectionContext::Spectrogram(name.clone());
                    self.spectrogram_screen.selected_spectrogram = Some(name);
                    let screen_leaf = self.workbench.find_first_leaf_with_any(&SCREEN_PANELS);
                    self.workbench
                        .focus_or_open_in_leaf(PanelId::Spectrogram, screen_leaf);
                    self.workbench.save_if_dirty();
                }
                GuiAction::FocusOrOpenPanel(panel) => {
                    self.focus_or_open_panel(panel);
                }
                GuiAction::SetSelection(selection) => {
                    if let SelectionContext::Roi { ref roi_tag, .. } = selection {
                        self.last_selected_roi = Some(roi_tag.clone());
                    }
                    let active_detector = match &selection {
                        SelectionContext::Detector(name) => Some(name.as_str()),
                        _ => None,
                    };
                    self.devices_tab.set_selected_device(active_detector);
                    self.workbench.selection = selection;
                }
                GuiAction::EditRoi { spectrum, roi_tag } => {
                    if self.workbench.is_locked()
                        && !self.workbench.is_panel_open(PanelId::Spectrum)
                    {
                        continue;
                    }
                    let roi = core
                        .spectrum_manager()
                        .spectrum_registry
                        .get(&spectrum)
                        .and_then(|s| s.rois.get(&roi_tag))
                        .or_else(|| core.roi_manager().get_roi(&roi_tag));
                    if let Some(roi) = roi {
                        self.spectrum_screen.sync_spectra(
                            core.spectrum_manager(),
                            core.roi_manager(),
                            self.render_state.as_ref(),
                        );
                        self.spectrum_screen.open_roi_edit(&spectrum, roi);
                        let screen_leaf = self.workbench.find_first_leaf_with_any(&SCREEN_PANELS);
                        self.workbench
                            .focus_or_open_in_leaf(PanelId::Spectrum, screen_leaf);
                        self.workbench.save_if_dirty();
                    }
                }
                GuiAction::Spectrogram(s_cmd) => {
                    self.handle_spectrogram_commands(ctx, core, vec![s_cmd])
                }
                GuiAction::Connection(req) => self.handle_connection_command(core, req),
                GuiAction::SettingsApplied(effects) => {
                    if let Some(scheme) = effects.color_scheme {
                        self.real_time_values_tab.set_color_scheme(scheme);
                        self.spectrogram_roi_tab.set_color_scheme(scheme);
                    }
                    if let Some(len) = effects.spectrogram_history_len {
                        app_commands.push(AppCommand::ResizeSpectrogramDeque(len));
                    }
                    if let Some(kb) = effects.keybindings {
                        self.keymap = luracs_core::Keymap::from_overrides(&kb);
                    }
                }
                GuiAction::ResetBuiltInLayouts => {
                    self.workbench.store.reset_all_built_ins();
                    self.workbench.pre_si_preset_id = None;
                    self.workbench.mark_dirty();
                    self.workbench.save_if_dirty();
                    self.si_mode = self.workbench.store.active_preset_id() == "si_mode";
                    self.toast_with_tone(ToastTone::Success, "Built-in layouts reset to defaults.");
                }
                GuiAction::ExportLayouts(path) => match self.workbench.store.save(&path) {
                    Ok(()) => {
                        self.toast_with_tone(
                            ToastTone::Success,
                            format!("Exported layouts to {}", path.display()),
                        );
                    }
                    Err(err) => {
                        let target = if self.settings_dialog.open {
                            egui::ViewportId::from_hash_of(SettingsDialog::VIEWPORT_ID)
                        } else {
                            egui::ViewportId::ROOT
                        };
                        self.modal_stack.push(Modal::new(
                            target,
                            ModalKind::Info(InfoModal::new(
                                "Export Layouts Failed",
                                format!("Could not save {}: {err}", path.display()),
                            )),
                        ));
                    }
                },
                GuiAction::ImportLayouts(path) => match LayoutStore::load_strict(&path) {
                    Ok(store) => {
                        self.workbench.store = store;
                        self.workbench.pre_si_preset_id = None;
                        self.workbench.mark_dirty();
                        self.workbench.save_if_dirty();
                        self.si_mode = self.workbench.store.active_preset_id() == "si_mode";
                        self.toast_with_tone(
                            ToastTone::Success,
                            format!("Imported layouts from {}", path.display()),
                        );
                    }
                    Err(err) => {
                        let target = if self.settings_dialog.open {
                            egui::ViewportId::from_hash_of(SettingsDialog::VIEWPORT_ID)
                        } else {
                            egui::ViewportId::ROOT
                        };
                        self.modal_stack.push(Modal::new(
                            target,
                            ModalKind::Info(InfoModal::new("Import Layouts Failed", err)),
                        ));
                    }
                },
                GuiAction::AutoSetIsotopicEmissions => {
                    let matches = self.spectrum_screen.match_nuclide_to_rois(
                        core.spectrum_manager(),
                        core.roi_manager(),
                        30.0,
                    );
                    let message = format_match_result(&matches);
                    self.modal_stack
                        .push(Modal::root(ModalKind::Info(InfoModal::new(
                            "Nuclide match",
                            message,
                        ))));
                }
                GuiAction::Command(cmd) => {
                    match cmd.as_ref() {
                        AppCommand::StartAcquisitionAll => {
                            self.acquiring_devices
                                .extend(core.run_manager().list_devices());
                        }
                        AppCommand::StopAcquisitionAll | AppCommand::DisconnectAllDevices => {
                            self.acquiring_devices.clear();
                        }
                        AppCommand::DisconnectDevice { name, .. } => {
                            self.acquiring_devices.remove(name);
                        }
                        AppCommand::SendDeviceCommand { name, command } => match command {
                            DeviceCommand::StartAcquisition => {
                                self.acquiring_devices.insert(name.clone());
                            }
                            DeviceCommand::StopAcquisition => {
                                self.acquiring_devices.remove(name);
                            }
                            _ => {}
                        },
                        _ => {}
                    }
                    app_commands.push(*cmd);
                }
            }
        }
        self.pending_commands.extend(app_commands);
    }

    pub(crate) fn handle_rail_command(
        &mut self,
        ctx: &egui::Context,
        core: &AppCore,
        command_id: &str,
    ) {
        match command_id {
            "panel.data_library.focus" if self.workbench.is_panel_open(PanelId::DataLibrary) => {
                self.workbench.toggle_panel(PanelId::DataLibrary);
                self.workbench.save_if_dirty();
            }
            "panel.detectors.focus" if self.workbench.is_panel_open(PanelId::Detectors) => {
                self.workbench.toggle_panel(PanelId::Detectors);
                self.workbench.save_if_dirty();
            }
            "help.documentation.open" if self.documentation_dialog.open => {
                self.documentation_dialog.open = false;
            }
            "options.settings.open" if self.settings_dialog.open => {
                if self
                    .settings_dialog
                    .request_cancel(&core.settings, &mut self.modal_stack)
                {
                    if let Some(tm) = core.theme_manager() {
                        self.settings_dialog.discard_and_close(ctx, tm.registry());
                    } else {
                        self.settings_dialog.open = false;
                    }
                    let settings_vp = egui::ViewportId::from_hash_of(SettingsDialog::VIEWPORT_ID);
                    self.modal_stack.retain(|m| m.target != settings_vp);
                }
            }
            _ => {
                self.execute_command_id(ctx, core, command_id);
            }
        }
    }

    pub(super) fn handle_ribbon_action(
        &mut self,
        ctx: &egui::Context,
        core: &AppCore,
        action: RibbonAction,
    ) {
        match action {
            RibbonAction::Command(command_id) => {
                self.execute_command_id(ctx, core, command_id);
            }
            RibbonAction::OpenRecentFile(path) => {
                self.pending_commands
                    .push(AppCommand::ImportPaths { paths: vec![path] });
            }
            RibbonAction::RetryBluetooth(name) => {
                self.pending_commands
                    .push(AppCommand::RetryBluetooth { name });
            }
            RibbonAction::SetNormRoi(tag) => {
                let plot_state = match self.spectrum_screen.mode {
                    crate::gui::PlotMode::Combined => &mut self.spectrum_screen.combined,
                    crate::gui::PlotMode::Tabbed => self
                        .spectrum_screen
                        .current_tab
                        .as_deref()
                        .and_then(|name| self.spectrum_screen.tabs.get_mut(name))
                        .unwrap_or(&mut self.spectrum_screen.combined),
                };
                luracs_egui_kit::spectrum_plot::set_norm_roi(
                    plot_state,
                    core.spectrum_manager(),
                    core.roi_manager(),
                    tag,
                );
            }
            RibbonAction::SelectPreset(id) => {
                self.select_workspace_preset(ctx, &id);
            }
            RibbonAction::SavePresetAs(name) => {
                self.workbench.store.save_current_as(&name);
                self.workbench.mark_dirty();
                self.workbench.save_if_dirty();
                self.toast_with_tone(ToastTone::Success, format!("Saved layout \"{name}\""));
            }
            RibbonAction::RenameUserPreset { id, new_name } => {
                if self.workbench.store.rename_user_preset(&id, &new_name) {
                    self.workbench.mark_dirty();
                    self.workbench.save_if_dirty();
                    self.toast_with_tone(
                        ToastTone::Success,
                        format!("Renamed layout to \"{new_name}\""),
                    );
                }
            }
            RibbonAction::DeleteUserPreset(id) => {
                if self.workbench.store.delete_user_preset(&id) {
                    self.workbench.mark_dirty();
                    self.workbench.save_if_dirty();
                }
            }
            RibbonAction::ToggleConnectionsHub => {
                if self.connections_hub.is_open() {
                    self.close_connections_hub();
                } else {
                    let tab = self.connections_hub.active_tab();
                    self.open_connections_hub(ctx, core, tab);
                }
            }
            RibbonAction::ToggleAcquisition => {
                let active: Vec<String> = core
                    .run_manager()
                    .list_devices()
                    .into_iter()
                    .filter(|name| {
                        core.run_manager().device_state(name) == Some(DeviceState::Connected)
                    })
                    .collect();
                if !self.acquiring_devices.is_empty() {
                    self.acquiring_devices.clear();
                    self.pending_commands.push(AppCommand::StopAcquisitionAll);
                } else if !active.is_empty() {
                    self.acquiring_devices.extend(active);
                    self.pending_commands.push(AppCommand::StartAcquisitionAll);
                } else {
                    self.acquiring_devices.clear();
                }
            }
            RibbonAction::GpsStatusClicked => {
                if core.run_manager().has_gps() || self.map_screen.gps_connected() {
                    self.focus_or_open_panel(PanelId::Map);
                    self.workbench.selection = SelectionContext::Map;
                } else {
                    self.open_connections_hub(ctx, core, ConnectionTab::SerialGps);
                }
            }
        }
    }
}
