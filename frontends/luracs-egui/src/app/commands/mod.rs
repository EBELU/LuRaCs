//! Exhaustive `CommandRegistry` dispatch and UI action/ribbon/rail handlers for [`Gui`].

mod gui_actions;
mod registry;

use eframe::egui;
use luracs_clients::DeviceCommand;
use luracs_core::{AppCommand, AppCore};

#[cfg(test)]
pub(crate) use registry::is_command_id_handled;

use super::{Gui, ToastTone};
use crate::gui::workbench::{ConnectionTab, PaletteCommand, PanelId, RibbonAction, SelectionContext};
use crate::gui::ConfirmAction;
#[cfg(test)]
use crate::gui::SettingsDialog;

impl Gui {
    pub(crate) fn execute_command_id(
        &mut self,
        ctx: &egui::Context,
        core: &AppCore,
        command_id: &str,
    ) -> bool {
        registry::dispatch_command_id(Some((self, ctx, core)), command_id)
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
                ctx: map_ctx,
            } => {
                self.map_screen.set_online_source(&url, is_vector, &map_ctx);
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
                if let Some(guard) = &mut self.close_state.guard {
                    let mut step = guard.answer_all(craft_quit::CloseAnswer::DontSave);
                    while let craft_quit::GuardStep::Discard(_) = step {
                        step = guard.discarded();
                    }
                }
                self.close_state.guard = None;
                self.close_state.confirmed = true;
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

    #[cfg(test)]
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
                    self.modal_stack.retain(|modal| modal.target != settings_vp);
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
