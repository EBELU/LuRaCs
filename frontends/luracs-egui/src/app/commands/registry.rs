//! Exhaustive `CommandRegistry` ID dispatch table for [`Gui`].

use eframe::egui;
use luracs_clients::DeviceState;
use luracs_core::settings::SharedSettingsExt as _;
use luracs_core::{AppCommand, AppCore};

use crate::app::{DOCK_PANELS, Gui};
use crate::gui::workbench::{ConnectionTab, PanelId};
use crate::gui::{
    ConfirmAction, ConfirmModal, InfoModal, MenuFileResult, Modal, ModalKind,
    build_export_library_dialog, build_import_library_dialog,
};

type CommandHandler = fn(&mut Gui, &egui::Context, &AppCore);

/// Single exhaustive dispatch table for every [`CommandRegistry`](luracs_core::command_registry::CommandRegistry) ID.
///
/// When `target` is `Some((gui, ctx, core))`, executes the command and returns `true`.
/// When `target` is `None` (tests), checks whether `command_id` is handled without side effects.
// INVARIANT: Every ID registered in `CommandRegistry::all()` must have a match
// arm here; unit tests verify exhaustiveness via `is_command_id_handled`.
pub(super) fn dispatch_command_id(
    target: Option<(&mut Gui, &egui::Context, &AppCore)>,
    command_id: &str,
) -> bool {
    if let Some(panel) = panel_for_command_id(command_id) {
        if let Some((gui, _, _)) = target {
            gui.focus_or_open_panel(panel);
        }
        return true;
    }
    if let Some(tab) = connection_tab_for_command_id(command_id) {
        if let Some((gui, ctx, core)) = target {
            gui.open_connections_hub(ctx, core, tab);
        }
        return true;
    }
    if let Some(preset) = workspace_preset_for_command_id(command_id) {
        if let Some((gui, ctx, _)) = target {
            gui.select_workspace_preset(ctx, preset);
        }
        return true;
    }
    if let Some(handler) = command_handler_for_id(command_id) {
        if let Some((gui, ctx, core)) = target {
            handler(gui, ctx, core);
        }
        return true;
    }
    debug_assert!(
        false,
        "unhandled CommandRegistry id in Gui::execute_command_id: {command_id}"
    );
    false
}

#[cfg(test)]
pub(crate) fn is_command_id_handled(command_id: &str) -> bool {
    dispatch_command_id(None, command_id)
}

fn command_handler_for_id(command_id: &str) -> Option<CommandHandler> {
    file_command_handler(command_id)
        .or_else(|| view_command_handler(command_id))
        .or_else(|| detector_or_tool_command_handler(command_id))
        .or_else(|| options_or_help_command_handler(command_id))
}

fn connection_tab_for_command_id(command_id: &str) -> Option<ConnectionTab> {
    match command_id {
        "file.drivers.open" => Some(ConnectionTab::Drivers),
        "devices.usb.open" => Some(ConnectionTab::Usb),
        "devices.ble.open" => Some(ConnectionTab::Ble),
        "devices.network.open" => Some(ConnectionTab::Network),
        "devices.serial.open" => Some(ConnectionTab::Serial),
        "devices.serial_gps.open" => Some(ConnectionTab::SerialGps),
        _ => None,
    }
}

fn detector_or_tool_command_handler(command_id: &str) -> Option<CommandHandler> {
    match command_id {
        "detector.acquisition.start" => Some(start_acquisition_all),
        "detector.acquisition.stop" => Some(|gui, _, _| {
            gui.acquiring_devices.clear();
            gui.pending_commands.push(AppCommand::StopAcquisitionAll);
        }),
        "detector.reset_all" => Some(|gui, _, _| {
            gui.modal_stack
                .push(Modal::root(ModalKind::Confirm(ConfirmModal::new(
                    "Confirm",
                    "Reset the accumulated spectrum of all connected devices?",
                    ConfirmAction::ResetAllSpectra,
                ))));
        }),
        "detector.disconnect_all" => Some(|gui, _, _| {
            gui.modal_stack
                .push(Modal::root(ModalKind::Confirm(ConfirmModal::new(
                    "Confirm",
                    "Disconnect all devices?",
                    ConfirmAction::DisconnectAll,
                ))));
        }),
        "tools.calc_roi.add" => Some(add_calc_roi),
        _ => None,
    }
}

fn file_command_handler(command_id: &str) -> Option<CommandHandler> {
    match command_id {
        "file.import" => Some(Gui::open_import_dialog),
        "file.data_library.export" => Some(|gui, ctx, core| {
            let dlg = build_export_library_dialog(&core.io_manager().exporter.last_opened_dir);
            gui.menu_file_dialog
                .slot
                .ask_save(ctx, dlg, MenuFileResult::ExportLibrary);
        }),
        "file.data_library.import" => Some(|gui, ctx, core| {
            let dlg = build_import_library_dialog(&core.io_manager().importer.last_opened_dir);
            gui.menu_file_dialog
                .slot
                .ask_file(ctx, dlg, MenuFileResult::ImportLibrary);
        }),
        "file.location.show" => Some(|gui, _, core| {
            let path = core.settings.read_settings().paths.appdata.clone();
            gui.modal_stack
                .push(Modal::root(ModalKind::Info(InfoModal::new(
                    "File Location",
                    format!("Application data directory:\n{}", path.display()),
                ))));
        }),
        "file.drivers.import" => Some(|gui, ctx, _| {
            let dlg = crate::gui::FileDialog::open_many().title("Import driver files");
            gui.menu_file_dialog
                .slot
                .ask_files(ctx, dlg, MenuFileResult::ImportDrivers);
        }),
        "file.recent.clear" => Some(|_, _, core| {
            core.settings.write_settings().session.recent_files.clear();
        }),
        "file.exit" => Some(|_, ctx, _| {
            craft_quit::on_menu_event(ctx, craft_quit::QUIT_MENU_ID);
        }),
        _ => None,
    }
}

fn options_or_help_command_handler(command_id: &str) -> Option<CommandHandler> {
    match command_id {
        "workspace.preset.reset" => Some(|gui, ctx, _| gui.reset_active_workspace_preset(ctx)),
        "options.settings.open" => Some(open_settings_dialog),
        "options.si_mode.toggle" => Some(toggle_si_mode_confirm),
        "options.command_palette.open" => Some(toggle_command_palette),
        "help.documentation.open" => Some(|gui, _, _| gui.documentation_dialog.open()),
        "help.bibliography.open" => Some(|gui, _, _| gui.bibliography_dialog.open()),
        "help.about.show" => Some(|gui, _, _| {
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
        }),
        _ => None,
    }
}

fn panel_for_command_id(command_id: &str) -> Option<PanelId> {
    match command_id {
        "file.data_library.open" | "panel.data_library.focus" => Some(PanelId::DataLibrary),
        "gamma.calibration.open" | "panel.calibration.focus" => Some(PanelId::Calibration),
        "gamma.resolution.open" | "panel.resolution.focus" => Some(PanelId::Resolution),
        "gamma.efficiency.open" | "panel.efficiency.focus" => Some(PanelId::Efficiency),
        "gamma.deconvolution.open" | "panel.deconvolution.focus" => Some(PanelId::Deconvolution),
        "gamma.peak_features.open" | "panel.peak_features.focus" => Some(PanelId::PeakFeatures),
        "gamma.snip.open" | "panel.snip.focus" => Some(PanelId::Snip),
        "tools.spectrum_edit.open" | "panel.spectrum_edit.focus" => Some(PanelId::SpectrumEdit),
        "panel.spectrum.focus" => Some(PanelId::Spectrum),
        "panel.spectrogram.focus" => Some(PanelId::Spectrogram),
        "panel.map.focus" => Some(PanelId::Map),
        "panel.measure.focus" => Some(PanelId::Measure),
        "panel.isotopics.focus" => Some(PanelId::Isotopics),
        "panel.derivatives.focus" => Some(PanelId::SpectrumDerivatives),
        "panel.spectrum_rois.focus" => Some(PanelId::SpectrumRois),
        "panel.spectrogram_rois.focus" => Some(PanelId::SpectrogramRois),
        "panel.spectrum_info.focus" => Some(PanelId::SpectrumInfo),
        "panel.real_time.focus" => Some(PanelId::RealTimeValues),
        "panel.detectors.focus" => Some(PanelId::Detectors),
        "panel.console.focus" => Some(PanelId::Console),
        "panel.system_log.focus" => Some(PanelId::SystemLog),
        "panel.inspector.focus" => Some(PanelId::Inspector),
        _ => None,
    }
}

fn view_command_handler(command_id: &str) -> Option<CommandHandler> {
    match command_id {
        "view.map.track_location" => Some(|gui, _, _| {
            gui.map_screen.track_current_location = !gui.map_screen.track_current_location;
        }),
        "view.map.move_current" => Some(|gui, _, _| gui.map_screen.move_to_current()),
        "view.map.move_start" => Some(|gui, _, _| gui.map_screen.move_to_start()),
        "view.map.move_end" => Some(|gui, _, _| gui.map_screen.move_to_end()),
        "view.real_time.mark_average" => Some(|gui, _, _| {
            gui.view_realtime_avg_line = !gui.view_realtime_avg_line;
        }),
        "view.spectrogram_rois.compact" => Some(|gui, _, _| {
            gui.view_spectrogram_rois_compact = !gui.view_spectrogram_rois_compact;
        }),
        "view.spectrum.cursor_emissions" => Some(|_, _, core| {
            let mut settings = core.settings.write_settings();
            settings.temp.spectrum_view_emission_lines_to_cursor =
                !settings.temp.spectrum_view_emission_lines_to_cursor;
        }),
        "view.spectrum.roi_labels" => Some(|_, _, core| {
            let mut settings = core.settings.write_settings();
            settings.temp.spectrum_view_show_roi_labels =
                !settings.temp.spectrum_view_show_roi_labels;
        }),
        "view.spectrum.uncertainty_band" => Some(|_, _, core| {
            let mut settings = core.settings.write_settings();
            settings.temp.spectrum_view_show_uncertainty_band =
                !settings.temp.spectrum_view_show_uncertainty_band;
        }),
        "view.spectrum.tabbed" => Some(|gui, _, core| gui.set_spectrum_tabbed(core, true)),
        "view.spectrum.combined" => Some(|gui, _, core| gui.set_spectrum_tabbed(core, false)),
        "view.inspector.toggle" => Some(toggle_inspector_panel),
        _ => None,
    }
}

fn workspace_preset_for_command_id(command_id: &str) -> Option<&'static str> {
    match command_id {
        "workspace.preset.default" => Some("default"),
        "workspace.preset.analysis" => Some("analysis"),
        "workspace.preset.survey" => Some("survey"),
        "workspace.preset.calibration" => Some("calibration"),
        "workspace.preset.measure" => Some("measure"),
        _ => None,
    }
}

fn add_calc_roi(gui: &mut Gui, _: &egui::Context, _: &AppCore) {
    if !gui.workbench.is_locked() {
        gui.spectrogram_roi_tab.add_calc_roi();
        let dock_leaf = gui.workbench.find_first_leaf_with_any(&DOCK_PANELS);
        gui.workbench
            .focus_or_open_in_leaf(PanelId::SpectrogramRois, dock_leaf);
        gui.workbench.save_if_dirty();
    }
}

fn open_settings_dialog(gui: &mut Gui, _: &egui::Context, core: &AppCore) {
    if !gui.settings_dialog.open {
        gui.settings_dialog
            .open_with(&core.settings.read_settings());
    }
}

fn start_acquisition_all(gui: &mut Gui, _: &egui::Context, core: &AppCore) {
    let active: Vec<String> = core
        .run_manager()
        .list_devices()
        .into_iter()
        .filter(|name| core.run_manager().device_state(name) == Some(DeviceState::Connected))
        .collect();
    if !active.is_empty() {
        gui.acquiring_devices.extend(active);
        gui.pending_commands.push(AppCommand::StartAcquisitionAll);
    }
}

fn toggle_command_palette(gui: &mut Gui, ctx: &egui::Context, _: &AppCore) {
    egui::Popup::close_all(ctx);
    gui.command_palette.toggle();
    if gui.command_palette.is_open() {
        gui.close_connections_hub();
    }
}

fn toggle_inspector_panel(gui: &mut Gui, _: &egui::Context, _: &AppCore) {
    if gui.workbench.is_panel_open(PanelId::Inspector) {
        if !gui.workbench.is_locked() {
            gui.workbench.remove_tab(PanelId::Inspector);
            gui.workbench.save_if_dirty();
        }
    } else {
        gui.focus_or_open_panel(PanelId::Inspector);
    }
}

fn toggle_si_mode_confirm(gui: &mut Gui, _: &egui::Context, _: &AppCore) {
    let (message, action) = if gui.si_mode {
        (
            "Are you sure you want to exit Si-mode?",
            ConfirmAction::ExitSiMode,
        )
    } else {
        (
            "Are you sure you want to enter Si-mode?",
            ConfirmAction::EnterSiMode,
        )
    };
    gui.modal_stack
        .push(Modal::root(ModalKind::Confirm(ConfirmModal::new(
            "Confirm", message, action,
        ))));
}
