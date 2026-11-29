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

use eframe::egui;
use eframe::egui_wgpu::RenderState;

use crate::core::IoManager;
use crate::core::{EventDispatcher, ForegroundInput, SpectrumManager};
use crate::core::{RunManager, RunManagerEvent};
use crate::gui::{
    BibliographyWindow, BleDeviceKind, BluetoothWindow, CalibrationWindow, ConfirmAction,
    ConfirmModal, ConnectionRequest, ConsoleTab, DataLibraryWindow, DeconvolutionWindow,
    DetectorsTab, DocumentationWindow,
    DriverLibraryDialog, EfficiencyWindow, FileDialogQueue, InfoModal, IsotopicsTab, MapScreen,
    MeasureScreen, Modal, ModalKind, NetworkDeviceKind, NetworkWindow, PeakFeaturesWindow,
    RealTimeValuesTab, ResolutionWindow, SerialGpsWindow, SettingsDialog, SpectrogramRoisTab,
    SpectrogramScreen, SpectrumInfoTab, SpectrumRoisTab, SpectrumScreen, SystemLogTab,
    UsbDeviceKind, UsbWindow, menu_bar, render_modals_for,
};
use crate::logging::LogBuffer;
use crate::settings::{Category, SharedSettings, SharedSettingsExt};
use crate::spectogram::{Spectrogram, SpectrogramConfig, SpectrogramMode, WrappedSpectrogramData};
use crate::theme_manager::{ThemeManager, ThemeManagerEvent};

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
    pub io_manager: IoManager,
    pub theme_manager: ThemeManager,
    pub dispatcher: EventDispatcher,
    pub log_buffer: Arc<LogBuffer>,
    pub render_state: Option<RenderState>,

    // --- Modal stack (scoped per viewport; ROOT is the main window) ---
    pub modal_stack: Vec<Modal>,
    pub file_dialogs: FileDialogQueue,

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
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        settings: SharedSettings,
        run_manager: RunManager,
        mut spectrum_manager: SpectrumManager,
        io_manager: IoManager,
        log_buffer: Arc<LogBuffer>,
    ) -> Self {
        // --- wgpu render state (required by rsplot) ---
        let render_state = cc
            .wgpu_render_state
            .as_ref()
            .expect("wgpu render state must be present (renderer = Wgpu in main.rs)")
            .clone();

        // --- Construct the theme manager from settings paths ---
        let (builtin_theme_dir, user_theme_dir, preferred_theme) = {
            let s = settings.read_settings();
            (
                s.paths.themes.clone(),
                s.paths.config.join("themes"),
                s.theme.name.clone(),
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

        // Apply the initial theme once so egui has correct visuals.
        if let Err(e) = theme_manager.apply_current(&cc.egui_ctx) {
            tracing::warn!(
                theme = %preferred_theme,
                "could not apply initial theme: {e}"
            );
        }
        // The startup apply is not a user change — discard its event so we
        // don't persist a no-op write.
        drop(theme_manager.drain_events());
        let initial_theme_version = theme_manager.version();

        let mut spectrum_screen = SpectrumScreen::new(&render_state);
        if settings.read_settings().plotting.tabbed_spectrum_view {
            spectrum_screen.set_mode(crate::gui::PlotMode::Tabbed, &mut spectrum_manager);
        }
        let mut spectrogram_screen = SpectrogramScreen::new(&render_state);

        let real_time_scheme = settings.read_settings().theme.color_rotator_scheme;
        let mut real_time_values_tab = RealTimeValuesTab::new(&render_state, real_time_scheme);
        let mut measure_screen = MeasureScreen::new(&render_state, real_time_scheme);
        let mut isotopics_tab = IsotopicsTab::new(&render_state);
        let spectrum_info_tab = SpectrumInfoTab::new(&render_state);

        // --- Font size from settings ---
        apply_font_size(&cc.egui_ctx, &settings);

        let mut efficiency_window = EfficiencyWindow::new(&render_state);
        let mut calibration_window = CalibrationWindow::new(&render_state);
        let mut resolution_window = ResolutionWindow::new(&render_state);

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
            io_manager,
            theme_manager,
            dispatcher: EventDispatcher::new(),
            log_buffer,
            render_state: Some(render_state),
            modal_stack: Vec::new(),
            file_dialogs: FileDialogQueue::new(),

            top_tab: TopTab::Spectrum,
            bottom_tab: BottomTab::SpectrumInfo,
            si_mode: false,
            closing: false,
            last_theme_version: initial_theme_version,

            spectrum_screen,
            spectrogram_screen,
            map_screen: MapScreen::new(),
            measure_screen,

            spectrum_info_tab,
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

    #[cfg(test)]
    pub(crate) fn new_headless(
        settings: SharedSettings,
        run_manager: RunManager,
        mut spectrum_manager: SpectrumManager,
        io_manager: IoManager,
        log_buffer: Arc<LogBuffer>,
    ) -> Self {
        let settings_dialog = SettingsDialog::new_with(&settings.read_settings());
        let (builtin_theme_dir, user_theme_dir, preferred_theme) = {
            let s = settings.read_settings();
            (
                s.paths.themes.clone(),
                s.paths.config.join("themes"),
                s.theme.name.clone(),
            )
        };
        let mut theme_manager =
            ThemeManager::new(builtin_theme_dir, user_theme_dir, Some(&preferred_theme));
        drop(theme_manager.drain_events());
        let initial_theme_version = theme_manager.version();

        let real_time_scheme = settings.read_settings().theme.color_rotator_scheme;
        let mut spectrum_screen = SpectrumScreen::new_headless();
        if settings.read_settings().plotting.tabbed_spectrum_view {
            spectrum_screen.set_mode(crate::gui::PlotMode::Tabbed, &mut spectrum_manager);
        }
        Self {
            settings,
            run_manager,
            spectrum_manager,
            io_manager,
            theme_manager,
            dispatcher: EventDispatcher::new(),
            log_buffer,
            render_state: None,
            modal_stack: Vec::new(),
            file_dialogs: FileDialogQueue::new(),

            top_tab: TopTab::Spectrum,
            bottom_tab: BottomTab::SpectrumInfo,
            si_mode: false,
            closing: false,
            last_theme_version: initial_theme_version,

            spectrum_screen,
            spectrogram_screen: SpectrogramScreen::new_headless(),
            map_screen: MapScreen::new(),
            measure_screen: MeasureScreen::new_headless(real_time_scheme),

            spectrum_info_tab: SpectrumInfoTab,
            spectrum_roi_tab: SpectrumRoisTab::new(),
            spectrogram_roi_tab: SpectrogramRoisTab::new(real_time_scheme),
            real_time_values_tab: RealTimeValuesTab::new_headless(real_time_scheme),
            devices_tab: DetectorsTab::new(),
            isotopics_tab: IsotopicsTab::new_headless(),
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
            efficiency_window: EfficiencyWindow::new_headless(),
            calibration_window: CalibrationWindow::new_headless(),
            resolution_window: ResolutionWindow::new_headless(),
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
        crate::shutdown_all(&mut self.run_manager, &self.settings);
    }

    // -----------------------------------------------------------------------
    // Event dispatch
    // -----------------------------------------------------------------------

    fn collect_widget_events(&mut self) -> Vec<crate::core::AppEvent> {
        let mut out = self.spectrum_screen.drain_events();
        out.extend(self.spectrogram_screen.events.drain());
        out.extend(self.map_screen.events.drain());
        out.extend(self.measure_screen.events.drain());
        out.extend(self.spectrum_roi_tab.events.drain());
        out.extend(self.spectrogram_roi_tab.events.drain());
        out.extend(self.devices_tab.events.drain());
        out.extend(self.isotopics_tab.events.drain());
        out.extend(self.console_tab.events.drain());
        out.extend(self.data_library.events.drain());
        out
    }

    fn dispatch_all_events(&mut self, ctx: &egui::Context) {
        use crate::core::{AppEvent, RoiManagerEvent};

        // Run the central event dispatch cycle across all managers and widget queues
        let widget_events = self.collect_widget_events();
        let frame_events = self.dispatcher.dispatch_with_widgets(
            &mut self.spectrum_manager,
            &mut self.run_manager,
            &mut self.io_manager,
            Some(&mut self.theme_manager),
            &self.settings,
            widget_events,
        );

        // React to events emitted during this frame to update UI views
        for ev in &frame_events {
            match ev {
                AppEvent::Roi(RoiManagerEvent::Created { tag }) => {
                    let settings_guard = self.settings.read_settings();
                    self.spectrum_screen.on_roi_created(
                        tag,
                        &mut self.spectrum_manager,
                        &settings_guard,
                    );
                }
                AppEvent::Run(RunManagerEvent::SpectrogramStarted { name }) => {
                    self.map_screen.on_spectrogram_added(name);
                }
                AppEvent::Run(RunManagerEvent::SpectrogramClosed { name }) => {
                    self.map_screen.on_spectrogram_closed(name);
                    self.spectrogram_roi_tab.on_spectrogram_closed(name);
                }
                AppEvent::Run(RunManagerEvent::SpectrogramRoiAdded { roi }) => {
                    self.map_screen.on_roi_added(roi);
                }
                AppEvent::Run(RunManagerEvent::SpectrogramRoiRemoved { roi }) => {
                    self.map_screen.on_roi_removed(&roi.tag);
                    self.spectrogram_roi_tab.on_roi_removed(&roi.tag);
                }
                AppEvent::Run(RunManagerEvent::SpectrogramRoiCountsUpdated { name, counts }) => {
                    self.spectrogram_roi_tab.on_counts_updated(name, counts);
                }
                AppEvent::Run(RunManagerEvent::SpectrogramMapBufferUpdated { name, buffer }) => {
                    self.map_screen.on_map_buffer_updated(name, buffer);
                }
                AppEvent::Run(RunManagerEvent::GpsConnection(connected)) => {
                    self.map_screen.on_gps_connection(*connected);
                }
                AppEvent::Run(RunManagerEvent::GpsUpdated(data)) => {
                    let max_rate = self.settings.read_settings().gps.move_to_current_max_rate_s;
                    self.map_screen.on_gps_updated(data, max_rate);
                }
                AppEvent::Run(RunManagerEvent::SpectrogramDataUpdated { name, data }) => {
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
                let empty_action = {
                    let theme_def = self.theme_manager.current();
                    let settings_guard = self.settings.read_settings();
                    self.spectrum_screen.render(
                        ui,
                        &mut self.spectrum_manager,
                        &settings_guard,
                        theme_def,
                        self.render_state.as_ref(),
                    )
                };
                if let Some(action) = empty_action {
                    match action {
                        crate::gui::PlotEmptyAction::Import => {
                            menu_bar::open_import_dialog(self, ui.ctx());
                        }
                        crate::gui::PlotEmptyAction::OpenLibrary => {
                            self.data_library.open = true;
                        }
                        crate::gui::PlotEmptyAction::ConnectDetector => {
                            self.usb_window.open = true;
                        }
                    }
                }
            }
            TopTab::Spectrogram => {
                let devices = self.run_manager.list_devices();
                let theme = self.theme_manager.current();
                let settings_guard = self.settings.read_settings();
                let events = self.spectrogram_screen.render(
                    ui,
                    self.run_manager.spectrogram_manager(),
                    &self.spectrogram_data,
                    &settings_guard,
                    theme,
                    &devices,
                );
                drop(settings_guard);
                self.handle_spectrogram_events(events);
            }
            TopTab::Map => self.render_map_tab(ui),
            TopTab::Measure => self.render_measure_tab(ui),
        }
    }

    fn render_measure_tab(&mut self, ui: &mut egui::Ui) {
        let spectrum_update_delay = self
            .settings
            .read_settings()
            .scanning
            .spectrum_update_delay_s
            .max(0.05);

        let (pending_detector_change, request_start, request_clear, request_report) =
            self.measure_screen.render_screen(ui, spectrum_update_delay);

        if let Some(new_det) = pending_detector_change {
            if self.measure_screen.has_recorded_data() {
                self.modal_stack.push(Modal::root(ModalKind::Confirm(
                    ConfirmModal::new(
                        "Change Detector",
                        "Changing detector will reset all previous measurements and all unsaved data will be lost!",
                        ConfirmAction::Custom(Box::new(move |app| {
                            app.measure_screen.reset_all_measurements();
                            app.measure_screen.set_detector(new_det);
                        })),
                    ),
                )));
            } else {
                self.measure_screen.set_detector(new_det);
            }
        }

        if request_start {
            if self.measure_screen.is_detector_empty() {
                self.modal_stack
                    .push(Modal::root(ModalKind::Info(InfoModal::new(
                        "No Detector",
                        "The measurement could not be started because no detector is connected.",
                    ))));
            } else if !self.measure_screen.has_time_limit() {
                self.modal_stack.push(Modal::root(ModalKind::Confirm(
                    ConfirmModal::new(
                        "Confirm",
                        "No time limit for the measurement has been set. Are you sure you want to continue?",
                        ConfirmAction::Custom(Box::new(|app| {
                            app.measure_screen.start_measuring();
                        })),
                    ),
                )));
            } else {
                self.measure_screen.start_measuring();
            }
        }

        if request_clear {
            self.modal_stack
                .push(Modal::root(ModalKind::Confirm(ConfirmModal::new(
                    "Confirm",
                    "Do you want to clear the current measurement? All acquired data will be lost.",
                    ConfirmAction::Custom(Box::new(|app| {
                        app.measure_screen.clear_active_measurement();
                    })),
                ))));
        }

        if request_report {
            if !self.measure_screen.has_active_measurement() {
                self.modal_stack
                    .push(Modal::root(ModalKind::Info(InfoModal::new(
                        "No Measurement",
                        "No measurement to report on.",
                    ))));
            } else {
                self.measure_screen.open_report_dialog();
            }
        }

        if self.measure_screen.render_report_dialog(ui) {
            let timestamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");
            let default_name = format!("MeasurementReport_{timestamp}.xml");
            let last_dir = self.settings.read_settings().paths.last_opened_dir.clone();
            let dialog = rfd::FileDialog::new()
                .add_filter("XML Report", &["xml"])
                .set_file_name(&default_name)
                .set_directory(crate::core::initial_dialog_dir(&last_dir));
            self.file_dialogs.save_file(ui.ctx(), dialog, |app, path| {
                let Some(path) = path else { return };
                if let Some(parent) = path.parent() {
                    app.settings.write_settings().paths.last_opened_dir = parent.to_path_buf();
                }
                match app.measure_screen.export_report_to_path(&path) {
                    Ok(()) => {
                        app.modal_stack
                            .push(Modal::root(ModalKind::Info(InfoModal::new(
                                "Report Exported",
                                format!("Saved measurement report to {}", path.display()),
                            ))));
                    }
                    Err(e) => {
                        app.modal_stack
                            .push(Modal::root(ModalKind::Info(InfoModal::new(
                                "Report Export Failed",
                                e,
                            ))));
                    }
                }
            });
        }
    }

    fn render_map_tab(&mut self, ui: &mut egui::Ui) {
        let point_alpha = self.settings.read_settings().gps.point_alpha;
        let (action_load_offline, action_load_online, action_import_track, action_export_geojson) =
            self.map_screen.render_screen(ui, point_alpha);

        if action_load_online {
            let last_url = self.settings.read_settings().session.last_map_url.clone();
            self.map_screen.open_online_dialog(&last_url);
        }

        if let Some((url, mut is_vector, save_url)) = self.map_screen.render_online_dialog(ui) {
            if save_url {
                self.settings.write_settings().session.last_map_url = url.clone();
            }
            if is_vector
                && (url.ends_with(".png") || url.ends_with(".jpg") || url.ends_with(".jpeg"))
            {
                is_vector = false;
                self.modal_stack
                    .push(Modal::root(ModalKind::Info(InfoModal::new(
                        "Raster Detected",
                        "The given URL was identified as raster but vector was chosen. The map will be loaded as raster.",
                    ))));
            }
            if !url.contains("{z}/{x}/{y}") {
                let url_clone = url;
                let ctx_clone = ui.ctx().clone();
                self.modal_stack
                    .push(Modal::root(ModalKind::Confirm(ConfirmModal::new(
                        "Invalid Tile Pattern",
                        "The given URL does not contain '{z}/{x}/{y}'. Continue anyway?",
                        ConfirmAction::Custom(Box::new(move |app| {
                            app.map_screen
                                .set_online_source(&url_clone, is_vector, &ctx_clone);
                        })),
                    ))));
            } else {
                self.map_screen.set_online_source(&url, is_vector, ui.ctx());
            }
        }

        if action_load_offline {
            let dlg = rfd::FileDialog::new().add_filter("PMTiles", &["pmtiles"]);
            let ctx = ui.ctx().clone();
            self.file_dialogs.pick_file(ui.ctx(), dlg, move |app, path| {
                if let Some(path) = path {
                    app.map_screen.set_offline_pmtiles(&path, &ctx);
                }
            });
        }

        if action_import_track {
            let last_dir = self.settings.read_settings().paths.last_opened_dir.clone();
            let dialog = rfd::FileDialog::new()
                .add_filter("Track Files", &["geojson", "rctrk", "csv", "tsv"])
                .set_directory(crate::core::initial_dialog_dir(&last_dir));
            self.file_dialogs.pick_file(ui.ctx(), dialog, |app, path| {
                let Some(path) = path else { return };
                if let Err(e) = app.map_screen.import_track_from_file(&path) {
                    app.modal_stack
                        .push(Modal::root(ModalKind::Info(InfoModal::new(
                            "Import Track Failed",
                            e,
                        ))));
                }
            });
        }

        if action_export_geojson {
            if let Some((track_name, geojson)) = self.map_screen.selected_track_geojson() {
                let dlg = rfd::FileDialog::new()
                    .add_filter("GeoJSON", &["geojson"])
                    .set_file_name(format!("{track_name}.geojson"));
                self.file_dialogs.save_file(ui.ctx(), dlg, move |app, path| {
                    let Some(path) = path else { return };
                    match serde_json::to_string_pretty(&geojson)
                        .map_err(|e| e.to_string())
                        .and_then(|s| std::fs::write(&path, s).map_err(|e| e.to_string()))
                    {
                        Ok(()) => {
                            app.modal_stack
                                .push(Modal::root(ModalKind::Info(InfoModal::new(
                                    "GeoJSON Exported",
                                    format!("Saved track to {}", path.display()),
                                ))));
                        }
                        Err(e) => {
                            app.modal_stack
                                .push(Modal::root(ModalKind::Info(InfoModal::new(
                                    "Export Failed",
                                    e,
                                ))));
                        }
                    }
                });
            } else {
                self.modal_stack
                    .push(Modal::root(ModalKind::Info(InfoModal::new(
                        "No Track",
                        "No track selected to export.",
                    ))));
            }
        }
    }

    fn handle_spectrogram_events(&mut self, events: Vec<crate::gui::SpectrogramScreenEvent>) {
        for ev in events {
            match ev {
                crate::gui::SpectrogramScreenEvent::RequestStart {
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
                    let channels = device_obj.channels().unwrap_or(1024);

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
                            if let Err(e) =
                                self.run_manager.add_spectrogram(db_name.clone(), sp)
                            {
                                tracing::error!(name = %db_name, "add_spectrogram failed: {e}");
                            } else {
                                tracing::info!(name = %db_name, "spectrogram started");
                                // Show it immediately; the screen otherwise picks it up next
                                // frame from the registry.
                                self.spectrogram_screen.selected_spectrogram = Some(db_name);
                            }
                        }
                        Err(e) => {
                            tracing::error!(name = %db_name, "spectrogram open failed: {e}")
                        }
                    }
                }
                crate::gui::SpectrogramScreenEvent::RequestPause { db_name } => {
                    if let Some(sp) = self.run_manager.get_spectrogram_mut(&db_name) {
                        sp.set_paused(true);
                        sp.request_data();
                    }
                }
                crate::gui::SpectrogramScreenEvent::RequestResume { db_name } => {
                    if let Some(sp) = self.run_manager.get_spectrogram_mut(&db_name) {
                        sp.set_paused(false);
                        sp.request_data();
                    }
                }
                crate::gui::SpectrogramScreenEvent::RequestClose { db_name } => {
                    self.run_manager.close_spectrogram(&db_name);
                    self.spectrogram_data.remove(&db_name);
                }
                crate::gui::SpectrogramScreenEvent::RequestExportAccumulated {
                    db_name,
                    spectrum_name,
                    remark,
                } => {
                    // Route to IoManager::Exporter::export_spectrogram_to_spectrum
                    tracing::info!(db_name, spectrum_name, remark, "export accumulated");
                }
                crate::gui::SpectrogramScreenEvent::RequestExportSelection {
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
                crate::gui::SpectrogramScreenEvent::RequestShowDataStore { tab } => {
                    self.data_library.open_tab(tab);
                }
                crate::gui::SpectrogramScreenEvent::RequestClearRois => {
                    self.run_manager.spectrogram_manager_mut().clear_rois();
                }
                crate::gui::SpectrogramScreenEvent::RequestImportRois => {
                    if let Some((path, _)) = self
                        .io_manager
                        .importer
                        .pick_file(crate::core::ImportFilter::Rois)
                        && let Ok(parser) = crate::utils::XmlParser::open(&path, false)
                    {
                        let rois: Vec<_> = parser.get_rois().to_vec();
                        self.run_manager.spectrogram_manager_mut().load_rois(&rois);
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
                    .render(ui, &mut self.spectrum_manager, &self.run_manager)
            }
            BottomTab::SpectrumRois => {
                let use_chi2 = self.settings.read_settings().optimizer.use_chi2_weight;
                self.spectrum_roi_tab.render(
                    ui,
                    &mut self.spectrum_manager,
                    &mut self.modal_stack,
                    use_chi2,
                );
            }
            BottomTab::SpectrogramRois => {
                let settings_guard = self.settings.read_settings();
                let compact = self.view_spectrogram_rois_compact;
                self.spectrogram_roi_tab.render_impl(
                    ui,
                    &self.run_manager,
                    self.run_manager.spectrogram_manager(),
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
                    .render(ui, &mut self.spectrum_manager, &settings_guard)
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
        let dl_outcome = self.data_library.render(
            ui,
            &mut self.io_manager,
            &mut self.spectrum_manager,
            &mut self.run_manager,
            &self.settings,
        );
        if dl_outcome.loaded_spectrum {
            self.top_tab = TopTab::Spectrum;
        }
        if let Some(name) = dl_outcome.loaded_spectrogram {
            self.spectrogram_screen.selected_spectrogram = Some(name);
            self.top_tab = TopTab::Spectrogram;
        }
        let drivers_dir = self
            .settings
            .read_settings()
            .paths
            .third_party_drivers_library
            .clone();
        self.driver_dialog.render(ui, &drivers_dir);
        if self.settings_dialog.open {
            let effects = self.settings_dialog.render(
                ui,
                &self.settings,
                &mut self.theme_manager,
                &mut self.modal_stack,
            );
            if let Some(scheme) = effects.color_scheme {
                self.real_time_values_tab.set_color_scheme(scheme);
                self.spectrogram_roi_tab.set_color_scheme(scheme);
            }
            if let Some(len) = effects.spectrogram_history_len {
                self.run_manager.resize_spectrogram_deque(len);
            }
            let tabbed = self.settings.read_settings().plotting.tabbed_spectrum_view;
            self.io_manager.importer.tabbed_spectrum_view = tabbed;
            let desired_mode = if tabbed {
                crate::gui::PlotMode::Tabbed
            } else {
                crate::gui::PlotMode::Combined
            };
            self.spectrum_screen
                .set_mode(desired_mode, &mut self.spectrum_manager);
        }
        let handle = self.run_manager.runtime_handle().clone();
        if let Some(req) = self.bluetooth_window.render(ui, &handle) {
            self.handle_connection_request(req);
        }
        if let Some(req) = self.usb_window.render(ui, &handle) {
            self.handle_connection_request(req);
        }
        if let Some(req) = self.network_window.render(ui) {
            self.handle_connection_request(req);
        }
        let gps_connected = self.run_manager.has_gps();
        if let Some(req) = self.serial_gps_window.render(ui, gps_connected) {
            self.handle_connection_request(req);
        }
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
            .render(ui, &self.spectrum_manager, &mut self.io_manager);
        self.calibration_window
            .render(ui, &mut self.spectrum_manager, &mut self.io_manager);
        self.resolution_window
            .render(ui, &self.spectrum_manager, &mut self.io_manager);
        self.deconvolution_window.render(
            ui,
            &mut self.spectrum_manager,
            &self.io_manager,
            &self.settings,
        );
        self.peak_features_window
            .render(ui, &mut self.spectrum_screen);
    }

    fn handle_connection_request(&mut self, req: ConnectionRequest) {
        use crate::clients::{ConnectionType, DeviceAddress};

        match req {
            ConnectionRequest::Ble {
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

                let driver_name = match resolved {
                    BleDeviceKind::Radiacode => "Radiacode",
                    BleDeviceKind::Raysid => "Raysid",
                    BleDeviceKind::Auto => return,
                };

                {
                    let mut s = self.settings.write_settings();
                    s.connections.push(name.clone());
                }

                drop(self.run_manager.add_device(
                    DeviceAddress::Ble { name },
                    driver_name.into(),
                    ConnectionType::Ble,
                ));
            }
            ConnectionRequest::Usb {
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

                let driver_name = match resolved {
                    UsbDeviceKind::Radiacode => "Radiacode",
                    UsbDeviceKind::DigiBase | UsbDeviceKind::DigiBaseRh => "digiBase",
                    UsbDeviceKind::DigiDart => "digiDART",
                    UsbDeviceKind::Auto => return,
                };

                drop(self.run_manager.add_device(
                    DeviceAddress::Usb {
                        vendor_id,
                        product_id,
                        serial,
                    },
                    driver_name.into(),
                    ConnectionType::Usb,
                ));
            }
            ConnectionRequest::Network {
                address,
                kind,
                use_gps,
            } => {
                {
                    let mut s = self.settings.write_settings();
                    s.session.last_network_ip = address.clone();
                }

                let driver_name = match kind {
                    NetworkDeviceKind::DetectiveX => "detective_x",
                    NetworkDeviceKind::Identifinder400 => "identifinder_400",
                };
                if use_gps {
                    tracing::info!(%address, "Network GPS requested for {driver_name}");
                }

                drop(self.run_manager.add_device(
                    DeviceAddress::from_network_str(&address),
                    driver_name.into(),
                    ConnectionType::Network,
                ));
            }
            ConnectionRequest::SerialGps { port, baud_rate } => {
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
            ConnectionRequest::MockGps => {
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
            ConnectionRequest::DisconnectGps => {
                self.run_manager.set_gps(false);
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
        FileDialogQueue::poll(self);

        let dropped: Vec<std::path::PathBuf> = ui.ctx().input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() {
            menu_bar::import_files_from_paths(self, &dropped);
        }

        // --- Menu bar ---
        egui::Panel::top("menu_bar").show(ui, |ui| {
            menu_bar::render(ui, self);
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

        if self.isotopics_tab.auto_set_emissions_requested {
            self.isotopics_tab.auto_set_emissions_requested = false;

            let use_chi2 = self.settings.read_settings().optimizer.use_chi2_weight;
            let matches = self.spectrum_screen.match_nuclide_to_rois(
                &mut self.spectrum_manager,
                75.0,
                use_chi2,
            );
            let message = crate::gui::format_match_result(&matches);
            self.modal_stack
                .push(crate::gui::Modal::root(crate::gui::ModalKind::Info(
                    crate::gui::InfoModal::new("Nuclide match", message),
                )));
        }

        // --- Floating windows ---
        self.render_windows(ui);

        // --- Modals for the main viewport ---
        render_modals_for(ui, self, egui::ViewportId::ROOT);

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
    use crate::clients::PollConfig;
    use crate::gui::ColorScheme;
    use crate::settings::{PathOverrides, Paths, Settings};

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
            Path::new("resources/nuclide_data"),
        )
        .unwrap();
        let io = crate::build_io_manager(&settings).unwrap();
        let rm = RunManager::new(16, PollConfig::default()).unwrap();
        let log_buffer = Arc::new(LogBuffer::new(100));
        LuRaCsApp::new_headless(settings, rm, sm, io, log_buffer)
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
        app.handle_connection_request(ConnectionRequest::Ble {
            name: "MysteryBLE".into(),
            address: "00:11".into(),
            kind: BleDeviceKind::Auto,
        });
        assert_eq!(app.modal_stack.len(), 1);
        app.modal_stack.clear();

        app.handle_connection_request(ConnectionRequest::Usb {
            vendor_id: 0x1234,
            product_id: 0x5678,
            serial: None,
            product: "UnknownMouse".into(),
            kind: UsbDeviceKind::Auto,
        });
        assert_eq!(app.modal_stack.len(), 1);
        app.modal_stack.clear();

        app.handle_connection_request(ConnectionRequest::Network {
            address: "http://127.0.0.1:9000/api".into(),
            kind: NetworkDeviceKind::DetectiveX,
            use_gps: true,
        });
        assert_eq!(
            app.settings.read_settings().session.last_network_ip,
            "http://127.0.0.1:9000/api"
        );

        app.handle_connection_request(ConnectionRequest::MockGps);
        app.handle_connection_request(ConnectionRequest::DisconnectGps);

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
