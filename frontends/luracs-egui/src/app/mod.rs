//! Top-level egui frontend (`EguiApp` + `Gui`).
//!
//! [`EguiApp`] pairs [`AppCore`] with [`Gui`] and implements `eframe::App`.
//! [`Gui`] owns only UI state for the Craft workbench shell:
//! - Row 1 Craft desktop Menu Bar (`File`, `View`, `Detector`, `Devices`, `Gamma Tools`,
//!   `Tools`, `Options`, `Help` + right-aligned `Ctrl+K` Command Palette trigger)
//! - Row 2 Craft Options & Instrument Telemetry Bar (workspace preset pills + `+` layout
//!   menu on the left, live device/CPS/GPS/Start telemetry cluster on the right)
//! - the central [`craft_ui_patterns::patterns::dock::DockArea`] workbench hosting 20 dockable panels
//!   (screens, analytical/library tools, info/ROI/log docks, and contextual Inspector)
//!   persisted as workspace presets in `layouts.json`
//! - foreground overlays (Command Palette `Ctrl+K`, unified 5-tab Connections Hub)
//! - standalone floating dialogs (`Settings`, `Documentation`, `Bibliography`)
//! - the per-viewport modal stack and transient status toasts
//!
//! ## Frame contract (`EguiApp::render_ui`)
//!
//! 1. `core.tick(&mut gui)` — step background managers and deliver `AppEvent`s
//!    to `Gui::apply_core_events`.
//! 2. `Gui::render` — re-theme on version bump, handle dropped files, sync
//!    selection context, draw top chrome (menu + options/telemetry bar) and `DockArea`
//!    workbench, floating dialogs, overlays, background workers, collect &
//!    dispatch `GuiAction`s, render modals, and render toasts.
//! 3. If `Gui` queued any `AppCommand`s during the frame, `core.tick(&mut gui)`
//!    executes them immediately.

mod commands;
mod events;
mod render;
mod selection;
mod shortcuts;
#[cfg(test)]
pub(crate) mod tests;
mod toasts;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use crate::gui::workbench::{
    CommandPaletteState, ConnectionsHubState, PanelId, RibbonState, WorkbenchState,
};
use crate::gui::{
    BibliographyWindow, BluetoothWindow, CalibrationWindow, ConnectionCommand, ConsoleTab,
    DataLibraryWindow, DeconvolutionWindow, DetectorsTab, DocumentationWindow, DriverLibraryDialog,
    EfficiencyWindow, InfoModal, IsotopicsTab, MapScreen, MeasureScreen, MenuFileDialog,
    MenuFileResult, Modal, ModalKind, NetworkWindow, PeakFeaturesWindow, PlotMode,
    RealTimeValuesTab, ResolutionWindow, SerialDetectorWindow, SerialGpsWindow, SettingsDialog,
    SnipWindow, SpectrogramCommand, SpectrogramRoisTab, SpectrogramScreen, SpectrumEditWindow,
    SpectrumInfoTab, SpectrumRoisTab, SpectrumScreen, SystemLogTab, UsbWindow,
    build_pick_file_dialog, build_pick_files_dialog,
};
use eframe::egui;
use eframe::egui_wgpu::RenderState;
use luracs_core::logging::LogBuffer;
use luracs_core::settings::{SharedSettings, SharedSettingsExt as _};
use luracs_core::spectrogram::WrappedSpectrogramData;
use luracs_core::theme::{ColorScheme, ThemeManager};
use luracs_core::{
    AppCommand, AppCore, AppEvent, Frontend, ImportFilter, IoManager, RunManager,
    SpectrogramManager, SpectrumManager, resolve_connection_command,
};

#[cfg(test)]
pub(crate) use commands::is_command_id_handled;
pub use luracs_egui_kit::install_craft_runtime;
use selection::SelectionSyncState;
pub use toasts::{ToastMessage, ToastTone, infer_status_toast_tone};

pub(super) const DOCK_PANELS: [PanelId; 8] = [
    PanelId::SpectrumInfo,
    PanelId::SpectrumRois,
    PanelId::SpectrogramRois,
    PanelId::RealTimeValues,
    PanelId::Detectors,
    PanelId::Isotopics,
    PanelId::Console,
    PanelId::SystemLog,
];

pub(super) const SCREEN_PANELS: [PanelId; 4] = [
    PanelId::Spectrum,
    PanelId::Spectrogram,
    PanelId::Map,
    PanelId::Measure,
];

pub(super) const WORKBENCH_DOCK_ID: &str = "luracs_workbench_dock";

pub(crate) struct CloseGuardState {
    pub(crate) confirmed: bool,
    pub(crate) guard: Option<craft_quit::CloseGuard<String>>,
}

struct AppBuildArgs<'ctx> {
    async_roi_fitting: bool,
    egui_ctx: Option<&'ctx egui::Context>,
    io_manager: IoManager,
    log_buffer: Arc<LogBuffer>,
    render_state: Option<RenderState>,
    roi_manager: luracs_core::RoiManager,
    run_manager: RunManager,
    settings: SharedSettings,
    spectrogram_manager: SpectrogramManager,
    spectrum_manager: SpectrumManager,
}

#[derive(Default)]
struct GuiPendingFlags {
    clear_dock_transient: bool,
    driver_refresh: bool,
}

/// Top-level `eframe::App` pairing headless [`AppCore`] managers with [`Gui`] state.
pub struct EguiApp {
    /// Backend application managers, settings, theme registry, and command/event queues.
    pub core: AppCore,
    /// Frontend UI state for the Craft workbench, panels, dialogs, and overlays.
    pub gui: Gui,
}

/// Complete UI state for the `LuRaCs` Craft desktop workbench.
pub struct Gui {
    /// Names of connected detectors currently believed to be actively acquiring data.
    pub acquiring_devices: HashSet<String>,
    /// Floating bibliography and citation viewer dialog.
    pub bibliography_dialog: BibliographyWindow,
    /// Bluetooth Low Energy device scanner and connector (hosted in the Connections Hub).
    pub bluetooth_window: BluetoothWindow,
    /// Dockable energy calibration tool panel.
    pub calibration_window: CalibrationWindow,
    /// Unsaved/active-acquisition window-close guard and confirmation flag.
    pub(crate) close_state: CloseGuardState,
    /// State for the `Ctrl+K` fuzzy-search command palette overlay.
    pub command_palette: CommandPaletteState,
    /// State for the unified 6-tab Connections Hub overlay (USB, BLE, Network, Serial, Serial GPS, Drivers).
    pub connections_hub: ConnectionsHubState,
    /// Interactive command console tab.
    pub console_tab: ConsoleTab,
    /// Dockable Data Library panel for spectra, spectrograms, ROIs, and instrument profiles.
    pub data_library: DataLibraryWindow,
    /// Dockable spectrum deconvolution tool panel.
    pub deconvolution_window: DeconvolutionWindow,
    /// Connected detectors status and control tab.
    pub devices_tab: DetectorsTab,
    /// Floating documentation viewer dialog.
    pub documentation_dialog: DocumentationWindow,
    /// Third-party hardware driver library manager (hosted in the Connections Hub `Drivers` tab).
    pub driver_dialog: DriverLibraryDialog,
    /// Dockable detector efficiency calibration tool panel.
    pub efficiency_window: EfficiencyWindow,
    /// Nuclide emission-line matching and isotope identification tab.
    pub isotopics_tab: IsotopicsTab,
    /// Active keyboard shortcut bindings resolved from defaults plus user overrides.
    pub keymap: luracs_core::Keymap,
    #[doc(hidden)]
    pub last_central_rect: egui::Rect,
    #[doc(hidden)]
    pub last_panel_rects: HashMap<PanelId, egui::Rect>,
    /// Last theme version applied; retained `rsplot` widgets re-theme whenever `ThemeManager::version()` bumps.
    pub last_theme_version: u64,
    /// Filterable application log viewer tab.
    pub log_tab: SystemLogTab,
    /// Geospatial track and dose-rate/count-rate map screen.
    pub map_screen: MapScreen,
    /// Guided timed-measurement screen (also the sole panel in SI Mode).
    pub measure_screen: MeasureScreen,
    /// Asynchronous file-picker slot for top-level menu bar import/export actions.
    pub menu_file_dialog: MenuFileDialog,
    /// Per-viewport LIFO modal dialog stack (`ViewportId::ROOT` targets the main window).
    pub modal_stack: Vec<Modal>,
    /// Network/TCP detector connector (hosted in the Connections Hub).
    pub network_window: NetworkWindow,
    next_toast_id: u64,
    /// Dockable peak-feature analysis tool panel.
    pub peak_features_window: PeakFeaturesWindow,
    /// Commands queued during UI rendering/interaction for `AppCore` to execute.
    pub pending_commands: Vec<AppCommand>,
    pending_flags: GuiPendingFlags,
    /// Real-time count-rate (CPS) and dose-rate (`uSv/h`) strip-chart tab.
    pub real_time_values_tab: RealTimeValuesTab,
    /// Shared `wgpu` render state used by retained `rsplot` plot widgets (`None` in headless tests).
    pub render_state: Option<RenderState>,
    /// Dockable energy resolution (FWHM) calibration tool panel.
    pub resolution_window: ResolutionWindow,
    /// Transient UI state for the top Craft options/telemetry ribbon (preset rename/save popups).
    pub ribbon_state: RibbonState,
    selection_sync: SelectionSyncState,
    /// RS-232 serial detector port scanner and connector (hosted in the Connections Hub).
    pub serial_detector_window: SerialDetectorWindow,
    /// Serial GPS port scanner and connector (hosted in the Connections Hub).
    pub serial_gps_window: SerialGpsWindow,
    /// Floating Settings window with staged draft state and live theme preview.
    pub settings_dialog: SettingsDialog,
    /// Whether locked SI Mode (simplified `Measure`-only field interface) is active.
    pub si_mode: bool,
    /// Dockable SNIP / Adaptive SNIP continuum estimation tool panel.
    pub snip_window: SnipWindow,
    /// Latest immutable spectrogram payloads keyed by logger name.
    pub spectrogram_data: HashMap<String, Arc<WrappedSpectrogramData>>,
    /// Tabular manager for spectrogram ROIs and calculated ROI ratios.
    pub spectrogram_roi_tab: SpectrogramRoisTab,
    /// Time-series 2D spectrogram waterfall screen.
    pub spectrogram_screen: SpectrogramScreen,
    /// Dockable Spectrum Edit tool panel.
    pub spectrum_edit_window: SpectrumEditWindow,
    /// Metadata and live/real-time summary tab for the active spectrum.
    pub spectrum_info_tab: SpectrumInfoTab,
    /// Tabular manager for spectrum regions of interest (ROIs).
    pub spectrum_roi_tab: SpectrumRoisTab,
    /// Primary 1D gamma-spectrum visualization and ROI interaction screen.
    pub spectrum_screen: SpectrumScreen,
    /// Active transient status toast notifications (FIFO-capped at 3 entries).
    pub toasts: Vec<ToastMessage>,
    /// USB detector scanner and connector (hosted in the Connections Hub).
    pub usb_window: UsbWindow,
    /// Whether the Real-Time Values chart overlays running mean lines.
    pub view_realtime_avg_line: bool,
    /// Whether the Spectrogram ROIs table uses compact row layout.
    pub view_spectrogram_rois_compact: bool,
    /// Dockable workbench layout store, active preset, and Inspector selection context.
    pub workbench: WorkbenchState,
}

impl EguiApp {
    fn build(args: AppBuildArgs<'_>) -> Self {
        let (
            user_theme_dir,
            preferred_theme,
            real_time_scheme,
            tabbed,
            persistence_file,
            keybindings,
        ) = {
            let settings = args.settings.read_settings();
            (
                settings.paths.config.join("themes"),
                settings.theme.name.clone(),
                settings.theme.color_rotator_scheme,
                settings.plotting.tabbed_spectrum_view,
                settings.paths.persistence_file.clone(),
                settings.keybindings.clone(),
            )
        };

        let mut theme_manager = ThemeManager::new(user_theme_dir, Some(&preferred_theme));

        // If `preferred_theme` wasn't found (e.g. stale or legacy name),
        // sync `settings.theme.name` to the resolved fallback theme so the
        // Settings window reflects what is actually active.
        let resolved_theme = theme_manager.current_name().to_owned();
        if resolved_theme != preferred_theme {
            args.settings.write_settings().theme.name = resolved_theme;
        }

        if let Some(ctx) = args.egui_ctx {
            install_craft_runtime(ctx);
            let theme_settings = args.settings.read_settings().theme.clone();
            if let Err(err) = theme_manager.refresh_current() {
                tracing::warn!(
                    theme = %preferred_theme,
                    "could not refresh initial theme: {err}"
                );
            }
            crate::theme_egui::apply_startup_theme(ctx, theme_manager.current(), &theme_settings);
        }
        // The startup apply is not a user change — discard its event so we
        // don't persist a no-op write.
        drop(theme_manager.drain_events());
        let initial_theme_version = theme_manager.version();

        let gui = Gui::build(
            args.render_state,
            &theme_manager,
            initial_theme_version,
            real_time_scheme,
            tabbed,
            &persistence_file,
            luracs_core::Keymap::from_overrides(&keybindings),
        );
        let mut core = AppCore::new(
            args.settings,
            args.run_manager,
            args.spectrum_manager,
            args.roi_manager,
            args.spectrogram_manager,
            args.io_manager,
            Some(theme_manager),
            args.log_buffer,
        );
        if args.async_roi_fitting {
            core.enable_async_roi_fitting();
        }
        Self { core, gui }
    }

    /// Creates a live [`EguiApp`] bound to an `eframe` `wgpu` rendering context.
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
        let render_state = cc.wgpu_render_state.clone();
        if render_state.is_none() {
            tracing::error!("wgpu render state missing (renderer = Wgpu expected in main.rs)");
        }
        Self::build(AppBuildArgs {
            async_roi_fitting: true,
            render_state,
            egui_ctx: Some(&cc.egui_ctx),
            settings,
            run_manager,
            spectrum_manager,
            roi_manager,
            spectrogram_manager,
            io_manager,
            log_buffer,
        })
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
        Self::new_headless_with_render_state(
            None,
            settings,
            run_manager,
            spectrum_manager,
            spectrogram_manager,
            io_manager,
            log_buffer,
        )
    }

    #[doc(hidden)]
    pub fn new_headless_with_render_state(
        render_state: Option<RenderState>,
        settings: SharedSettings,
        run_manager: RunManager,
        spectrum_manager: SpectrumManager,
        spectrogram_manager: SpectrogramManager,
        io_manager: IoManager,
        log_buffer: Arc<LogBuffer>,
    ) -> Self {
        Self::build(AppBuildArgs {
            async_roi_fitting: render_state.is_some(),
            render_state,
            egui_ctx: None,
            settings,
            run_manager,
            spectrum_manager,
            roi_manager: luracs_core::RoiManager::new(),
            spectrogram_manager,
            io_manager,
            log_buffer,
        })
    }

    /// Advances backend managers, renders one UI frame, and flushes queued commands.
    pub fn render_ui(&mut self, ui: &mut egui::Ui) {
        // INVARIANT: Two-pass `core.tick` ensures background events are applied
        // before layout/rendering, and any `AppCommand`s queued by user clicks
        // execute in the same frame instead of waiting for the next repaint.
        self.core.tick(&mut self.gui);
        self.gui.render(ui, &self.core);
        if !self.gui.pending_commands.is_empty() {
            self.core.tick(&mut self.gui);
        }
    }

    /// Persists dirty workbench layout state and shuts down backend managers.
    pub fn shutdown(&mut self) {
        self.gui.on_shutdown();
        self.core.shutdown();
    }
}

impl std::fmt::Debug for EguiApp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EguiApp")
            .field("gui", &self.gui)
            .finish_non_exhaustive()
    }
}

impl eframe::App for EguiApp {
    fn on_exit(&mut self) {
        self.shutdown();
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, _raw_input: &mut egui::RawInput) {
        // INVARIANT: Feed the active `RootEnv` (theme, dark/light mode, density) into
        // `craft-ui-contract` before each pass so dock tab strips, buttons, rails, and
        // inspector chrome resolve against LuRaCs's active theme instead of the default
        // light fallback.
        craft_ui_shell::shell::embed::before_input(ctx, |_output| {
            craft_ui_contract::runtime::frame::FrameInput::new(crate::theme_egui::craft_root_env(
                ctx,
            ))
            .commands({
                let input = craft_ui_contract::runtime::commands::CommandInput::default();
                if let Some(catalog) = luracs_egui_kit::luracs_app_catalog() {
                    input.catalog(catalog)
                } else {
                    input
                }
            })
        });
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.render_ui(ui);
    }
}

impl Gui {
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
        let mut snip_window = SnipWindow::new(rs);
        let mut spectrogram_roi_tab = SpectrogramRoisTab::new(real_time_scheme);

        let initial_plot_colors = theme_manager.resolved_plot_colors();
        spectrum_screen.retheme(&initial_plot_colors);
        spectrogram_screen.retheme(&initial_plot_colors);
        real_time_values_tab.retheme(&initial_plot_colors);
        measure_screen.retheme(&initial_plot_colors);
        isotopics_tab.retheme(&initial_plot_colors);
        spectrogram_roi_tab.retheme(&initial_plot_colors);
        efficiency_window.retheme(&initial_plot_colors);
        calibration_window.retheme(&initial_plot_colors);
        resolution_window.retheme(&initial_plot_colors);
        snip_window.retheme(&initial_plot_colors);

        Self {
            acquiring_devices: HashSet::new(),
            bibliography_dialog: BibliographyWindow::new(),
            bluetooth_window: BluetoothWindow::new(),
            calibration_window,
            close_state: CloseGuardState {
                confirmed: false,
                guard: None,
            },
            command_palette: CommandPaletteState::new(),
            connections_hub: ConnectionsHubState::new(),
            console_tab: ConsoleTab::new(),
            data_library: DataLibraryWindow::new(),
            deconvolution_window: DeconvolutionWindow::new(),
            devices_tab: DetectorsTab::new(),
            documentation_dialog: DocumentationWindow::new(),
            driver_dialog: DriverLibraryDialog::new(),
            efficiency_window,
            isotopics_tab,
            keymap,
            last_central_rect: egui::Rect::NOTHING,
            last_panel_rects: HashMap::new(),
            last_theme_version: initial_theme_version,
            log_tab: SystemLogTab::new(),
            map_screen: MapScreen::new(),
            measure_screen,
            menu_file_dialog: MenuFileDialog::new(),
            modal_stack: Vec::new(),
            network_window: NetworkWindow::new(),
            next_toast_id: 1,
            peak_features_window: PeakFeaturesWindow::new(),
            pending_commands: Vec::new(),
            pending_flags: GuiPendingFlags::default(),
            real_time_values_tab,
            render_state,
            resolution_window,
            ribbon_state: RibbonState::default(),
            selection_sync: SelectionSyncState {
                focused_panel: None,
                selected_roi: None,
                selected_spectrogram: None,
                spectrum_tab: None,
                tabbed_spectrum_view: tabbed,
            },
            serial_detector_window: SerialDetectorWindow::new(),
            serial_gps_window: SerialGpsWindow::new(),
            settings_dialog,
            si_mode,
            snip_window,
            spectrogram_data: HashMap::new(),
            spectrogram_roi_tab,
            spectrogram_screen,
            spectrum_edit_window: SpectrumEditWindow::new(),
            spectrum_info_tab: SpectrumInfoTab::new(),
            spectrum_roi_tab: SpectrumRoisTab::new(),
            spectrum_screen,
            toasts: Vec::new(),
            usb_window: UsbWindow::new(),
            view_realtime_avg_line: false,
            view_spectrogram_rois_compact: false,
            workbench,
        }
    }

    /// Initializes any promoted panel's open state (preserving `Efficiency`
    /// state when already open), focuses or opens it in the workbench dock, and
    /// persists layout changes.
    pub fn focus_or_open_panel(&mut self, panel: PanelId) {
        if self.workbench.is_locked() && !self.workbench.is_panel_open(panel) {
            return;
        }
        if panel == PanelId::DataLibrary {
            self.data_library.open();
        } else if panel == PanelId::Efficiency {
            if !self.workbench.is_panel_open(PanelId::Efficiency) {
                self.efficiency_window.open();
            }
        } else if panel == PanelId::PeakFeatures {
            self.peak_features_window.open();
        }
        self.workbench.focus_or_open(panel);
        self.workbench.save_if_dirty();
    }

    fn handle_connection_command(&mut self, core: &AppCore, req: ConnectionCommand) {
        match resolve_connection_command(core, req) {
            Ok(Some(cmd)) => self.pending_commands.push(cmd),
            Ok(None) => {}
            Err((title, message)) => self.push_info_modal(title, message),
        }
    }

    fn handle_spectrogram_commands(
        &mut self,
        ctx: &egui::Context,
        core: &AppCore,
        commands: Vec<SpectrogramCommand>,
    ) {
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
                    if !self.menu_file_dialog.slot.is_pending() {
                        let dlg =
                            build_pick_file_dialog(&core.io_manager().importer, ImportFilter::Rois);
                        self.menu_file_dialog.slot.ask_file(
                            ctx,
                            dlg,
                            MenuFileResult::ImportSpectrogramRois,
                        );
                    }
                }
            }
        }
    }

    fn open_import_background_dialog(
        &mut self,
        ctx: &egui::Context,
        core: &AppCore,
        target_name: String,
    ) {
        if self.menu_file_dialog.slot.is_pending() {
            return;
        }
        let dlg = build_pick_file_dialog(&core.io_manager().importer, ImportFilter::Spectrum);
        self.menu_file_dialog.slot.ask_file(ctx, dlg, move |path| {
            MenuFileResult::ImportBackgroundFile { target_name, path }
        });
    }

    fn open_import_dialog(&mut self, ctx: &egui::Context, core: &AppCore) {
        if self.menu_file_dialog.slot.is_pending() {
            return;
        }
        let dlg = build_pick_files_dialog(&core.io_manager().importer, ImportFilter::All);
        self.menu_file_dialog
            .slot
            .ask_files(ctx, dlg, MenuFileResult::ImportFiles);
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
                self.pending_flags.driver_refresh = true;
            }
            MenuFileResult::ImportFiles(Some(paths)) => {
                self.pending_commands
                    .push(AppCommand::ImportPaths { paths });
            }
            MenuFileResult::ImportBackgroundFile {
                target_name,
                path: Some(path),
            } => {
                self.pending_commands
                    .push(AppCommand::ImportSpectrumBackgroundFile { target_name, path });
            }
            MenuFileResult::ImportSpectrogramRois(Some(path)) => {
                if let Ok(parser) = luracs_io::XmlParser::open(&path, false) {
                    let rois: Vec<_> = parser.get_rois().to_vec();
                    self.pending_commands
                        .push(AppCommand::LoadRoisToSpectrogram(rois));
                }
            }
            MenuFileResult::ExportLibrary(None)
            | MenuFileResult::ImportLibrary(None)
            | MenuFileResult::ImportDrivers(None)
            | MenuFileResult::ImportFiles(None)
            | MenuFileResult::ImportBackgroundFile { path: None, .. }
            | MenuFileResult::ImportSpectrogramRois(None) => {}
        }
    }

    fn push_info_modal(&mut self, title: impl Into<String>, message: impl Into<String>) {
        self.modal_stack
            .push(Modal::root(ModalKind::Info(InfoModal::new(title, message))));
    }

    fn reset_active_workspace_preset(&mut self, _ctx: &egui::Context) {
        if self.workbench.is_locked() {
            return;
        }
        let id = self.workbench.store.active_preset_id().to_owned();
        if self.workbench.store.reset_built_in(&id) {
            self.workbench.mark_dirty();
            self.workbench.save_if_dirty();
            self.toast_with_tone(ToastTone::Success, "Active layout reset to default.");
        }
    }

    fn select_workspace_preset(&mut self, _ctx: &egui::Context, id: &str) {
        if !self.workbench.is_locked() && self.workbench.select_preset(id) {
            self.si_mode = self.workbench.store.active_preset_id() == "si_mode";
        }
    }

    /// Toggles locked SI Mode (`si_mode` preset with `Measure` only) and restores the previous preset when disabled.
    pub fn set_si_mode(&mut self, enabled: bool) {
        self.si_mode = enabled;
        self.pending_flags.clear_dock_transient = true;
        if enabled {
            self.workbench.enter_si_mode();
        } else {
            self.workbench.exit_si_mode();
        }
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

    fn sync_theme_if_needed(&mut self, ctx: &egui::Context, core: &AppCore) {
        // INVARIANT: Retained `rsplot` widgets cache their palette internally and
        // must be explicitly re-themed whenever `ThemeManager::version()` advances.
        let Some(tm) = core.theme_manager() else {
            return;
        };
        if self.last_theme_version == tm.version() {
            return;
        }
        self.settings_dialog
            .sync_external_theme_change(tm.current_name());
        if !self.settings_dialog.has_live_preview() {
            let theme_settings = core.settings.read_settings().theme.clone();
            let font_size = f32::from(u16::try_from(theme_settings.font_size).unwrap_or(u16::MAX));
            crate::theme_egui::apply_appearance(
                ctx,
                tm.current(),
                crate::theme_egui::CraftAppearance::from_theme_settings(&theme_settings),
                font_size,
            );
        }
        self.last_theme_version = tm.version();
        let colors = tm.resolved_plot_colors();
        self.spectrum_screen.retheme(&colors);
        self.spectrogram_screen.retheme(&colors);
        self.real_time_values_tab.retheme(&colors);
        self.measure_screen.retheme(&colors);
        self.isotopics_tab.retheme(&colors);
        self.spectrogram_roi_tab.retheme(&colors);
        self.efficiency_window.retheme(&colors);
        self.calibration_window.retheme(&colors);
        self.resolution_window.retheme(&colors);
        self.snip_window.retheme(&colors);
        tracing::debug!(version = self.last_theme_version, "theme version bumped");
    }
}

impl std::fmt::Debug for Gui {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Gui")
            .field("si_mode", &self.si_mode)
            .field("workbench", &self.workbench)
            .finish_non_exhaustive()
    }
}

impl Frontend for Gui {
    fn drain_commands(&mut self) -> Vec<AppCommand> {
        std::mem::take(&mut self.pending_commands)
    }

    fn handle_events(&mut self, core: &AppCore, events: &[AppEvent]) {
        self.apply_core_events(core, events);
    }

    fn on_shutdown(&mut self) {
        self.workbench.save_if_dirty();
    }
}
