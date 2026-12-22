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
    SerialGpsWindow, SettingsDialog, SnipWindow, SpectrogramCommand, SpectrogramRoisTab,
    SpectrogramScreen, SpectrumEditWindow, SpectrumInfoTab, SpectrumRoisTab, SpectrumScreen,
    SystemLogTab, UsbWindow, build_pick_file_dialog, build_pick_files_dialog,
    render_modals_in_stack,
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
use luracs_core::settings::{SharedSettings, SharedSettingsExt as _};
use luracs_core::spectrogram::WrappedSpectrogramData;
use luracs_core::theme::{ColorScheme, ThemeManager};
use luracs_core::{
    AppCommand, AppCore, AppEvent, Frontend, ImportFilter, IoManager, IoManagerEvent,
    RoiManagerEvent, RunManager, RunManagerEvent, SpectrogramManager, SpectrogramManagerEvent,
    SpectrumManager, SpectrumManagerEvent, resolve_connection_command,
};

#[cfg(test)]
pub(crate) use commands::is_command_id_handled;
pub use luracs_egui_kit::install_craft_runtime;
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

pub(crate) struct CloseGuardState {
    pub(crate) confirmed: bool,
    pub(crate) guard: Option<craft_quit::CloseGuard<String>>,
}

struct AppBuildArgs<'ctx> {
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

struct SelectionSyncState {
    focused_panel: Option<PanelId>,
    selected_roi: Option<String>,
    selected_spectrogram: Option<String>,
    spectrum_tab: Option<String>,
    tabbed_spectrum_view: bool,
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
        let core = AppCore::new(
            args.settings,
            args.run_manager,
            args.spectrum_manager,
            args.roi_manager,
            args.spectrogram_manager,
            args.io_manager,
            Some(theme_manager),
            args.log_buffer,
        );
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
        Self::build(AppBuildArgs {
            render_state: None,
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
    fn active_spectrogram_name(&self, core: &AppCore) -> Option<String> {
        let sg = core.spectrogram_manager();
        if let Some(name) = &self.spectrogram_screen.selected_spectrogram
            && (sg.spectrogram_registry.contains(name) || self.spectrogram_data.contains_key(name))
        {
            return Some(name.clone());
        }
        let mut names: Vec<&String> = sg.spectrogram_registry.iter().collect();
        names.sort();
        names.first().copied().cloned()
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
        names.first().copied().cloned()
    }

    fn apply_core_events(&mut self, core: &AppCore, frame_events: &[AppEvent]) {
        for ev in frame_events {
            if let AppEvent::Spectrum(spec_ev) = ev {
                self.apply_spectrum_event(core, spec_ev);
            } else if let AppEvent::Roi(RoiManagerEvent::Created { tag }) = ev {
                self.spectrum_screen.on_roi_created(
                    tag,
                    core.spectrum_manager(),
                    core.roi_manager(),
                );
            } else if let AppEvent::Spectrogram(sp_ev) = ev {
                self.apply_spectrogram_event(sp_ev.as_ref());
            } else if let AppEvent::Run(run_ev) = ev {
                self.apply_run_event(core, run_ev);
            } else if let AppEvent::Io(IoManagerEvent::Error { title, message }) = ev {
                self.push_info_modal(title, message);
            } else if let AppEvent::Io(IoManagerEvent::StatusMessage(msg)) = ev {
                self.toast_with_tone(infer_status_toast_tone(msg), msg.clone());
            }
        }
    }

    fn apply_device_state_update(&mut self, name: &str, state: DeviceState) {
        self.devices_tab.on_state_updated(name, state);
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
            DeviceState::Uninitialized
            | DeviceState::Connecting
            | DeviceState::Connected
            | DeviceState::Stopping
            | DeviceState::Stopped => {}
        }
    }

    fn apply_run_event(&mut self, core: &AppCore, run_ev: &RunManagerEvent) {
        if let RunManagerEvent::GpsError { title, message } = run_ev {
            self.push_info_modal(title, message);
        } else if let RunManagerEvent::GpsConnection(connected) = run_ev {
            self.map_screen.on_gps_connection(*connected);
        } else if let RunManagerEvent::GpsUpdated(data)
        | RunManagerEvent::DeviceGpsUpdated { data, .. } = run_ev
        {
            let max_rate = core.settings.read_settings().gps.move_to_current_max_rate_s;
            self.map_screen.on_gps_updated(data, max_rate);
        } else if let RunManagerEvent::DeviceWrapped { name } = run_ev {
            self.devices_tab.on_device_wrapped(name);
        } else if let RunManagerEvent::DeviceStateUpdated { name, state } = run_ev {
            self.apply_device_state_update(name, *state);
        } else if let RunManagerEvent::DeviceError { name, error } = run_ev {
            self.toast_with_tone(ToastTone::Error, format!("{name}: {error}"));
        } else if let RunManagerEvent::DeviceConnected { name } = run_ev {
            self.real_time_values_tab.device_connected(name);
            self.measure_screen.on_device_connected(name);
            self.devices_tab.on_device_connected(name);
        } else if let RunManagerEvent::DeviceRemoved { name } = run_ev {
            self.acquiring_devices.remove(name);
            self.real_time_values_tab.device_removed(name);
            self.measure_screen.on_device_removed(name);
            self.devices_tab.on_device_removed(name);
        } else if let RunManagerEvent::StatusUpdated { name, data } = run_ev {
            self.measure_screen.on_status_updated(name, data);
            self.devices_tab.on_status_updated(name, data);
        } else if let RunManagerEvent::RealTimeUpdated { name, data } = run_ev {
            self.measure_screen.on_realtime_updated(name, data);
        } else if let RunManagerEvent::SpectrumUpdated { name, data } = run_ev {
            let delay = core
                .settings
                .read_settings()
                .scanning
                .spectrum_update_delay_s;
            if let Some((title, message)) =
                self.measure_screen
                    .on_spectrum_updated(name, data, core.spectrum_manager(), delay)
            {
                self.push_info_modal(title, message);
            }
        } else if let RunManagerEvent::RealTimeBuffersUpdated { name, cps, dr } = run_ev {
            self.real_time_values_tab
                .update_buffers(name, cps.clone(), dr.clone());
        }
    }

    fn apply_spectrogram_event(&mut self, sp_ev: &SpectrogramManagerEvent) {
        if let SpectrogramManagerEvent::Started { name } = sp_ev {
            self.spectrogram_screen.selected_spectrogram = Some(name.clone());
            self.map_screen.on_spectrogram_added(name);
            if matches!(self.workbench.selection, SelectionContext::None) {
                self.workbench.selection = SelectionContext::Spectrogram(name.clone());
            }
        } else if let SpectrogramManagerEvent::Closed { name } = sp_ev {
            self.map_screen.on_spectrogram_closed(name);
            self.spectrogram_roi_tab.on_spectrogram_closed(name);
        } else if let SpectrogramManagerEvent::RoiAdded { roi } = sp_ev {
            self.map_screen.on_roi_added(roi);
        } else if let SpectrogramManagerEvent::RoiUpdated { roi } = sp_ev {
            self.map_screen.on_roi_updated(roi);
        } else if let SpectrogramManagerEvent::RoiRemoved { roi } = sp_ev {
            self.map_screen.on_roi_removed(&roi.tag);
            self.spectrogram_roi_tab.on_roi_removed(&roi.tag);
        } else if let SpectrogramManagerEvent::RoiCountsUpdated {
            logger_name,
            counts,
        } = sp_ev
        {
            self.spectrogram_roi_tab
                .on_counts_updated(logger_name, counts);
        } else if let SpectrogramManagerEvent::MapBufferUpdated {
            logger_name,
            buffer,
        } = sp_ev
        {
            self.map_screen.on_map_buffer_updated(logger_name, buffer);
        } else if let SpectrogramManagerEvent::DataUpdated { name, data } = sp_ev {
            self.spectrogram_data.insert(name.clone(), Arc::clone(data));
        }
    }

    fn apply_spectrum_event(&mut self, core: &AppCore, spec_ev: &SpectrumManagerEvent) {
        if let SpectrumManagerEvent::SpectrumCreated(name) = spec_ev {
            if matches!(
                self.workbench.selection,
                SelectionContext::None
                    | SelectionContext::Spectrum(_)
                    | SelectionContext::CombinedSpectra
            ) {
                let tabbed = core.settings.read_settings().plotting.tabbed_spectrum_view;
                if !tabbed && core.spectrum_manager().spectrum_registry.len() > 1 {
                    self.workbench.selection = SelectionContext::CombinedSpectra;
                } else {
                    self.workbench.selection = SelectionContext::Spectrum(name.clone());
                }
            }
        } else if let SpectrumManagerEvent::SpectrumRemoved(name) = spec_ev {
            if matches!(&self.workbench.selection, SelectionContext::CombinedSpectra)
                || matches!(
                    &self.workbench.selection,
                    SelectionContext::Spectrum(sel) if sel == name
                )
            {
                self.workbench.selection = self.default_spectrum_selection(core);
            }
        } else if let SpectrumManagerEvent::SpectrumRenamed { old_name, new_name } = spec_ev {
            match &mut self.workbench.selection {
                SelectionContext::Spectrum(sel) if sel == old_name => {
                    sel.clone_from(new_name);
                }
                SelectionContext::Roi { spectrum, .. } if spectrum == old_name => {
                    spectrum.clone_from(new_name);
                }
                SelectionContext::None
                | SelectionContext::Spectrum(_)
                | SelectionContext::CombinedSpectra
                | SelectionContext::Roi { .. }
                | SelectionContext::Spectrogram(_)
                | SelectionContext::Map
                | SelectionContext::Detector(_) => {}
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

    fn poll_background_panels(&mut self, ctx: &egui::Context, core: &AppCore) {
        self.deconvolution_window
            .poll_worker(ctx, core.spectrum_manager());
        self.reconcile_inactive_deconvolution_modal();
        self.data_library.poll_export();
        self.efficiency_window
            .poll_json_dialogs(core.spectrum_manager());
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
            .and_then(|roi| roi.owner_spectrum.as_deref())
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
            .find(|name| {
                sm.spectrum_registry
                    .get(**name)
                    .is_some_and(|spec| spec.rois.contains_key(tag))
            })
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

    fn sync_panel_focus_selection(&mut self, core: &AppCore, tabbed: bool) {
        if tabbed != self.selection_sync.tabbed_spectrum_view {
            self.selection_sync.tabbed_spectrum_view = tabbed;
            if matches!(
                self.workbench.selection,
                SelectionContext::Spectrum(_) | SelectionContext::CombinedSpectra
            ) {
                self.workbench.selection = self.default_spectrum_selection(core);
            }
        }

        let focused = self.workbench.focused_tab();
        if focused != self.selection_sync.focused_panel {
            self.selection_sync.focused_panel = focused;
            if focused == Some(PanelId::Spectrum)
                && !matches!(self.workbench.selection, SelectionContext::Roi { .. })
            {
                let next = self.default_spectrum_selection(core);
                if next != SelectionContext::None {
                    self.workbench.selection = next;
                }
            } else if focused == Some(PanelId::Spectrogram)
                && let Some(name) = self.active_spectrogram_name(core)
            {
                self.workbench.selection = SelectionContext::Spectrogram(name);
            } else if focused == Some(PanelId::Map) {
                self.workbench.selection = SelectionContext::Map;
            }
        }

        if self.spectrum_screen.current_tab != self.selection_sync.spectrum_tab {
            self.selection_sync.spectrum_tab = self.spectrum_screen.current_tab.clone();
            if tabbed
                && (matches!(self.workbench.selection, SelectionContext::Spectrum(_))
                    || (focused == Some(PanelId::Spectrum)
                        && !matches!(self.workbench.selection, SelectionContext::Roi { .. })))
                && let Some(name) = &self.spectrum_screen.current_tab
            {
                self.workbench.selection = SelectionContext::Spectrum(name.clone());
            }
        }

        if self.spectrogram_screen.selected_spectrogram != self.selection_sync.selected_spectrogram
        {
            self.selection_sync.selected_spectrogram =
                self.spectrogram_screen.selected_spectrogram.clone();
            if (focused == Some(PanelId::Spectrogram)
                || matches!(self.workbench.selection, SelectionContext::Spectrogram(_)))
                && let Some(name) = &self.spectrogram_screen.selected_spectrogram
            {
                self.workbench.selection = SelectionContext::Spectrogram(name.clone());
            }
        }
    }

    fn sync_roi_selection(&mut self, core: &AppCore) {
        let current_roi = core
            .roi_manager()
            .selected_roi()
            .filter(|tag| core.roi_manager().get_roi(tag).is_some())
            .map(str::to_owned);
        let roi_deleted = self
            .selection_sync
            .selected_roi
            .as_deref()
            .is_some_and(|tag| core.roi_manager().get_roi(tag).is_none());

        if current_roi != self.selection_sync.selected_roi || roi_deleted {
            self.selection_sync.selected_roi.clone_from(&current_roi);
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
    }

    fn sync_selection_context(&mut self, core: &AppCore) {
        self.sync_roi_selection(core);
        let tabbed = core.settings.read_settings().plotting.tabbed_spectrum_view;
        self.sync_panel_focus_selection(core, tabbed);
        let active_detector = match &self.workbench.selection {
            SelectionContext::Detector(name) => Some(name.as_str()),
            SelectionContext::None
            | SelectionContext::Spectrum(_)
            | SelectionContext::CombinedSpectra
            | SelectionContext::Roi { .. }
            | SelectionContext::Spectrogram(_)
            | SelectionContext::Map => None,
        };
        self.devices_tab.set_selected_device(active_detector);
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
