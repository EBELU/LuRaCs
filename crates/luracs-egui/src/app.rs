//! Top-level application: the "main window" from `luracs/application.py`.
//!
//! Owns:
//! - all managers (settings, run, spectrum, io, theme, log buffer)
//! - the top-area screen tab (Spectrum / Spectrogram / Map / Measure)
//! - the bottom-area tab (8 info panels)
//! - all floating windows (dialogs, gamma tools, libraries)
//! - the modal stack
//!
//! ## Rendering contract
//!
//! `App::ui` is:
//!
//! 1. `dispatch_all_events` — drain every manager queue, forward to the
//!    spectrum manager and to `self` (theme persistence, spectrum creation).
//! 2. Menu bar (top panel).
//! 3. `render_top_area` (top panel or full central panel in Si mode).
//! 4. `render_bottom_area` (central panel, hidden in Si mode).
//! 5. `render_windows` — every floating window with `open == true`.
//! 6. `modals::render_modals_for(self, ViewportId::ROOT, ui)`.
//!
//! ## Deviations from Python
//!
//! - Script engine not ported; script engine wiring not present.
//! - `build_application()` is split: `main.rs` builds the managers,
//!   `LuRaCsApp::new` wires the UI. This file only knows about UI.
//! - Python's `aboutToQuit` shutdown sequence (with timeout futures) becomes
//!   a synchronous `shutdown()` called from `on_exit`. Rust's `block_on`
//!   blocks deterministically; no timeouts needed.
//! - Every signal connection is replaced by a direct method call in
//!   `dispatch_all_events` or a stub the widget raises when its button is
//!   pressed. No Qt-style event bus.

use std::collections::HashMap;
use std::sync::Arc;

use crate::theme_egui::ThemeManagerExt;
use eframe::egui;
use eframe::egui_wgpu::RenderState;

use crate::gui::{
    BibliographyWindow, BleDeviceKind, BluetoothWindow, CalibrationWindow, ConfirmAction,
    ConfirmModal, ConnectionCommand, ConsoleTab, DataLibraryWindow, DeconvolutionWindow,
    DetectorsTab, DocumentationWindow, DriverLibraryDialog, EfficiencyWindow, InfoModal,
    IsotopicsTab, MapScreen, MeasureScreen, MenuBarCommand, MenuBarViewState, MenuFileDialog,
    MenuFileResult, Modal, ModalKind, NetworkDeviceKind, NetworkWindow, PeakFeaturesWindow,
    PlotMode, RealTimeValuesTab, ResolutionWindow, SerialGpsWindow, SettingsDialog,
    SpectrogramCommand, SpectrogramRoisTab, SpectrogramScreen, SpectrumInfoTab, SpectrumRoisTab,
    SpectrumScreen, SystemLogTab, UsbDeviceKind, UsbWindow, draw_menus, render_modals_in_stack,
};
use luracs_core::IoManager;
use luracs_core::logging::LogBuffer;
use luracs_core::settings::{SharedSettings, SharedSettingsExt};
use luracs_core::spectogram::{
    Spectrogram, SpectrogramConfig, SpectrogramMode, WrappedSpectrogramData,
};
use luracs_core::theme::ThemeManager;
use luracs_core::{EventDispatcher, SpectrogramManager, SpectrogramManagerEvent, SpectrumManager};
use luracs_core::{RunManager, RunManagerEvent};

// ===========================================================================
// Tab enums
// ===========================================================================

#[derive(Debug, Clone)]
pub struct ToastMessage {
    pub text: String,
    pub expires_at: std::time::Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopTab {
    Spectrum,
    Spectrogram,
    Map,
    Measure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BottomTab {
    SpectrumInfo,
    SpectrumRois,
    SpectrogramRois,
    RealTimeValues,
    Detectors,
    Isotopics,
    Console,
    SystemLog,
}

// ===========================================================================
// LuRaCsApp
// ===========================================================================

pub struct LuRaCsApp {
    // --- Managers ---
    pub settings: SharedSettings,
    pub run_manager: RunManager,
    pub spectrum_manager: SpectrumManager,
    pub spectrogram_manager: SpectrogramManager,
    pub io_manager: IoManager,
    pub theme_manager: ThemeManager,
    pub dispatcher: EventDispatcher,
    pub log_buffer: Arc<LogBuffer>,
    pub render_state: Option<RenderState>,

    // --- Modal stack (scoped per viewport; ROOT is the main window) ---
    pub modal_stack: Vec<Modal>,
    pub menu_file_dialog: MenuFileDialog,

    // --- Layout state ---
    pub top_tab: TopTab,
    pub bottom_tab: BottomTab,
    pub si_mode: bool,
    pub closing: bool,

    /// Last theme version applied. Retained widgets (rsplot `Plot1D`) are
    /// re-themed whenever `theme_manager.version()` changes.
    pub last_theme_version: u64,

    // --- Top-area screens ---
    pub spectrum_screen: SpectrumScreen,
    pub spectrogram_screen: SpectrogramScreen,
    pub map_screen: MapScreen,
    pub measure_screen: MeasureScreen,

    // --- Bottom tabs ---
    pub spectrum_info_tab: SpectrumInfoTab,
    pub spectrum_roi_tab: SpectrumRoisTab,
    pub spectrogram_roi_tab: SpectrogramRoisTab,
    pub real_time_values_tab: RealTimeValuesTab,
    pub devices_tab: DetectorsTab,
    pub isotopics_tab: IsotopicsTab,
    pub console_tab: ConsoleTab,
    pub log_tab: SystemLogTab,

    // --- Windows ---
    pub data_library: DataLibraryWindow,
    pub driver_dialog: DriverLibraryDialog,
    pub settings_dialog: SettingsDialog,
    pub bluetooth_window: BluetoothWindow,
    pub usb_window: UsbWindow,
    pub network_window: NetworkWindow,
    pub serial_gps_window: SerialGpsWindow,
    pub documentation_dialog: DocumentationWindow,
    pub bibliography_dialog: BibliographyWindow,
    pub efficiency_window: EfficiencyWindow,
    pub calibration_window: CalibrationWindow,
    pub resolution_window: ResolutionWindow,
    pub deconvolution_window: DeconvolutionWindow,
    pub peak_features_window: PeakFeaturesWindow,

    pub view_realtime_avg_line: bool,
    pub view_spectrogram_rois_compact: bool,
    pub spectrogram_data: HashMap<String, std::sync::Arc<WrappedSpectrogramData>>,
    pub toasts: Vec<ToastMessage>,
}

impl LuRaCsApp {
    #[expect(
        clippy::too_many_arguments,
        reason = "top-level application constructor receives all managers"
    )]
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        settings: SharedSettings,
        run_manager: RunManager,
        spectrum_manager: SpectrumManager,
        spectrogram_manager: SpectrogramManager,
        io_manager: IoManager,
        log_buffer: Arc<LogBuffer>,
    ) -> Self {
        let render_state = cc
            .wgpu_render_state
            .as_ref()
            .expect("wgpu render state must be present (renderer = Wgpu in main.rs)")
            .clone();
        Self::build(
            Some(render_state),
            Some(&cc.egui_ctx),
            settings,
            run_manager,
            spectrum_manager,
            spectrogram_manager,
            io_manager,
            log_buffer,
        )
    }

    #[cfg(test)]
    pub(crate) fn new_headless(
        settings: SharedSettings,
        run_manager: RunManager,
        spectrum_manager: SpectrumManager,
        spectrogram_manager: SpectrogramManager,
        io_manager: IoManager,
        log_buffer: Arc<LogBuffer>,
    ) -> Self {
        Self::build(
            None,
            None,
            settings,
            run_manager,
            spectrum_manager,
            spectrogram_manager,
            io_manager,
            log_buffer,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "internal builder forwards all top-level managers"
    )]
    fn build(
        render_state: Option<RenderState>,
        egui_ctx: Option<&egui::Context>,
        settings: SharedSettings,
        run_manager: RunManager,
        spectrum_manager: SpectrumManager,
        spectrogram_manager: SpectrogramManager,
        io_manager: IoManager,
        log_buffer: Arc<LogBuffer>,
    ) -> Self {
        let (builtin_theme_dir, user_theme_dir, preferred_theme, real_time_scheme, tabbed) = {
            let s = settings.read_settings();
            (
                s.paths.themes.clone(),
                s.paths.config.join("themes"),
                s.theme.name.clone(),
                s.theme.color_rotator_scheme,
                s.plotting.tabbed_spectrum_view,
            )
        };

        let settings_dialog = SettingsDialog::new();

        let mut theme_manager =
            ThemeManager::new(builtin_theme_dir, user_theme_dir, Some(&preferred_theme));

        // If `preferred_theme` wasn't found (e.g. stale or legacy name),
        // sync `settings.theme.name` to the resolved fallback theme so the
        // Settings window reflects what is actually active.
        let resolved_theme = theme_manager.current().meta.name.clone();
        if resolved_theme != preferred_theme {
            settings.write_settings().theme.name = resolved_theme;
        }

        if let Some(ctx) = egui_ctx {
            // Apply the initial theme once so egui has correct visuals.
            if let Err(e) = theme_manager.apply_current(ctx) {
                tracing::warn!(
                    theme = %preferred_theme,
                    "could not apply initial theme: {e}"
                );
            }
            apply_font_size(ctx, &settings);
        }
        // The startup apply is not a user change — discard its event so we
        // don't persist a no-op write.
        drop(theme_manager.drain_events());
        let initial_theme_version = theme_manager.version();

        let rs = render_state.as_ref();
        let mut spectrum_screen = SpectrumScreen::new(rs);
        if tabbed {
            spectrum_screen.set_mode(crate::gui::PlotMode::Tabbed);
        }
        let mut spectrogram_screen = SpectrogramScreen::new(rs);
        let mut real_time_values_tab = RealTimeValuesTab::new(rs, real_time_scheme);
        let mut measure_screen = MeasureScreen::new(rs, real_time_scheme);
        let mut isotopics_tab = IsotopicsTab::new(rs);
        let mut efficiency_window = EfficiencyWindow::new(rs);
        let mut calibration_window = CalibrationWindow::new(rs);
        let mut resolution_window = ResolutionWindow::new(rs);
        let mut spectrogram_roi_tab = SpectrogramRoisTab::new(real_time_scheme);

        let initial_plot_colors = theme_manager.current().resolved_plot();
        spectrum_screen.retheme(&initial_plot_colors);
        spectrogram_screen.retheme(&initial_plot_colors);
        real_time_values_tab.retheme(&initial_plot_colors);
        measure_screen.retheme(&initial_plot_colors);
        isotopics_tab.retheme(&initial_plot_colors);
        spectrogram_roi_tab.retheme(&initial_plot_colors);
        efficiency_window.retheme(&initial_plot_colors);
        calibration_window.retheme(&initial_plot_colors);
        resolution_window.retheme(&initial_plot_colors);

        Self {
            settings,
            run_manager,
            spectrum_manager,
            spectrogram_manager,
            io_manager,
            theme_manager,
            dispatcher: EventDispatcher::new(),
            log_buffer,
            render_state,
            modal_stack: Vec::new(),
            menu_file_dialog: MenuFileDialog::new(),

            top_tab: TopTab::Spectrum,
            bottom_tab: BottomTab::SpectrumInfo,
            si_mode: false,
            closing: false,
            last_theme_version: initial_theme_version,

            spectrum_screen,
            spectrogram_screen,
            map_screen: MapScreen::new(),
            measure_screen,

            spectrum_info_tab: SpectrumInfoTab::new(),
            spectrum_roi_tab: SpectrumRoisTab::new(),
            spectrogram_roi_tab,
            real_time_values_tab,
            devices_tab: DetectorsTab::new(),
            isotopics_tab,
            console_tab: ConsoleTab::new(),
            log_tab: SystemLogTab::new(),

            data_library: DataLibraryWindow::new(),
            driver_dialog: DriverLibraryDialog::new(),
            settings_dialog,
            bluetooth_window: BluetoothWindow::new(),
            usb_window: UsbWindow::new(),
            network_window: NetworkWindow::new(),
            serial_gps_window: SerialGpsWindow::new(),
            documentation_dialog: DocumentationWindow::new(),
            bibliography_dialog: BibliographyWindow::new(),
            efficiency_window,
            calibration_window,
            resolution_window,
            deconvolution_window: DeconvolutionWindow::new(),
            peak_features_window: PeakFeaturesWindow::new(),

            view_realtime_avg_line: false,
            view_spectrogram_rois_compact: false,
            spectrogram_data: HashMap::new(),
            toasts: Vec::new(),
        }
    }

    // -----------------------------------------------------------------------
    // Si-mode
    // -----------------------------------------------------------------------

    /// Port of `MainWindow.set_Si_interface`. Matches the Python tab-index
    /// choice: `Map` in Si-only builds, `Measure` in normal or H3 builds.
    /// (The H3 case in Python would index out of range; we don't.)
    pub const fn set_si_mode(&mut self, enabled: bool) {
        self.si_mode = enabled;
        if enabled {
            self.top_tab = if false { TopTab::Map } else { TopTab::Measure };
        }
    }

    // -----------------------------------------------------------------------
    // Shutdown
    // -----------------------------------------------------------------------

    pub fn shutdown(&mut self) {
        if self.closing {
            return;
        }
        self.closing = true;
        luracs_core::shutdown_all(
            &mut self.run_manager,
            &mut self.spectrogram_manager,
            &self.settings,
        );
    }

    // -----------------------------------------------------------------------
    // Event dispatch
    // -----------------------------------------------------------------------

    fn collect_gui_events(&mut self) -> Vec<crate::gui::GuiEvent> {
        let mut out = self.spectrum_screen.gui_events.drain();
        out.extend(self.spectrogram_screen.gui_events.drain());
        out.extend(self.isotopics_tab.gui_events.drain());
        out.extend(self.spectrum_info_tab.gui_events.drain());
        out.extend(self.spectrum_roi_tab.gui_events.drain());
        out.extend(self.calibration_window.gui_events.drain());
        out.extend(self.resolution_window.gui_events.drain());
        out.extend(self.efficiency_window.gui_events.drain());
        out.extend(self.deconvolution_window.gui_events.drain());
        out.extend(self.data_library.gui_events.drain());
        out.extend(self.settings_dialog.gui_events.drain());
        out.extend(self.bluetooth_window.gui_events.drain());
        out.extend(self.usb_window.gui_events.drain());
        out.extend(self.network_window.gui_events.drain());
        out.extend(self.serial_gps_window.gui_events.drain());
        out
    }

    fn handle_gui_events(&mut self, ctx: &egui::Context, events: Vec<crate::gui::GuiEvent>) {
        use crate::gui::GuiEvent;

        let mut app_commands: Vec<luracs_core::AppCommand> = Vec::new();
        for ev in events {
            match ev {
                GuiEvent::OpenImportDialog => self.open_import_dialog(ctx),
                GuiEvent::OpenDataLibrary(None) => self.data_library.open(),
                GuiEvent::OpenDataLibrary(Some(tab)) => {
                    let idx = match tab {
                        crate::gui::DataLibraryTab::Spectrum => 0,
                        crate::gui::DataLibraryTab::Spectrogram => 1,
                        crate::gui::DataLibraryTab::Roi => 2,
                        crate::gui::DataLibraryTab::UniqueInstruments => 3,
                        crate::gui::DataLibraryTab::GenericInstruments => 4,
                    };
                    self.data_library.open_tab(idx);
                }
                GuiEvent::OpenUsbConnect => self.usb_window.open = true,
                GuiEvent::SwitchToSpectrumTab => self.top_tab = TopTab::Spectrum,
                GuiEvent::SelectSpectrogram(name) => {
                    self.spectrogram_screen.selected_spectrogram = Some(name);
                    self.top_tab = TopTab::Spectrogram;
                }
                GuiEvent::Spectrogram(s_cmd) => self.handle_spectrogram_commands(vec![s_cmd]),
                GuiEvent::Connection(req) => self.handle_connection_command(req),
                GuiEvent::Menu(cmd) => self.handle_menu_command(ctx, cmd),
                GuiEvent::Confirm(action) => self.handle_confirm_action(action),
                GuiEvent::SettingsApplied(effects) => {
                    if let Some(scheme) = effects.color_scheme {
                        self.real_time_values_tab.set_color_scheme(scheme);
                        self.spectrogram_roi_tab.set_color_scheme(scheme);
                    }
                    if let Some(len) = effects.spectrogram_history_len {
                        app_commands.push(luracs_core::AppCommand::ResizeSpectrogramDeque(len));
                    }
                }
                GuiEvent::AutoSetIsotopicEmissions => {
                    let matches = self
                        .spectrum_screen
                        .match_nuclide_to_rois(&self.spectrum_manager, 75.0);
                    let message = crate::gui::format_match_result(&matches);
                    self.modal_stack
                        .push(crate::gui::Modal::root(crate::gui::ModalKind::Info(
                            crate::gui::InfoModal::new("Nuclide match", message),
                        )));
                }
                GuiEvent::Command(cmd) => {
                    app_commands.push(cmd);
                }
            }
        }
        if !app_commands.is_empty() {
            self.dispatch_app_events(ctx, app_commands);
        }
    }

    fn dispatch_all_events(&mut self, ctx: &egui::Context) {
        self.dispatch_app_events(ctx, Vec::new());
    }

    fn dispatch_app_events(
        &mut self,
        ctx: &egui::Context,
        commands: Vec<luracs_core::AppCommand>,
    ) {
        use luracs_core::{AppEvent, RoiManagerEvent};

        // Run the central event dispatch cycle across all managers
        let frame_events = self.dispatcher.dispatch_with_commands(
            &mut self.spectrum_manager,
            &mut self.spectrogram_manager,
            &mut self.run_manager,
            &mut self.io_manager,
            Some(&mut self.theme_manager),
            &self.settings,
            commands,
        );

        // React to events emitted during this frame to update UI views
        for ev in &frame_events {
            match ev {
                AppEvent::Roi(RoiManagerEvent::Created { tag }) => {
                    self.spectrum_screen
                        .on_roi_created(tag, &self.spectrum_manager);
                }
                AppEvent::Spectrogram(SpectrogramManagerEvent::Started { name }) => {
                    self.map_screen.on_spectrogram_added(name);
                }
                AppEvent::Spectrogram(SpectrogramManagerEvent::Closed { name }) => {
                    self.map_screen.on_spectrogram_closed(name);
                    self.spectrogram_roi_tab.on_spectrogram_closed(name);
                }
                AppEvent::Spectrogram(SpectrogramManagerEvent::RoiAdded { roi }) => {
                    self.map_screen.on_roi_added(roi);
                }
                AppEvent::Spectrogram(SpectrogramManagerEvent::RoiRemoved { roi }) => {
                    self.map_screen.on_roi_removed(&roi.tag);
                    self.spectrogram_roi_tab.on_roi_removed(&roi.tag);
                }
                AppEvent::Spectrogram(SpectrogramManagerEvent::RoiCountsUpdated {
                    logger_name,
                    counts,
                }) => {
                    self.spectrogram_roi_tab
                        .on_counts_updated(logger_name, counts);
                }
                AppEvent::Spectrogram(SpectrogramManagerEvent::MapBufferUpdated {
                    logger_name,
                    buffer,
                }) => {
                    self.map_screen.on_map_buffer_updated(logger_name, buffer);
                }
                AppEvent::Run(RunManagerEvent::GpsConnection(connected)) => {
                    self.map_screen.on_gps_connection(*connected);
                }
                AppEvent::Run(RunManagerEvent::GpsUpdated(data)) => {
                    let max_rate = self.settings.read_settings().gps.move_to_current_max_rate_s;
                    self.map_screen.on_gps_updated(data, max_rate);
                }
                AppEvent::Spectrogram(SpectrogramManagerEvent::DataUpdated { name, data }) => {
                    self.spectrogram_data.insert(name.clone(), data.clone());
                }
                AppEvent::Run(RunManagerEvent::DeviceWrapped { name }) => {
                    self.devices_tab.on_device_wrapped(name);
                }
                AppEvent::Run(RunManagerEvent::DeviceStateUpdated { name, state }) => {
                    self.devices_tab.on_state_updated(name, *state);
                }
                AppEvent::Run(RunManagerEvent::DeviceConnected { name }) => {
                    self.real_time_values_tab.device_connected(name);
                    self.measure_screen.on_device_connected(name);
                    self.devices_tab.on_device_connected(name);
                }
                AppEvent::Run(RunManagerEvent::DeviceRemoved { name }) => {
                    self.real_time_values_tab.device_removed(name);
                    self.measure_screen.on_device_removed(name);
                    self.devices_tab.on_device_removed(name);
                }
                AppEvent::Run(RunManagerEvent::StatusUpdated { name, data }) => {
                    self.measure_screen.on_status_updated(name, data);
                    self.devices_tab.on_status_updated(name, data);
                }
                AppEvent::Run(RunManagerEvent::CurrentUpdated { name, data }) => {
                    self.measure_screen.on_realtime_updated(name, data);
                }
                AppEvent::Run(RunManagerEvent::SpectrumUpdated { name, data }) => {
                    let delay = self
                        .settings
                        .read_settings()
                        .scanning
                        .spectrum_update_delay_s;
                    if let Some((title, message)) = self.measure_screen.on_spectrum_updated(
                        name,
                        data,
                        &self.spectrum_manager,
                        delay,
                    ) {
                        self.modal_stack
                            .push(Modal::root(ModalKind::Info(InfoModal::new(title, message))));
                    }
                }
                AppEvent::Run(RunManagerEvent::RealTimeBuffersUpdated { name, cps, dr }) => {
                    self.real_time_values_tab
                        .update_buffers(name, cps.clone(), dr.clone());
                }
                _ => {}
            }
        }

        // --- Theme version bump → retained widgets need re-theming ---
        //
        // rsplot's `Plot1D` is a retained widget: it does not pick up
        // `ctx.set_style` automatically. Whenever the theme version changes,
        // re-apply the plot palette to every retained plot.
        if self.last_theme_version != self.theme_manager.version() {
            self.theme_manager.apply_visuals(ctx);
            self.last_theme_version = self.theme_manager.version();
            let colors = self.theme_manager.current().resolved_plot();
            self.spectrum_screen.retheme(&colors);
            self.spectrogram_screen.retheme(&colors);
            self.real_time_values_tab.retheme(&colors);
            self.measure_screen.retheme(&colors);
            self.isotopics_tab.retheme(&colors);
            self.spectrogram_roi_tab.retheme(&colors);
            self.efficiency_window.retheme(&colors);
            self.calibration_window.retheme(&colors);
            self.resolution_window.retheme(&colors);
            tracing::debug!(version = self.last_theme_version, "theme version bumped");
        }

        // Periodic redraw for live plots and device status.
        ctx.request_repaint_after(std::time::Duration::from_millis(33));
    }

    // -----------------------------------------------------------------------
    // Panel rendering
    // -----------------------------------------------------------------------

    fn render_top_area(&mut self, ui: &mut egui::Ui) {
        if !self.si_mode {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.top_tab, TopTab::Spectrum, "Spectrum");
                ui.selectable_value(&mut self.top_tab, TopTab::Spectrogram, "Spectrogram");
                ui.selectable_value(&mut self.top_tab, TopTab::Map, "Map");
                ui.selectable_value(&mut self.top_tab, TopTab::Measure, "Measure");
            });
            ui.separator();
        }

        match self.top_tab {
            TopTab::Spectrum => {
                let theme_def = self.theme_manager.current();
                let settings_guard = self.settings.read_settings();
                self.spectrum_screen.render(
                    ui,
                    &self.spectrum_manager,
                    &settings_guard,
                    theme_def,
                    self.render_state.as_ref(),
                );
            }
            TopTab::Spectrogram => {
                let devices = self.run_manager.list_devices();
                let theme = self.theme_manager.current();
                let settings_guard = self.settings.read_settings();
                self.spectrogram_screen.render(
                    ui,
                    &self.spectrogram_manager,
                    &self.spectrogram_data,
                    &settings_guard,
                    theme,
                    &devices,
                );
            }
            TopTab::Map => self
                .map_screen
                .render(ui, &self.settings, &mut self.modal_stack),
            TopTab::Measure => {
                self.measure_screen
                    .render(ui, &self.settings, &mut self.modal_stack)
            }
        }
    }

    fn handle_spectrogram_commands(&mut self, commands: Vec<SpectrogramCommand>) {
        for cmd in commands {
            match cmd {
                SpectrogramCommand::Start {
                    db_name,
                    device,
                    interval,
                    channel_truncation,
                } => {
                    // Resolve the connected device (source of channel count + identity).
                    let Some(device_obj) = self.run_manager.get_device(&device) else {
                        tracing::warn!(device = %device, "spectrogram start: device not connected");
                        continue;
                    };
                    let channels = device_obj.channels;

                    // Calibration + instrument name come from the spectrum whose connection
                    // matches this device (first match wins, mirroring Python).
                    let mut calibration = Vec::new();
                    let mut device_id = device.clone();
                    for spectrum in self.spectrum_manager.get_spectra_dict().values() {
                        if spectrum.connection.as_deref() == Some(device.as_str()) {
                            calibration = spectrum
                                .calibration_coefficients
                                .clone()
                                .unwrap_or_default();
                            if let Some(instr) = &spectrum.instrument {
                                device_id = instr.name.clone();
                            }
                            break;
                        }
                    }

                    // Snapshot the settings we need, then release the lock so the rest of
                    // the handler (which mutates run_manager) isn't contending for it.
                    let (config, library_dir) = {
                        let s = self.settings.read_settings();
                        (
                            SpectrogramConfig {
                                deque_length: s.spectrogram.history_length,
                                map_save_extra_gps_data: s.gps.save_extra_gps_data,
                                map_save_extra_measurement_time_data: s
                                    .gps
                                    .save_extra_measurement_time_data,
                            },
                            s.paths.spectrogram_library.clone(),
                        )
                    };

                    let mode = SpectrogramMode::New {
                        save_interval: interval,
                        spect_channels: channels,
                        device_id,
                        calibration_coeff: calibration,
                        concat_factor: channel_truncation,
                        header_meta: serde_json::json!({"version": 1, "gps_version": 1}),
                    };

                    match Spectrogram::open(&db_name, &library_dir, config, mode) {
                        Ok(sp) => {
                            self.spectrogram_manager.add_spectrogram(db_name.clone(), sp);
                            tracing::info!(name = %db_name, "spectrogram started");
                            // Show it immediately; the screen otherwise picks it up next
                            // frame from the registry.
                            self.spectrogram_screen.selected_spectrogram = Some(db_name);
                        }
                        Err(e) => {
                            tracing::error!(name = %db_name, "spectrogram open failed: {e}")
                        }
                    }
                }
                SpectrogramCommand::Pause { db_name } => {
                    self.dispatcher
                        .send_command(luracs_core::AppCommand::SetSpectrogramPaused {
                            name: db_name,
                            paused: true,
                        });
                }
                SpectrogramCommand::Resume { db_name } => {
                    self.dispatcher
                        .send_command(luracs_core::AppCommand::SetSpectrogramPaused {
                            name: db_name,
                            paused: false,
                        });
                }
                SpectrogramCommand::Close { db_name } => {
                    self.spectrogram_data.remove(&db_name);
                    self.dispatcher
                        .send_command(luracs_core::AppCommand::CloseSpectrogram { name: db_name });
                }
                SpectrogramCommand::ExportAccumulated {
                    db_name,
                    spectrum_name,
                    remark,
                } => {
                    // Route to IoManager::Exporter::export_spectrogram_to_spectrum
                    tracing::info!(db_name, spectrum_name, remark, "export accumulated");
                }
                SpectrogramCommand::ExportSelection {
                    db_name,
                    spectrum_name,
                    remark,
                    row_range,
                } => {
                    tracing::info!(
                        db_name,
                        spectrum_name,
                        remark,
                        ?row_range,
                        "export selection"
                    );
                }
                SpectrogramCommand::ShowDataStore { tab } => {
                    self.data_library.open_tab(tab);
                }
                SpectrogramCommand::AddRoi { e_region, alias } => {
                    self.dispatcher
                        .send_command(luracs_core::AppCommand::AddSpectrogramRoi {
                            e_region,
                            alias,
                            emission: None,
                        });
                }
                SpectrogramCommand::ClearRois => {
                    self.dispatcher
                        .send_command(luracs_core::AppCommand::ClearSpectrogramRois);
                }
                SpectrogramCommand::ImportRois => {
                    if let Some((path, _)) = crate::gui::pick_file(
                        &mut self.io_manager.importer,
                        luracs_core::ImportFilter::Rois,
                    ) && let Ok(parser) = luracs_io::XmlParser::open(&path, false)
                    {
                        let rois: Vec<_> = parser.get_rois().to_vec();
                        self.dispatcher
                            .send_command(luracs_core::AppCommand::LoadRoisToSpectrogram(rois));
                    }
                }
            }
        }
    }

    fn render_bottom_area(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(
                &mut self.bottom_tab,
                BottomTab::SpectrumInfo,
                "Spectrum Info",
            );
            ui.selectable_value(
                &mut self.bottom_tab,
                BottomTab::SpectrumRois,
                "Spectrum ROIs",
            );
            ui.selectable_value(
                &mut self.bottom_tab,
                BottomTab::SpectrogramRois,
                "Spectrogram ROIs",
            );
            ui.selectable_value(
                &mut self.bottom_tab,
                BottomTab::RealTimeValues,
                "Real Time Values",
            );
            ui.selectable_value(&mut self.bottom_tab, BottomTab::Detectors, "Detectors");
            ui.selectable_value(&mut self.bottom_tab, BottomTab::Isotopics, "Isotopics");
            ui.selectable_value(&mut self.bottom_tab, BottomTab::Console, "Console");
            ui.selectable_value(&mut self.bottom_tab, BottomTab::SystemLog, "System Log");
        });
        ui.separator();

        match self.bottom_tab {
            BottomTab::SpectrumInfo => {
                self.spectrum_info_tab
                    .render(ui, &self.spectrum_manager, &self.run_manager)
            }
            BottomTab::SpectrumRois => {
                let use_chi2 = self.settings.read_settings().optimizer.use_chi2_weight;
                self.spectrum_roi_tab.render(
                    ui,
                    &self.spectrum_manager,
                    &mut self.modal_stack,
                    use_chi2,
                );
            }
            BottomTab::SpectrogramRois => {
                let settings_guard = self.settings.read_settings();
                let compact = self.view_spectrogram_rois_compact;
                self.spectrogram_roi_tab.render_impl(
                    ui,
                    &self.spectrogram_manager,
                    &settings_guard,
                    self.render_state.as_ref(),
                    compact,
                );
            }
            BottomTab::RealTimeValues => {
                let show_means = self.view_realtime_avg_line;
                let settings_guard = self.settings.read_settings();
                self.real_time_values_tab
                    .render(ui, show_means, &settings_guard);
            }
            BottomTab::Detectors => self.devices_tab.render(ui, &self.run_manager),
            BottomTab::Isotopics => {
                let settings_guard = self.settings.read_settings();
                self.isotopics_tab
                    .render(ui, &self.spectrum_manager, &settings_guard)
            }
            BottomTab::Console => {
                self.console_tab
                    .render(ui, &self.run_manager, &self.spectrum_manager);
            }
            BottomTab::SystemLog => self.log_tab.render(ui, &self.log_buffer),
        }
    }

    fn render_windows(&mut self, ui: &egui::Ui) {
        // Each StubWindow no-ops when `.open == false`. Real windows keep
        // the same contract: `render` checks its own `open` flag.
        self.data_library.render(
            ui,
            &self.io_manager,
            &self.spectrum_manager,
            &self.spectrogram_manager,
            &self.settings,
        );
        let drivers_dir = self
            .settings
            .read_settings()
            .paths
            .third_party_drivers_library
            .clone();
        self.driver_dialog.render(ui, &drivers_dir);
        if self.settings_dialog.open {
            self.settings_dialog.render(
                ui,
                &self.settings,
                &self.theme_manager,
                &mut self.modal_stack,
            );
            let tabbed = self.settings.read_settings().plotting.tabbed_spectrum_view;
            if self.io_manager.importer.tabbed_spectrum_view != tabbed {
                self.dispatcher
                    .send_command(luracs_core::AppCommand::SetTabbedSpectrumView(tabbed));
            }
            let desired_mode = if tabbed {
                PlotMode::Tabbed
            } else {
                PlotMode::Combined
            };
            self.spectrum_screen.set_mode(desired_mode);
        }
        let handle = self.run_manager.runtime_handle().clone();
        self.bluetooth_window.render(ui, &handle);
        self.usb_window.render(ui, &handle);
        self.network_window.render(ui);
        let gps_connected = self.run_manager.has_gps();
        self.serial_gps_window.render(ui, gps_connected);
        let (doc_dir, bib_path) = {
            let s = self.settings.read_settings();
            (
                s.paths.documentation_dir.clone(),
                s.paths.bibliography.clone(),
            )
        };
        self.documentation_dialog.render(ui, &doc_dir);
        self.bibliography_dialog.render(ui, &bib_path);
        self.efficiency_window
            .render(ui, &self.spectrum_manager, &self.io_manager);
        self.calibration_window
            .render(ui, &self.spectrum_manager, &self.io_manager);
        self.resolution_window
            .render(ui, &self.spectrum_manager, &self.io_manager);
        self.deconvolution_window.render(
            ui,
            &self.spectrum_manager,
            &self.io_manager,
            &self.settings,
        );
        self.peak_features_window
            .render(ui, &mut self.spectrum_screen);
    }

    fn handle_connection_command(&mut self, req: ConnectionCommand) {
        use luracs_clients::{ConnectionType, DeviceAddress};

        match req {
            ConnectionCommand::Ble {
                name,
                address: _,
                kind,
            } => {
                let Some(resolved) = kind.resolve(&name) else {
                    self.modal_stack.push(Modal::root(crate::gui::ModalKind::Info(
                        crate::gui::InfoModal {
                            title: "Unknown Bluetooth Device".into(),
                            message: format!(
                                "Could not auto-detect driver for {name:?}. Please select a Device Type."
                            ),
                        },
                    )));
                    return;
                };

                let kind = match resolved {
                    BleDeviceKind::Radiacode => luracs_clients::DeviceKind::Radiacode,
                    BleDeviceKind::Raysid => luracs_clients::DeviceKind::Raysid,
                    BleDeviceKind::Auto => return,
                };

                {
                    let mut s = self.settings.write_settings();
                    s.connections.push(name.clone());
                }

                drop(self.run_manager.add_device(
                    DeviceAddress::Ble { name },
                    kind,
                    ConnectionType::Ble,
                ));
            }
            ConnectionCommand::Usb {
                vendor_id,
                product_id,
                serial,
                product,
                kind,
            } => {
                let Some(resolved) = kind.resolve(vendor_id, product_id, &product) else {
                    self.modal_stack.push(Modal::root(crate::gui::ModalKind::Info(
                        crate::gui::InfoModal {
                            title: "Unknown USB Device".into(),
                            message: format!(
                                "Could not auto-detect driver for {product:?} ({vendor_id:04x}:{product_id:04x})."
                            ),
                        },
                    )));
                    return;
                };

                let kind = match resolved {
                    UsbDeviceKind::Radiacode => luracs_clients::DeviceKind::Radiacode,
                    UsbDeviceKind::DigiBase | UsbDeviceKind::DigiBaseRh => {
                        luracs_clients::DeviceKind::DigiBase
                    }
                    UsbDeviceKind::DigiDart => luracs_clients::DeviceKind::DigiDart,
                    UsbDeviceKind::Auto => return,
                };

                drop(self.run_manager.add_device(
                    DeviceAddress::Usb {
                        vendor_id,
                        product_id,
                        serial,
                    },
                    kind,
                    ConnectionType::Usb,
                ));
            }
            ConnectionCommand::Network {
                address,
                kind,
                use_gps,
            } => {
                {
                    let mut s = self.settings.write_settings();
                    s.session.last_network_ip = address.clone();
                }

                let kind = match kind {
                    NetworkDeviceKind::DetectiveX => luracs_clients::DeviceKind::DetectiveX,
                    NetworkDeviceKind::Identifinder400 => {
                        luracs_clients::DeviceKind::Identifinder400
                    }
                };
                if use_gps {
                    tracing::info!(%address, "Network GPS requested for {kind}");
                }

                drop(self.run_manager.add_device(
                    DeviceAddress::from_network_str(&address),
                    kind,
                    ConnectionType::Network,
                ));
            }
            ConnectionCommand::SerialGps { port, baud_rate } => {
                if let Err(e) = self.run_manager.connect_serial_gps(&port, baud_rate) {
                    self.modal_stack
                        .push(Modal::root(crate::gui::ModalKind::Info(
                            crate::gui::InfoModal {
                                title: "Serial GPS Error".into(),
                                message: format!("Failed to open {port} at {baud_rate} baud: {e}"),
                            },
                        )));
                }
            }
            ConnectionCommand::MockGps => {
                if let Err(e) = self.run_manager.connect_mock_gps() {
                    self.modal_stack
                        .push(Modal::root(crate::gui::ModalKind::Info(
                            crate::gui::InfoModal {
                                title: "Mock GPS Error".into(),
                                message: format!("Failed to start Mock GPS: {e}"),
                            },
                        )));
                }
            }
            ConnectionCommand::DisconnectGps => {
                self.run_manager.set_gps(false);
            }
        }
    }

    fn handle_confirm_action(&mut self, action: ConfirmAction) {
        match action {
            ConfirmAction::ResetAllSpectra => {
                self.dispatcher
                    .send_command(luracs_core::AppCommand::ResetAllSpectra);
            }
            ConfirmAction::DisconnectAll => {
                self.dispatcher
                    .send_command(luracs_core::AppCommand::RemoveAllDevices);
            }
            ConfirmAction::ClearAllRois => {
                self.dispatcher
                    .send_command(luracs_core::AppCommand::ClearAllRois);
            }
            ConfirmAction::EnterSiMode => self.set_si_mode(true),
            ConfirmAction::ExitSiMode => self.set_si_mode(false),
            ConfirmAction::DiscardSettingsChanges => {
                self.settings_dialog.open = false;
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
        }
    }

    fn poll_menu_file_dialog(&mut self) {
        let Some(res) = self.menu_file_dialog.slot.take_ready() else {
            return;
        };
        match res {
            MenuFileResult::ExportLibrary(Some(zip_path)) => {
                if let Some(parent) = zip_path.parent() {
                    self.io_manager
                        .exporter
                        .set_last_opened_dir(parent.to_path_buf());
                }
                let appdata = self.settings.read().unwrap().paths.appdata.clone();
                match self
                    .io_manager
                    .exporter
                    .do_export_library(&appdata, &zip_path)
                {
                    Ok(()) => self.toast(format!("Exported library to {}", zip_path.display())),
                    Err(e) => {
                        tracing::error!("Library export failed: {e}");
                        self.toast(format!("Library export failed: {e}"));
                    }
                }
            }
            MenuFileResult::ImportLibrary(Some(zip_path)) => {
                let appdata = self.settings.read().unwrap().paths.appdata.clone();
                match self
                    .io_manager
                    .importer
                    .do_import_library(&zip_path, &appdata)
                {
                    Ok(()) => self.toast("Imported data library"),
                    Err(e) => {
                        tracing::error!("Library import failed: {e}");
                        self.toast(format!("Library import failed: {e}"));
                    }
                }
            }
            MenuFileResult::ImportDrivers(Some(files)) => {
                let library = self
                    .settings
                    .read()
                    .unwrap()
                    .paths
                    .third_party_drivers_library
                    .clone();
                if let Err(e) = std::fs::create_dir_all(&library) {
                    tracing::error!("Could not create driver library: {e}");
                    return;
                }
                for src in files {
                    if !src.is_file() {
                        continue;
                    }
                    let Some(file_name) = src.file_name() else {
                        continue;
                    };
                    let dst = library.join(file_name);
                    if let Err(e) = std::fs::copy(&src, &dst) {
                        tracing::error!("Could not copy {}: {e}", src.display());
                    }
                }
            }
            MenuFileResult::ImportFiles(Some(paths)) => {
                self.import_files_from_paths(&paths);
            }
            _ => {}
        }
    }

    fn render_menu_bar(&mut self, ui: &mut egui::Ui) {
        self.poll_menu_file_dialog();
        let mut state = {
            let s = self.settings.read_settings();
            MenuBarViewState {
                track_current_location: self.map_screen.track_current_location,
                view_realtime_avg_line: self.view_realtime_avg_line,
                view_spectrogram_rois_compact: self.view_spectrogram_rois_compact,
                show_cursor_emissions: s.temp.spectrum_view_emission_lines_to_cursor,
                show_roi_labels: s.temp.spectrum_view_show_roi_labels,
                recent_connections: s.connections.recent.iter().cloned().collect(),
                si_mode: self.si_mode,
                tabbed_spectrum_view: s.plotting.tabbed_spectrum_view,
                recent_files: s.session.recent_files.clone(),
            }
        };

        let cmds = draw_menus(ui, &mut state);

        self.map_screen.track_current_location = state.track_current_location;
        self.view_realtime_avg_line = state.view_realtime_avg_line;
        self.view_spectrogram_rois_compact = state.view_spectrogram_rois_compact;
        {
            let mut s = self.settings.write_settings();
            s.temp.spectrum_view_emission_lines_to_cursor = state.show_cursor_emissions;
            s.temp.spectrum_view_show_roi_labels = state.show_roi_labels;
        }

        for cmd in cmds {
            self.handle_menu_command(ui.ctx(), cmd);
        }
    }

    fn handle_menu_command(&mut self, ctx: &egui::Context, cmd: MenuBarCommand) {
        match cmd {
            MenuBarCommand::Import => self.open_import_dialog(ctx),
            MenuBarCommand::OpenRecentFile(path) => self.import_files_from_paths(&[path]),
            MenuBarCommand::ClearRecentFiles => {
                self.settings.write_settings().session.recent_files.clear();
            }
            MenuBarCommand::OpenDataLibrary => self.data_library.open(),
            MenuBarCommand::ExportDataLibrary => {
                let dlg = crate::gui::build_export_library_dialog(
                    &self.io_manager.exporter.last_opened_dir,
                );
                self.menu_file_dialog
                    .slot
                    .spawn(ctx, move || MenuFileResult::ExportLibrary(dlg.save_file()));
            }
            MenuBarCommand::ImportDataLibrary => {
                let dlg = crate::gui::build_import_library_dialog(
                    &self.io_manager.importer.last_opened_dir,
                );
                self.menu_file_dialog
                    .slot
                    .spawn(ctx, move || MenuFileResult::ImportLibrary(dlg.pick_file()));
            }
            MenuBarCommand::ShowFileLocation => {
                let path = self.settings.read_settings().paths.appdata.clone();
                self.modal_stack
                    .push(Modal::root(ModalKind::Info(InfoModal::new(
                        "File Location",
                        format!("Application data directory:\n{}", path.display()),
                    ))));
            }
            MenuBarCommand::ImportDrivers => {
                let dlg = rfd::FileDialog::new().set_title("Import driver files");
                self.menu_file_dialog
                    .slot
                    .spawn(ctx, move || MenuFileResult::ImportDrivers(dlg.pick_files()));
            }
            MenuBarCommand::OpenDrivers => self.driver_dialog.open(),
            MenuBarCommand::Exit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            MenuBarCommand::MapMoveToCurrent => self.map_screen.move_to_current(),
            MenuBarCommand::MapMoveToStart => self.map_screen.move_to_start(),
            MenuBarCommand::MapMoveToEnd => self.map_screen.move_to_end(),
            MenuBarCommand::StartAcquisition => {
                self.dispatcher
                    .send_command(luracs_core::AppCommand::StartAcquisitionAll);
            }
            MenuBarCommand::StopAcquisition => {
                self.dispatcher
                    .send_command(luracs_core::AppCommand::StopAcquisitionAll);
            }
            MenuBarCommand::ResetAllSpectra => {
                self.modal_stack
                    .push(Modal::root(ModalKind::Confirm(ConfirmModal::new(
                        "Confirm",
                        "Reset the accumulated spectrum of all connected devices?",
                        ConfirmAction::ResetAllSpectra,
                    ))));
            }
            MenuBarCommand::DisconnectAll => {
                self.modal_stack
                    .push(Modal::root(ModalKind::Confirm(ConfirmModal::new(
                        "Confirm",
                        "Disconnect all devices?",
                        ConfirmAction::DisconnectAll,
                    ))));
            }
            MenuBarCommand::ConnectBluetooth => self
                .bluetooth_window
                .open_and_scan(self.run_manager.runtime_handle(), ctx),
            MenuBarCommand::RetryBluetooth(name) => {
                if let Err(e) = self.run_manager.connect_bluetooth_list(
                    std::slice::from_ref(&name),
                    std::time::Duration::from_secs(5),
                ) {
                    tracing::warn!(name, error = %e, "Bluetooth reconnect failed");
                }
            }
            MenuBarCommand::ConnectUsb => self
                .usb_window
                .open_and_scan(self.run_manager.runtime_handle(), ctx),
            MenuBarCommand::ConnectNetwork => {
                let last_ip = self.settings.read_settings().session.last_network_ip.clone();
                self.network_window.open_with_last_ip(&last_ip);
            }
            MenuBarCommand::ConnectSerialGps => self.serial_gps_window.open_and_scan(),
            MenuBarCommand::OpenCalibration => self.calibration_window.open(),
            MenuBarCommand::OpenDeconvolution => self.deconvolution_window.open = true,
            MenuBarCommand::OpenEfficiency => self.efficiency_window.open(),
            MenuBarCommand::OpenPeakFeatures => self.peak_features_window.open(),
            MenuBarCommand::OpenResolution => self.resolution_window.open(),
            MenuBarCommand::AddCalcRoi => {
                self.spectrogram_roi_tab.add_calc_roi();
                self.bottom_tab = BottomTab::SpectrogramRois;
            }
            MenuBarCommand::OpenSettings => {
                self.settings_dialog.open_with(&self.settings.read_settings());
            }
            MenuBarCommand::ToggleSiMode(enter) => {
                let (message, action) = if enter {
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
                self.modal_stack
                    .push(Modal::root(ModalKind::Confirm(ConfirmModal::new(
                        "Confirm", message, action,
                    ))));
            }
            MenuBarCommand::SetSpectrumTabbed(tabbed) => {
                self.settings.write_settings().plotting.tabbed_spectrum_view = tabbed;
                self.dispatcher
                    .send_command(luracs_core::AppCommand::SetTabbedSpectrumView(tabbed));
                let mode = if tabbed {
                    PlotMode::Tabbed
                } else {
                    PlotMode::Combined
                };
                self.spectrum_screen.set_mode(mode);
            }
            MenuBarCommand::OpenDocumentation => self.documentation_dialog.open(),
            MenuBarCommand::OpenBibliography => self.bibliography_dialog.open(),
            MenuBarCommand::ShowAbout => {
                self.modal_stack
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
    }

    fn open_import_dialog(&mut self, ctx: &egui::Context) {
        let dlg = crate::gui::build_pick_files_dialog(
            &self.io_manager.importer,
            luracs_core::ImportFilter::All,
        );
        self.menu_file_dialog
            .slot
            .spawn(ctx, move || MenuFileResult::ImportFiles(dlg.pick_files()));
    }

    fn import_files_from_paths(&mut self, paths: &[std::path::PathBuf]) {
        if paths.is_empty() {
            return;
        }
        if let Some(parent) = paths[0].parent() {
            self.io_manager
                .importer
                .set_last_opened_dir(parent.to_path_buf());
            self.settings.write_settings().paths.last_opened_dir = parent.to_path_buf();
        }
        {
            let mut s = self.settings.write_settings();
            for p in paths {
                s.session.record_recent_file(p);
            }
        }
        let spec_lib = self
            .settings
            .read()
            .unwrap()
            .paths
            .spectrogram_library
            .clone();
        let outcomes = self.io_manager.importer.import_paths(
            paths,
            luracs_core::ImportFilter::All,
            &spec_lib,
        );
        let total = outcomes.len();
        self.dispatch_import_outcomes(outcomes);
        if total > 0 && self.toasts.is_empty() {
            self.toast(format!("Imported {total} item(s)"));
        }
    }

    fn dispatch_import_outcomes(&mut self, outcomes: Vec<luracs_core::ImportOutcome>) {
        use luracs_core::{AppCommand, ImportOptions, ImportOutcome, Instrument};
        use luracs_io::InstrumentData;

        for outcome in outcomes {
            match outcome {
                ImportOutcome::Spectrum(bundle) => {
                    self.dispatcher.send_command(AppCommand::LoadLibrarySpectrum {
                        bundle: Box::new(bundle.into()),
                        options: ImportOptions {
                            external_import: true,
                            ..Default::default()
                        },
                    });
                }
                ImportOutcome::Spectrogram(name) => {
                    let library_dir = self
                        .settings
                        .read_settings()
                        .paths
                        .spectrogram_library
                        .clone();
                    let config = {
                        let s = self.settings.read_settings();
                        SpectrogramConfig {
                            deque_length: s.spectrogram.history_length,
                            map_save_extra_gps_data: s.gps.save_extra_gps_data,
                            map_save_extra_measurement_time_data: s
                                .gps
                                .save_extra_measurement_time_data,
                        }
                    };

                    match Spectrogram::open(&name, &library_dir, config, SpectrogramMode::Resume) {
                        Ok(sp) => {
                            self.dispatcher.send_command(AppCommand::AddSpectrogram {
                                name: name.clone(),
                                spectrogram: std::sync::Arc::new(std::sync::Mutex::new(Some(sp))),
                            });
                            self.spectrogram_screen.selected_spectrogram = Some(name);
                            self.top_tab = TopTab::Spectrogram;
                        }
                        Err(e) => {
                            tracing::error!(name = %name, "Spectrogram::open(Resume) failed: {e}");
                            self.modal_stack
                                .push(Modal::root(ModalKind::Info(InfoModal::new(
                                    "Import failed",
                                    format!("Could not open {name}: {e}"),
                                ))));
                        }
                    }
                }
                ImportOutcome::Rois(rois) => {
                    self.dispatcher
                        .send_command(AppCommand::LoadRoisToSpectrum(rois.clone()));
                    tracing::info!(count = rois.len(), "Imported ROIs");
                }
                ImportOutcome::Instrument(inst) => {
                    if let InstrumentData::Unique(u) = inst {
                        self.dispatcher.send_command(AppCommand::SaveLibraryInstrument {
                            old_key: None,
                            instrument: Box::new(Instrument::Unique(u)),
                        });
                    }
                }
                ImportOutcome::SpectrumAsBackground(_) => {}
            }
        }
    }
}

// ===========================================================================
// eframe::App
// ===========================================================================

impl LuRaCsApp {
    pub fn render_ui(&mut self, ui: &mut egui::Ui) {
        self.dispatch_all_events(ui.ctx());

        let dropped: Vec<std::path::PathBuf> = ui.ctx().input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() {
            self.import_files_from_paths(&dropped);
        }

        // --- Menu bar ---
        egui::Panel::top("menu_bar").show(ui, |ui| {
            self.render_menu_bar(ui);
        });

        // --- Top / bottom areas ---
        if self.si_mode {
            egui::CentralPanel::default().show(ui, |ui| {
                self.render_top_area(ui);
            });
        } else {
            egui::Panel::top("top_area")
                .resizable(true)
                .default_size(ui.available_height() * 0.6)
                .min_size(300.0)
                .show(ui, |ui| {
                    self.render_top_area(ui);
                });
            egui::CentralPanel::default().show(ui, |ui| {
                self.render_bottom_area(ui);
            });
        }

        // --- Floating windows ---
        self.render_windows(ui);

        // --- Unified GUI event dispatch ---
        let gui_events = self.collect_gui_events();
        self.handle_gui_events(ui.ctx(), gui_events);

        // --- Modals for the main viewport ---
        if let Some(action) = render_modals_in_stack(ui, &mut self.modal_stack, egui::ViewportId::ROOT)
        {
            self.handle_confirm_action(action);
        }

        // --- Transient status toasts ---
        self.render_toasts(ui);
    }

    /// Push a transient status toast (auto-expires after 3.5 seconds).
    pub fn toast(&mut self, msg: impl Into<String>) {
        self.toasts.push(ToastMessage {
            text: msg.into(),
            expires_at: std::time::Instant::now() + std::time::Duration::from_millis(3500),
        });
        if self.toasts.len() > 3 {
            let excess = self.toasts.len() - 3;
            self.toasts.drain(..excess);
        }
    }

    fn render_toasts(&mut self, ui: &egui::Ui) {
        let now = std::time::Instant::now();
        self.toasts.retain(|t| t.expires_at > now);
        if self.toasts.is_empty() {
            return;
        }
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));

        egui::Area::new(ui.make_persistent_id("status_toasts"))
            .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-12.0, -12.0))
            .interactable(false)
            .show(ui.ctx(), |ui| {
                ui.vertical(|ui| {
                    for toast in &self.toasts {
                        egui::Frame::popup(ui.style())
                            .inner_margin(egui::Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                ui.label(&toast.text);
                            });
                    }
                });
            });
    }
}

impl eframe::App for LuRaCsApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.render_ui(ui);
    }

    fn on_exit(&mut self) {
        self.shutdown();
    }
}

// ===========================================================================
// Helpers
// ===========================================================================

fn apply_font_size(ctx: &egui::Context, settings: &SharedSettings) {
    let size = settings.read_settings().theme.font_size as f32;

    ctx.all_styles_mut(move |style| {
        style.text_styles = [
            (
                egui::TextStyle::Heading,
                egui::FontId::proportional(size * 1.4),
            ),
            (egui::TextStyle::Body, egui::FontId::proportional(size)),
            (egui::TextStyle::Button, egui::FontId::proportional(size)),
            (egui::TextStyle::Monospace, egui::FontId::monospace(size)),
            (
                egui::TextStyle::Small,
                egui::FontId::proportional(size * 0.85),
            ),
        ]
        .into_iter()
        .collect();
    });
}

#[cfg(test)]
pub mod tests {
    use std::path::Path;

    use egui_kittest::Harness;

    use super::*;
    use luracs_clients::PollConfig;
    use luracs_core::settings::{PathOverrides, Paths, Settings};
    use luracs_core::theme::ColorScheme;

    pub fn make_headless_app(dir: &Path) -> LuRaCsApp {
        drop(std::fs::create_dir_all(dir));
        let paths = Paths::with_overrides(
            PathOverrides::default()
                .config(dir.join("cfg"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.to_path_buf()),
        )
        .unwrap();
        let settings = Arc::new(std::sync::RwLock::new(
            Settings::builder().paths(paths).build().unwrap(),
        ));
        let sm = SpectrumManager::new(
            ColorScheme::default(),
            dir.join("app").join("unique_instrument_library"),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        let io = luracs_core::IoManager::from_settings(&settings.read_settings());
        let rm = RunManager::new(16, PollConfig::default()).unwrap();
        let sg = SpectrogramManager::new();
        let log_buffer = Arc::new(LogBuffer::new(100));
        LuRaCsApp::new_headless(settings, rm, sm, sg, io, log_buffer)
    }

    #[test]
    fn test_app_si_mode_connections_and_shutdown() {
        let dir = std::env::temp_dir().join("luracs_app_unit_test");
        drop(std::fs::remove_dir_all(&dir));
        let mut app = make_headless_app(&dir);

        assert!(!app.si_mode);
        app.set_si_mode(true);
        assert!(app.si_mode);
        assert_eq!(app.top_tab, TopTab::Measure);
        app.set_si_mode(false);
        assert!(!app.si_mode);

        // Connection requests: unknown BLE/USB push modal; MockGps & DisconnectGps route cleanly.
        app.handle_connection_command(ConnectionCommand::Ble {
            name: "MysteryBLE".into(),
            address: "00:11".into(),
            kind: BleDeviceKind::Auto,
        });
        assert_eq!(app.modal_stack.len(), 1);
        app.modal_stack.clear();

        app.handle_connection_command(ConnectionCommand::Usb {
            vendor_id: 0x1234,
            product_id: 0x5678,
            serial: None,
            product: "UnknownMouse".into(),
            kind: UsbDeviceKind::Auto,
        });
        assert_eq!(app.modal_stack.len(), 1);
        app.modal_stack.clear();

        app.handle_connection_command(ConnectionCommand::Network {
            address: "http://127.0.0.1:9000/api".into(),
            kind: NetworkDeviceKind::DetectiveX,
            use_gps: true,
        });
        assert_eq!(
            app.settings.read_settings().session.last_network_ip,
            "http://127.0.0.1:9000/api"
        );

        app.handle_connection_command(ConnectionCommand::MockGps);
        app.handle_connection_command(ConnectionCommand::DisconnectGps);

        app.shutdown();
        assert!(app.closing);
        app.shutdown(); // idempotent

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn test_kittest_app_render_ui_all_tabs() {
        let dir = std::env::temp_dir().join("luracs_app_kittest");
        drop(std::fs::remove_dir_all(&dir));
        let app = make_headless_app(&dir);

        let mut harness = Harness::builder()
            .with_size(egui::vec2(1200.0, 800.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, app: &mut LuRaCsApp| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    app.render_ui(ui);
                },
                app,
            );
        harness.run();

        for top in [
            TopTab::Spectrum,
            TopTab::Spectrogram,
            TopTab::Map,
            TopTab::Measure,
        ] {
            harness.state_mut().top_tab = top;
            harness.run();
        }
        for bottom in [
            BottomTab::SpectrumInfo,
            BottomTab::SpectrumRois,
            BottomTab::SpectrogramRois,
            BottomTab::RealTimeValues,
            BottomTab::Detectors,
            BottomTab::Isotopics,
            BottomTab::Console,
            BottomTab::SystemLog,
        ] {
            harness.state_mut().bottom_tab = bottom;
            harness.run();
        }

        // Si mode renders top_area in CentralPanel without bottom area
        harness.state_mut().set_si_mode(true);
        harness.run();

        drop(std::fs::remove_dir_all(&dir));
    }
}
