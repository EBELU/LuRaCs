//! Top-level egui frontend (`EguiApp` + `Gui`).
//!
//! [`EguiApp`] pairs [`AppCore`] with [`Gui`] and implements `eframe::App`.
//! [`Gui`] owns only UI state for the Craft workbench shell:
//! - Row 1 Craft desktop Menu Bar (`File`, `View`, `Detector`, `Devices`, `Gamma Tools`,
//!   `Tools`, `Options`, `Help` + right-aligned `Ctrl+K` Command Palette trigger)
//! - Row 2 Craft Options & Instrument Telemetry Bar (workspace preset pills + `+` layout
//!   menu on the left, live device/CPS/GPS/Start telemetry cluster on the right)
//! - the left Craft Activity Rail (quick vector-icon panel toggles, SI Mode lock, Settings)
//! - the central `luracs_ui_kit::dock::DockArea` workbench hosting 20 dockable panels
//!   (screens, analytical/library tools, info/ROI/log docks, and contextual Inspector)
//!   persisted as workspace presets in `layouts.json`
//! - the slim bottom status strip (active spectrum summary, calibration, layout)
//! - foreground overlays (Command Palette `Ctrl+K`, unified 5-tab Connections Hub)
//! - standalone floating dialogs (`Settings`, `Documentation`, `Bibliography`)
//! - the per-viewport modal stack and transient status toasts
//!
//! ## Frame contract (`EguiApp::render_ui`)
//!
//! 1. `core.tick(&mut gui)` — step background managers and deliver `AppEvent`s
//!    to `Gui::apply_core_events`.
//! 2. `Gui::render` — re-theme on version bump, handle dropped files, sync
//!    selection context, draw ribbon / status strip / activity rail / `DockArea`
//!    workbench, floating dialogs, overlays, background workers, collect &
//!    dispatch `GuiAction`s, render modals, and render toasts.
//! 3. If `Gui` queued any `AppCommand`s during the frame, `core.tick(&mut gui)`
//!    executes them immediately.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use eframe::egui;
use eframe::egui_wgpu::RenderState;
use luracs_clients::{DeviceCommand, DeviceState};
use luracs_core::logging::LogBuffer;
use luracs_core::settings::{SharedSettings, SharedSettingsExt};
use luracs_core::spectrogram::WrappedSpectrogramData;
use luracs_core::theme::{ColorScheme, ThemeManager};
use luracs_core::{
    AppCommand, AppCore, AppEvent, Frontend, ImportFilter, IoManager, IoManagerEvent,
    RoiManagerEvent, RunManager, RunManagerEvent, SpectrogramManager, SpectrogramManagerEvent,
    SpectrumManager, resolve_connection_command,
};
use luracs_ui_kit::dock::DockArea;
use luracs_ui_kit::{IconButton, IconId, paint_icon};
use luracs_ui_theme::tokens_from_ctx;

use crate::gui::workbench::{
    CommandPaletteState, ConnectionTab, ConnectionsHubContext, ConnectionsHubState, DockModalState,
    LayoutStore, PaletteCommand, PanelId, RailViewState, RibbonAction, RibbonState,
    RibbonTelemetry, SelectionContext, StatusStripInfo, WorkbenchState, WorkbenchTabViewer,
    render_activity_rail, render_menu_bar, render_options_bar, render_status_strip,
};
use crate::gui::{
    BibliographyWindow, BluetoothWindow, CalibrationWindow, ConfirmAction, ConfirmModal,
    ConnectionCommand, ConsoleTab, DataLibraryTab, DataLibraryWindow, DeconvolutionWindow,
    DetectorsTab, DocumentationWindow, DriverLibraryDialog, EfficiencyWindow, GuiAction, InfoModal,
    IsotopicsTab, MapScreen, MeasureScreen, MenuBarViewState, MenuFileDialog,
    MenuFileResult, Modal, ModalKind, NetworkWindow, PeakFeaturesWindow, PlotMode,
    RealTimeValuesTab, ResolutionWindow, SerialGpsWindow, SettingsDialog, SpectrogramCommand,
    SpectrogramRoisTab, SpectrogramScreen, SpectrumInfoTab, SpectrumRoisTab, SpectrumScreen,
    SystemLogTab, UsbWindow, build_export_library_dialog, build_import_library_dialog,
    build_pick_files_dialog, format_match_result, pick_file, render_modals_in_stack,
};

// ===========================================================================
// UI Types
// ===========================================================================

const WORKBENCH_DOCK_ID: &str = "luracs_workbench_dock";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToastTone {
    #[default]
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone)]
pub struct ToastMessage {
    pub id: u64,
    pub text: String,
    pub tone: ToastTone,
    pub expires_at: std::time::Instant,
}

// ===========================================================================
// EguiApp (eframe::App entry point)
// ===========================================================================

pub struct EguiApp {
    pub core: AppCore,
    pub gui: Gui,
}

impl EguiApp {
    #[expect(
        clippy::too_many_arguments,
        reason = "top-level application constructor receives all managers"
    )]
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        settings: SharedSettings,
        run_manager: RunManager,
        spectrum_manager: SpectrumManager,
        roi_manager: luracs_core::RoiManager,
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
            roi_manager,
            spectrogram_manager,
            io_manager,
            log_buffer,
        )
    }

    #[doc(hidden)]
    pub fn new_headless(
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
            luracs_core::RoiManager::new(),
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
        roi_manager: luracs_core::RoiManager,
        spectrogram_manager: SpectrogramManager,
        io_manager: IoManager,
        log_buffer: Arc<LogBuffer>,
    ) -> Self {
        let (
            builtin_theme_dir,
            user_theme_dir,
            preferred_theme,
            real_time_scheme,
            tabbed,
            persistence_file,
            keybindings,
        ) = {
            let s = settings.read_settings();
            (
                s.paths.themes.clone(),
                s.paths.config.join("themes"),
                s.theme.name.clone(),
                s.theme.color_rotator_scheme,
                s.plotting.tabbed_spectrum_view,
                s.paths.persistence_file.clone(),
                s.keybindings.clone(),
            )
        };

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
            let theme_settings = settings.read_settings().theme.clone();
            if let Err(e) = theme_manager.refresh_current() {
                tracing::warn!(
                    theme = %preferred_theme,
                    "could not refresh initial theme: {e}"
                );
            }
            crate::theme_egui::apply_startup_theme(
                ctx,
                theme_manager.current(),
                &theme_settings,
            );
        }
        // The startup apply is not a user change — discard its event so we
        // don't persist a no-op write.
        drop(theme_manager.drain_events());
        let initial_theme_version = theme_manager.version();

        let gui = Gui::build(
            render_state,
            &theme_manager,
            initial_theme_version,
            real_time_scheme,
            tabbed,
            &persistence_file,
            luracs_core::Keymap::from_overrides(&keybindings),
        );
        let core = AppCore::new(
            settings,
            run_manager,
            spectrum_manager,
            roi_manager,
            spectrogram_manager,
            io_manager,
            Some(theme_manager),
            log_buffer,
        );
        Self { core, gui }
    }

    pub fn render_ui(&mut self, ui: &mut egui::Ui) {
        self.core.tick(&mut self.gui);
        self.gui.render(ui, &self.core);
        if !self.gui.pending_commands.is_empty() {
            self.core.tick(&mut self.gui);
        }
    }

    pub fn shutdown(&mut self) {
        self.gui.on_shutdown();
        self.core.shutdown();
    }
}

impl eframe::App for EguiApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.render_ui(ui);
    }

    fn on_exit(&mut self) {
        self.shutdown();
    }
}

// ===========================================================================
// Gui State & Frontend Implementation
// ===========================================================================

pub struct Gui {
    pub render_state: Option<RenderState>,

    // --- Modal stack (scoped per viewport; ROOT is the main window) ---
    pub modal_stack: Vec<Modal>,
    pub menu_file_dialog: MenuFileDialog,

    // --- Layout & Workbench state ---
    pub workbench: WorkbenchState,
    pub ribbon_state: RibbonState,
    pub command_palette: CommandPaletteState,
    pub keymap: luracs_core::Keymap,
    pub connections_hub: ConnectionsHubState,
    pub acquiring_devices: HashSet<String>,
    last_selected_roi: Option<String>,
    last_focused_panel: Option<PanelId>,
    last_spectrum_tab: Option<String>,
    last_selected_spectrogram: Option<String>,
    pub si_mode: bool,
    pending_clear_dock_transient: bool,
    #[doc(hidden)]
    pub last_central_rect: egui::Rect,
    #[doc(hidden)]
    pub last_panel_rects: HashMap<PanelId, egui::Rect>,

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
    pending_driver_refresh: bool,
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
    pub spectrogram_data: HashMap<String, Arc<WrappedSpectrogramData>>,
    pub toasts: Vec<ToastMessage>,
    next_toast_id: u64,

    /// Commands queued during UI rendering/interaction for `AppCore`.
    pub pending_commands: Vec<AppCommand>,
}

impl Frontend for Gui {
    fn handle_events(&mut self, core: &AppCore, events: &[AppEvent]) {
        self.apply_core_events(core, events);
    }

    fn drain_commands(&mut self) -> Vec<AppCommand> {
        std::mem::take(&mut self.pending_commands)
    }

    fn on_shutdown(&mut self) {
        self.workbench.save_if_dirty();
    }
}

impl Gui {
    // -----------------------------------------------------------------------
    // Construction & Mode
    // -----------------------------------------------------------------------

    fn build(
        render_state: Option<RenderState>,
        theme_manager: &ThemeManager,
        initial_theme_version: u64,
        real_time_scheme: ColorScheme,
        tabbed: bool,
        persistence_file: &Path,
        keymap: luracs_core::Keymap,
    ) -> Self {
        let workbench = WorkbenchState::from_persistence_file(persistence_file);
        let si_mode = workbench.store.active_preset_id() == "si_mode";
        let settings_dialog = SettingsDialog::new();
        let rs = render_state.as_ref();
        let mut spectrum_screen = SpectrumScreen::new(rs);
        if tabbed {
            spectrum_screen.set_mode(PlotMode::Tabbed);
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
            render_state,
            modal_stack: Vec::new(),
            menu_file_dialog: MenuFileDialog::new(),

            workbench,
            ribbon_state: RibbonState::default(),
            command_palette: CommandPaletteState::new(),
            keymap,
            connections_hub: ConnectionsHubState::new(),
            acquiring_devices: HashSet::new(),
            last_selected_roi: None,
            last_focused_panel: None,
            last_spectrum_tab: None,
            last_selected_spectrogram: None,
            si_mode,
            pending_clear_dock_transient: false,
            last_central_rect: egui::Rect::NOTHING,
            last_panel_rects: HashMap::new(),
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
            pending_driver_refresh: false,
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
            next_toast_id: 1,
            pending_commands: Vec::new(),
        }
    }

    /// Port of `MainWindow.set_Si_interface`. Switches to the locked `si_mode`
    /// preset (`Measure`) when enabled, and restores the previous preset when disabled.
    pub fn set_si_mode(&mut self, enabled: bool) {
        self.si_mode = enabled;
        self.pending_clear_dock_transient = true;
        if enabled {
            self.workbench.enter_si_mode();
        } else {
            self.workbench.exit_si_mode();
        }
    }

    fn sync_selection_context(&mut self, core: &AppCore) {
        let current_roi = core
            .roi_manager()
            .selected_roi()
            .filter(|tag| core.roi_manager().get_roi(tag).is_some())
            .map(str::to_owned);
        let roi_deleted = self
            .last_selected_roi
            .as_deref()
            .is_some_and(|tag| core.roi_manager().get_roi(tag).is_none());

        if current_roi != self.last_selected_roi || roi_deleted {
            self.last_selected_roi = current_roi.clone();
            if let Some(tag) = current_roi {
                let already_selected = matches!(
                    &self.workbench.selection,
                    SelectionContext::Roi { roi_tag, .. } if roi_tag == &tag
                );
                if !already_selected
                    && let Some(spectrum) = self.resolve_roi_spectrum(core, &tag)
                {
                    self.workbench.selection = SelectionContext::Roi {
                        spectrum,
                        roi_tag: tag,
                    };
                }
            } else if matches!(self.workbench.selection, SelectionContext::Roi { .. }) {
                self.workbench.selection = self
                    .active_spectrum_name(core)
                    .map_or(SelectionContext::None, SelectionContext::Spectrum);
            }
        }

        let focused = self.workbench.focused_tab();
        if focused != self.last_focused_panel {
            self.last_focused_panel = focused;
            match focused {
                Some(PanelId::Spectrum) => {
                    if !matches!(self.workbench.selection, SelectionContext::Roi { .. })
                        && let Some(name) = self.active_spectrum_name(core)
                    {
                        self.workbench.selection = SelectionContext::Spectrum(name);
                    }
                }
                Some(PanelId::Spectrogram) => {
                    if let Some(name) = self.active_spectrogram_name(core) {
                        self.workbench.selection = SelectionContext::Spectrogram(name);
                    }
                }
                Some(PanelId::Map) => {
                    self.workbench.selection = SelectionContext::Map;
                }
                _ => {}
            }
        }

        if self.spectrum_screen.current_tab != self.last_spectrum_tab {
            self.last_spectrum_tab = self.spectrum_screen.current_tab.clone();
            if (matches!(self.workbench.selection, SelectionContext::Spectrum(_))
                || (focused == Some(PanelId::Spectrum)
                    && !matches!(self.workbench.selection, SelectionContext::Roi { .. })))
                && let Some(name) = &self.spectrum_screen.current_tab
            {
                self.workbench.selection = SelectionContext::Spectrum(name.clone());
            }
        }

        if self.spectrogram_screen.selected_spectrogram != self.last_selected_spectrogram {
            self.last_selected_spectrogram = self.spectrogram_screen.selected_spectrogram.clone();
            if (focused == Some(PanelId::Spectrogram)
                || matches!(self.workbench.selection, SelectionContext::Spectrogram(_)))
                && let Some(name) = &self.spectrogram_screen.selected_spectrogram
            {
                self.workbench.selection = SelectionContext::Spectrogram(name.clone());
            }
        }

        let active_detector = match &self.workbench.selection {
            SelectionContext::Detector(name) => Some(name.as_str()),
            _ => None,
        };
        self.devices_tab.set_selected_device(active_detector);
    }

    fn resolve_roi_spectrum(&self, core: &AppCore, tag: &str) -> Option<String> {
        let sm = core.spectrum_manager();
        if let Some(owner) = core
            .roi_manager()
            .get_roi(tag)
            .and_then(|r| r.owner_spectrum.as_deref())
            && sm.spectrum_registry.contains_key(owner)
        {
            return Some(owner.to_owned());
        }
        if let Some(owner) = self.spectrum_screen.current_owner()
            && sm.spectrum_registry.contains_key(owner)
        {
            return Some(owner.to_owned());
        }
        let mut names: Vec<&String> = sm.spectrum_registry.keys().collect();
        names.sort();
        names
            .iter()
            .find(|name| sm.spectrum_registry[**name].rois.contains_key(tag))
            .or_else(|| names.first())
            .map(|name| (*name).clone())
    }

    fn active_spectrum_name(&self, core: &AppCore) -> Option<String> {
        let sm = core.spectrum_manager();
        if let Some(owner) = self.spectrum_screen.current_owner()
            && sm.spectrum_registry.contains_key(owner)
        {
            return Some(owner.to_owned());
        }
        let mut names: Vec<&String> = sm.spectrum_registry.keys().collect();
        names.sort();
        names.first().map(|s| (*s).clone())
    }

    fn active_spectrogram_name(&self, core: &AppCore) -> Option<String> {
        let sg = core.spectrogram_manager();
        if let Some(name) = &self.spectrogram_screen.selected_spectrogram
            && (sg.spectrogram_registry.contains(name) || self.spectrogram_data.contains_key(name))
        {
            return Some(name.clone());
        }
        let mut names: Vec<&String> = sg.spectrogram_registry.iter().collect();
        names.sort();
        names.first().map(|s| (*s).clone())
    }

    // -----------------------------------------------------------------------
    // Frame Rendering
    // -----------------------------------------------------------------------

    pub fn render(&mut self, ui: &mut egui::Ui, core: &AppCore) {
        if std::mem::take(&mut self.pending_driver_refresh) {
            self.driver_dialog.invalidate_cache();
        }

        // --- Theme version bump → retained widgets need re-theming ---
        if let Some(tm) = core.theme_manager()
            && self.last_theme_version != tm.version()
        {
            self.settings_dialog
                .sync_external_theme_change(&tm.current().meta.name);
            if !self.settings_dialog.has_live_preview() {
                let theme_settings = core.settings.read_settings().theme.clone();
                crate::theme_egui::apply_appearance(
                    ui.ctx(),
                    tm.current(),
                    crate::theme_egui::CraftAppearance::from_theme_settings(&theme_settings),
                    theme_settings.font_size as f32,
                );
            }
            self.last_theme_version = tm.version();
            let colors = tm.current().resolved_plot();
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

        let dropped: Vec<std::path::PathBuf> = ui.ctx().input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() {
            self.pending_commands
                .push(AppCommand::ImportPaths { paths: dropped });
        }

        self.sync_selection_context(core);
        self.reconcile_inactive_deconvolution_modal();

        let raw_root_modal_open = crate::gui::modals::has_modal_in_stack(
            &self.modal_stack,
            egui::ViewportId::ROOT,
        );
        let active_modal_panel = [
            (self.spectrum_screen.has_open_modal(), PanelId::Spectrum),
            (
                self.spectrogram_screen.has_open_modal(),
                PanelId::Spectrogram,
            ),
            (
                self.spectrum_roi_tab.is_modal_open(),
                PanelId::SpectrumRois,
            ),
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

        let availability = luracs_core::command_registry::AvailabilityContext {
            has_spectrum: !core.spectrum_manager().spectrum_registry.is_empty(),
            has_detector: !core.run_manager().list_devices().is_empty(),
            si_mode: self.si_mode,
        };

        if !any_modal_shell_open && !self.settings_dialog.is_capturing_shortcut() {
            let wants_kb = ui.ctx().egui_wants_keyboard_input();
            let palette_triggered = luracs_core::command_registry::CommandRegistry::is_available(
                "options.command_palette.open",
                &availability,
            ) && self
                .keymap
                .effective_chord("options.command_palette.open")
                .is_some_and(|chord| {
                    let allowed = if self.command_palette.is_open() {
                        chord.ctrl || chord.alt || is_chord_function_key(&chord)
                    } else {
                        !wants_kb
                    };
                    allowed && consume_exact_chord(ui.ctx(), &chord)
                });
            if palette_triggered {
                self.command_palette.toggle();
                egui::Popup::close_all(ui.ctx());
                if self.command_palette.is_open() {
                    self.close_connections_hub();
                }
            } else if !self.command_palette.is_open()
                && !self.connections_hub.is_open()
                && !wants_kb
                && let Some(cmd_id) =
                    poll_global_shortcut_command_id(ui.ctx(), &self.keymap, &availability)
            {
                egui::Popup::close_all(ui.ctx());
                self.execute_command_id(ui.ctx(), core, cmd_id);
            }
        }

        let overlay_open = self.command_palette.is_open() || self.connections_hub.is_open();
        let modals = DockModalState {
            root_modal_open: raw_root_modal_open || overlay_open,
            active_modal_panel,
        };
        let any_root_modal_open = modals.any_open();

        let tokens = tokens_from_ctx(ui.ctx());

        // --- Top Craft chrome: Row 1 Menu Bar + Row 2 Options/Telemetry Bar ---
        self.render_top_chrome(ui, core, !any_root_modal_open);

        // --- Slim bottom Craft status bar (24 px) ---
        egui::Panel::bottom("status_strip")
            .exact_size(tokens.size.status_height)
            .resizable(false)
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                self.render_status_strip_panel(ui, core);
            });

        // --- Left Craft Activity Rail (hidden when active preset is locked / SI mode) ---
        if !self.workbench.is_locked() {
            egui::Panel::left("activity_rail")
                .exact_size(tokens.size.rail_width)
                .resizable(false)
                .frame(egui::Frame::NONE)
                .show(ui, |ui| {
                    ui.add_enabled_ui(!any_root_modal_open, |ui| {
                        self.render_activity_rail_panel(ui, core);
                    });
                });
        }

        // --- Native Craft DockWorkspace workbench shell ---
        let mut inspector_actions: Vec<GuiAction> = Vec::new();
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(tokens.colors.surface.chrome))
            .show(ui, |ui| {
                self.last_central_rect = ui.available_rect_before_wrap();
                self.last_panel_rects.clear();

                let locked = self.workbench.is_locked();
                let before_fp = self.workbench.store.active_preset().dock_state.fingerprint();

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

                if std::mem::take(&mut self.pending_clear_dock_transient) {
                    DockArea::clear_transient_state::<PanelId>(ui.ctx(), WORKBENCH_DOCK_ID);
                }

                ui.add_enabled_ui(!modals.root_modal_open, |ui| {
                    DockArea::new(WORKBENCH_DOCK_ID)
                        .locked(locked)
                        .interactive(!modals.any_open())
                        .show(
                            ui,
                            &mut self.workbench.store.active_preset_mut().dock_state,
                            &mut viewer,
                        );
                });

                inspector_actions = viewer.inspector_actions;
                let close_requested_panels = viewer.close_requested_panels;
                let mut closed_any = false;
                if !locked {
                    let dock_state = &mut self.workbench.store.active_preset_mut().dock_state;
                    for panel in close_requested_panels {
                        if dock_state.remove_tab(&panel) {
                            closed_any = true;
                        }
                    }
                }
                let after_fp = self.workbench.store.active_preset().dock_state.fingerprint();
                if closed_any || before_fp != after_fp {
                    self.workbench.mark_dirty();
                }
                if !ui.ctx().input(|i| i.pointer.any_down()) {
                    self.workbench.save_if_dirty();
                }
            });

        // --- Floating windows ---
        self.render_windows(ui, core);

        // --- Unified Connections Hub & Command Palette overlays ---
        self.render_connections_hub(ui, core);
        self.render_command_palette(ui.ctx(), core);

        // --- Background polling for promoted panels (even when inactive) ---
        self.deconvolution_window
            .poll_worker(ui.ctx(), core.spectrum_manager());
        self.reconcile_inactive_deconvolution_modal();
        self.data_library.poll_export();
        self.efficiency_window
            .poll_json_dialogs(core.spectrum_manager());

        // --- Unified GUI action dispatch ---
        let mut gui_actions = self.collect_gui_actions();
        gui_actions.extend(inspector_actions);
        self.handle_gui_actions(ui.ctx(), core, gui_actions);

        // --- Modals for the main viewport ---
        if let Some(action) =
            render_modals_in_stack(ui, &mut self.modal_stack, egui::ViewportId::ROOT)
        {
            self.handle_confirm_action(ui.ctx(), core, action);
        }

        // --- Transient status toasts ---
        self.render_toasts(ui);

        // Periodic redraw for live plots and device status.
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(33));
    }

    fn render_top_chrome(&mut self, ui: &mut egui::Ui, core: &AppCore, enabled: bool) {
        self.poll_menu_file_dialog();
        let mut connected_devices = core.run_manager().list_devices();
        connected_devices.sort();
        let has_detector = !connected_devices.is_empty();
        let has_spectrum = !core.spectrum_manager().spectrum_registry.is_empty();

        let menu_state = {
            let s = core.settings.read_settings();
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
                availability: luracs_core::command_registry::AvailabilityContext {
                    has_spectrum,
                    has_detector,
                    si_mode: self.si_mode,
                },
                keymap: self.keymap.clone(),
            }
        };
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
        let cps = connected_devices.first().and_then(|name| {
            self.real_time_values_tab
                .cps_buffers
                .get(name)
                .and_then(|buf| buf.iter().rev().copied().find(|v| v.is_finite()))
        });
        let dose_rate_usv_h = connected_devices.first().and_then(|name| {
            self.real_time_values_tab
                .dr_buffers
                .get(name)
                .and_then(|buf| buf.iter().rev().copied().find(|v| v.is_finite()))
        });
        let telemetry = RibbonTelemetry {
            acquiring: !self.acquiring_devices.is_empty(),
            gps_connected: core.run_manager().has_gps(),
            connected_devices,
            cps,
            dose_rate_usv_h,
        };

        let active_id = self.workbench.store.active_preset_id().to_owned();
        let active_locked = self.workbench.is_locked();
        self.ribbon_state.command_palette_open = self.command_palette.is_open();
        self.ribbon_state.palette_shortcut_label = self
            .keymap
            .effective_label("options.command_palette.open", cfg!(target_os = "macos"));
        let mut actions = Vec::new();

        egui::Panel::top("menu_bar")
            .resizable(false)
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                ui.add_enabled_ui(enabled, |ui| {
                    actions.extend(render_menu_bar(ui, &menu_state));
                });
            });

        egui::Panel::top("options_bar")
            .resizable(false)
            .frame(egui::Frame::NONE)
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

    fn handle_ribbon_action(&mut self, ctx: &egui::Context, core: &AppCore, action: RibbonAction) {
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
                let was_active = self.workbench.store.active_preset_id() == id;
                if self.workbench.store.delete_user_preset(&id) {
                    if was_active {
                        DockArea::clear_transient_state::<PanelId>(ctx, WORKBENCH_DOCK_ID);
                    }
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
                let connected = core.run_manager().list_devices();
                if connected.is_empty() {
                    self.acquiring_devices.clear();
                } else if !self.acquiring_devices.is_empty() {
                    self.acquiring_devices.clear();
                    self.pending_commands.push(AppCommand::StopAcquisitionAll);
                } else {
                    self.acquiring_devices.extend(connected);
                    self.pending_commands.push(AppCommand::StartAcquisitionAll);
                }
            }
        }
    }

    fn select_workspace_preset(&mut self, ctx: &egui::Context, id: &str) {
        if !self.workbench.is_locked() && self.workbench.select_preset(id) {
            DockArea::clear_transient_state::<PanelId>(ctx, WORKBENCH_DOCK_ID);
            self.si_mode = self.workbench.store.active_preset_id() == "si_mode";
        }
    }

    fn reset_active_workspace_preset(&mut self, ctx: &egui::Context) {
        if self.workbench.is_locked() {
            return;
        }
        let id = self.workbench.store.active_preset_id().to_owned();
        if self.workbench.store.reset_built_in(&id) {
            DockArea::clear_transient_state::<PanelId>(ctx, WORKBENCH_DOCK_ID);
            self.workbench.mark_dirty();
            self.workbench.save_if_dirty();
            self.toast_with_tone(ToastTone::Success, "Active layout reset to default.");
        }
    }

    fn render_activity_rail_panel(&mut self, ui: &mut egui::Ui, core: &AppCore) {
        let view = RailViewState {
            data_library_open: self.workbench.is_panel_open(PanelId::DataLibrary),
            detectors_open: self.workbench.is_panel_open(PanelId::Detectors),
            documentation_open: self.documentation_dialog.open,
            si_mode: self.si_mode,
            settings_open: self.settings_dialog.open,
            locked: self.workbench.is_locked(),
        };
        let command_ids = render_activity_rail(ui, &view);
        for command_id in command_ids {
            self.handle_rail_command(ui.ctx(), core, command_id);
        }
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
                        self.settings_dialog
                            .discard_and_close(ctx, tm.registry());
                    } else {
                        self.settings_dialog.open = false;
                    }
                    let settings_vp =
                        egui::ViewportId::from_hash_of(SettingsDialog::VIEWPORT_ID);
                    self.modal_stack.retain(|m| m.target != settings_vp);
                }
            }
            _ => {
                self.execute_command_id(ctx, core, command_id);
            }
        }
    }

    fn render_status_strip_panel(&self, ui: &mut egui::Ui, core: &AppCore) {
        let sm = core.spectrum_manager();
        let (spectrum_summary, calibration_status) = if sm.spectrum_registry.is_empty() {
            ("No spectra loaded".to_owned(), "Uncalibrated".to_owned())
        } else {
            let mut names: Vec<&String> = sm.spectrum_registry.keys().collect();
            names.sort();
            let primary_name = names[0];
            let primary = &sm.spectrum_registry[primary_name];
            let counts: f64 = primary
                .foreground
                .as_ref()
                .or(primary.background.as_ref())
                .map_or(0.0, |d| d.y_axis.iter().sum());
            let summary = if names.len() == 1 {
                format!("{primary_name} · {:.0} cts", counts)
            } else {
                format!(
                    "{primary_name} (+{} more) · {:.0} cts",
                    names.len() - 1,
                    counts
                )
            };
            let cal = if primary.calibrated {
                "Calibrated"
            } else {
                "Uncalibrated"
            };
            (summary, cal.to_owned())
        };

        let active_preset = self.workbench.active_preset();
        let info = StatusStripInfo {
            spectrum_summary,
            calibration_status,
            active_layout_name: active_preset.name.clone(),
            locked: active_preset.locked,
        };
        render_status_strip(ui, &info);
    }

    fn open_connections_hub(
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
            ConnectionTab::SerialGps => {
                self.serial_gps_window.refresh_ports();
            }
            ConnectionTab::Drivers => {
                self.driver_dialog.prepare_for_open();
            }
        }
    }

    fn close_connections_hub(&mut self) {
        self.bluetooth_window.cancel_scan();
        self.driver_dialog.clear_pending_delete();
        self.connections_hub.close();
    }

    fn render_connections_hub(&mut self, ui: &egui::Ui, core: &AppCore) {
        if !self.connections_hub.is_open() {
            return;
        }
        let blocked_by_modal = crate::gui::modals::has_modal_in_stack(
            &self.modal_stack,
            egui::ViewportId::ROOT,
        );
        let (drivers_dir, recent_ble, last_network_ip) = {
            let s = core.settings.read_settings();
            (
                s.paths.third_party_drivers_library.clone(),
                s.connections.recent.iter().cloned().collect::<Vec<_>>(),
                s.session.last_network_ip.clone(),
            )
        };
        let handle = core.run_manager().runtime_handle().clone();
        let gps_connected = core.run_manager().has_gps();
        let outcome = self.connections_hub.show(
            ui,
            ConnectionsHubContext {
                usb: &mut self.usb_window,
                ble: &mut self.bluetooth_window,
                network: &mut self.network_window,
                serial_gps: &mut self.serial_gps_window,
                drivers: &mut self.driver_dialog,
                runtime_handle: &handle,
                drivers_dir: &drivers_dir,
                gps_connected,
                recent_ble: &recent_ble,
                last_network_ip: &last_network_ip,
                blocked_by_modal,
            },
        );
        if let Some(req) = outcome.connection {
            self.handle_connection_command(core, req);
        }
        if let Some(name) = outcome.retry_bluetooth {
            self.pending_commands
                .push(AppCommand::RetryBluetooth { name });
        }
        if outcome.import_drivers {
            self.execute_command_id(ui.ctx(), core, "file.drivers.import");
        }
    }

    fn render_command_palette(&mut self, ctx: &egui::Context, core: &AppCore) {
        if !self.command_palette.is_open() {
            return;
        }
        let blocked_by_modal = crate::gui::modals::has_modal_in_stack(
            &self.modal_stack,
            egui::ViewportId::ROOT,
        );
        let (recent_files, recent_connections) = {
            let s = core.settings.read_settings();
            (
                s.session.recent_files.clone(),
                s.connections.recent.iter().cloned().collect::<Vec<_>>(),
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
            ctx,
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
            self.execute_palette_command(ctx, core, cmd);
        }
    }

    pub(crate) fn execute_command_id(
        &mut self,
        ctx: &egui::Context,
        core: &AppCore,
        command_id: &str,
    ) -> bool {
        dispatch_command_id(Some((self, ctx, core)), command_id)
    }

    fn execute_palette_command(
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

    fn render_windows(&mut self, ui: &egui::Ui, core: &AppCore) {
        // Keep polling any active connection scans cleanly even when the hub is closed.
        self.usb_window.poll_scan();
        self.bluetooth_window.poll_scan();
        // Poll pending layout export/import file dialogs even if Settings was closed.
        self.settings_dialog.poll_layout_file_dialog();

        // Each remaining floating dialog no-ops when `.open == false`.
        if self.settings_dialog.open {
            self.settings_dialog.render(
                ui,
                &core.settings,
                core.theme_manager()
                    .as_ref()
                    .expect("GUI AppCore has theme_manager"),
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
            let s = core.settings.read_settings();
            (
                s.paths.documentation_dir.clone(),
                s.paths.bibliography.clone(),
            )
        };
        self.documentation_dialog.render(ui, &doc_dir);
        self.bibliography_dialog.render(ui, &bib_path);
    }

    fn render_toasts(&mut self, ui: &egui::Ui) {
        const MAX_CARD_WIDTH: f32 = 360.0;
        const ICON_SIZE: f32 = 14.0;
        const CLOSE_SIZE: f32 = 20.0;
        const GAP: f32 = 8.0;
        const MARGIN_LEFT: i8 = 11;
        const MARGIN_RIGHT: i8 = 8;
        const MAX_TEXT_WIDTH: f32 = MAX_CARD_WIDTH
            - (MARGIN_LEFT as f32 + MARGIN_RIGHT as f32)
            - ICON_SIZE
            - CLOSE_SIZE
            - GAP
            - GAP;

        let now = std::time::Instant::now();
        self.toasts.retain(|t| t.expires_at > now);
        if self.toasts.is_empty() {
            return;
        }
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));

        let tokens = tokens_from_ctx(ui.ctx());
        let cr = egui::CornerRadius::same(
            tokens.shape.floating_radius.round().clamp(0.0, 255.0) as u8,
        );
        let mut dismissed_ids: Vec<u64> = Vec::new();

        egui::Area::new(ui.make_persistent_id("status_toasts"))
            .order(egui::Order::Tooltip)
            .interactable(true)
            .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-12.0, -34.0))
            .show(ui.ctx(), |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                    for toast in &self.toasts {
                        let (stripe_color, icon) = match toast.tone {
                            ToastTone::Info => (tokens.colors.accent.accent, IconId::Info),
                            ToastTone::Success => (tokens.colors.status.success, IconId::Check),
                            ToastTone::Warning => {
                                (tokens.colors.status.warning, IconId::AlertTriangle)
                            }
                            ToastTone::Error => (tokens.colors.status.error, IconId::XCircle),
                        };

                        let card = egui::Frame::NONE
                            .fill(tokens.colors.surface.panel)
                            .stroke(egui::Stroke::new(
                                tokens.shape.stroke_width,
                                tokens.colors.line.border,
                            ))
                            .corner_radius(cr)
                            .shadow(egui::epaint::Shadow::NONE)
                            .inner_margin(egui::Margin {
                                left: MARGIN_LEFT,
                                right: MARGIN_RIGHT,
                                top: 8,
                                bottom: 8,
                            })
                            .show(ui, |ui| {
                                ui.set_max_width(
                                    MAX_CARD_WIDTH - (MARGIN_LEFT + MARGIN_RIGHT) as f32,
                                );
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = GAP;
                                    let (icon_rect, _) = ui.allocate_exact_size(
                                        egui::vec2(ICON_SIZE, ICON_SIZE),
                                        egui::Sense::hover(),
                                    );
                                    paint_icon(ui.painter(), icon_rect, icon, stripe_color);

                                    ui.scope(|ui| {
                                        ui.set_max_width(MAX_TEXT_WIDTH);
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(&toast.text)
                                                    .size(tokens.typography.body)
                                                    .color(tokens.colors.text.primary),
                                            )
                                            .wrap(),
                                        );
                                    });

                                    ui.push_id(toast.id, |ui| {
                                        if IconButton::new(IconId::Close)
                                            .size(CLOSE_SIZE)
                                            .tooltip("Dismiss")
                                            .show(ui)
                                            .clicked()
                                        {
                                            dismissed_ids.push(toast.id);
                                        }
                                    });
                                });
                            });

                        // Paint left 3 px semantic accent stripe inset inside the card border.
                        let rect = card.response.rect;
                        let stripe_rect = egui::Rect::from_min_max(
                            egui::pos2(rect.left() + 1.0, rect.top() + 3.0),
                            egui::pos2(rect.left() + 4.0, rect.bottom() - 3.0),
                        );
                        ui.painter().rect_filled(stripe_rect, 1.5, stripe_color);
                    }
                });
            });

        if !dismissed_ids.is_empty() {
            self.toasts.retain(|t| !dismissed_ids.contains(&t.id));
        }
    }

    // -----------------------------------------------------------------------
    // Core Event Handling (Frontend)
    // -----------------------------------------------------------------------

    fn apply_core_events(&mut self, core: &AppCore, frame_events: &[AppEvent]) {
        for ev in frame_events {
            match ev {
                AppEvent::Roi(RoiManagerEvent::Created { tag }) => {
                    self.spectrum_screen.on_roi_created(
                        tag,
                        core.spectrum_manager(),
                        core.roi_manager(),
                    );
                }
                AppEvent::Spectrogram(sp_ev) => match sp_ev.as_ref() {
                    SpectrogramManagerEvent::Started { name } => {
                        self.spectrogram_screen.selected_spectrogram = Some(name.clone());
                        self.map_screen.on_spectrogram_added(name);
                    }
                    SpectrogramManagerEvent::Closed { name } => {
                        self.map_screen.on_spectrogram_closed(name);
                        self.spectrogram_roi_tab.on_spectrogram_closed(name);
                    }
                    SpectrogramManagerEvent::RoiAdded { roi } => {
                        self.map_screen.on_roi_added(roi);
                    }
                    SpectrogramManagerEvent::RoiUpdated { roi } => {
                        self.map_screen.on_roi_updated(roi);
                    }
                    SpectrogramManagerEvent::RoiRemoved { roi } => {
                        self.map_screen.on_roi_removed(&roi.tag);
                        self.spectrogram_roi_tab.on_roi_removed(&roi.tag);
                    }
                    SpectrogramManagerEvent::RoiCountsUpdated {
                        logger_name,
                        counts,
                    } => {
                        self.spectrogram_roi_tab
                            .on_counts_updated(logger_name, counts);
                    }
                    SpectrogramManagerEvent::MapBufferUpdated {
                        logger_name,
                        buffer,
                    } => {
                        self.map_screen.on_map_buffer_updated(logger_name, buffer);
                    }
                    SpectrogramManagerEvent::DataUpdated { name, data } => {
                        self.spectrogram_data.insert(name.clone(), data.clone());
                    }
                    _ => {}
                },
                AppEvent::Run(RunManagerEvent::GpsError { title, message })
                | AppEvent::Io(IoManagerEvent::Error { title, message }) => {
                    self.modal_stack
                        .push(Modal::root(ModalKind::Info(InfoModal::new(title, message))));
                }
                AppEvent::Io(IoManagerEvent::StatusMessage(msg)) => {
                    self.toast_with_tone(infer_status_toast_tone(msg), msg.clone());
                }
                AppEvent::Run(RunManagerEvent::GpsConnection(connected)) => {
                    self.map_screen.on_gps_connection(*connected);
                }
                AppEvent::Run(RunManagerEvent::GpsUpdated(data)) => {
                    let max_rate = core.settings.read_settings().gps.move_to_current_max_rate_s;
                    self.map_screen.on_gps_updated(data, max_rate);
                }
                AppEvent::Run(RunManagerEvent::DeviceWrapped { name }) => {
                    self.devices_tab.on_device_wrapped(name);
                }
                AppEvent::Run(RunManagerEvent::DeviceStateUpdated { name, state }) => {
                    self.devices_tab.on_state_updated(name, *state);
                    if matches!(
                        state,
                        DeviceState::Stopping
                            | DeviceState::Stopped
                            | DeviceState::ConnectionLost
                            | DeviceState::ConnectionFailed
                            | DeviceState::Error
                    ) {
                        self.acquiring_devices.remove(name);
                    }
                }
                AppEvent::Run(RunManagerEvent::DeviceConnected { name }) => {
                    self.real_time_values_tab.device_connected(name);
                    self.measure_screen.on_device_connected(name);
                    self.devices_tab.on_device_connected(name);
                }
                AppEvent::Run(RunManagerEvent::DeviceRemoved { name }) => {
                    self.acquiring_devices.remove(name);
                    self.real_time_values_tab.device_removed(name);
                    self.measure_screen.on_device_removed(name);
                    self.devices_tab.on_device_removed(name);
                }
                AppEvent::Run(RunManagerEvent::StatusUpdated { name, data }) => {
                    self.measure_screen.on_status_updated(name, data);
                    self.devices_tab.on_status_updated(name, data);
                }
                AppEvent::Run(RunManagerEvent::RealTimeUpdated { name, data }) => {
                    self.measure_screen.on_realtime_updated(name, data);
                }
                AppEvent::Run(RunManagerEvent::SpectrumUpdated { name, data }) => {
                    let delay = core
                        .settings
                        .read_settings()
                        .scanning
                        .spectrum_update_delay_s;
                    if let Some((title, message)) = self.measure_screen.on_spectrum_updated(
                        name,
                        data,
                        core.spectrum_manager(),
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
    }

    // -----------------------------------------------------------------------
    // GUI Action & Command Dispatch
    // -----------------------------------------------------------------------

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
        out.extend(self.data_library.gui_actions.drain());
        out.extend(self.settings_dialog.gui_actions.drain());
        out.extend(self.console_tab.gui_actions.drain());
        out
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
                    self.handle_spectrogram_commands(core, vec![s_cmd])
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
                    DockArea::clear_transient_state::<PanelId>(ctx, WORKBENCH_DOCK_ID);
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
                        DockArea::clear_transient_state::<PanelId>(ctx, WORKBENCH_DOCK_ID);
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

    fn set_spectrum_tabbed(&mut self, core: &AppCore, tabbed: bool) {
        core.settings.write_settings().plotting.tabbed_spectrum_view = tabbed;
        self.pending_commands
            .push(AppCommand::SetTabbedSpectrumView(tabbed));
        let mode = if tabbed {
            PlotMode::Tabbed
        } else {
            PlotMode::Combined
        };
        self.spectrum_screen.set_mode(mode);
    }

    fn handle_connection_command(&mut self, core: &AppCore, req: ConnectionCommand) {
        match resolve_connection_command(core, req) {
            Ok(Some(cmd)) => self.pending_commands.push(cmd),
            Ok(None) => {}
            Err((title, message)) => self.push_info_modal(title, message),
        }
    }

    fn handle_spectrogram_commands(&mut self, core: &AppCore, commands: Vec<SpectrogramCommand>) {
        for cmd in commands {
            match cmd {
                SpectrogramCommand::Start {
                    db_name,
                    device,
                    interval,
                    channel_truncation,
                } => {
                    self.pending_commands.push(AppCommand::StartSpectrogram {
                        db_name,
                        device,
                        interval,
                        channel_truncation,
                    });
                }
                SpectrogramCommand::Pause { db_name } => {
                    self.pending_commands
                        .push(AppCommand::SetSpectrogramPaused {
                            name: db_name,
                            paused: true,
                        });
                }
                SpectrogramCommand::Resume { db_name } => {
                    self.pending_commands
                        .push(AppCommand::SetSpectrogramPaused {
                            name: db_name,
                            paused: false,
                        });
                }
                SpectrogramCommand::Close { db_name } => {
                    self.spectrogram_data.remove(&db_name);
                    self.pending_commands
                        .push(AppCommand::CloseSpectrogram { name: db_name });
                }
                SpectrogramCommand::ExportAccumulated {
                    db_name,
                    spectrum_name,
                    remark,
                } => {
                    self.pending_commands
                        .push(AppCommand::ExportSpectrogramToSpectrum {
                            db_name,
                            spectrum_name,
                            remark,
                            row_range: None,
                        });
                }
                SpectrogramCommand::ExportSelection {
                    db_name,
                    spectrum_name,
                    remark,
                    row_range,
                } => {
                    self.pending_commands
                        .push(AppCommand::ExportSpectrogramToSpectrum {
                            db_name,
                            spectrum_name,
                            remark,
                            row_range: Some(row_range),
                        });
                }
                SpectrogramCommand::AddRoi { e_region, alias } => {
                    self.pending_commands.push(AppCommand::AddSpectrogramRoi {
                        e_region,
                        alias,
                        emission: None,
                    });
                }
                SpectrogramCommand::ClearRois => {
                    self.pending_commands.push(AppCommand::ClearSpectrogramRois);
                }
                SpectrogramCommand::ImportRois => {
                    if let Some((path, _)) =
                        pick_file(&core.io_manager().importer, ImportFilter::Rois)
                        && let Ok(parser) = luracs_io::XmlParser::open(&path, false)
                    {
                        let rois: Vec<_> = parser.get_rois().to_vec();
                        self.pending_commands
                            .push(AppCommand::LoadRoisToSpectrogram(rois));
                    }
                }
            }
        }
    }

    fn handle_confirm_action(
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
        }
    }

    // -----------------------------------------------------------------------
    // Helpers
    // -----------------------------------------------------------------------

    /// Initializes any promoted panel's `.open()` state (preserving `Efficiency`
    /// state when already open), focuses or opens it in the workbench dock, and
    /// persists layout changes.
    pub fn focus_or_open_panel(&mut self, panel: PanelId) {
        if self.workbench.is_locked() && !self.workbench.is_panel_open(panel) {
            return;
        }
        match panel {
            PanelId::DataLibrary => self.data_library.open(),
            PanelId::Efficiency => {
                if !self.workbench.is_panel_open(PanelId::Efficiency) {
                    self.efficiency_window.open();
                }
            }
            PanelId::PeakFeatures => self.peak_features_window.open(),
            _ => {}
        }
        self.workbench.focus_or_open(panel);
        self.workbench.save_if_dirty();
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

    fn push_info_modal(&mut self, title: impl Into<String>, message: impl Into<String>) {
        self.modal_stack
            .push(Modal::root(ModalKind::Info(InfoModal::new(title, message))));
    }

    /// Push a transient status toast (auto-expires after 3.5 seconds).
    pub fn toast(&mut self, msg: impl Into<String>) {
        self.toast_with_tone(ToastTone::Info, msg);
    }

    /// Push a transient status toast with an explicit semantic [`ToastTone`].
    pub fn toast_with_tone(&mut self, tone: ToastTone, msg: impl Into<String>) {
        let id = self.next_toast_id;
        self.next_toast_id = self.next_toast_id.wrapping_add(1);
        self.toasts.push(ToastMessage {
            id,
            text: msg.into(),
            tone,
            expires_at: std::time::Instant::now() + std::time::Duration::from_millis(3500),
        });
        if self.toasts.len() > 3 {
            let excess = self.toasts.len() - 3;
            self.toasts.drain(..excess);
        }
    }

    fn open_import_dialog(&mut self, ctx: &egui::Context, core: &AppCore) {
        if self.menu_file_dialog.slot.is_pending() {
            return;
        }
        let dlg = build_pick_files_dialog(&core.io_manager().importer, ImportFilter::All);
        self.menu_file_dialog
            .slot
            .spawn(ctx, move || MenuFileResult::ImportFiles(dlg.pick_files()));
    }

    fn poll_menu_file_dialog(&mut self) {
        let Some(res) = self.menu_file_dialog.slot.take_ready() else {
            return;
        };
        match res {
            MenuFileResult::ExportLibrary(Some(zip_path)) => {
                self.pending_commands
                    .push(AppCommand::ExportDataLibrary { zip_path });
            }
            MenuFileResult::ImportLibrary(Some(zip_path)) => {
                self.pending_commands
                    .push(AppCommand::ImportDataLibrary { zip_path });
            }
            MenuFileResult::ImportDrivers(Some(files)) => {
                self.pending_commands
                    .push(AppCommand::ImportDriverFiles { files });
                self.pending_driver_refresh = true;
            }
            MenuFileResult::ImportFiles(Some(paths)) => {
                self.pending_commands
                    .push(AppCommand::ImportPaths { paths });
            }
            _ => {}
        }
    }
}

// ===========================================================================
// Helpers
// ===========================================================================

const SCREEN_PANELS: [PanelId; 4] = [
    PanelId::Spectrum,
    PanelId::Spectrogram,
    PanelId::Map,
    PanelId::Measure,
];

const DOCK_PANELS: [PanelId; 8] = [
    PanelId::SpectrumInfo,
    PanelId::SpectrumRois,
    PanelId::SpectrogramRois,
    PanelId::RealTimeValues,
    PanelId::Detectors,
    PanelId::Isotopics,
    PanelId::Console,
    PanelId::SystemLog,
];

/// Infer a semantic [`ToastTone`] from a status message string.
#[must_use]
pub fn infer_status_toast_tone(msg: &str) -> ToastTone {
    let lower = msg.to_ascii_lowercase();
    if [
        "error", "failed", "fail", "invalid", "cannot", "unable", "corrupt",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
    {
        return ToastTone::Error;
    }
    if [
        "warning",
        "warn",
        "canceled",
        "cancelled",
        "locked",
        "skipped",
        "unavailable",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
    {
        return ToastTone::Warning;
    }
    if [
        "saved",
        "exported",
        "imported",
        "renamed",
        "reset",
        "connected",
        "loaded",
        "created",
        "applied",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
    {
        return ToastTone::Success;
    }
    ToastTone::Info
}

pub(crate) const fn egui_key_to_chord_name(key: egui::Key) -> Option<&'static str> {
    match key {
        egui::Key::A => Some("A"),
        egui::Key::B => Some("B"),
        egui::Key::C => Some("C"),
        egui::Key::D => Some("D"),
        egui::Key::E => Some("E"),
        egui::Key::F => Some("F"),
        egui::Key::G => Some("G"),
        egui::Key::H => Some("H"),
        egui::Key::I => Some("I"),
        egui::Key::J => Some("J"),
        egui::Key::K => Some("K"),
        egui::Key::L => Some("L"),
        egui::Key::M => Some("M"),
        egui::Key::N => Some("N"),
        egui::Key::O => Some("O"),
        egui::Key::P => Some("P"),
        egui::Key::Q => Some("Q"),
        egui::Key::R => Some("R"),
        egui::Key::S => Some("S"),
        egui::Key::T => Some("T"),
        egui::Key::U => Some("U"),
        egui::Key::V => Some("V"),
        egui::Key::W => Some("W"),
        egui::Key::X => Some("X"),
        egui::Key::Y => Some("Y"),
        egui::Key::Z => Some("Z"),
        egui::Key::Num0 => Some("0"),
        egui::Key::Num1 => Some("1"),
        egui::Key::Num2 => Some("2"),
        egui::Key::Num3 => Some("3"),
        egui::Key::Num4 => Some("4"),
        egui::Key::Num5 => Some("5"),
        egui::Key::Num6 => Some("6"),
        egui::Key::Num7 => Some("7"),
        egui::Key::Num8 => Some("8"),
        egui::Key::Num9 => Some("9"),
        egui::Key::F1 => Some("F1"),
        egui::Key::F2 => Some("F2"),
        egui::Key::F3 => Some("F3"),
        egui::Key::F4 => Some("F4"),
        egui::Key::F5 => Some("F5"),
        egui::Key::F6 => Some("F6"),
        egui::Key::F7 => Some("F7"),
        egui::Key::F8 => Some("F8"),
        egui::Key::F9 => Some("F9"),
        egui::Key::F10 => Some("F10"),
        egui::Key::F11 => Some("F11"),
        egui::Key::F12 => Some("F12"),
        egui::Key::Comma => Some(","),
        egui::Key::Period => Some("."),
        egui::Key::Slash => Some("/"),
        egui::Key::Semicolon => Some(";"),
        egui::Key::Quote => Some("'"),
        egui::Key::OpenBracket => Some("["),
        egui::Key::CloseBracket => Some("]"),
        egui::Key::Backslash => Some("\\"),
        egui::Key::Backtick => Some("`"),
        egui::Key::Plus => Some("Plus"),
        egui::Key::Minus => Some("Minus"),
        egui::Key::Equals => Some("="),
        egui::Key::Tab => Some("Tab"),
        egui::Key::Enter => Some("Enter"),
        egui::Key::Space => Some("Space"),
        egui::Key::Backspace => Some("Backspace"),
        egui::Key::Delete => Some("Delete"),
        egui::Key::Insert => Some("Insert"),
        egui::Key::Home => Some("Home"),
        egui::Key::End => Some("End"),
        egui::Key::PageUp => Some("PageUp"),
        egui::Key::PageDown => Some("PageDown"),
        egui::Key::ArrowUp => Some("ArrowUp"),
        egui::Key::ArrowDown => Some("ArrowDown"),
        egui::Key::ArrowLeft => Some("ArrowLeft"),
        egui::Key::ArrowRight => Some("ArrowRight"),
        _ => None,
    }
}

fn chord_name_to_egui_key(name: &str) -> Option<egui::Key> {
    match name {
        "A" => Some(egui::Key::A),
        "B" => Some(egui::Key::B),
        "C" => Some(egui::Key::C),
        "D" => Some(egui::Key::D),
        "E" => Some(egui::Key::E),
        "F" => Some(egui::Key::F),
        "G" => Some(egui::Key::G),
        "H" => Some(egui::Key::H),
        "I" => Some(egui::Key::I),
        "J" => Some(egui::Key::J),
        "K" => Some(egui::Key::K),
        "L" => Some(egui::Key::L),
        "M" => Some(egui::Key::M),
        "N" => Some(egui::Key::N),
        "O" => Some(egui::Key::O),
        "P" => Some(egui::Key::P),
        "Q" => Some(egui::Key::Q),
        "R" => Some(egui::Key::R),
        "S" => Some(egui::Key::S),
        "T" => Some(egui::Key::T),
        "U" => Some(egui::Key::U),
        "V" => Some(egui::Key::V),
        "W" => Some(egui::Key::W),
        "X" => Some(egui::Key::X),
        "Y" => Some(egui::Key::Y),
        "Z" => Some(egui::Key::Z),
        "0" => Some(egui::Key::Num0),
        "1" => Some(egui::Key::Num1),
        "2" => Some(egui::Key::Num2),
        "3" => Some(egui::Key::Num3),
        "4" => Some(egui::Key::Num4),
        "5" => Some(egui::Key::Num5),
        "6" => Some(egui::Key::Num6),
        "7" => Some(egui::Key::Num7),
        "8" => Some(egui::Key::Num8),
        "9" => Some(egui::Key::Num9),
        "F1" => Some(egui::Key::F1),
        "F2" => Some(egui::Key::F2),
        "F3" => Some(egui::Key::F3),
        "F4" => Some(egui::Key::F4),
        "F5" => Some(egui::Key::F5),
        "F6" => Some(egui::Key::F6),
        "F7" => Some(egui::Key::F7),
        "F8" => Some(egui::Key::F8),
        "F9" => Some(egui::Key::F9),
        "F10" => Some(egui::Key::F10),
        "F11" => Some(egui::Key::F11),
        "F12" => Some(egui::Key::F12),
        "," => Some(egui::Key::Comma),
        "." => Some(egui::Key::Period),
        "/" => Some(egui::Key::Slash),
        ";" => Some(egui::Key::Semicolon),
        "'" => Some(egui::Key::Quote),
        "[" => Some(egui::Key::OpenBracket),
        "]" => Some(egui::Key::CloseBracket),
        "\\" => Some(egui::Key::Backslash),
        "`" => Some(egui::Key::Backtick),
        "Plus" => Some(egui::Key::Plus),
        "Minus" => Some(egui::Key::Minus),
        "=" => Some(egui::Key::Equals),
        "Tab" => Some(egui::Key::Tab),
        "Enter" => Some(egui::Key::Enter),
        "Space" => Some(egui::Key::Space),
        "Backspace" => Some(egui::Key::Backspace),
        "Delete" => Some(egui::Key::Delete),
        "Insert" => Some(egui::Key::Insert),
        "Home" => Some(egui::Key::Home),
        "End" => Some(egui::Key::End),
        "PageUp" => Some(egui::Key::PageUp),
        "PageDown" => Some(egui::Key::PageDown),
        "ArrowUp" => Some(egui::Key::ArrowUp),
        "ArrowDown" => Some(egui::Key::ArrowDown),
        "ArrowLeft" => Some(egui::Key::ArrowLeft),
        "ArrowRight" => Some(egui::Key::ArrowRight),
        _ => None,
    }
}

fn consume_exact_key(ctx: &egui::Context, modifiers: egui::Modifiers, key: egui::Key) -> bool {
    ctx.input_mut(|i| {
        let has_exact = i.events.iter().any(|ev| {
            matches!(
                ev,
                egui::Event::Key {
                    key: k,
                    pressed: true,
                    modifiers: ev_mods,
                    ..
                } if *k == key
                    && ev_mods.command == modifiers.command
                    && ev_mods.shift == modifiers.shift
                    && ev_mods.alt == modifiers.alt
            )
        });
        has_exact && i.consume_key(modifiers, key)
    })
}

fn consume_exact_chord(ctx: &egui::Context, chord: &luracs_core::KeyChord) -> bool {
    let Some(key) = chord_name_to_egui_key(&chord.key) else {
        return false;
    };
    let mut modifiers = egui::Modifiers::NONE;
    modifiers.command = chord.ctrl;
    modifiers.alt = chord.alt;
    modifiers.shift = chord.shift;
    consume_exact_key(ctx, modifiers, key)
}

fn is_chord_function_key(chord: &luracs_core::KeyChord) -> bool {
    matches!(
        chord.key.as_str(),
        "F1" | "F2"
            | "F3"
            | "F4"
            | "F5"
            | "F6"
            | "F7"
            | "F8"
            | "F9"
            | "F10"
            | "F11"
            | "F12"
    )
}

fn poll_global_shortcut_command_id(
    ctx: &egui::Context,
    keymap: &luracs_core::Keymap,
    availability: &luracs_core::command_registry::AvailabilityContext,
) -> Option<&'static str> {
    use luracs_core::command_registry::CommandRegistry;

    // Prefer explicit user overrides over unedited defaults on conflict.
    for overridden_pass in [true, false] {
        for spec in CommandRegistry::all() {
            if spec.id == "options.command_palette.open" {
                continue;
            }
            if keymap.is_overridden(spec.id) != overridden_pass {
                continue;
            }
            if !CommandRegistry::is_enabled(spec, availability) {
                continue;
            }
            if let Some(chord) = keymap.effective_chord(spec.id)
                && consume_exact_chord(ctx, &chord)
            {
                return Some(spec.id);
            }
        }
    }
    None
}

/// Single exhaustive dispatch table for every [`CommandRegistry`](luracs_core::command_registry::CommandRegistry) ID.
///
/// When `target` is `Some((gui, ctx, core))`, executes the command and returns `true`.
/// When `target` is `None` (tests), checks whether `command_id` is handled without side effects.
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
                    .spawn(ctx, move || MenuFileResult::ExportLibrary(dlg.save_file()));
            }
        }
        "file.data_library.import" => {
            if let Some((gui, ctx, core)) = target {
                let dlg = build_import_library_dialog(&core.io_manager().importer.last_opened_dir);
                gui.menu_file_dialog
                    .slot
                    .spawn(ctx, move || MenuFileResult::ImportLibrary(dlg.pick_file()));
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
                let dlg = rfd::FileDialog::new().set_title("Import driver files");
                gui.menu_file_dialog
                    .slot
                    .spawn(ctx, move || MenuFileResult::ImportDrivers(dlg.pick_files()));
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
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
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
                gui.acquiring_devices
                    .extend(core.run_manager().list_devices());
                gui.pending_commands.push(AppCommand::StartAcquisitionAll);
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
pub(crate) fn is_command_id_handled(command_id: &str) -> bool {
    dispatch_command_id(None, command_id)
}

#[cfg(test)]
pub mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use luracs_clients::PollConfig;
    use luracs_core::settings::{PathOverrides, Paths, Settings};
    use luracs_core::{BleDeviceKind, NetworkDeviceKind, UsbDeviceKind};

    use super::*;

    pub fn make_headless_app(dir: &Path) -> EguiApp {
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
        let io = IoManager::from_settings(&settings.read_settings());
        let rm = RunManager::new(16, PollConfig::default()).unwrap();
        let sg = SpectrogramManager::new();
        let log_buffer = Arc::new(LogBuffer::new(100));
        EguiApp::new_headless(settings, rm, sm, sg, io, log_buffer)
    }

    #[test]
    fn test_app_si_mode_connections_and_shutdown() {
        let dir = std::env::temp_dir().join("luracs_app_unit_test");
        drop(std::fs::remove_dir_all(&dir));
        let mut app = make_headless_app(&dir);

        assert!(!app.gui.si_mode);
        app.gui.set_si_mode(true);
        assert!(app.gui.si_mode);
        assert!(app.gui.workbench.is_panel_active(PanelId::Measure));
        app.gui.set_si_mode(false);
        assert!(!app.gui.si_mode);

        // Connection requests: unknown BLE/USB push modal; MockGps & DisconnectGps route cleanly.
        app.gui.handle_connection_command(
            &app.core,
            ConnectionCommand::Ble {
                name: "MysteryBLE".into(),
                address: "00:11".into(),
                kind: BleDeviceKind::Auto,
            },
        );
        assert_eq!(app.gui.modal_stack.len(), 1);
        app.gui.modal_stack.clear();

        app.gui.handle_connection_command(
            &app.core,
            ConnectionCommand::Usb {
                vendor_id: 0x1234,
                product_id: 0x5678,
                serial: None,
                product: "UnknownMouse".into(),
                kind: UsbDeviceKind::Auto,
            },
        );
        assert_eq!(app.gui.modal_stack.len(), 1);
        app.gui.modal_stack.clear();

        app.gui.handle_connection_command(
            &app.core,
            ConnectionCommand::Network {
                address: "http://127.0.0.1:9000/api".into(),
                kind: NetworkDeviceKind::DetectiveX,
                use_gps: true,
            },
        );
        assert_eq!(
            app.core.settings.read_settings().session.last_network_ip,
            "http://127.0.0.1:9000/api"
        );

        app.gui
            .handle_connection_command(&app.core, ConnectionCommand::MockGps);
        app.gui
            .handle_connection_command(&app.core, ConnectionCommand::DisconnectGps);

        app.shutdown();
        assert!(app.core.closing);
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
                |ui, app: &mut EguiApp| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    app.render_ui(ui);
                },
                app,
            );
        harness.run();

        for panel in [
            PanelId::Spectrum,
            PanelId::Spectrogram,
            PanelId::Map,
            PanelId::Measure,
        ] {
            harness.state_mut().gui.focus_or_open_panel(panel);
            harness.run();
        }
        for panel in [
            PanelId::SpectrumInfo,
            PanelId::SpectrumRois,
            PanelId::SpectrogramRois,
            PanelId::RealTimeValues,
            PanelId::Detectors,
            PanelId::Isotopics,
            PanelId::Console,
            PanelId::SystemLog,
        ] {
            harness.state_mut().gui.focus_or_open_panel(panel);
            harness.run();
        }

        // Si mode renders top_area in CentralPanel without bottom area
        harness.state_mut().gui.set_si_mode(true);
        harness.run();

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn main_shell_proportional_split_ignores_persisted_top_area_height() {
        let dir = std::env::temp_dir().join("luracs_app_main_shell_split_test");
        drop(std::fs::remove_dir_all(&dir));
        let app = make_headless_app(&dir);

        let mut harness = Harness::builder()
            .with_size(egui::vec2(1280.0, 1200.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, app: &mut EguiApp| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    app.render_ui(ui);
                },
                app,
            );

        // Seed stale persisted Panel::top("top_area") height into egui::Memory.
        let seed_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(1280.0, 1200.0),
            )),
            ..Default::default()
        };
        let mut seed_output = harness.ctx.run_ui(seed_input, |ui| {
            egui::Panel::top("top_area")
                .resizable(true)
                .exact_size(120.0)
                .show(ui, |ui| {
                    ui.label("stale");
                });
            egui::CentralPanel::default().show(ui, |_| {});
        });
        seed_output.textures_delta.clear();

        harness.run();

        let central_h = harness.state().gui.last_central_rect.height();
        let top_h = harness.state().gui.last_panel_rects[&PanelId::Spectrum].height();
        let bottom_h = harness.state().gui.last_panel_rects[&PanelId::SpectrumRois].height();

        assert!(
            top_h >= central_h * 0.50,
            "primary Spectrum dock pane height ({top_h}) must be >= 50% of available height ({central_h})"
        );
        assert!(
            bottom_h >= 180.0 && bottom_h <= central_h * 0.45,
            "bottom dock height ({bottom_h}) must stay proportional (~38%, >= 180px) of ({central_h})"
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn main_shell_dock_si_mode_roundtrip_preserves_preset_and_rects() {
        let dir = std::env::temp_dir().join("luracs_app_dock_si_roundtrip_test");
        drop(std::fs::remove_dir_all(&dir));
        let app = make_headless_app(&dir);

        let mut harness = Harness::builder()
            .with_size(egui::vec2(1280.0, 900.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, app: &mut EguiApp| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    app.render_ui(ui);
                },
                app,
            );

        assert!(harness.state_mut().gui.workbench.select_preset("survey"));
        harness.run();
        assert!(
            harness
                .state()
                .gui
                .last_panel_rects
                .contains_key(&PanelId::Map)
        );
        assert!(
            harness
                .state()
                .gui
                .last_panel_rects
                .contains_key(&PanelId::Spectrogram)
        );

        // Toggle si_mode on and off; locked Measure preset shown, then survey restored.
        harness.state_mut().gui.set_si_mode(true);
        harness.run();
        assert_eq!(
            harness.state().gui.workbench.store.active_preset_id(),
            "si_mode"
        );
        assert!(harness.state().gui.workbench.is_locked());
        let measure_rect = harness
            .state()
            .gui
            .last_panel_rects
            .get(&PanelId::Measure)
            .copied()
            .expect("Measure panel rendered in si_mode");
        assert!(
            measure_rect.width() > 0.0 && measure_rect.height() > 0.0,
            "Measure panel must have positive rect in si_mode: {measure_rect:?}"
        );
        assert_eq!(
            harness.state().gui.last_panel_rects.len(),
            1,
            "si_mode must render only Measure"
        );

        harness.state_mut().gui.set_si_mode(false);
        harness.run();
        assert_eq!(
            harness.state().gui.workbench.store.active_preset_id(),
            "survey"
        );
        assert!(!harness.state().gui.workbench.is_locked());
        assert!(
            harness
                .state()
                .gui
                .last_panel_rects
                .get(&PanelId::Map)
                .is_some_and(|r| r.height() > 0.0),
            "primary height must be non-zero after exiting si_mode"
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn root_modal_blocks_spectrum_and_spectrogram_delete_and_escape_shortcuts() {
        let dir = std::env::temp_dir().join(format!(
            "luracs_app_modal_shortcuts_test_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        // Seed a spectrum ROI and a spectrogram ROI via AppCommands.
        let mut sm = SpectrumManager::new(
            ColorScheme::default(),
            dir.join("app").join("unique_instrument_library"),
            std::path::Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .expect("spectrum manager");
        sm.create_spectrum("Spec1", 1024, None, false)
            .expect("create spectrum");
        let paths = luracs_core::settings::Paths::with_overrides(
            luracs_core::settings::PathOverrides::default()
                .config(dir.join("cfg"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.clone()),
        )
        .expect("build test paths");
        let settings = Arc::new(std::sync::RwLock::new(
            luracs_core::settings::Settings::builder()
                .paths(paths)
                .build()
                .expect("build settings"),
        ));
        let io = IoManager::from_settings(&settings.read_settings());
        let rm = RunManager::new(16, luracs_clients::PollConfig::default()).expect("run manager");
        let mut sg = SpectrogramManager::new();
        let sg_roi_tag = sg.add_roi(luracs_core::NewSpectrogramRoi {
            e_region: (100.0, 200.0),
            alias: Some("SgROI".into()),
            emission: None,
        });
        let log_buffer = Arc::new(LogBuffer::new(100));
        let mut app = EguiApp::new_headless(settings, rm, sm, sg, io, log_buffer);

        app.gui
            .pending_commands
            .push(AppCommand::AddRoi(Box::new(luracs_core::NewRoi::new(
                100.0, 200.0,
            ))));
        app.core.tick(&mut app.gui);
        let roi_tag = app
            .core
            .roi_manager()
            .registry()
            .keys()
            .next()
            .expect("seeded spectrum roi")
            .clone();
        app.gui
            .pending_commands
            .push(AppCommand::SelectRoi(Some(roi_tag.clone())));
        app.core.tick(&mut app.gui);
        app.gui.spectrogram_screen.selected_roi = Some(sg_roi_tag.clone());

        let mut harness = Harness::builder()
            .with_size(egui::vec2(1280.0, 900.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, app: &mut EguiApp| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    app.render_ui(ui);
                },
                app,
            );

        // --- Spectrum screen with open root modal ---
        harness
            .state_mut()
            .gui
            .focus_or_open_panel(PanelId::Spectrum);
        harness
            .state_mut()
            .gui
            .modal_stack
            .push(Modal::root(ModalKind::Confirm(ConfirmModal::new(
                "Confirm",
                "Are you sure?",
                ConfirmAction::ClearAllRois,
            ))));
        harness.run();

        harness.key_press(egui::Key::Delete);
        harness.step();
        assert!(
            harness
                .state()
                .core
                .roi_manager()
                .get_roi(&roi_tag)
                .is_some(),
            "Delete behind an open root modal must not remove the selected spectrum ROI"
        );
        assert_eq!(
            harness.state().core.roi_manager().selected_roi(),
            Some(roi_tag.as_str()),
            "selected spectrum ROI must remain selected while modal is open"
        );

        harness.key_press(egui::Key::Escape);
        harness.step();
        assert!(
            harness.state().gui.modal_stack.is_empty(),
            "Escape should cancel the open root modal"
        );
        assert_eq!(
            harness.state().core.roi_manager().selected_roi(),
            Some(roi_tag.as_str()),
            "Escape closing the modal must not also deselect the spectrum ROI behind it"
        );

        // --- Spectrogram screen with open root modal ---
        harness
            .state_mut()
            .gui
            .focus_or_open_panel(PanelId::Spectrogram);
        harness
            .state_mut()
            .gui
            .modal_stack
            .push(Modal::root(ModalKind::Confirm(ConfirmModal::new(
                "Confirm",
                "Are you sure?",
                ConfirmAction::ClearAllRois,
            ))));
        harness.run();

        harness.key_press(egui::Key::Delete);
        harness.step();
        assert!(
            harness
                .state()
                .core
                .spectrogram_manager()
                .roi_registry
                .contains_key(&sg_roi_tag),
            "Delete behind an open root modal must not remove the selected spectrogram ROI"
        );
        assert_eq!(
            harness
                .state()
                .gui
                .spectrogram_screen
                .selected_roi
                .as_deref(),
            Some(sg_roi_tag.as_str()),
            "selected spectrogram ROI must remain selected while modal is open"
        );

        harness.key_press(egui::Key::Escape);
        harness.step();
        assert!(
            harness.state().gui.modal_stack.is_empty(),
            "Escape should cancel the open root modal on Spectrogram screen"
        );
        assert_eq!(
            harness
                .state()
                .gui
                .spectrogram_screen
                .selected_roi
                .as_deref(),
            Some(sg_roi_tag.as_str()),
            "Escape closing the modal must not clear spectrogram selected_roi behind it"
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn add_calc_roi_opens_spectrogram_rois_in_dock_leaf_while_spectrum_focused() {
        let dir = std::env::temp_dir().join(format!(
            "luracs_app_add_calc_roi_leaf_test_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        let mut app = make_headless_app(&dir);

        // Focus Spectrum in the screen leaf of the default analysis preset.
        app.gui.workbench.focus_or_open(PanelId::Spectrum);
        let spectrum_node = app
            .gui
            .workbench
            .find_first_leaf_with_any(&[PanelId::Spectrum])
            .expect("Spectrum in analysis preset");
        let dock_node = app
            .gui
            .workbench
            .find_first_leaf_with_any(&[PanelId::SpectrumRois])
            .expect("SpectrumRois in analysis preset dock leaf");
        assert_ne!(spectrum_node, dock_node);

        // Trigger tools.calc_roi.add while Spectrum is focused.
        let ctx = egui::Context::default();
        assert!(app.gui.execute_command_id(&ctx, &app.core, "tools.calc_roi.add"));

        let sg_rois_node = app
            .gui
            .workbench
            .find_first_leaf_with_any(&[PanelId::SpectrogramRois])
            .expect("SpectrogramRois opened by AddCalcRoi");
        assert_eq!(
            sg_rois_node, dock_node,
            "AddCalcRoi must open SpectrogramRois in the bottom dock leaf, not the focused Spectrum leaf"
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn ribbon_rename_rail_toggles_acquiring_sync_and_settings_viewport_error_modal() {
        let dir = std::env::temp_dir().join(format!(
            "luracs_app_task4_review_fixes_test_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        let mut app = make_headless_app(&dir);
        let ctx = egui::Context::default();

        // 1. Save + Rename user preset via RibbonAction.
        app.gui.handle_ribbon_action(
            &ctx,
            &app.core,
            RibbonAction::SavePresetAs("Draft Layout".into()),
        );
        let user_id = app.gui.workbench.store.active_preset_id().to_owned();
        app.gui.handle_ribbon_action(
            &ctx,
            &app.core,
            RibbonAction::RenameUserPreset {
                id: user_id.clone(),
                new_name: "Renamed Layout".into(),
            },
        );
        assert_eq!(
            app.gui
                .workbench
                .store
                .preset(&user_id)
                .expect("user preset")
                .name,
            "Renamed Layout"
        );

        // 2. ImportLayouts error modal targets Settings viewport when Settings is open.
        app.gui
            .settings_dialog
            .open_with(&app.core.settings.read_settings());
        app.gui.handle_gui_actions(
            &ctx,
            &app.core,
            vec![GuiAction::ImportLayouts(dir.join("missing.json"))],
        );
        let settings_vp = egui::ViewportId::from_hash_of(SettingsDialog::VIEWPORT_ID);
        assert_eq!(app.gui.modal_stack.len(), 1);
        assert_eq!(
            app.gui.modal_stack[0].target, settings_vp,
            "layout import error modal must target Settings viewport when Settings is open"
        );
        app.gui.modal_stack.clear();

        // 3. Per-device Start/Stop and DisconnectAll keep acquiring_devices in sync.
        app.gui.handle_gui_actions(
            &ctx,
            &app.core,
            vec![GuiAction::Command(Box::new(
                AppCommand::SendDeviceCommand {
                    name: "DetA".into(),
                    command: DeviceCommand::StartAcquisition,
                },
            ))],
        );
        assert!(app.gui.acquiring_devices.contains("DetA"));

        app.gui.handle_gui_actions(
            &ctx,
            &app.core,
            vec![GuiAction::Command(Box::new(
                AppCommand::SendDeviceCommand {
                    name: "DetA".into(),
                    command: DeviceCommand::StopAcquisition,
                },
            ))],
        );
        assert!(app.gui.acquiring_devices.is_empty());

        app.gui.acquiring_devices.insert("DetB".into());
        app.gui
            .handle_confirm_action(&ctx, &app.core, ConfirmAction::DisconnectAll);
        assert!(app.gui.acquiring_devices.is_empty());

        // 4. Activity rail Doc & Cfg toggle open/close cleanly (including dirty Settings confirmation).
        app.gui.settings_dialog.open = false;
        app.gui
            .handle_rail_command(&ctx, &app.core, "help.documentation.open");
        assert!(app.gui.documentation_dialog.open);
        app.gui
            .handle_rail_command(&ctx, &app.core, "help.documentation.open");
        assert!(!app.gui.documentation_dialog.open);

        app.gui
            .handle_rail_command(&ctx, &app.core, "options.settings.open");
        assert!(app.gui.settings_dialog.open);
        // Clean settings closes immediately on second toggle.
        app.gui
            .handle_rail_command(&ctx, &app.core, "options.settings.open");
        assert!(!app.gui.settings_dialog.open);

        // Dirty settings pushes DiscardSettingsChanges modal instead of silently closing.
        app.gui
            .handle_rail_command(&ctx, &app.core, "options.settings.open");
        assert!(app.gui.settings_dialog.open);
        app.core
            .settings
            .write_settings()
            .plotting
            .tabbed_spectrum_view ^= true;
        app.gui
            .handle_rail_command(&ctx, &app.core, "options.settings.open");
        assert!(
            app.gui.settings_dialog.open,
            "dirty Settings dialog must remain open pending DiscardSettingsChanges confirmation"
        );
        assert_eq!(app.gui.modal_stack.len(), 1);
        assert_eq!(app.gui.modal_stack[0].target, settings_vp);

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn command_palette_shortcut_and_connections_hub_routing() {
        let dir = std::env::temp_dir().join(format!(
            "luracs_app_palette_hub_test_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        let app = make_headless_app(&dir);
        app.core.settings.write_settings().session.last_network_ip = "10.1.2.3".to_owned();

        let mut harness = Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, app: &mut EguiApp| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    app.render_ui(ui);
                },
                app,
            );
        harness.run();

        // 1. Ctrl+K opens and toggles Command Palette.
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::K);
        harness.step();
        assert!(harness.state().gui.command_palette.is_open());

        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::K);
        harness.step();
        assert!(!harness.state().gui.command_palette.is_open());

        // 2. Ctrl+K is blocked when a root ModalShell is open.
        harness
            .state_mut()
            .gui
            .modal_stack
            .push(Modal::root(ModalKind::Info(InfoModal::new(
                "Notice",
                "Blocking modal",
            ))));
        harness.run();
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::K);
        harness.step();
        assert!(
            !harness.state().gui.command_palette.is_open(),
            "Ctrl+K must be blocked while a ModalShell is open"
        );
        harness.state_mut().gui.modal_stack.clear();
        harness.run();

        // 3. Connection commands and GuiAction::OpenUsbConnect route to ConnectionsHubState::open_tab.
        let ctx = harness.ctx.clone();
        for (cmd_id, expected_tab) in [
            ("devices.usb.open", ConnectionTab::Usb),
            ("devices.ble.open", ConnectionTab::Ble),
            ("devices.network.open", ConnectionTab::Network),
            ("devices.serial_gps.open", ConnectionTab::SerialGps),
            ("file.drivers.open", ConnectionTab::Drivers),
        ] {
            let app = harness.state_mut();
            assert!(app.gui.execute_command_id(&ctx, &app.core, cmd_id));
            assert!(app.gui.connections_hub.is_open());
            assert_eq!(app.gui.connections_hub.active_tab(), expected_tab);
        }
        assert_eq!(harness.state().gui.network_window.address, "10.1.2.3");

        // RibbonAction::ToggleConnectionsHub closes when open, opens when closed.
        {
            let app = harness.state_mut();
            app.gui.handle_ribbon_action(&ctx, &app.core, RibbonAction::ToggleConnectionsHub);
            assert!(!app.gui.connections_hub.is_open());
            app.gui.handle_ribbon_action(&ctx, &app.core, RibbonAction::ToggleConnectionsHub);
            assert!(app.gui.connections_hub.is_open());
        }

        // GuiAction::OpenUsbConnect switches to USB tab.
        {
            let app = harness.state_mut();
            app.gui.handle_gui_actions(&ctx, &app.core, vec![GuiAction::OpenUsbConnect]);
            assert!(app.gui.connections_hub.is_open());
            assert_eq!(app.gui.connections_hub.active_tab(), ConnectionTab::Usb);
        }

        // RibbonAction::Command("options.command_palette.open") opens palette and closes hub.
        {
            let app = harness.state_mut();
            app.gui.handle_ribbon_action(
                &ctx,
                &app.core,
                RibbonAction::Command("options.command_palette.open"),
            );
            assert!(app.gui.command_palette.is_open());
            assert!(!app.gui.connections_hub.is_open());
        }

        // 4. Foreground root ModalShell takes Escape priority over Command Palette & Connections Hub.
        harness
            .state_mut()
            .gui
            .modal_stack
            .push(Modal::root(ModalKind::Info(InfoModal::new(
                "Error",
                "Modal above palette",
            ))));
        harness.run();
        harness.key_press(egui::Key::Escape);
        harness.step();
        assert!(
            harness.state().gui.modal_stack.is_empty(),
            "Escape must dismiss foreground root ModalShell first"
        );
        assert!(
            harness.state().gui.command_palette.is_open(),
            "Command Palette behind a root ModalShell must remain open after first Escape"
        );

        harness.state_mut().gui.command_palette.close();
        {
            let app = harness.state_mut();
            assert!(app.gui.execute_command_id(&ctx, &app.core, "devices.network.open"));
        }
        harness
            .state_mut()
            .gui
            .modal_stack
            .push(Modal::root(ModalKind::Info(InfoModal::new(
                "Error",
                "Modal above connections hub",
            ))));
        harness.run();
        harness.key_press(egui::Key::Escape);
        harness.step();
        assert!(harness.state().gui.modal_stack.is_empty());
        assert!(
            harness.state().gui.connections_hub.is_open(),
            "Connections Hub behind a root ModalShell must remain open after first Escape"
        );

        // 5. Drivers tab refreshes on the frame after ImportDriverFiles executes.
        let src_driver = dir.join("imported_new_driver.so");
        std::fs::write(&src_driver, b"driver_bytes").expect("write source driver");
        {
            let app = harness.state_mut();
            assert!(app.gui.execute_command_id(&ctx, &app.core, "file.drivers.open"));
        }
        harness.run();
        assert!(harness.query_by_label("imported_new_driver.so").is_none());

        // Simulate MenuFileResult::ImportDrivers arriving during render_top_chrome:
        // push ImportDriverFiles + arm pending_driver_refresh; post-render tick copies
        // the file, and the next frame's Gui::render invalidates & reloads the list.
        harness
            .state_mut()
            .gui
            .menu_file_dialog
            .slot
            .spawn(&ctx, move || {
                MenuFileResult::ImportDrivers(Some(vec![src_driver]))
            });
        // Wait briefly for the spawned thread to populate the slot, then run two frames.
        for _ in 0..20 {
            harness.step();
            if harness.query_by_label("imported_new_driver.so").is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(
            harness.query_by_label("imported_new_driver.so").is_some(),
            "Drivers list in open Connections Hub must reload after ImportDriverFiles tick"
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn test_kittest_global_shortcuts_dispatch_and_modal_blocking() {
        let dir = std::env::temp_dir().join(format!(
            "luracs_test_global_shortcuts_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        let app = make_headless_app(&dir);

        // 1. Pure shortcut polling verifies Ctrl+O, Ctrl+Q, Ctrl+,, and F1 dispatch directly to CommandRegistry IDs.
        let avail = luracs_core::command_registry::AvailabilityContext::default();
        let default_keymap = luracs_core::Keymap::new();
        for (mods, key, expected) in [
            (egui::Modifiers::COMMAND, egui::Key::O, "file.import"),
            (egui::Modifiers::COMMAND, egui::Key::Q, "file.exit"),
            (
                egui::Modifiers::COMMAND,
                egui::Key::Comma,
                "options.settings.open",
            ),
            (
                egui::Modifiers::NONE,
                egui::Key::F1,
                "help.documentation.open",
            ),
        ] {
            let ctx = egui::Context::default();
            let raw = egui::RawInput {
                events: vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: mods,
                }],
                ..Default::default()
            };
            ctx.begin_pass(raw);
            let got = poll_global_shortcut_command_id(&ctx, &default_keymap, &avail);
            let mut out = ctx.end_pass();
            out.textures_delta.clear();
            assert_eq!(got, Some(expected));
        }

        // Extra modifiers (e.g. Ctrl+Shift+O) must NOT match Ctrl+O.
        {
            let ctx = egui::Context::default();
            let mods = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
            let raw = egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::O,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: mods,
                }],
                ..Default::default()
            };
            ctx.begin_pass(raw);
            let got = poll_global_shortcut_command_id(&ctx, &default_keymap, &avail);
            let mut out = ctx.end_pass();
            out.textures_delta.clear();
            assert_eq!(got, None, "Ctrl+Shift+O must not trigger Ctrl+O");
        }

        // 2. End-to-end EguiApp harness: Ctrl+, opens Settings, F1 opens Documentation,
        //    Ctrl+Q emits ViewportCommand::Close, and all are blocked while a ModalShell is open.
        struct ShortcutTestState {
            app: EguiApp,
            close_cmd_count: usize,
        }
        let mut harness = Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_ui_state(
                |ui, st: &mut ShortcutTestState| {
                    st.app.render_ui(ui);
                    let saw_close = ui.ctx().viewport(|v| {
                        v.commands
                            .iter()
                            .any(|c| matches!(c, egui::ViewportCommand::Close))
                    });
                    if saw_close {
                        st.close_cmd_count += 1;
                    }
                },
                ShortcutTestState {
                    app,
                    close_cmd_count: 0,
                },
            );
        harness
            .ctx
            .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
        harness.run();
        assert!(!harness.state().app.gui.settings_dialog.open);
        assert!(!harness.state().app.gui.documentation_dialog.open);

        // Block with a root ModalShell -> Ctrl+,, F1, Ctrl+O, Ctrl+Q must not fire.
        harness
            .state_mut()
            .app
            .gui
            .modal_stack
            .push(Modal::root(ModalKind::Info(InfoModal::new(
                "Notice",
                "Blocking modal",
            ))));
        harness.run();
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Comma);
        harness.step();
        harness.key_press(egui::Key::F1);
        harness.step();
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::O);
        harness.step();
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Q);
        harness.step();
        assert!(
            !harness.state().app.gui.settings_dialog.open,
            "Ctrl+, must be blocked while a modal is open"
        );
        assert!(
            !harness.state().app.gui.documentation_dialog.open,
            "F1 must be blocked while a modal is open"
        );
        assert!(
            !harness.state().app.gui.menu_file_dialog.slot.is_pending(),
            "Ctrl+O must be blocked while a modal is open"
        );
        assert_eq!(
            harness.state().close_cmd_count,
            0,
            "Ctrl+Q must be blocked while a modal is open"
        );

        // Clear modal -> Ctrl+, opens Settings and F1 opens Documentation.
        harness.state_mut().app.gui.modal_stack.clear();
        harness.run();

        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Comma);
        harness.step();
        assert!(
            harness.state().app.gui.settings_dialog.open,
            "Ctrl+, must open Settings dialog"
        );
        harness.state_mut().app.gui.settings_dialog.open = false;
        harness.run();

        harness.key_press(egui::Key::F1);
        harness.step();
        assert!(
            harness.state().app.gui.documentation_dialog.open,
            "F1 must open Documentation dialog"
        );
        harness.state_mut().app.gui.documentation_dialog.open = false;
        harness.run();

        // Ctrl+Q sends ViewportCommand::Close.
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Q);
        harness.step();
        assert_eq!(
            harness.state().close_cmd_count,
            1,
            "Ctrl+Q must send ViewportCommand::Close"
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn test_kittest_craft_toast_renders_and_dismisses_on_close_click() {
        let dir = std::env::temp_dir().join(format!(
            "luracs_test_craft_toasts_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        let mut app = make_headless_app(&dir);
        app.gui
            .toast_with_tone(ToastTone::Success, "Saved layout cleanly");

        let mut harness = Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .build_ui_state(
                |ui, app: &mut EguiApp| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    app.render_ui(ui);
                },
                app,
            );
        harness.step();
        assert_eq!(harness.state().gui.toasts.len(), 1);
        assert!(harness.query_by_label("Saved layout cleanly").is_some());

        harness.get_by_label("Dismiss").click();
        harness.step();
        assert!(
            harness.state().gui.toasts.is_empty(),
            "clicking toast Dismiss button must remove toast immediately"
        );

        // Long toast wraps within 360 px and keeps Dismiss button inside the card.
        harness.state_mut().gui.toast_with_tone(
            ToastTone::Error,
            "Failed to import calibration file from /very/long/nested/directory/path/that/must/wrap/cleanly/without/clipping/the/dismiss/button.json",
        );
        // Two frames so the anchored Area settles its wrapped height.
        harness.step();
        harness.step();
        let dismiss_rect = harness.get_by_label("Dismiss").rect();
        assert!(
            dismiss_rect.right() <= 1280.0 - 12.0,
            "Dismiss button must remain inside viewport right edge"
        );
        assert!(
            dismiss_rect.left() >= 1280.0 - 12.0 - 360.0,
            "Long toast card must stay within 360 px max width (dismiss left={})",
            dismiss_rect.left()
        );
        harness.get_by_label("Dismiss").click();
        harness.step();
        assert!(harness.state().gui.toasts.is_empty());

        // Verify tone inference helper.
        assert_eq!(infer_status_toast_tone("Import failed: bad header"), ToastTone::Error);
        assert_eq!(infer_status_toast_tone("Operation canceled by user"), ToastTone::Warning);
        assert_eq!(infer_status_toast_tone("Saved spectrum to library"), ToastTone::Success);
        assert_eq!(infer_status_toast_tone("Scanning USB bus..."), ToastTone::Info);

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn test_kittest_remapped_keymap_dispatches_dynamically_and_updates_menu_and_palette() {
        let dir = std::env::temp_dir().join(format!(
            "luracs_test_remapped_keymap_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        let mut app = make_headless_app(&dir);

        // Remap help.documentation.open from F1 -> Ctrl+Shift+H,
        // file.import from Ctrl+O -> Ctrl+Shift+I,
        // and bind panel.console.focus -> Alt+9.
        app.gui.keymap.set_override(
            "help.documentation.open",
            luracs_core::KeyChord::parse("Ctrl+Shift+H"),
        );
        app.gui.keymap.set_override(
            "file.import",
            luracs_core::KeyChord::parse("Ctrl+Shift+I"),
        );
        app.gui.keymap.set_override(
            "panel.console.focus",
            luracs_core::KeyChord::parse("Alt+9"),
        );

        let mut harness = Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, app: &mut EguiApp| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    app.render_ui(ui);
                },
                app,
            );
        harness.step();

        // Old default F1 must no longer open Documentation.
        harness.key_press(egui::Key::F1);
        harness.step();
        assert!(
            !harness.state().gui.documentation_dialog.open,
            "remapped F1 must no longer open Documentation"
        );

        // New shortcut Ctrl+Shift+H opens Documentation.
        harness.key_press_modifiers(
            egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
            egui::Key::H,
        );
        harness.step();
        assert!(
            harness.state().gui.documentation_dialog.open,
            "remapped Ctrl+Shift+H must open Documentation"
        );
        harness.state_mut().gui.documentation_dialog.open = false;
        harness.step();

        // Remapped panel shortcut Alt+9 focuses Console panel.
        harness.key_press_modifiers(egui::Modifiers::ALT, egui::Key::Num9);
        harness.step();
        assert!(
            harness
                .state()
                .gui
                .workbench
                .is_panel_open(PanelId::Console),
            "bound panel shortcut Alt+9 must open/focus Console panel"
        );

        // File menu reflects live remapped shortcut for Import.
        harness.get_by_label("File").click();
        harness.step();
        harness.step();
        let expected_import_hint = harness
            .state()
            .gui
            .keymap
            .effective_label("file.import", cfg!(target_os = "macos"))
            .unwrap();
        let expected_import_menu_label = format!("Import {expected_import_hint}");
        assert!(
            harness.query_by_label(&expected_import_menu_label).is_some(),
            "File menu must display Import item with live remapped shortcut {expected_import_menu_label:?}"
        );

        // Command Palette also displays the live remapped shortcut label.
        egui::Popup::close_all(&harness.ctx);
        harness.state_mut().gui.command_palette.open();
        harness
            .state_mut()
            .gui
            .command_palette
            .set_query_for_test("File: Import");
        harness.step();
        harness.step();
        assert!(
            harness.query_by_label(&expected_import_hint).is_some(),
            "Command Palette must display live remapped shortcut {expected_import_hint:?}"
        );

        // Ribbon Search button tooltip updates dynamically when palette shortcut is remapped.
        harness.state_mut().gui.command_palette.close();
        harness.state_mut().gui.keymap.set_override(
            "options.command_palette.open",
            luracs_core::KeyChord::parse("Ctrl+Shift+P"),
        );
        harness.step();
        let expected_palette_label = harness
            .state()
            .gui
            .keymap
            .effective_label("options.command_palette.open", cfg!(target_os = "macos"))
            .unwrap();
        assert!(
            harness
                .query_by_label(&format!("Search commands & panels ({expected_palette_label})"))
                .is_some(),
            "Ribbon Search button tooltip must reflect remapped Command Palette shortcut"
        );

        // Overridden binding wins over unedited default on conflict.
        let mut conflict_km = luracs_core::Keymap::new();
        conflict_km.set_override(
            "panel.console.focus",
            luracs_core::KeyChord::parse("Ctrl+O"),
        );
        let avail = luracs_core::command_registry::AvailabilityContext::default();
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::O,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |_ui| {
            let winner = poll_global_shortcut_command_id(&ctx, &conflict_km, &avail);
            assert_eq!(
                winner,
                Some("panel.console.focus"),
                "explicit user override must win over unedited default on conflict"
            );
        });
        out.textures_delta.clear();

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn external_theme_version_bump_preserves_settings_live_preview_and_updates_revert_target() {
        use crate::theme_egui::apply_startup_theme;
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;
        use luracs_ui_theme::{Scheme, tokens_from_ctx};

        let dir = std::env::temp_dir().join(format!(
            "luracs_test_external_theme_live_preview_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        let mut app = make_headless_app(&dir);
        let initial_theme_settings = app.core.settings.read_settings().theme.clone();
        let initial_theme_def = app.core.theme_manager().unwrap().current().clone();
        app.gui
            .settings_dialog
            .open_with(&app.core.settings.read_settings());

        let mut harness = Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .with_max_steps(10)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, app: &mut EguiApp| {
                    app.render_ui(ui);
                },
                app,
            );

        apply_startup_theme(&harness.ctx, &initial_theme_def, &initial_theme_settings);
        harness.run();
        assert_eq!(tokens_from_ctx(&harness.ctx).scheme, Scheme::Flat);

        // Start a live preview in Settings (Surface Style -> Quiet).
        harness.get_by_label("Quiet").click();
        harness.run();
        assert_eq!(tokens_from_ctx(&harness.ctx).scheme, Scheme::Quiet);
        assert!(harness.state().gui.settings_dialog.has_live_preview());

        // Trigger an external theme change (e.g. via AppCommand::SetTheme) while live preview is active.
        harness
            .state_mut()
            .gui
            .pending_commands
            .push(AppCommand::SetTheme {
                name: luracs_core::theme::names::CATPPUCCIN_LATTE.to_owned(),
            });
        harness.run();
        // Run one more frame so Gui::render polls the bumped ThemeManager version.
        harness.run();

        // Live preview must NOT be clobbered by the external theme version bump.
        assert_eq!(tokens_from_ctx(&harness.ctx).scheme, Scheme::Quiet);
        assert!(harness.state().gui.settings_dialog.has_live_preview());

        // Canceling the live preview must revert to the updated external theme (Catppuccin Latte, light).
        harness.get_by_label("Cancel").click();
        harness.run();
        harness.get_by_label("OK").click();
        harness.run();
        assert!(!harness.state().gui.settings_dialog.open);
        let reverted = tokens_from_ctx(&harness.ctx);
        assert_eq!(reverted.scheme, Scheme::Flat);
        assert!(
            !reverted.dark_mode,
            "reverting after an external light theme switch must restore the light theme"
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn rail_toggle_settings_reverts_active_craft_live_preview() {
        use crate::theme_egui::apply_startup_theme;
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;
        use luracs_ui_theme::{Scheme, tokens_from_ctx};

        let dir = std::env::temp_dir().join(format!(
            "luracs_test_rail_toggle_settings_revert_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        let mut app = make_headless_app(&dir);
        let initial_theme_settings = app.core.settings.read_settings().theme.clone();
        let initial_theme_def = app.core.theme_manager().unwrap().current().clone();
        app.gui
            .settings_dialog
            .open_with(&app.core.settings.read_settings());

        let mut harness = Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .with_max_steps(10)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, app: &mut EguiApp| {
                    app.render_ui(ui);
                },
                app,
            );

        apply_startup_theme(&harness.ctx, &initial_theme_def, &initial_theme_settings);
        harness.run();
        assert_eq!(tokens_from_ctx(&harness.ctx).scheme, Scheme::Flat);

        // Trigger a live preview change (Surface Style -> Quiet).
        harness.get_by_label("Quiet").click();
        harness.run();
        assert_eq!(tokens_from_ctx(&harness.ctx).scheme, Scheme::Quiet);
        assert!(harness.state().gui.settings_dialog.has_live_preview());

        // Toggle Settings from the activity rail -> pushes DiscardSettingsChanges modal.
        {
            let ctx = harness.ctx.clone();
            let app = harness.state_mut();
            app.gui
                .handle_rail_command(&ctx, &app.core, "options.settings.open");
        }
        harness.run();
        assert!(harness.state().gui.settings_dialog.open);

        // Confirm discard via OK -> closes dialog and reverts live preview to Flat.
        harness.get_by_label("OK").click();
        harness.run();
        assert!(!harness.state().gui.settings_dialog.open);
        assert!(!harness.state().gui.settings_dialog.has_live_preview());
        assert_eq!(tokens_from_ctx(&harness.ctx).scheme, Scheme::Flat);

        // Also verify handle_confirm_action(DiscardSettingsChanges) fallback arm reverts live preview.
        {
            let app = harness.state_mut();
            app.gui
                .settings_dialog
                .open_with(&app.core.settings.read_settings());
        }
        harness.run();
        harness.get_by_label("Quiet").click();
        harness.run();
        assert_eq!(tokens_from_ctx(&harness.ctx).scheme, Scheme::Quiet);
        {
            let ctx = harness.ctx.clone();
            let app = harness.state_mut();
            app.gui
                .handle_confirm_action(&ctx, &app.core, ConfirmAction::DiscardSettingsChanges);
        }
        assert!(!harness.state().gui.settings_dialog.open);
        assert!(!harness.state().gui.settings_dialog.has_live_preview());
        assert_eq!(tokens_from_ctx(&harness.ctx).scheme, Scheme::Flat);

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn execute_command_id_handles_all_64_registry_commands_and_view_toggles() {
        use luracs_core::command_registry::CommandRegistry;

        assert_eq!(CommandRegistry::all().len(), 64);
        for spec in CommandRegistry::all() {
            assert!(
                is_command_id_handled(spec.id),
                "CommandRegistry command {:?} must be handled in Gui::execute_command_id",
                spec.id
            );
        }

        let dir = std::env::temp_dir().join(format!(
            "luracs_test_unified_dispatch_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        let mut app = make_headless_app(&dir);
        let ctx = egui::Context::default();

        // All 5 View toggles mutate their live target state cleanly via execute_command_id.
        let orig_track = app.gui.map_screen.track_current_location;
        assert!(app.gui.execute_command_id(&ctx, &app.core, "view.map.track_location"));
        assert_eq!(app.gui.map_screen.track_current_location, !orig_track);

        let orig_avg = app.gui.view_realtime_avg_line;
        assert!(app
            .gui
            .execute_command_id(&ctx, &app.core, "view.real_time.mark_average"));
        assert_eq!(app.gui.view_realtime_avg_line, !orig_avg);

        let orig_compact = app.gui.view_spectrogram_rois_compact;
        assert!(app
            .gui
            .execute_command_id(&ctx, &app.core, "view.spectrogram_rois.compact"));
        assert_eq!(app.gui.view_spectrogram_rois_compact, !orig_compact);

        let orig_cursor = app
            .core
            .settings
            .read_settings()
            .temp
            .spectrum_view_emission_lines_to_cursor;
        assert!(app
            .gui
            .execute_command_id(&ctx, &app.core, "view.spectrum.cursor_emissions"));
        assert_eq!(
            app.core
                .settings
                .read_settings()
                .temp
                .spectrum_view_emission_lines_to_cursor,
            !orig_cursor
        );

        let orig_roi_labels = app
            .core
            .settings
            .read_settings()
            .temp
            .spectrum_view_show_roi_labels;
        assert!(app
            .gui
            .execute_command_id(&ctx, &app.core, "view.spectrum.roi_labels"));
        assert_eq!(
            app.core
                .settings
                .read_settings()
                .temp
                .spectrum_view_show_roi_labels,
            !orig_roi_labels
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn test_kittest_view_menu_gated_checkbox_roundtrip_updates_live_and_next_frame_state() {
        use egui_kittest::kittest::NodeT;

        let dir = std::env::temp_dir().join(format!(
            "luracs_test_view_checkbox_roundtrip_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        let app = make_headless_app(&dir);

        let mut harness = Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, app: &mut EguiApp| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    app.render_ui(ui);
                },
                app,
            );
        harness.run();

        // 1. Toggle View -> Spectrogram ROIs -> Compact View (false -> true -> false).
        assert!(!harness.state().gui.view_spectrogram_rois_compact);
        harness.get_by_label("View").click();
        harness.run();
        harness.get_by_label("Spectrogram ROIs").hover();
        harness.run();
        assert_eq!(
            harness
                .get_by_label("Compact View")
                .accesskit_node()
                .toggled(),
            Some(egui::accesskit::Toggled::False)
        );
        harness.get_by_label("Compact View").click();
        harness.run();
        assert!(
            harness.state().gui.view_spectrogram_rois_compact,
            "clicking View -> Spectrogram ROIs -> Compact View must toggle live state via execute_command_id"
        );

        // Re-open the submenu on the next frame and verify MenuBarViewState reflects true.
        if harness.query_by_label("Compact View").is_none() {
            harness.get_by_label("View").click();
            harness.run();
            harness.get_by_label("Spectrogram ROIs").hover();
            harness.run();
        }
        assert_eq!(
            harness
                .get_by_label("Compact View")
                .accesskit_node()
                .toggled(),
            Some(egui::accesskit::Toggled::True),
            "next frame's MenuBarViewState must render Compact View checkbox as checked"
        );

        // 2. Toggle View -> Spectrum -> Show ROI Labels (true -> false) persisted in settings.temp.
        assert!(
            harness
                .state()
                .core
                .settings
                .read_settings()
                .temp
                .spectrum_view_show_roi_labels
        );
        harness
            .get_by_role_and_label(egui::accesskit::Role::Button, "Spectrum")
            .hover();
        harness.run();
        assert_eq!(
            harness
                .get_by_label("Show ROI Labels")
                .accesskit_node()
                .toggled(),
            Some(egui::accesskit::Toggled::True)
        );
        harness.get_by_label("Show ROI Labels").click();
        harness.run();
        assert!(
            !harness
                .state()
                .core
                .settings
                .read_settings()
                .temp
                .spectrum_view_show_roi_labels,
            "clicking View -> Spectrum -> Show ROI Labels must toggle settings.temp.spectrum_view_show_roi_labels"
        );

        if harness.query_by_label("Show ROI Labels").is_none() {
            harness.get_by_label("View").click();
            harness.run();
            harness
                .get_by_role_and_label(egui::accesskit::Role::Button, "Spectrum")
                .hover();
            harness.run();
        }
        assert_eq!(
            harness
                .get_by_label("Show ROI Labels")
                .accesskit_node()
                .toggled(),
            Some(egui::accesskit::Toggled::False),
            "next frame's MenuBarViewState must render Show ROI Labels checkbox as unchecked"
        );

        drop(std::fs::remove_dir_all(&dir));
    }
}
