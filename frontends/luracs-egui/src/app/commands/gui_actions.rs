//! [`GuiAction`] dispatch, selection synchronization, and layout import/export helpers for [`Gui`].

use eframe::egui;
use luracs_clients::DeviceCommand;
use luracs_core::settings::SharedSettingsExt as _;
use luracs_core::{AppCommand, AppCore};

use crate::app::{Gui, SCREEN_PANELS, ToastTone};
use crate::gui::workbench::{ConnectionTab, LayoutStore, PanelId, SelectionContext};
use crate::gui::{
    DataLibraryTab, GuiAction, InfoModal, Modal, ModalKind, SettingsDialog, format_match_result,
};

impl Gui {
    pub(in crate::app) fn apply_gui_selection(&mut self, selection: SelectionContext) {
        if let SelectionContext::Roi { roi_tag, .. } = &selection {
            self.selection_sync.selected_roi = Some(roi_tag.clone());
        }
        let active_detector = match &selection {
            SelectionContext::Detector(name) => Some(name.as_str()),
            SelectionContext::None
            | SelectionContext::Spectrum(_)
            | SelectionContext::CombinedSpectra
            | SelectionContext::Roi { .. }
            | SelectionContext::Spectrogram(_)
            | SelectionContext::Map => None,
        };
        self.devices_tab.set_selected_device(active_detector);
        self.workbench.selection = selection;
    }

    fn export_layouts(&mut self, path: &std::path::Path) {
        match self.workbench.store.save(path) {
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
            self.handle_single_gui_action(ctx, core, action, &mut app_commands);
        }
        self.pending_commands.extend(app_commands);
    }

    fn handle_single_gui_action(
        &mut self,
        ctx: &egui::Context,
        core: &AppCore,
        action: GuiAction,
        app_commands: &mut Vec<AppCommand>,
    ) {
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
            GuiAction::OpenDataLibrary(Some(tab)) => self.open_data_library_tab(tab),
            GuiAction::OpenUsbConnect => {
                self.open_connections_hub(ctx, core, ConnectionTab::Usb);
            }
            GuiAction::OpenDetectorSettings(name) => {
                self.settings_dialog
                    .open_for_device(&core.settings.read_settings(), name);
            }
            GuiAction::SelectSpectrogram(name) => {
                if !self.workbench.is_locked() {
                    self.workbench.selection = SelectionContext::Spectrogram(name.clone());
                    self.spectrogram_screen.selected_spectrogram = Some(name);
                    let screen_leaf = self.workbench.find_first_leaf_with_any(&SCREEN_PANELS);
                    self.workbench
                        .focus_or_open_in_leaf(PanelId::Spectrogram, screen_leaf);
                    self.workbench.save_if_dirty();
                }
            }
            GuiAction::FocusOrOpenPanel(panel) => self.focus_or_open_panel(panel),
            GuiAction::SetSelection(selection) => self.apply_gui_selection(selection),
            GuiAction::EditRoi { spectrum, roi_tag } => {
                self.open_roi_editor(core, &spectrum, &roi_tag);
            }
            GuiAction::Spectrogram(s_cmd) => {
                self.handle_spectrogram_commands(ctx, core, vec![s_cmd]);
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
            GuiAction::ExportLayouts(path) => self.export_layouts(&path),
            GuiAction::ImportLayouts(path) => self.import_layouts(&path),
            GuiAction::AutoSetIsotopicEmissions => {
                let message = if core
                    .spectrum_manager()
                    .nuclide_library
                    .selected()
                    .is_empty()
                {
                    "Select one or more nuclides in Isotopics before running Auto Set Emissions."
                        .to_owned()
                } else {
                    let matches = self.spectrum_screen.match_nuclide_to_rois(
                        core.spectrum_manager(),
                        core.roi_manager(),
                        30.0,
                    );
                    format_match_result(&matches)
                };
                self.modal_stack
                    .push(Modal::root(ModalKind::Info(InfoModal::new(
                        "Nuclide match",
                        message,
                    ))));
            }
            GuiAction::Command(cmd) => {
                self.track_command_acquisition(core, cmd.as_ref());
                app_commands.push(*cmd);
            }
        }
    }

    fn import_layouts(&mut self, path: &std::path::Path) {
        match LayoutStore::load_strict(path) {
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
        }
    }

    fn open_data_library_tab(&mut self, tab: DataLibraryTab) {
        if self.workbench.is_locked() {
            return;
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

    fn open_roi_editor(&mut self, core: &AppCore, spectrum: &str, roi_tag: &str) {
        if self.workbench.is_locked() && !self.workbench.is_panel_open(PanelId::Spectrum) {
            return;
        }
        let roi = core
            .spectrum_manager()
            .spectrum_registry
            .get(spectrum)
            .and_then(|spec| spec.rois.get(roi_tag))
            .or_else(|| core.roi_manager().get_roi(roi_tag));
        if let Some(roi) = roi {
            self.spectrum_screen.sync_spectra(
                core.spectrum_manager(),
                core.roi_manager(),
                self.render_state.as_ref(),
            );
            self.spectrum_screen.open_roi_edit(spectrum, roi);
            let screen_leaf = self.workbench.find_first_leaf_with_any(&SCREEN_PANELS);
            self.workbench
                .focus_or_open_in_leaf(PanelId::Spectrum, screen_leaf);
            self.workbench.save_if_dirty();
        }
    }

    fn track_command_acquisition(&mut self, core: &AppCore, cmd: &AppCommand) {
        if matches!(cmd, AppCommand::StartAcquisitionAll) {
            self.acquiring_devices
                .extend(core.run_manager().list_devices());
        } else if matches!(
            cmd,
            AppCommand::StopAcquisitionAll | AppCommand::DisconnectAllDevices
        ) {
            self.acquiring_devices.clear();
        } else if let AppCommand::DisconnectDevice { name, .. } = cmd {
            self.acquiring_devices.remove(name);
        } else if let AppCommand::SendDeviceCommand { name, command } = cmd {
            if matches!(command, DeviceCommand::StartAcquisition) {
                self.acquiring_devices.insert(name.clone());
            } else if matches!(command, DeviceCommand::StopAcquisition) {
                self.acquiring_devices.remove(name);
            }
        }
    }
}
