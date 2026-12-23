//! Per-frame workbench rendering, top chrome, overlays, floating dialogs, modals, and shortcuts.

use craft_ui_contract::contract::Bind;
use craft_ui_panels::docking::DockConfig;
use craft_ui_patterns::patterns::dock::DockArea;
use craft_ui_widgets::tabs::PanelTabLook;
use eframe::egui;
use luracs_clients::DeviceState;
use luracs_core::settings::SharedSettingsExt as _;
use luracs_core::{AppCommand, AppCore};

use super::shortcuts::{consume_exact_chord, is_chord_function_key, poll_global_shortcut_command_id};
use super::{Gui, WORKBENCH_DOCK_ID};
use crate::gui::workbench::{
    ConnectionTab, ConnectionsHubContext, DockModalState, PanelId, RibbonTelemetry,
    WorkbenchTabViewer, render_menu_bar, render_options_bar, workspace_remove_panel,
};
use crate::gui::{
    GuiAction, MenuBarViewState, Modal, ModalKind, PlotMode, render_modals_in_stack,
};
use crate::theme_egui::tokens_from_ctx;

impl Gui {
    fn build_menu_state(
        &mut self,
        core: &AppCore,
        has_spectrum: bool,
        has_detector: bool,
    ) -> MenuBarViewState {
        let (active_norm_roi, norm_roi_options) = {
            let plot_state = match self.spectrum_screen.mode {
                PlotMode::Combined => &mut self.spectrum_screen.combined,
                PlotMode::Tabbed => self
                    .spectrum_screen
                    .current_tab
                    .as_deref()
                    .and_then(|name| self.spectrum_screen.tabs.get_mut(name))
                    .unwrap_or(&mut self.spectrum_screen.combined),
            };
            luracs_egui_kit::spectrum_plot::sync_norm_roi(plot_state, core.roi_manager());
            (
                plot_state.norm_roi.clone(),
                luracs_egui_kit::spectrum_plot::norm_roi_options(
                    plot_state.owned_spectrum.as_deref(),
                    core.roi_manager(),
                ),
            )
        };
        let settings = core.settings.read_settings();
        MenuBarViewState {
            active_norm_roi,
            availability: luracs_core::command_registry::AvailabilityContext {
                has_detector,
                has_spectrum,
                si_mode: self.si_mode,
            },
            keymap: self.keymap.clone(),
            norm_roi_options,
            recent_connections: settings.connections.recent.iter().cloned().collect(),
            recent_files: settings.session.recent_files.clone(),
            show_inspector: self.workbench.is_panel_open(PanelId::Inspector),
            si_mode: self.si_mode,
            spectrum_flags: crate::gui::MenuBarSpectrumFlags {
                show_cursor_emissions: settings.temp.spectrum_view_emission_lines_to_cursor,
                show_roi_labels: settings.temp.spectrum_view_show_roi_labels,
                show_uncertainty_band: settings.temp.spectrum_view_show_uncertainty_band,
            },
            track_current_location: self.map_screen.track_current_location,
            view_flags: crate::gui::MenuBarViewFlags {
                tabbed_spectrum_view: settings.plotting.tabbed_spectrum_view,
                view_realtime_avg_line: self.view_realtime_avg_line,
                view_spectrogram_rois_compact: self.view_spectrogram_rois_compact,
            },
        }
    }

    fn build_ribbon_telemetry(
        &mut self,
        core: &AppCore,
        connected_devices: Vec<String>,
    ) -> RibbonTelemetry {
        self.acquiring_devices.retain(|name| {
            connected_devices.iter().any(|dev| dev == name)
                && !matches!(
                    core.run_manager().device_state(name),
                    Some(
                        DeviceState::Stopping
                            | DeviceState::Stopped
                            | DeviceState::ConnectionLost
                            | DeviceState::ConnectionFailed
                            | DeviceState::Error
                    )
                )
        });
        let device_states: Vec<(String, DeviceState)> = connected_devices
            .iter()
            .map(|name| {
                let st = core
                    .run_manager()
                    .device_state(name)
                    .unwrap_or(DeviceState::Connected);
                (name.clone(), st)
            })
            .collect();
        let primary_active = device_states
            .iter()
            .find(|(_, st)| *st == DeviceState::Connected)
            .map(|(name, _)| name);
        let cps = primary_active.and_then(|name| {
            self.real_time_values_tab
                .cps_buffers
                .get(name)
                .and_then(|buf| buf.iter().rev().copied().find(|val| val.is_finite()))
        });
        let dose_rate_usv_h = primary_active.and_then(|name| {
            self.real_time_values_tab
                .dr_buffers
                .get(name)
                .and_then(|buf| buf.iter().rev().copied().find(|val| val.is_finite()))
        });
        RibbonTelemetry {
            acquiring: !self.acquiring_devices.is_empty(),
            gps_connected: core.run_manager().has_gps() || self.map_screen.gps_connected(),
            latest_gps: self.map_screen.latest_gps().cloned(),
            connected_devices,
            device_states,
            cps,
            dose_rate_usv_h,
        }
    }

    pub(super) fn close_connections_hub(&mut self) {
        self.bluetooth_window.cancel_scan();
        self.driver_dialog.clear_pending_delete();
        self.connections_hub.close();
    }

    fn collect_gui_actions(&mut self) -> Vec<GuiAction> {
        let mut out = self.spectrum_screen.gui_actions.drain();
        out.extend(self.spectrogram_screen.gui_actions.drain());
        out.extend(self.isotopics_tab.gui_actions.drain());
        out.extend(self.spectrum_info_tab.gui_actions.drain());
        out.extend(self.spectrum_roi_tab.gui_actions.drain());
        out.extend(self.devices_tab.gui_actions.drain());
        out.extend(self.calibration_window.gui_actions.drain());
        out.extend(self.resolution_window.gui_actions.drain());
        out.extend(self.efficiency_window.gui_actions.drain());
        out.extend(self.deconvolution_window.gui_actions.drain());
        out.extend(self.snip_window.gui_actions.drain());
        out.extend(self.spectrum_edit_window.gui_actions.drain());
        out.extend(self.data_library.gui_actions.drain());
        out.extend(self.settings_dialog.gui_actions.drain());
        out.extend(self.console_tab.gui_actions.drain());
        out
    }

    fn compute_modal_state(&self) -> (bool, Option<PanelId>, bool) {
        let raw_root_modal_open =
            crate::gui::modals::has_modal_in_stack(&self.modal_stack, egui::ViewportId::ROOT);
        let active_modal_panel = [
            (self.spectrum_screen.has_open_modal(), PanelId::Spectrum),
            (
                self.spectrogram_screen.has_open_modal(),
                PanelId::Spectrogram,
            ),
            (self.spectrum_roi_tab.is_modal_open(), PanelId::SpectrumRois),
            (self.data_library.has_open_modal(), PanelId::DataLibrary),
            (
                self.deconvolution_window.has_open_modal(),
                PanelId::Deconvolution,
            ),
            (
                self.isotopics_tab.is_filter_overlay_open(),
                PanelId::Isotopics,
            ),
        ]
        .into_iter()
        .find_map(|(open, panel)| (open && self.workbench.is_panel_active(panel)).then_some(panel));
        let driver_modal_open = self.connections_hub.is_open()
            && self.connections_hub.active_tab() == ConnectionTab::Drivers
            && self.driver_dialog.has_open_modal();
        let any_modal_shell_open =
            raw_root_modal_open || active_modal_panel.is_some() || driver_modal_open;
        (
            raw_root_modal_open,
            active_modal_panel,
            any_modal_shell_open,
        )
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<std::path::PathBuf> = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() {
            self.pending_commands
                .push(AppCommand::ImportPaths { paths: dropped });
        }
    }

    fn handle_root_modals_and_close_guard(&mut self, ui: &mut egui::Ui, core: &AppCore) {
        if let Some(action) =
            render_modals_in_stack(ui, &mut self.modal_stack, egui::ViewportId::ROOT)
        {
            self.handle_confirm_action(ui.ctx(), core, action);
        }
        if self.close_state.guard.is_some()
            && !crate::gui::modals::has_modal_in_stack(&self.modal_stack, egui::ViewportId::ROOT)
        {
            if let Some(guard) = &mut self.close_state.guard {
                drop(guard.answer(craft_quit::CloseAnswer::Cancel));
            }
            self.close_state.guard = None;
        }

        // --- Window-close guard while detectors are actively acquiring ---
        if craft_quit::intercept_close(
            ui.ctx(),
            !self.acquiring_devices.is_empty() && !self.close_state.confirmed,
        ) && self.close_state.guard.is_none()
        {
            let mut active: Vec<String> = self.acquiring_devices.iter().cloned().collect();
            active.sort();
            let list = active.join(", ");
            self.close_state.guard = Some(craft_quit::CloseGuard::new(
                craft_quit::CloseScope::Quit,
                active,
            ));
            self.modal_stack.push(Modal::root(ModalKind::Confirm(
                crate::gui::ConfirmModal::new(
                    "Active Acquisition",
                    format!(
                        "Detectors are currently acquiring ({list}). Stop acquisition and quit?"
                    ),
                    crate::gui::ConfirmAction::ConfirmQuit,
                ),
            )));
        }
    }

    pub(super) fn open_connections_hub(
        &mut self,
        ctx: &egui::Context,
        core: &AppCore,
        tab: ConnectionTab,
    ) {
        self.command_palette.close();
        self.connections_hub.open_tab(tab);
        match tab {
            ConnectionTab::Usb => {
                self.usb_window
                    .start_scan(core.run_manager().runtime_handle(), ctx);
            }
            ConnectionTab::Ble => {
                self.bluetooth_window
                    .start_scan(core.run_manager().runtime_handle(), ctx);
            }
            ConnectionTab::Network => {
                let last_ip = core
                    .settings
                    .read_settings()
                    .session
                    .last_network_ip
                    .clone();
                self.network_window.init_last_ip(&last_ip);
            }
            ConnectionTab::Serial => {
                self.serial_detector_window.refresh_ports();
            }
            ConnectionTab::SerialGps => {
                self.serial_gps_window.refresh_ports();
            }
            ConnectionTab::Drivers => {
                self.driver_dialog.prepare_for_open();
            }
        }
    }

    fn poll_background_panels(&mut self, ctx: &egui::Context, core: &AppCore) {
        self.deconvolution_window
            .poll_worker(ctx, core.spectrum_manager());
        self.reconcile_inactive_deconvolution_modal();
        self.data_library.poll_export();
        self.efficiency_window
            .poll_json_dialogs(core.spectrum_manager());
    }

    fn poll_shortcuts(&mut self, ctx: &egui::Context, core: &AppCore, any_modal_shell_open: bool) {
        // INVARIANT: Global shortcuts are suppressed whenever any modal shell or
        // settings shortcut-capture mode is active; while the Command Palette is
        // open, only its own toggle chord (if modified or a function key) is
        // allowed to close it so plain text typing reaches the search input.
        if any_modal_shell_open || self.settings_dialog.is_capturing_shortcut() {
            return;
        }
        let availability = luracs_core::command_registry::AvailabilityContext {
            has_spectrum: !core.spectrum_manager().spectrum_registry.is_empty(),
            has_detector: !core.run_manager().list_devices().is_empty(),
            si_mode: self.si_mode,
        };
        let wants_kb = ctx.egui_wants_keyboard_input();
        let palette_triggered = luracs_core::command_registry::CommandRegistry::is_available(
            "options.command_palette.open",
            &availability,
        ) && self
            .keymap
            .effective_chord("options.command_palette.open")
            .is_some_and(|chord| {
                let allowed = if self.command_palette.is_open() {
                    chord.ctrl() || chord.alt() || is_chord_function_key(chord)
                } else {
                    !wants_kb
                };
                allowed && consume_exact_chord(ctx, chord)
            });
        if palette_triggered {
            self.command_palette.toggle();
            egui::Popup::close_all(ctx);
            if self.command_palette.is_open() {
                self.close_connections_hub();
            }
        } else if !self.command_palette.is_open()
            && !self.connections_hub.is_open()
            && !wants_kb
            && let Some(cmd_id) = poll_global_shortcut_command_id(ctx, &self.keymap, availability)
        {
            egui::Popup::close_all(ctx);
            self.execute_command_id(ctx, core, cmd_id);
        }
    }

    /// Ensures a background deconvolution modal never strands the UI when
    /// `PanelId::Deconvolution` is inactive: auto-focuses/opens the panel when
    /// unlocked, or promotes its error into a `ROOT` modal in locked SI Mode.
    fn reconcile_inactive_deconvolution_modal(&mut self) {
        if !self.deconvolution_window.has_open_modal()
            || self.workbench.is_panel_active(PanelId::Deconvolution)
        {
            return;
        }
        if !self.workbench.is_locked() {
            self.focus_or_open_panel(PanelId::Deconvolution);
        } else if let Some(err) = self.deconvolution_window.take_error_message() {
            self.push_info_modal("Deconvolution Error", err);
        }
    }

    /// Renders the complete Craft workbench frame, floating dialogs, overlays, modals, and toasts.
    pub fn render(&mut self, ui: &mut egui::Ui, core: &AppCore) {
        if std::mem::take(&mut self.pending_flags.driver_refresh) {
            self.driver_dialog.invalidate_cache();
        }
        self.sync_theme_if_needed(ui.ctx(), core);
        self.handle_dropped_files(ui.ctx());
        self.sync_selection_context(core);
        self.reconcile_inactive_deconvolution_modal();

        let (raw_root_modal_open, active_modal_panel, any_modal_shell_open) =
            self.compute_modal_state();
        self.poll_shortcuts(ui.ctx(), core, any_modal_shell_open);

        let overlay_open = self.command_palette.is_open() || self.connections_hub.is_open();
        let modals = DockModalState {
            root_modal_open: raw_root_modal_open || overlay_open,
            active_modal_panel,
        };

        self.render_top_chrome(ui, core, !modals.any_open());
        let inspector_actions = self.render_workbench_panel(ui, core, modals);

        self.render_windows(ui, core);
        self.render_connections_hub(ui, core);
        self.render_command_palette(ui, core);
        self.poll_background_panels(ui.ctx(), core);

        let mut gui_actions = self.collect_gui_actions();
        gui_actions.extend(inspector_actions);
        self.handle_gui_actions(ui.ctx(), core, gui_actions);

        self.handle_root_modals_and_close_guard(ui, core);
        self.render_toasts(ui);

        // Periodic redraw for live plots and device status.
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(33));
    }

    fn render_command_palette(&mut self, ui: &mut egui::Ui, core: &AppCore) {
        if !self.command_palette.is_open() {
            return;
        }
        let blocked_by_modal =
            crate::gui::modals::has_modal_in_stack(&self.modal_stack, egui::ViewportId::ROOT);
        let (recent_files, recent_connections) = {
            let settings = core.settings.read_settings();
            (
                settings.session.recent_files.clone(),
                settings
                    .connections
                    .recent
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>(),
            )
        };
        let availability = luracs_core::command_registry::AvailabilityContext {
            has_spectrum: !core.spectrum_manager().spectrum_registry.is_empty(),
            has_detector: !core.run_manager().list_devices().is_empty(),
            si_mode: self.si_mode,
        };
        let presets = self.workbench.store.presets().to_vec();
        let active_is_builtin = self.workbench.store.active_preset().built_in;
        let cmd = self.command_palette.show(
            ui,
            crate::gui::workbench::command_palette::PaletteContext {
                presets: &presets,
                recent_files: &recent_files,
                recent_connections: &recent_connections,
                availability,
                keymap: &self.keymap,
                active_is_builtin,
                blocked_by_modal,
            },
        );
        if let Some(cmd) = cmd {
            self.execute_palette_command(ui.ctx(), core, cmd);
        }
    }

    fn render_connections_hub(&mut self, ui: &mut egui::Ui, core: &AppCore) {
        if !self.connections_hub.is_open() {
            return;
        }
        let blocked_by_modal =
            crate::gui::modals::has_modal_in_stack(&self.modal_stack, egui::ViewportId::ROOT);
        let (drivers_dir, recent_ble, last_network_ip) = {
            let settings = core.settings.read_settings();
            (
                settings.paths.third_party_drivers_library.clone(),
                settings
                    .connections
                    .recent
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>(),
                settings.session.last_network_ip.clone(),
            )
        };
        let handle = core.run_manager().runtime_handle().clone();
        let gps_connected = core.run_manager().has_gps();
        let connected_devices = core.run_manager().connected_device_addresses();
        let outcome = self.connections_hub.show(
            ui,
            &mut ConnectionsHubContext {
                usb: &mut self.usb_window,
                ble: &mut self.bluetooth_window,
                network: &mut self.network_window,
                serial_detector: &mut self.serial_detector_window,
                serial_gps: &mut self.serial_gps_window,
                drivers: &mut self.driver_dialog,
                runtime_handle: &handle,
                drivers_dir: &drivers_dir,
                gps_connected,
                connected_devices: &connected_devices,
                recent_ble: &recent_ble,
                last_network_ip: &last_network_ip,
                blocked_by_modal,
            },
        );
        if let Some(req) = outcome.connection {
            self.handle_connection_command(core, req);
        }
        if let Some(name) = outcome.disconnect_device {
            self.acquiring_devices.remove(&name);
            self.pending_commands.push(AppCommand::DisconnectDevice {
                name,
                remove_spectrum: false,
            });
        }
        if let Some(name) = outcome.retry_bluetooth {
            self.pending_commands
                .push(AppCommand::RetryBluetooth { name });
        }
        if outcome.import_drivers {
            self.execute_command_id(ui.ctx(), core, "file.drivers.import");
        }
    }

    #[inline(never)]
    fn render_top_chrome(&mut self, ui: &mut egui::Ui, core: &AppCore, enabled: bool) {
        self.poll_menu_file_dialog();
        let mut connected_devices = core.run_manager().list_devices();
        connected_devices.sort();
        let has_detector = !connected_devices.is_empty();
        let has_spectrum = !core.spectrum_manager().spectrum_registry.is_empty();

        let menu_state = self.build_menu_state(core, has_spectrum, has_detector);
        let telemetry = self.build_ribbon_telemetry(core, connected_devices);

        let active_id = self.workbench.store.active_preset_id().to_owned();
        let active_locked = self.workbench.is_locked();
        self.ribbon_state.command_palette_open = self.command_palette.is_open();
        let platform = craft_keymap::egui::platform(ui.ctx());
        self.ribbon_state.palette_shortcut_label = self
            .keymap
            .effective_label("options.command_palette.open", platform.is_mac());
        let tokens = tokens_from_ctx(ui.ctx());
        let mut actions = Vec::new();

        egui::Panel::top("menu_bar")
            .resizable(false)
            .frame(egui::Frame::NONE.fill(tokens.colors.surface.chrome))
            .show(ui, |ui| {
                ui.add_enabled_ui(enabled, |ui| {
                    actions.extend(render_menu_bar(ui, &menu_state));
                });
            });

        egui::Panel::top("options_bar")
            .resizable(false)
            .frame(egui::Frame::NONE.fill(tokens.colors.surface.chrome))
            .show(ui, |ui| {
                ui.add_enabled_ui(enabled, |ui| {
                    actions.extend(render_options_bar(
                        ui,
                        self.workbench.store.presets(),
                        &active_id,
                        active_locked,
                        &telemetry,
                        &mut self.ribbon_state,
                    ));
                });
            });

        for action in actions {
            self.handle_ribbon_action(ui.ctx(), core, action);
        }
    }

    fn render_windows(&mut self, ui: &egui::Ui, core: &AppCore) {
        // Keep polling any active connection scans cleanly even when the hub is closed.
        self.usb_window.poll_scan();
        self.bluetooth_window.poll_scan();
        // Poll pending layout export/import file dialogs even if Settings was closed.
        self.settings_dialog.poll_layout_file_dialog();

        // Each remaining floating dialog no-ops when `.open == false`.
        if self.settings_dialog.open
            && let Some(theme_mgr) = core.theme_manager().as_ref()
        {
            self.settings_dialog.render(
                ui,
                &core.settings,
                theme_mgr,
                core.run_manager(),
                &mut self.modal_stack,
            );
            let tabbed = core.settings.read_settings().plotting.tabbed_spectrum_view;
            if core.io_manager().importer.tabbed_spectrum_view != tabbed {
                self.pending_commands
                    .push(AppCommand::SetTabbedSpectrumView(tabbed));
            }
            let desired_mode = if tabbed {
                PlotMode::Tabbed
            } else {
                PlotMode::Combined
            };
            self.spectrum_screen.set_mode(desired_mode);
        }
        let (doc_dir, bib_path) = {
            let settings = core.settings.read_settings();
            (
                settings.paths.documentation_dir.clone(),
                settings.paths.bibliography.clone(),
            )
        };
        self.documentation_dialog.render(ui, &doc_dir);
        self.bibliography_dialog.render(ui, &bib_path);
    }

    fn render_workbench_panel(
        &mut self,
        ui: &mut egui::Ui,
        core: &AppCore,
        modals: DockModalState,
    ) -> Vec<GuiAction> {
        let tokens = tokens_from_ctx(ui.ctx());
        let mut inspector_actions = Vec::new();
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(tokens.colors.surface.chrome))
            .show(ui, |ui| {
                self.last_central_rect = ui.available_rect_before_wrap();
                self.last_panel_rects.clear();

                let locked = self.workbench.is_locked();
                let before_rev = self.workbench.store.active_preset().dock_state.revision();
                if self.workbench.panel_specs.locked != locked {
                    self.workbench
                        .panel_specs
                        .edit(|specs| specs.locked = locked);
                }

                let mut viewer = WorkbenchTabViewer {
                    core,
                    render_state: self.render_state.as_ref(),
                    modal_stack: &mut self.modal_stack,
                    spectrum_screen: &mut self.spectrum_screen,
                    spectrogram_screen: &mut self.spectrogram_screen,
                    map_screen: &mut self.map_screen,
                    measure_screen: &mut self.measure_screen,
                    spectrum_info_tab: &mut self.spectrum_info_tab,
                    spectrum_roi_tab: &mut self.spectrum_roi_tab,
                    spectrogram_roi_tab: &mut self.spectrogram_roi_tab,
                    real_time_values_tab: &mut self.real_time_values_tab,
                    devices_tab: &mut self.devices_tab,
                    isotopics_tab: &mut self.isotopics_tab,
                    console_tab: &mut self.console_tab,
                    log_tab: &mut self.log_tab,
                    data_library: &mut self.data_library,
                    calibration_window: &mut self.calibration_window,
                    resolution_window: &mut self.resolution_window,
                    efficiency_window: &mut self.efficiency_window,
                    deconvolution_window: &mut self.deconvolution_window,
                    peak_features_window: &mut self.peak_features_window,
                    snip_window: &mut self.snip_window,
                    spectrum_edit_window: &mut self.spectrum_edit_window,
                    spectrogram_data: &self.spectrogram_data,
                    view_realtime_avg_line: self.view_realtime_avg_line,
                    view_spectrogram_rois_compact: self.view_spectrogram_rois_compact,
                    locked,
                    modals,
                    selection: &self.workbench.selection,
                    inspector_actions: Vec::new(),
                    close_requested_panels: Vec::new(),
                    panel_rects: &mut self.last_panel_rects,
                };

                let _ = std::mem::take(&mut self.pending_flags.clear_dock_transient);

                let dock_out = ui
                    .add_enabled_ui(!modals.root_modal_open, |ui| {
                        let preset = self.workbench.store.active_preset_mut();
                        let mut area = DockArea::new(
                            WORKBENCH_DOCK_ID,
                            Bind::bound(&mut preset.dock_state),
                            &self.workbench.panel_specs,
                            &mut viewer,
                            default_dock_config(),
                        );
                        if locked || modals.any_open() {
                            area = area.locked();
                        }
                        if let Some(current) = self.workbench.focused_panel {
                            area = area.current_panel(current);
                        }
                        area.show(ui)
                    })
                    .inner;
                if let Some(focused) = dock_out.picked.or(dock_out.pressed).or(dock_out.focused) {
                    self.workbench.focused_panel = Some(focused);
                }

                inspector_actions = viewer.inspector_actions;
                let close_requested_panels = viewer.close_requested_panels;
                let mut closed_any = false;
                if !locked {
                    let dock_state = &mut self.workbench.store.active_preset_mut().dock_state;
                    for panel in close_requested_panels {
                        if workspace_remove_panel(dock_state, panel) {
                            closed_any = true;
                        }
                    }
                }
                let after_rev = self.workbench.store.active_preset().dock_state.revision();
                if closed_any || before_rev != after_rev {
                    self.workbench.mark_dirty();
                }
                if !ui.ctx().input(|input| input.pointer.any_down()) {
                    self.workbench.save_if_dirty();
                }
            });
        inspector_actions
    }
}

fn default_dock_config() -> DockConfig {
    let mut config = DockConfig::default();
    config.tab_close_buttons = true;
    config.tab_look = PanelTabLook::Divided;
    config.tab_icons = true;
    config.header_grip_marks = true;
    config.inline_column_collapse = true;
    config.flush_docks = true;
    config.group_frames = false;
    config.title_bar_docks = false;
    config.floating_collapse = false;
    config
}
