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
mod shortcuts;
#[cfg(test)]
pub(crate) mod tests;
mod toasts;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use crate::gui::workbench::{
    CommandPaletteState, ConnectionTab, ConnectionsHubContext, ConnectionsHubState, DockModalState,
    PanelId, RibbonState, RibbonTelemetry, SelectionContext, WorkbenchState, WorkbenchTabViewer,
    render_menu_bar, render_options_bar, workspace_remove_panel,
};
use crate::gui::{
    BibliographyWindow, BluetoothWindow, CalibrationWindow, ConnectionCommand, ConsoleTab,
    DataLibraryWindow, DeconvolutionWindow, DetectorsTab, DocumentationWindow, DriverLibraryDialog,
    EfficiencyWindow, GuiAction, InfoModal, IsotopicsTab, MapScreen, MeasureScreen,
    MenuBarViewState, MenuFileDialog, MenuFileResult, Modal, ModalKind, NetworkWindow,
    PeakFeaturesWindow, PlotMode, RealTimeValuesTab, ResolutionWindow, SerialDetectorWindow,
    SerialGpsWindow,
    SettingsDialog, SnipWindow, SpectrogramCommand, SpectrogramRoisTab, SpectrogramScreen,
    SpectrumEditWindow,
    SpectrumInfoTab,
    SpectrumRoisTab, SpectrumScreen, SystemLogTab, UsbWindow, build_pick_file_dialog,
    build_pick_files_dialog, render_modals_in_stack,
};
use crate::theme_egui::tokens_from_ctx;
use craft_ui_contract::contract::Bind;
use craft_ui_panels::docking::DockConfig;
use craft_ui_patterns::patterns::dock::DockArea;
use craft_ui_widgets::tabs::PanelTabLook;
use eframe::egui;
use eframe::egui_wgpu::RenderState;
use luracs_clients::DeviceState;
use luracs_core::logging::LogBuffer;
use luracs_core::settings::{SharedSettings, SharedSettingsExt};
use luracs_core::spectrogram::WrappedSpectrogramData;
use luracs_core::theme::{ColorScheme, ThemeManager};
use luracs_core::{
    AppCommand, AppCore, AppEvent, Frontend, ImportFilter, IoManager, IoManagerEvent,
    RoiManagerEvent, RunManager, RunManagerEvent, SpectrogramManager, SpectrogramManagerEvent,
    SpectrumManager, SpectrumManagerEvent, resolve_connection_command,
};

#[cfg(test)]
pub(crate) use commands::is_command_id_handled;
#[allow(unused_imports)]
pub(crate) use shortcuts::egui_key_to_chord_name;
use shortcuts::{consume_exact_chord, is_chord_function_key, poll_global_shortcut_command_id};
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

pub use luracs_egui_kit::install_craft_runtime;

/// Top-level `eframe::App` pairing headless [`AppCore`] managers with [`Gui`] state.
pub struct EguiApp {
    /// Backend application managers, settings, theme registry, and command/event queues.
    pub core: AppCore,
    /// Frontend UI state for the Craft workbench, panels, dialogs, and overlays.
    pub gui: Gui,
}

/// Complete UI state for the `LuRaCs` Craft desktop workbench.
pub struct Gui {
    /// Shared `wgpu` render state used by retained `rsplot` plot widgets (`None` in headless tests).
    pub render_state: Option<RenderState>,

    /// Per-viewport LIFO modal dialog stack (`ViewportId::ROOT` targets the main window).
    pub modal_stack: Vec<Modal>,
    /// Asynchronous file-picker slot for top-level menu bar import/export actions.
    pub menu_file_dialog: MenuFileDialog,

    /// Dockable workbench layout store, active preset, and Inspector selection context.
    pub workbench: WorkbenchState,
    /// Transient UI state for the top Craft options/telemetry ribbon (preset rename/save popups).
    pub ribbon_state: RibbonState,
    /// State for the `Ctrl+K` fuzzy-search command palette overlay.
    pub command_palette: CommandPaletteState,
    /// Active keyboard shortcut bindings resolved from defaults plus user overrides.
    pub keymap: luracs_core::Keymap,
    /// State for the unified 6-tab Connections Hub overlay (USB, BLE, Network, Serial, Serial GPS, Drivers).
    pub connections_hub: ConnectionsHubState,
    /// Names of connected detectors currently believed to be actively acquiring data.
    pub acquiring_devices: HashSet<String>,
    last_selected_roi: Option<String>,
    last_focused_panel: Option<PanelId>,
    last_spectrum_tab: Option<String>,
    last_tabbed_spectrum_view: bool,
    last_selected_spectrogram: Option<String>,
    /// Whether locked SI Mode (simplified `Measure`-only field interface) is active.
    pub si_mode: bool,
    pending_clear_dock_transient: bool,
    #[doc(hidden)]
    pub last_central_rect: egui::Rect,
    #[doc(hidden)]
    pub last_panel_rects: HashMap<PanelId, egui::Rect>,

    /// Last theme version applied; retained `rsplot` widgets re-theme whenever `ThemeManager::version()` bumps.
    pub last_theme_version: u64,

    /// Primary 1D gamma-spectrum visualization and ROI interaction screen.
    pub spectrum_screen: SpectrumScreen,
    /// Time-series 2D spectrogram waterfall screen.
    pub spectrogram_screen: SpectrogramScreen,
    /// Geospatial track and dose-rate/count-rate map screen.
    pub map_screen: MapScreen,
    /// Guided timed-measurement screen (also the sole panel in SI Mode).
    pub measure_screen: MeasureScreen,

    /// Metadata and live/real-time summary tab for the active spectrum.
    pub spectrum_info_tab: SpectrumInfoTab,
    /// Tabular manager for spectrum regions of interest (ROIs).
    pub spectrum_roi_tab: SpectrumRoisTab,
    /// Tabular manager for spectrogram ROIs and calculated ROI ratios.
    pub spectrogram_roi_tab: SpectrogramRoisTab,
    /// Real-time count-rate (CPS) and dose-rate (`uSv/h`) strip-chart tab.
    pub real_time_values_tab: RealTimeValuesTab,
    /// Connected detectors status and control tab.
    pub devices_tab: DetectorsTab,
    /// Nuclide emission-line matching and isotope identification tab.
    pub isotopics_tab: IsotopicsTab,
    /// Interactive command console tab.
    pub console_tab: ConsoleTab,
    /// Filterable application log viewer tab.
    pub log_tab: SystemLogTab,

    /// Dockable Data Library panel for spectra, spectrograms, ROIs, and instrument profiles.
    pub data_library: DataLibraryWindow,
    /// Third-party hardware driver library manager (hosted in the Connections Hub `Drivers` tab).
    pub driver_dialog: DriverLibraryDialog,
    pending_driver_refresh: bool,
    /// Floating Settings window with staged draft state and live theme preview.
    pub settings_dialog: SettingsDialog,
    /// Bluetooth Low Energy device scanner and connector (hosted in the Connections Hub).
    pub bluetooth_window: BluetoothWindow,
    /// USB detector scanner and connector (hosted in the Connections Hub).
    pub usb_window: UsbWindow,
    /// Network/TCP detector connector (hosted in the Connections Hub).
    pub network_window: NetworkWindow,
    /// RS-232 serial detector port scanner and connector (hosted in the Connections Hub).
    pub serial_detector_window: SerialDetectorWindow,
    /// Serial GPS port scanner and connector (hosted in the Connections Hub).
    pub serial_gps_window: SerialGpsWindow,
    /// Floating documentation viewer dialog.
    pub documentation_dialog: DocumentationWindow,
    /// Floating bibliography and citation viewer dialog.
    pub bibliography_dialog: BibliographyWindow,
    /// Dockable detector efficiency calibration tool panel.
    pub efficiency_window: EfficiencyWindow,
    /// Dockable energy calibration tool panel.
    pub calibration_window: CalibrationWindow,
    /// Dockable energy resolution (FWHM) calibration tool panel.
    pub resolution_window: ResolutionWindow,
    /// Dockable spectrum deconvolution tool panel.
    pub deconvolution_window: DeconvolutionWindow,
    /// Dockable peak-feature analysis tool panel.
    pub peak_features_window: PeakFeaturesWindow,
    /// Dockable SNIP / Adaptive SNIP continuum estimation tool panel.
    pub snip_window: SnipWindow,
    /// Dockable Spectrum Edit tool panel.
    pub spectrum_edit_window: SpectrumEditWindow,

    /// Whether the Real-Time Values chart overlays running mean lines.
    pub view_realtime_avg_line: bool,
    /// Whether the Spectrogram ROIs table uses compact row layout.
    pub view_spectrogram_rois_compact: bool,
    /// Latest immutable spectrogram payloads keyed by logger name.
    pub spectrogram_data: HashMap<String, Arc<WrappedSpectrogramData>>,
    /// Active transient status toast notifications (FIFO-capped at 3 entries).
    pub toasts: Vec<ToastMessage>,
    next_toast_id: u64,

    /// Unsaved/active-acquisition window-close guard backed by [`craft_quit::CloseGuard`].
    pub(crate) close_guard: Option<craft_quit::CloseGuard<String>>,
    /// Set once the user explicitly confirms quitting while detectors are acquiring.
    pub(crate) close_confirmed: bool,

    /// Commands queued during UI rendering/interaction for `AppCore` to execute.
    pub pending_commands: Vec<AppCommand>,
}

impl EguiApp {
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
            user_theme_dir,
            preferred_theme,
            real_time_scheme,
            tabbed,
            persistence_file,
            keybindings,
        ) = {
            let s = settings.read_settings();
            (
                s.paths.config.join("themes"),
                s.theme.name.clone(),
                s.theme.color_rotator_scheme,
                s.plotting.tabbed_spectrum_view,
                s.paths.persistence_file.clone(),
                s.keybindings.clone(),
            )
        };

        let mut theme_manager = ThemeManager::new(user_theme_dir, Some(&preferred_theme));

        // If `preferred_theme` wasn't found (e.g. stale or legacy name),
        // sync `settings.theme.name` to the resolved fallback theme so the
        // Settings window reflects what is actually active.
        let resolved_theme = theme_manager.current_name().to_owned();
        if resolved_theme != preferred_theme {
            settings.write_settings().theme.name = resolved_theme;
        }

        if let Some(ctx) = egui_ctx {
            install_craft_runtime(ctx);
            let theme_settings = settings.read_settings().theme.clone();
            if let Err(e) = theme_manager.refresh_current() {
                tracing::warn!(
                    theme = %preferred_theme,
                    "could not refresh initial theme: {e}"
                );
            }
            crate::theme_egui::apply_startup_theme(ctx, theme_manager.current(), &theme_settings);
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

    /// Creates a live [`EguiApp`] bound to an `eframe` `wgpu` rendering context.
    ///
    /// # Panics
    ///
    /// Panics if `cc.wgpu_render_state` is `None` (the native runner must select
    /// `eframe::Renderer::Wgpu`).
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

impl eframe::App for EguiApp {
    fn raw_input_hook(&mut self, ctx: &egui::Context, _raw_input: &mut egui::RawInput) {
        // INVARIANT: Feed the active `RootEnv` (theme, dark/light mode, density) into
        // `craft-ui-contract` before each pass so dock tab strips, buttons, rails, and
        // inspector chrome resolve against LuRaCs's active theme instead of the default
        // light fallback.
        craft_ui_shell::shell::embed::before_input(ctx, |_output| {
            craft_ui_contract::runtime::frame::FrameInput::new(crate::theme_egui::craft_root_env(
                ctx,
            ))
            .commands(
                craft_ui_contract::runtime::commands::CommandInput::default()
                    .catalog(luracs_egui_kit::luracs_app_catalog()),
            )
        });
    }

    fn on_exit(&mut self) {
        self.shutdown();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.render_ui(ui);
    }
}

impl Gui {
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

    fn default_spectrum_selection(&self, core: &AppCore) -> SelectionContext {
        let sm = core.spectrum_manager();
        match sm.spectrum_registry.len() {
            0 => SelectionContext::None,
            1 => sm
                .spectrum_registry
                .keys()
                .next()
                .cloned()
                .map_or(SelectionContext::None, SelectionContext::Spectrum),
            _ => {
                if core.settings.read_settings().plotting.tabbed_spectrum_view {
                    self.active_spectrum_name(core)
                        .map_or(SelectionContext::None, SelectionContext::Spectrum)
                } else {
                    SelectionContext::CombinedSpectra
                }
            }
        }
    }

    fn apply_core_events(&mut self, core: &AppCore, frame_events: &[AppEvent]) {
        for ev in frame_events {
            match ev {
                AppEvent::Spectrum(spec_ev) => match spec_ev {
                    SpectrumManagerEvent::SpectrumCreated(name) => {
                        if matches!(
                            self.workbench.selection,
                            SelectionContext::None
                                | SelectionContext::Spectrum(_)
                                | SelectionContext::CombinedSpectra
                        ) {
                            let tabbed =
                                core.settings.read_settings().plotting.tabbed_spectrum_view;
                            if !tabbed && core.spectrum_manager().spectrum_registry.len() > 1 {
                                self.workbench.selection = SelectionContext::CombinedSpectra;
                            } else {
                                self.workbench.selection = SelectionContext::Spectrum(name.clone());
                            }
                        }
                    }
                    SpectrumManagerEvent::SpectrumRemoved(name) => {
                        if matches!(
                            &self.workbench.selection,
                            SelectionContext::CombinedSpectra
                        ) || matches!(
                            &self.workbench.selection,
                            SelectionContext::Spectrum(sel) if sel == name
                        ) {
                            self.workbench.selection = self.default_spectrum_selection(core);
                        }
                    }
                    SpectrumManagerEvent::SpectrumRenamed { old_name, new_name } => {
                        match &mut self.workbench.selection {
                            SelectionContext::Spectrum(sel) if sel == old_name => {
                                *sel = new_name.clone();
                            }
                            SelectionContext::Roi { spectrum, .. } if spectrum == old_name => {
                                *spectrum = new_name.clone();
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                },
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
                        if matches!(self.workbench.selection, SelectionContext::None) {
                            self.workbench.selection = SelectionContext::Spectrogram(name.clone());
                        }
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
                AppEvent::Run(
                    RunManagerEvent::GpsUpdated(data)
                    | RunManagerEvent::DeviceGpsUpdated { data, .. },
                ) => {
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
                    match state {
                        DeviceState::ConnectionLost => {
                            self.toast_with_tone(
                                ToastTone::Error,
                                format!("Connection lost for detector {name}"),
                            );
                        }
                        DeviceState::ConnectionFailed => {
                            self.toast_with_tone(
                                ToastTone::Error,
                                format!("Connection failed for detector {name}"),
                            );
                        }
                        DeviceState::Error => {
                            self.toast_with_tone(
                                ToastTone::Error,
                                format!("Detector {name} entered error state"),
                            );
                        }
                        _ => {}
                    }
                }
                AppEvent::Run(RunManagerEvent::DeviceError { name, error }) => {
                    self.toast_with_tone(ToastTone::Error, format!("{name}: {error}"));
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
            last_tabbed_spectrum_view: tabbed,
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
            serial_detector_window: SerialDetectorWindow::new(),
            serial_gps_window: SerialGpsWindow::new(),
            documentation_dialog: DocumentationWindow::new(),
            bibliography_dialog: BibliographyWindow::new(),
            efficiency_window,
            calibration_window,
            resolution_window,
            deconvolution_window: DeconvolutionWindow::new(),
            peak_features_window: PeakFeaturesWindow::new(),
            snip_window,
            spectrum_edit_window: SpectrumEditWindow::new(),

            view_realtime_avg_line: false,
            view_spectrogram_rois_compact: false,
            spectrogram_data: HashMap::new(),
            toasts: Vec::new(),
            next_toast_id: 1,
            close_guard: None,
            close_confirmed: false,
            pending_commands: Vec::new(),
        }
    }

    fn close_connections_hub(&mut self) {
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

    /// Initializes any promoted panel's open state (preserving `Efficiency`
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

    fn open_connections_hub(&mut self, ctx: &egui::Context, core: &AppCore, tab: ConnectionTab) {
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

    fn open_import_dialog(&mut self, ctx: &egui::Context, core: &AppCore) {
        if self.menu_file_dialog.slot.is_pending() {
            return;
        }
        let dlg = build_pick_files_dialog(&core.io_manager().importer, ImportFilter::All);
        self.menu_file_dialog
            .slot
            .ask_files(ctx, dlg, MenuFileResult::ImportFiles);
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
            _ => {}
        }
    }

    fn push_info_modal(&mut self, title: impl Into<String>, message: impl Into<String>) {
        self.modal_stack
            .push(Modal::root(ModalKind::Info(InfoModal::new(title, message))));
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
    ///
    /// # Panics
    ///
    /// Panics if [`SettingsDialog`] is open and `core.theme_manager()` is `None`.
    pub fn render(&mut self, ui: &mut egui::Ui, core: &AppCore) {
        if std::mem::take(&mut self.pending_driver_refresh) {
            self.driver_dialog.invalidate_cache();
        }

        // INVARIANT: Retained `rsplot` widgets cache their palette internally and
        // must be explicitly re-themed whenever `ThemeManager::version()` advances.
        if let Some(tm) = core.theme_manager()
            && self.last_theme_version != tm.version()
        {
            self.settings_dialog
                .sync_external_theme_change(tm.current_name());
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

        let availability = luracs_core::command_registry::AvailabilityContext {
            has_spectrum: !core.spectrum_manager().spectrum_registry.is_empty(),
            has_detector: !core.run_manager().list_devices().is_empty(),
            si_mode: self.si_mode,
        };

        // INVARIANT: Global shortcuts are suppressed whenever any modal shell or
        // settings shortcut-capture mode is active; while the Command Palette is
        // open, only its own toggle chord (if modified or a function key) is
        // allowed to close it so plain text typing reaches the search input.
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
                        chord.ctrl() || chord.alt() || is_chord_function_key(&chord)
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

        // --- Native Craft DockWorkspace workbench shell ---
        let mut inspector_actions: Vec<GuiAction> = Vec::new();
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(tokens.colors.surface.chrome))
            .show(ui, |ui| {
                self.last_central_rect = ui.available_rect_before_wrap();
                self.last_panel_rects.clear();

                let locked = self.workbench.is_locked();
                let before_rev = self.workbench.store.active_preset().dock_state.revision();
                if self.workbench.panel_specs.locked != locked {
                    self.workbench.panel_specs.edit(|s| s.locked = locked);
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

                let _ = std::mem::take(&mut self.pending_clear_dock_transient);

                let dock_out = ui
                    .add_enabled_ui(!modals.root_modal_open, |ui| {
                        let preset = self.workbench.store.active_preset_mut();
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
                        let mut area = DockArea::new(
                            WORKBENCH_DOCK_ID,
                            Bind::bound(&mut preset.dock_state),
                            &self.workbench.panel_specs,
                            &mut viewer,
                            config,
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
                if !ui.ctx().input(|i| i.pointer.any_down()) {
                    self.workbench.save_if_dirty();
                }
            });

        // --- Floating windows ---
        self.render_windows(ui, core);

        // --- Unified Connections Hub & Command Palette overlays ---
        self.render_connections_hub(ui, core);
        self.render_command_palette(ui, core);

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
        if self.close_guard.is_some()
            && !crate::gui::modals::has_modal_in_stack(&self.modal_stack, egui::ViewportId::ROOT)
        {
            if let Some(guard) = &mut self.close_guard {
                drop(guard.answer(craft_quit::CloseAnswer::Cancel));
            }
            self.close_guard = None;
        }

        // --- Window-close guard while detectors are actively acquiring ---
        if craft_quit::intercept_close(
            ui.ctx(),
            !self.acquiring_devices.is_empty() && !self.close_confirmed,
        ) && self.close_guard.is_none()
        {
            let mut active: Vec<String> = self.acquiring_devices.iter().cloned().collect();
            active.sort();
            let list = active.join(", ");
            self.close_guard = Some(craft_quit::CloseGuard::new(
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

        // --- Transient status toasts ---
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
            let s = core.settings.read_settings();
            (
                s.paths.third_party_drivers_library.clone(),
                s.connections.recent.iter().cloned().collect::<Vec<_>>(),
                s.session.last_network_ip.clone(),
            )
        };
        let handle = core.run_manager().runtime_handle().clone();
        let gps_connected = core.run_manager().has_gps();
        let connected_devices = core.run_manager().connected_device_addresses();
        let outcome = self.connections_hub.show(
            ui,
            ConnectionsHubContext {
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
        let menu_state = {
            let s = core.settings.read_settings();
            MenuBarViewState {
                track_current_location: self.map_screen.track_current_location,
                view_realtime_avg_line: self.view_realtime_avg_line,
                view_spectrogram_rois_compact: self.view_spectrogram_rois_compact,
                show_cursor_emissions: s.temp.spectrum_view_emission_lines_to_cursor,
                show_roi_labels: s.temp.spectrum_view_show_roi_labels,
                show_uncertainty_band: s.temp.spectrum_view_show_uncertainty_band,
                show_inspector: self.workbench.is_panel_open(PanelId::Inspector),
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
                active_norm_roi,
                norm_roi_options,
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
                .and_then(|buf| buf.iter().rev().copied().find(|v| v.is_finite()))
        });
        let dose_rate_usv_h = primary_active.and_then(|name| {
            self.real_time_values_tab
                .dr_buffers
                .get(name)
                .and_then(|buf| buf.iter().rev().copied().find(|v| v.is_finite()))
        });
        let telemetry = RibbonTelemetry {
            acquiring: !self.acquiring_devices.is_empty(),
            gps_connected: core.run_manager().has_gps() || self.map_screen.gps_connected(),
            latest_gps: self.map_screen.latest_gps().cloned(),
            connected_devices,
            device_states,
            cps,
            dose_rate_usv_h,
        };

        let active_id = self.workbench.store.active_preset_id().to_owned();
        let active_locked = self.workbench.is_locked();
        self.ribbon_state.command_palette_open = self.command_palette.is_open();
        let platform = craft_keymap::egui::platform(ui.ctx());
        self.ribbon_state.palette_shortcut_label = self
            .keymap
            .effective_label("options.command_palette.open", platform.is_mac());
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

    fn select_workspace_preset(&mut self, _ctx: &egui::Context, id: &str) {
        if !self.workbench.is_locked() && self.workbench.select_preset(id) {
            self.si_mode = self.workbench.store.active_preset_id() == "si_mode";
        }
    }

    /// Toggles locked SI Mode (`si_mode` preset with `Measure` only) and restores the previous preset when disabled.
    pub fn set_si_mode(&mut self, enabled: bool) {
        self.si_mode = enabled;
        self.pending_clear_dock_transient = true;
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
                if !already_selected && let Some(spectrum) = self.resolve_roi_spectrum(core, &tag) {
                    self.workbench.selection = SelectionContext::Roi {
                        spectrum,
                        roi_tag: tag,
                    };
                }
            } else if matches!(self.workbench.selection, SelectionContext::Roi { .. }) {
                self.workbench.selection = self.default_spectrum_selection(core);
            }
        }

        let tabbed = core.settings.read_settings().plotting.tabbed_spectrum_view;
        if tabbed != self.last_tabbed_spectrum_view {
            self.last_tabbed_spectrum_view = tabbed;
            if matches!(
                self.workbench.selection,
                SelectionContext::Spectrum(_) | SelectionContext::CombinedSpectra
            ) {
                self.workbench.selection = self.default_spectrum_selection(core);
            }
        }

        let focused = self.workbench.focused_tab();
        if focused != self.last_focused_panel {
            self.last_focused_panel = focused;
            match focused {
                Some(PanelId::Spectrum) => {
                    if !matches!(self.workbench.selection, SelectionContext::Roi { .. }) {
                        let next = self.default_spectrum_selection(core);
                        if next != SelectionContext::None {
                            self.workbench.selection = next;
                        }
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
            if tabbed
                && (matches!(self.workbench.selection, SelectionContext::Spectrum(_))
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
