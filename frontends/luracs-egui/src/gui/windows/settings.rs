//! Two-pane Craft Settings dialog with a left navigation sidebar (Application
//! categories — Theme, Shortcuts, Plotting, Importing, Scanning, GPS & map,
//! Optimizer, Real-time values, Spectrogram, Logging, Layouts — plus connected
//! Detectors).
//!
//! Changes are staged in a [`SettingsDraft`] and committed on Apply via
//! [`Settings::update`](luracs_core::settings::Settings::update), which emits
//! `SettingChanged` events, and [`AppCommand::SetTheme`](luracs_core::AppCommand::SetTheme)
//! when the active theme name changes. All 5 appearance controls (Theme,
//! Surface Style, Craft Tone, UI Density, and Font Size) live-preview through
//! [`crate::theme_egui::apply_appearance`] and revert cleanly on Cancel/Discard.
//!
//! Fields whose new value only takes effect on next launch
//! (`logging.buffer_length` today) trigger a restart-required modal on Apply.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use eframe::egui;

use crate::gui::chrome::{ViewportShell, WindowPolicy};
use crate::gui::events::SettingsSideEffects;
use crate::gui::layout::{ScrollMode, SizeSpec, Split, UiMetrics};
use crate::gui::widgets::form_grid::form_grid;
use crate::gui::workbench::LayoutStore;
use crate::gui::{ConfirmAction, ConfirmModal, InfoModal, Modal, ModalKind, PendingFileSlot};
use luracs_core::RunManager;
use luracs_core::settings::{Category, Settings, SharedSettings, SharedSettingsExt};
use luracs_core::theme::{ColorScheme, ThemeManager};

use super::detector_settings::{DeviceSettingsDraft, render_detector_settings_pane};

// ===========================================================================
// Draw-mode helper
// ===========================================================================
//
// The Python dialog used three radio buttons that map to two bools. Keep
// the three-button UX, represent it as a discrete enum in the draft.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum DrawMode {
    Pen,
    Brush,
    #[default]
    Both,
}

impl DrawMode {
    const fn from_flags(pen: bool, brush: bool) -> Self {
        match (pen, brush) {
            (true, false) => Self::Pen,
            (false, true) => Self::Brush,
            _ => Self::Both, // covers (true, true) and the defensive (false, false)
        }
    }

    const fn to_flags(self) -> (bool, bool) {
        match self {
            Self::Pen => (true, false),
            Self::Brush => (false, true),
            Self::Both => (true, true),
        }
    }
}

// ===========================================================================
// ColourScheme presentation
// ===========================================================================
//
// The exact variant names come from `luracs_core::theme::ColorScheme`. Assumed here
// to match the Python `ColorSchemes` values: LibreOffice / Matplotlib /
// Catppuccin. Adjust if your enum differs.
const fn color_scheme_choices() -> [(ColorScheme, &'static str); 3] {
    [
        (ColorScheme::LibreOffice, "LibreOffice"),
        (ColorScheme::Mpl, "Matplotlib"),
        (ColorScheme::Catppuccin, "Catppuccin"),
    ]
}

// ===========================================================================
// Draft
// ===========================================================================

/// Staged copy of every editable setting. Kept in lockstep with
/// [`luracs_core::settings::Settings`] by [`SettingsDraft::from_settings`].
#[derive(Debug, Clone, PartialEq, Default)]
struct SettingsDraft {
    // Theme
    theme_name: String,
    appearance: crate::theme_egui::CraftAppearance,
    color_rotator_scheme: ColorScheme,
    font_size: u32,

    // Shortcuts
    keybindings: BTreeMap<String, String>,

    // Plotting
    draw_mode: DrawMode,
    energy_max: f64,
    tabbed_spectrum_view: bool,

    // Importing
    load_rois: bool,
    load_instrument: bool,
    load_calibration: bool,

    // Scanning
    update_loop_delay_s: f64,
    spectrum_update_delay_s: f64,
    ui_scan_length: u32,
    headless_scan_length: u32,

    // GPS
    gps_sample_frequency: f64,
    gps_point_alpha: u8,
    gps_move_to_current_max_rate_s: f64,
    gps_save_extra_gps_data: bool,
    gps_save_extra_measurement_time_data: bool,

    // Optimizer
    optimizer_max_iter: usize,
    optimizer_tolerance: f64,
    optimizer_use_chi2_weight: bool,

    // Real-time
    real_time_values_buffer_length: usize,

    // Spectrogram
    spectrogram_history_length: usize,
    spectrogram_roi_display_duration_s: f64,

    // Logging
    logging_verbose_calculations: bool,
    logging_buffer_length: usize,
    logging_catch_exceptions: bool,
    logging_write_to_file: bool,
    logging_write_to_console: bool,
}

impl SettingsDraft {
    /// Create a new `SettingsDraft` from a `Settings` instance.
    fn from_settings(s: &Settings) -> Self {
        Self {
            theme_name: s.theme.name.clone(),
            appearance: crate::theme_egui::CraftAppearance::from_theme_settings(&s.theme),
            color_rotator_scheme: s.theme.color_rotator_scheme,
            font_size: s.theme.font_size,
            keybindings: luracs_core::Keymap::from_overrides(&s.keybindings)
                .overrides()
                .clone(),

            draw_mode: DrawMode::from_flags(s.plotting.pen, s.plotting.brush),
            energy_max: s.plotting.energy_max,
            tabbed_spectrum_view: s.plotting.tabbed_spectrum_view,

            load_rois: s.importing.load_rois,
            load_instrument: s.importing.load_instrument,
            load_calibration: s.importing.load_calibration,

            update_loop_delay_s: s.scanning.update_loop_delay_s,
            spectrum_update_delay_s: s.scanning.spectrum_update_delay_s,
            ui_scan_length: s.scanning.ui_scan_length,
            headless_scan_length: s.scanning.headless_scan_length,

            gps_sample_frequency: s.gps.sample_frequency,
            gps_point_alpha: s.gps.point_alpha,
            gps_move_to_current_max_rate_s: s.gps.move_to_current_max_rate_s,
            gps_save_extra_gps_data: s.gps.save_extra_gps_data,
            gps_save_extra_measurement_time_data: s.gps.save_extra_measurement_time_data,

            optimizer_max_iter: s.optimizer.max_iter,
            optimizer_tolerance: s.optimizer.tolerance,
            optimizer_use_chi2_weight: s.optimizer.use_chi2_weight,

            real_time_values_buffer_length: s.real_time.values_buffer_length,

            spectrogram_history_length: s.spectrogram.history_length,
            spectrogram_roi_display_duration_s: s.spectrogram.roi_display_duration_s,

            logging_verbose_calculations: s.logging.verbose_calculations,
            logging_buffer_length: s.logging.buffer_length,
            logging_catch_exceptions: s.logging.catch_exceptions,
            logging_write_to_file: s.logging.write_to_file,
            logging_write_to_console: s.logging.write_to_console,
        }
    }
}

// ===========================================================================
// Dialog
// ===========================================================================

pub const VIEWPORT_ID: &str = "settings_window";

/// Application-level settings categories in the left navigation sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppSettingsSection {
    Theme,
    Shortcuts,
    Plotting,
    Importing,
    Scanning,
    Gps,
    Optimizer,
    RealTime,
    Spectrogram,
    Logging,
    Layouts,
}

impl AppSettingsSection {
    const ALL: [Self; 11] = [
        Self::Theme,
        Self::Shortcuts,
        Self::Plotting,
        Self::Importing,
        Self::Scanning,
        Self::Gps,
        Self::Optimizer,
        Self::RealTime,
        Self::Spectrogram,
        Self::Logging,
        Self::Layouts,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::Theme => "Theme",
            Self::Shortcuts => "Shortcuts",
            Self::Plotting => "Plotting",
            Self::Importing => "Importing",
            Self::Scanning => "Scanning",
            Self::Gps => "GPS & map",
            Self::Optimizer => "Optimizer",
            Self::RealTime => "Real-time values",
            Self::Spectrogram => "Spectrogram",
            Self::Logging => "Logging",
            Self::Layouts => "Layouts",
        }
    }
}

enum LayoutFileResult {
    Export(Option<PathBuf>),
    Import(Option<PathBuf>),
}

/// Active item in the two-pane Settings window sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsNavSelection {
    App(AppSettingsSection),
    Detector(String),
}

pub struct SettingsDialog {
    /// Whether the window should be shown. The window's X button and the
    /// Cancel button both flip this to `false`; the `open_with` constructor
    /// flips it back to `true` after refreshing the draft.
    pub open: bool,
    draft: SettingsDraft,
    committed_theme_name: String,
    committed_appearance: crate::theme_egui::CraftAppearance,
    committed_font_size: u32,
    live_preview_dirty: bool,
    shortcut_filter: String,
    capturing_command: Option<&'static str>,
    selected_nav: SettingsNavSelection,
    device_drafts: HashMap<String, DeviceSettingsDraft>,
    layout_file_slot: PendingFileSlot<LayoutFileResult>,
    pub gui_actions: crate::gui::GuiActionQueue,
    #[cfg(test)]
    last_sidebar_rect: egui::Rect,
    #[cfg(test)]
    last_content_rect: egui::Rect,
}

impl SettingsDialog {
    pub const VIEWPORT_ID: &'static str = VIEWPORT_ID;

    pub fn new() -> Self {
        // Populate with defaults so `render` is well-defined before the
        // first `open_with` call. The draft is re-synced on every open.
        Self {
            open: false,
            draft: SettingsDraft::default(),
            committed_theme_name: luracs_core::theme::names::DEFAULT.to_owned(),
            committed_appearance: crate::theme_egui::CraftAppearance::default(),
            committed_font_size: luracs_core::settings::Theme::default().font_size,
            live_preview_dirty: false,
            shortcut_filter: String::new(),
            capturing_command: None,
            selected_nav: SettingsNavSelection::App(AppSettingsSection::Theme),
            device_drafts: HashMap::new(),
            layout_file_slot: PendingFileSlot::new(),
            gui_actions: crate::gui::GuiActionQueue::new(),
            #[cfg(test)]
            last_sidebar_rect: egui::Rect::NOTHING,
            #[cfg(test)]
            last_content_rect: egui::Rect::NOTHING,
        }
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn new_with(settings: &Settings) -> Self {
        let draft = SettingsDraft::from_settings(settings);
        Self {
            open: false,
            committed_theme_name: draft.theme_name.clone(),
            committed_appearance: draft.appearance,
            committed_font_size: draft.font_size,
            draft,
            live_preview_dirty: false,
            shortcut_filter: String::new(),
            capturing_command: None,
            selected_nav: SettingsNavSelection::App(AppSettingsSection::Theme),
            device_drafts: HashMap::new(),
            layout_file_slot: PendingFileSlot::new(),
            gui_actions: crate::gui::GuiActionQueue::new(),
            #[cfg(test)]
            last_sidebar_rect: egui::Rect::NOTHING,
            #[cfg(test)]
            last_content_rect: egui::Rect::NOTHING,
        }
    }

    /// Open the dialog, refreshing the draft from the current settings.
    /// Call this from a menu-item handler.
    pub fn open_with(&mut self, settings: &Settings) {
        self.draft = SettingsDraft::from_settings(settings);
        self.committed_theme_name = self.draft.theme_name.clone();
        self.committed_appearance = self.draft.appearance;
        self.committed_font_size = self.draft.font_size;
        self.live_preview_dirty = false;
        self.capturing_command = None;
        self.open = true;
    }

    /// Open the dialog directly to a connected detector's subcategory.
    pub fn open_for_device(&mut self, settings: &Settings, device_name: String) {
        if !self.open {
            self.draft = SettingsDraft::from_settings(settings);
            self.committed_theme_name = self.draft.theme_name.clone();
            self.committed_appearance = self.draft.appearance;
            self.committed_font_size = self.draft.font_size;
            self.live_preview_dirty = false;
            self.capturing_command = None;
        }
        self.selected_nav = SettingsNavSelection::Detector(device_name);
        self.open = true;
    }

    /// Returns `true` while the Shortcuts pane is actively capturing a keypress.
    #[must_use]
    pub const fn is_capturing_shortcut(&self) -> bool {
        self.open && self.capturing_command.is_some()
    }

    fn is_dirty(&self, s: &Settings) -> bool {
        self.draft != SettingsDraft::from_settings(s)
    }

    // -----------------------------------------------------------------------
    // Render
    // -----------------------------------------------------------------------

    /// Render the window. No-ops when `open` is `false`.
    pub fn render(
        &mut self,
        ui: &egui::Ui,
        settings: &SharedSettings,
        theme_manager: &ThemeManager,
        run_manager: &RunManager,
        modal_stack: &mut Vec<Modal>,
    ) {
        let mut effects = SettingsSideEffects::default();
        self.poll_layout_file_dialog();
        if !self.open {
            return;
        }

        let layouts_path = {
            let s = settings.read_settings();
            LayoutStore::layouts_path_from_persistence(&s.paths.persistence_file)
        };

        let viewport_id = egui::ViewportId::from_hash_of(VIEWPORT_ID);

        let dirty = self.is_dirty(&settings.read_settings());
        let modal_open = crate::gui::modals::has_modal_in_stack(modal_stack, viewport_id);
        let cancel_label = if dirty { "Cancel" } else { "Close" };

        let mut apply_clicked = false;
        let mut cancel_clicked = false;
        let mut close_from_modal = false;

        let outcome = ViewportShell::new(
            VIEWPORT_ID,
            "Settings",
            WindowPolicy::Resizable {
                default: [720.0, 560.0],
                min: [600.0, 460.0],
            },
        )
        .dirty(dirty)
        .modal_open(modal_open)
        .show(
            ui,
            |ui| {
                if dirty && ui.input(|i| i.viewport().close_requested()) {
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::CancelClose);
                }

                self.render_two_pane_content(
                    ui,
                    theme_manager.registry(),
                    run_manager,
                    &layouts_path,
                    modal_open,
                );

                if matches!(
                    crate::gui::modals::render_modals_in_stack(ui, modal_stack, viewport_id),
                    Some(ConfirmAction::DiscardSettingsChanges)
                ) {
                    close_from_modal = true;
                }
            },
            |_| {},
            |ui| {
                ui.add_enabled_ui(!modal_open, |ui| {
                    if ui.button(cancel_label).clicked() {
                        cancel_clicked = true;
                    }
                    if ui.add_enabled(dirty, egui::Button::new("Apply")).clicked() {
                        apply_clicked = true;
                    }
                });
            },
        );

        if apply_clicked {
            effects = self.apply(ui, settings, theme_manager.registry(), modal_stack);
        }
        if !modal_open
            && (cancel_clicked || outcome.close_requested)
            && self.request_cancel(settings, modal_stack)
        {
            self.discard_and_close(ui.ctx(), theme_manager.registry());
        }
        if close_from_modal {
            self.discard_and_close(ui.ctx(), theme_manager.registry());
        }
        if effects.color_scheme.is_some()
            || effects.spectrogram_history_len.is_some()
            || effects.keybindings.is_some()
        {
            self.gui_actions
                .push(crate::gui::GuiAction::SettingsApplied(effects));
        }
    }

    /// Returns `true` when the Settings dialog is open and has an active
    /// unapplied appearance live preview.
    #[must_use]
    pub const fn has_live_preview(&self) -> bool {
        self.open && self.live_preview_dirty
    }

    /// Keep `committed_theme_name` in sync when an external theme change occurs
    /// so canceling an active live preview reverts to the latest active theme.
    pub fn sync_external_theme_change(&mut self, theme_name: &str) {
        self.committed_theme_name = theme_name.to_owned();
    }

    /// Revert any active live preview, clear shortcut capture, and close the dialog.
    pub(crate) fn discard_and_close(
        &mut self,
        ctx: &egui::Context,
        registry: &luracs_core::theme::ThemeRegistry,
    ) {
        self.revert_live_preview(ctx, registry);
        self.capturing_command = None;
        self.open = false;
    }

    pub(crate) fn revert_live_preview(
        &mut self,
        ctx: &egui::Context,
        registry: &luracs_core::theme::ThemeRegistry,
    ) {
        if self.live_preview_dirty {
            if let Some(theme_def) = registry
                .get(&self.committed_theme_name)
                .or_else(|| registry.iter().next())
            {
                crate::theme_egui::apply_appearance(
                    ctx,
                    theme_def,
                    self.committed_appearance,
                    self.committed_font_size as f32,
                );
            }
            self.live_preview_dirty = false;
        }
    }

    pub fn poll_layout_file_dialog(&mut self) {
        let Some(result) = self.layout_file_slot.take_ready() else {
            return;
        };
        match result {
            LayoutFileResult::Export(Some(path)) => {
                self.gui_actions
                    .push(crate::gui::GuiAction::ExportLayouts(path));
            }
            LayoutFileResult::Import(Some(path)) => {
                self.gui_actions
                    .push(crate::gui::GuiAction::ImportLayouts(path));
            }
            LayoutFileResult::Export(None) | LayoutFileResult::Import(None) => {}
        }
    }

    fn render_two_pane_content(
        &mut self,
        ui: &mut egui::Ui,
        registry: &luracs_core::theme::ThemeRegistry,
        run_manager: &RunManager,
        layouts_path: &Path,
        modal_open: bool,
    ) {
        let mut connected = run_manager.list_devices();
        connected.sort();

        // Prune drafts for disconnected devices and fall back cleanly if the selected
        // detector disconnected while the dialog was open.
        self.device_drafts
            .retain(|name, _| connected.iter().any(|c| c == name));
        if let SettingsNavSelection::Detector(ref active_dev) = self.selected_nav
            && !connected.iter().any(|c| c == active_dev)
        {
            self.selected_nav = SettingsNavSelection::App(AppSettingsSection::Theme);
        }

        let metrics = UiMetrics::from_ui(ui);
        let tokens = luracs_ui_theme::tokens_from_ctx(ui.ctx());
        let sidebar_w = metrics.clamp_em(13.0, 150.0, 220.0);
        let active_nav = self.selected_nav.clone();
        let mut next_nav: Option<SettingsNavSelection> = None;
        #[cfg(test)]
        let mut sidebar_rect = egui::Rect::NOTHING;
        #[cfg(test)]
        let mut content_rect = egui::Rect::NOTHING;

        ui.add_enabled_ui(!modal_open, |ui| {
            Split::horizontal("settings_two_pane")
                .resizable(true)
                .pane(SizeSpec::Fixed(sidebar_w), ScrollMode::Vertical, |ui| {
                    let pane_rect = ui.max_rect();
                    #[cfg(test)]
                    {
                        sidebar_rect = pane_rect;
                    }
                    ui.painter()
                        .rect_filled(pane_rect, egui::CornerRadius::ZERO, tokens.colors.surface.chrome);
                    ui.painter().line_segment(
                        [
                            egui::pos2(pane_rect.right(), pane_rect.top()),
                            egui::pos2(pane_rect.right(), pane_rect.bottom()),
                        ],
                        egui::Stroke::new(tokens.shape.stroke_width, tokens.colors.line.divider),
                    );
                    egui::Frame::NONE
                        .inner_margin(egui::Margin::same(tokens.size.pad_sm as i8))
                        .show(ui, |ui| {
                            ui.label(
                                egui::RichText::new("APPLICATION")
                                    .size(tokens.typography.small.max(10.5))
                                    .strong()
                                    .color(tokens.colors.text.muted),
                            );
                            ui.add_space(4.0);
                            for sec in AppSettingsSection::ALL {
                                let is_sel = active_nav == SettingsNavSelection::App(sec);
                                if settings_nav_item(ui, is_sel, sec.label()).clicked() {
                                    next_nav = Some(SettingsNavSelection::App(sec));
                                }
                            }

                            ui.add_space(8.0);
                            luracs_ui_kit::Divider::horizontal().show(ui);
                            ui.add_space(6.0);
                            ui.label(
                                egui::RichText::new("CONNECTED DETECTORS")
                                    .size(tokens.typography.small.max(10.5))
                                    .strong()
                                    .color(tokens.colors.text.muted),
                            );
                            ui.add_space(4.0);
                            if connected.is_empty() {
                                ui.label(
                                    egui::RichText::new("None connected")
                                        .color(tokens.colors.text.muted),
                                );
                            } else {
                                for name in &connected {
                                    let is_sel = matches!(
                                        &active_nav,
                                        SettingsNavSelection::Detector(sel) if sel == name
                                    );
                                    let model_suffix = run_manager
                                        .get_device(name)
                                        .map_or_else(String::new, |d| format!(" ({})", d.model));
                                    let label = format!("{name}{model_suffix}");
                                    if settings_nav_item(ui, is_sel, &label).clicked() {
                                        next_nav =
                                            Some(SettingsNavSelection::Detector(name.clone()));
                                    }
                                }
                            }
                        });
                })
                .pane(
                    SizeSpec::Fill { min: 240.0 },
                    ScrollMode::Vertical,
                    |ui| {
                        #[cfg(test)]
                        {
                            content_rect = ui.max_rect();
                        }
                        match &active_nav {
                            SettingsNavSelection::App(sec) => {
                                self.render_single_app_section(*sec, registry, layouts_path, ui);
                            }
                            SettingsNavSelection::Detector(name) => {
                                if let Some(dev) = run_manager.get_device(name) {
                                    ui.label(
                                        egui::RichText::new(
                                            "Detector settings commit live to the device.",
                                        )
                                        .small()
                                        .color(tokens.colors.text.muted),
                                    );
                                    ui.add_space(metrics.gap.y);
                                    let draft =
                                        self.device_drafts.entry(name.clone()).or_default();
                                    render_detector_settings_pane(
                                        ui,
                                        &dev,
                                        draft,
                                        run_manager,
                                        &mut self.gui_actions,
                                    );
                                } else {
                                    ui.label(
                                        egui::RichText::new("Detector disconnected.")
                                            .color(tokens.colors.text.muted),
                                    );
                                }
                            }
                        }
                    },
                )
                .show(ui);
        });

        #[cfg(test)]
        {
            self.last_sidebar_rect = sidebar_rect;
            self.last_content_rect = content_rect;
        }

        if let Some(nav) = next_nav {
            if nav != self.selected_nav {
                self.capturing_command = None;
            }
            self.selected_nav = nav;
        }
    }

    fn render_single_app_section(
        &mut self,
        sec: AppSettingsSection,
        registry: &luracs_core::theme::ThemeRegistry,
        layouts_path: &Path,
        ui: &mut egui::Ui,
    ) {
        section(ui, sec.label(), |ui| match sec {
            AppSettingsSection::Theme => self.render_theme_with_registry(registry, ui),
            AppSettingsSection::Shortcuts => self.render_shortcuts(ui),
            AppSettingsSection::Plotting => self.render_plotting(ui),
            AppSettingsSection::Importing => self.render_importing(ui),
            AppSettingsSection::Scanning => self.render_scanning(ui),
            AppSettingsSection::Gps => self.render_gps(ui),
            AppSettingsSection::Optimizer => self.render_optimizer(ui),
            AppSettingsSection::RealTime => self.render_real_time(ui),
            AppSettingsSection::Spectrogram => self.render_spectrogram(ui),
            AppSettingsSection::Logging => self.render_logging(ui),
            AppSettingsSection::Layouts => self.render_layouts(layouts_path, ui),
        });
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn render_sections_with_registry(
        &mut self,
        registry: &luracs_core::theme::ThemeRegistry,
        ui: &mut egui::Ui,
    ) {
        // ---- Theme ----
        section(ui, "Theme", |ui| {
            self.render_theme_with_registry(registry, ui);
        });

        // ---- Plotting ----
        section(ui, "Plotting", |ui| {
            self.render_plotting(ui);
        });

        // ---- Importing ----
        section(ui, "Importing", |ui| {
            self.render_importing(ui);
        });

        // ---- Scanning ----
        section(ui, "Scanning", |ui| {
            self.render_scanning(ui);
        });

        // ---- GPS ----
        section(ui, "GPS & map", |ui| {
            self.render_gps(ui);
        });

        // ---- Optimizer ----
        section(ui, "Optimizer", |ui| {
            self.render_optimizer(ui);
        });

        // ---- Real-time ----
        section(ui, "Real-time values", |ui| {
            self.render_real_time(ui);
        });

        // ---- Spectrogram ----
        section(ui, "Spectrogram", |ui| {
            self.render_spectrogram(ui);
        });

        // ---- Logging ----
        section(ui, "Logging", |ui| {
            self.render_logging(ui);
        });
    }

    fn render_theme_with_registry(
        &mut self,
        registry: &luracs_core::theme::ThemeRegistry,
        ui: &mut egui::Ui,
    ) {
        let prev_theme_name = self.draft.theme_name.clone();
        let prev_appearance = self.draft.appearance;
        let prev_font_size = self.draft.font_size;

        // Theme picker sourced from the live registry, so user-loaded
        // themes appear here automatically.
        let label = registry
            .get(&self.draft.theme_name)
            .map(|t| t.meta.label().to_string())
            .unwrap_or_else(|| self.draft.theme_name.clone());

        form_grid(ui, "settings_theme_grid", 2, |ui| {
            ui.label("Theme");
            luracs_ui_kit::CraftSelect::new("settings_theme_combo", &label)
                .width(180.0)
                .a11y_label("Theme")
                .show(ui, |ui| {
                    for theme in registry.iter() {
                        luracs_ui_kit::CraftSelect::option_value(
                            ui,
                            &mut self.draft.theme_name,
                            theme.meta.name.clone(),
                            theme.meta.label(),
                        );
                    }
                });
            ui.end_row();

            ui.label("Surface Style");
            luracs_ui_kit::Segmented::new("settings_craft_scheme").show(
                ui,
                &mut self.draft.appearance.scheme,
                &[
                    (luracs_ui_theme::Scheme::Flat, "Flat"),
                    (luracs_ui_theme::Scheme::Quiet, "Quiet"),
                ],
            );
            ui.end_row();

            ui.label("Craft Tone");
            let tone_label = self
                .draft
                .appearance
                .brightness
                .map_or("Theme Default", luracs_ui_theme::Brightness::label);
            luracs_ui_kit::CraftSelect::new("settings_craft_brightness", tone_label)
                .width(180.0)
                .a11y_label("Craft Tone")
                .show(ui, |ui| {
                    luracs_ui_kit::CraftSelect::option_value(
                        ui,
                        &mut self.draft.appearance.brightness,
                        None,
                        "Theme Default",
                    );
                    for tone in luracs_ui_theme::Brightness::ALL {
                        luracs_ui_kit::CraftSelect::option_value(
                            ui,
                            &mut self.draft.appearance.brightness,
                            Some(tone),
                            tone.label(),
                        );
                    }
                });
            ui.end_row();

            ui.label("UI Density");
            luracs_ui_kit::Segmented::new("settings_craft_density").show(
                ui,
                &mut self.draft.appearance.density,
                &[
                    (luracs_ui_theme::Density::Compact, "Compact"),
                    (luracs_ui_theme::Density::Comfortable, "Comfortable"),
                ],
            );
            ui.end_row();

            ui.label("Plot Colour Scheme");
            luracs_ui_kit::CraftSelect::new(
                "settings_color_scheme_combo",
                color_scheme_label(self.draft.color_rotator_scheme),
            )
            .width(180.0)
            .a11y_label("Plot Colour Scheme")
            .show(ui, |ui| {
                for (scheme, label) in color_scheme_choices() {
                    luracs_ui_kit::CraftSelect::option_value(
                        ui,
                        &mut self.draft.color_rotator_scheme,
                        scheme,
                        label,
                    );
                }
            });
            ui.end_row();

            ui.label("Font size");
            luracs_ui_kit::CraftSlider::new(&mut self.draft.font_size, 8..=48)
                .id_salt("settings_font_size_slider")
                .suffix(" pt")
                .a11y_label("Font size")
                .show(ui);
            ui.end_row();
        });

        let theme_name_changed = self.draft.theme_name != prev_theme_name;
        if theme_name_changed && self.draft.appearance.brightness == prev_appearance.brightness {
            // Switching to a named theme clears any active Craft Tone override so the
            // newly picked theme's own palette is immediately visible.
            self.draft.appearance.brightness = None;
        }
        if (theme_name_changed
            || self.draft.appearance != prev_appearance
            || self.draft.font_size != prev_font_size)
            && let Some(theme_def) = registry
                .get(&self.draft.theme_name)
                .or_else(|| registry.iter().next())
        {
            crate::theme_egui::apply_appearance(
                ui.ctx(),
                theme_def,
                self.draft.appearance,
                self.draft.font_size as f32,
            );
            self.live_preview_dirty = true;
        }
    }

    fn render_shortcuts(&mut self, ui: &mut egui::Ui) {
        use luracs_core::command_registry::{CommandCategory, CommandRegistry};
        use luracs_ui_kit::{Badge, BadgeTone};

        let tokens = luracs_ui_theme::tokens_from_ctx(ui.ctx());
        let macos = cfg!(target_os = "macos");
        let mut keymap = luracs_core::Keymap::from_overrides(&self.draft.keybindings);

        // Capture a pressed key chord when in "Press keys…" mode (gated on `!modal_open`).
        if ui.is_enabled()
            && let Some(cmd_id) = self.capturing_command
        {
            let captured = ui.ctx().input_mut(|i| {
                let mut found: Option<(egui::Key, egui::Modifiers)> = None;
                for ev in &i.events {
                    if let egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } = ev
                    {
                        found = Some((*key, *modifiers));
                        break;
                    }
                }
                if let Some((key, modifiers)) = found {
                    i.consume_key(modifiers, key);
                }
                found
            });

            if let Some((key, modifiers)) = captured {
                if key == egui::Key::Escape && modifiers.is_none() {
                    self.capturing_command = None;
                } else if (key == egui::Key::Backspace || key == egui::Key::Delete)
                    && modifiers.is_none()
                {
                    keymap.set_override(cmd_id, None);
                    self.draft.keybindings = keymap.overrides().clone();
                    self.capturing_command = None;
                } else if (modifiers.command || modifiers.alt || is_function_key(key))
                    && let Some(key_name) = crate::app::egui_key_to_chord_name(key)
                    && let Some(chord) = luracs_core::KeyChord::new(
                        modifiers.command,
                        modifiers.alt,
                        modifiers.shift,
                        key_name,
                    )
                {
                    keymap.set_override(cmd_id, Some(chord));
                    self.draft.keybindings = keymap.overrides().clone();
                    self.capturing_command = None;
                }
            }
        }

        // Top toolbar: lay out Reset All Shortcuts right-to-left first so it never clips,
        // then give the filter TextEdit the remaining width.
        let mut toolbar_interacted = false;
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let has_overrides = !keymap.overrides().is_empty();
                let reset_resp = ui.add_enabled(
                    has_overrides,
                    egui::Button::new("Reset All Shortcuts"),
                );
                if reset_resp.clicked() {
                    keymap.reset_all();
                    self.draft.keybindings = keymap.overrides().clone();
                    self.capturing_command = None;
                    toolbar_interacted = true;
                }
                let filter_w = ui.available_width().max(80.0);
                let filter_resp = ui.add(
                    egui::TextEdit::singleline(&mut self.shortcut_filter)
                        .desired_width(filter_w)
                        .hint_text("Filter commands or shortcuts…"),
                );
                if filter_resp.gained_focus() || filter_resp.has_focus() {
                    self.capturing_command = None;
                    toolbar_interacted = true;
                }
            });
        });

        if self.capturing_command.is_some() {
            ui.add_space(tokens.size.gap_xs);
            ui.label(
                egui::RichText::new(
                    "Press Ctrl/Alt + key or F1–F12 (Esc to cancel, Backspace to unbind)",
                )
                .small()
                .color(tokens.colors.accent.accent),
            );
        }

        ui.add_space(tokens.size.gap_sm);

        let query = self.shortcut_filter.trim().to_ascii_lowercase();
        let filtered: Vec<_> = CommandRegistry::all()
            .iter()
            .filter(|spec| {
                if query.is_empty() {
                    return true;
                }
                let label_match = spec.label.to_ascii_lowercase().contains(&query);
                let id_match = spec.id.to_ascii_lowercase().contains(&query);
                let cat_match = spec.category.label().to_ascii_lowercase().contains(&query);
                let chord_match = keymap
                    .effective_label(spec.id, macos)
                    .is_some_and(|s| s.to_ascii_lowercase().contains(&query));
                label_match || id_match || cat_match || chord_match
            })
            .collect();

        if filtered.is_empty() {
            ui.label(
                egui::RichText::new("No commands match the current filter.")
                    .color(tokens.colors.text.muted)
                    .italics(),
            );
            return;
        }

        let narrow = ui.available_width() < 520.0;
        let mut changed = false;
        let mut pill_clicked_this_frame = false;
        let control_cr = egui::CornerRadius::same(
            tokens.shape.control_radius.round().clamp(0.0, 255.0) as u8,
        );

        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = tokens.size.gap_xs;
            for (row_idx, spec) in filtered.into_iter().enumerate() {
                let effective = keymap.effective_chord(spec.id);
                let is_capturing = self.capturing_command == Some(spec.id);
                let is_overridden = keymap.is_overridden(spec.id);
                let conflicts = effective
                    .as_ref()
                    .map(|c| keymap.conflicts_for(spec.id, c))
                    .unwrap_or_default();

                let row_bg = if row_idx % 2 == 1 {
                    tokens.colors.surface.darker
                } else {
                    egui::Color32::TRANSPARENT
                };

                egui::Frame::NONE
                    .fill(row_bg)
                    .corner_radius(control_cr)
                    .inner_margin(egui::Margin::symmetric(
                        tokens.size.pad_sm as i8,
                        tokens.size.gap_xs as i8,
                    ))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let tone = match spec.category {
                            CommandCategory::Panel => BadgeTone::Accent,
                            CommandCategory::Workspace => BadgeTone::Success,
                            _ => BadgeTone::Neutral,
                        };

                        ui.horizontal(|ui| {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    // 1. Right-side controls first so they never clip off the right edge.
                                    if is_overridden
                                        && ui
                                            .push_id((spec.id, "reset"), |ui| {
                                                ui.small_button("Reset")
                                            })
                                            .inner
                                            .clicked()
                                    {
                                        keymap.reset_command(spec.id);
                                        self.capturing_command = None;
                                        changed = true;
                                    }
                                    if effective.is_some()
                                        && ui
                                            .push_id((spec.id, "unbind"), |ui| {
                                                ui.small_button("×")
                                                    .on_hover_text("Unbind shortcut")
                                            })
                                            .inner
                                            .clicked()
                                    {
                                        keymap.set_override(spec.id, None);
                                        self.capturing_command = None;
                                        changed = true;
                                    }
                                    if !conflicts.is_empty() {
                                        let names: Vec<&str> = conflicts
                                            .iter()
                                            .map(|id| {
                                                CommandRegistry::find(id)
                                                    .map_or(*id, |s| s.label)
                                            })
                                            .collect();
                                        let tooltip =
                                            format!("Conflicts with: {}", names.join(", "));
                                        Badge::new("Conflict")
                                            .tone(BadgeTone::Warning)
                                            .show(ui)
                                            .on_hover_text(tooltip);
                                    }

                                    let pill_text = if is_capturing {
                                        "Press keys…".to_owned()
                                    } else if let Some(ref chord) = effective {
                                        chord.format_display(macos)
                                    } else {
                                        "Unbound".to_owned()
                                    };
                                    let mut btn = egui::Button::new(
                                        egui::RichText::new(&pill_text)
                                            .monospace()
                                            .color(if is_capturing {
                                                tokens.colors.text.on_accent
                                            } else if effective.is_some() {
                                                tokens.colors.text.primary
                                            } else {
                                                tokens.colors.text.muted
                                            }),
                                    );
                                    if is_capturing {
                                        btn = btn.fill(tokens.colors.accent.accent);
                                    }
                                    let resp = ui.push_id(spec.id, |ui| ui.add(btn)).inner;
                                    if resp.clicked() {
                                        pill_clicked_this_frame = true;
                                        self.capturing_command =
                                            if is_capturing { None } else { Some(spec.id) };
                                    }

                                    // 2. Left-side remaining space: truncated command label (+ category badge if wide).
                                    ui.with_layout(
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            if !narrow {
                                                Badge::new(spec.category.label())
                                                    .tone(tone)
                                                    .show(ui);
                                            }
                                            ui.add(
                                                egui::Label::new(spec.label).truncate(),
                                            )
                                            .on_hover_text(spec.id);
                                        },
                                    );
                                },
                            );
                        });

                        if narrow {
                            ui.horizontal(|ui| {
                                Badge::new(spec.category.label()).tone(tone).show(ui);
                            });
                        }
                    });
            }
        });

        // Cancel capture if the user clicked elsewhere in the UI.
        if self.capturing_command.is_some()
            && !pill_clicked_this_frame
            && !toolbar_interacted
            && ui.input(|i| i.pointer.any_click())
        {
            self.capturing_command = None;
        }

        if changed {
            self.draft.keybindings = keymap.overrides().clone();
        }
    }

    fn render_plotting(&mut self, ui: &mut egui::Ui) {
        form_grid(ui, "settings_plotting_grid", 2, |ui| {
            ui.label("Draw mode");
            ui.horizontal(|ui| {
                ui.radio_value(&mut self.draft.draw_mode, DrawMode::Pen, "Pen");
                ui.radio_value(&mut self.draft.draw_mode, DrawMode::Brush, "Brush");
                ui.radio_value(&mut self.draft.draw_mode, DrawMode::Both, "Pen + Brush");
            });
            ui.end_row();

            let em = (luracs_ui_theme::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
            ui.label("Energy x max");
            luracs_ui_kit::NumberField::new(&mut self.draft.energy_max)
                .range(100.0..=10_000.0)
                .suffix(" keV")
                .speed(10.0)
                .width(120.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("Spectrum layout");
            ui.checkbox(&mut self.draft.tabbed_spectrum_view, "Tabbed spectrum view");
            ui.end_row();
        });
    }

    fn render_importing(&mut self, ui: &mut egui::Ui) {
        form_grid(ui, "settings_importing_grid", 2, |ui| {
            ui.label("ROIs");
            ui.checkbox(&mut self.draft.load_rois, "Load ROIs on import");
            ui.end_row();

            ui.label("Instrument");
            ui.checkbox(&mut self.draft.load_instrument, "Load instrument on import");
            ui.end_row();

            ui.label("Calibration");
            ui.checkbox(
                &mut self.draft.load_calibration,
                "Load calibration from instrument",
            );
            ui.end_row();
        });
    }

    fn render_scanning(&mut self, ui: &mut egui::Ui) {
        let em = (luracs_ui_theme::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
        form_grid(ui, "settings_scanning_grid", 2, |ui| {
            ui.label("Update loop delay");
            luracs_ui_kit::NumberField::new(&mut self.draft.update_loop_delay_s)
                .range(0.5..=1024.0)
                .speed(0.5)
                .suffix(" s")
                .width(110.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("Spectrum update delay");
            luracs_ui_kit::NumberField::new(&mut self.draft.spectrum_update_delay_s)
                .range(0.5..=1024.0)
                .speed(0.5)
                .suffix(" s")
                .width(110.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("GUI scan length");
            luracs_ui_kit::NumberField::new(&mut self.draft.ui_scan_length)
                .range(1..=100)
                .suffix(" s")
                .width(110.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("Headless scan length");
            luracs_ui_kit::NumberField::new(&mut self.draft.headless_scan_length)
                .range(1..=100)
                .suffix(" s")
                .width(110.0 * em)
                .show(ui);
            ui.end_row();
        });
    }

    fn render_gps(&mut self, ui: &mut egui::Ui) {
        let em = (luracs_ui_theme::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
        form_grid(ui, "settings_gps_grid", 2, |ui| {
            ui.label("Sample frequency");
            luracs_ui_kit::NumberField::new(&mut self.draft.gps_sample_frequency)
                .range(0.1..=100.0)
                .speed(0.1)
                .suffix(" Hz")
                .width(110.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("Point alpha");
            luracs_ui_kit::CraftSlider::new(&mut self.draft.gps_point_alpha, 0..=255)
                .id_salt("settings_gps_point_alpha")
                .a11y_label("Point alpha")
                .show(ui);
            ui.end_row();

            ui.label("Move-to-max rate");
            luracs_ui_kit::NumberField::new(&mut self.draft.gps_move_to_current_max_rate_s)
                .range(0.1..=60.0)
                .speed(0.1)
                .suffix(" s")
                .width(110.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("Extra GPS data");
            ui.checkbox(
                &mut self.draft.gps_save_extra_gps_data,
                "Save extra GPS data",
            );
            ui.end_row();

            ui.label("Measurement time data");
            ui.checkbox(
                &mut self.draft.gps_save_extra_measurement_time_data,
                "Save extra measurement time data",
            );
            ui.end_row();
        });
    }

    fn render_optimizer(&mut self, ui: &mut egui::Ui) {
        let em = (luracs_ui_theme::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
        form_grid(ui, "settings_optimizer_grid", 2, |ui| {
            ui.label("Max iterations");
            luracs_ui_kit::NumberField::new(&mut self.draft.optimizer_max_iter)
                .range(1..=10_000)
                .width(110.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("Tolerance");
            luracs_ui_kit::NumberField::new(&mut self.draft.optimizer_tolerance)
                .range(1e-9..=1.0)
                .speed(1e-6)
                .decimals(9)
                .width(120.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("Weighting");
            ui.checkbox(&mut self.draft.optimizer_use_chi2_weight, "Use χ² weight");
            ui.end_row();
        });
    }

    fn render_real_time(&mut self, ui: &mut egui::Ui) {
        let em = (luracs_ui_theme::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
        form_grid(ui, "settings_real_time_grid", 2, |ui| {
            ui.label("Values buffer length");
            luracs_ui_kit::NumberField::new(&mut self.draft.real_time_values_buffer_length)
                .range(1..=10_000)
                .width(110.0 * em)
                .show(ui);
            ui.end_row();
        });
    }

    fn render_spectrogram(&mut self, ui: &mut egui::Ui) {
        let em = (luracs_ui_theme::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
        form_grid(ui, "settings_spectrogram_grid", 2, |ui| {
            ui.label("History length");
            luracs_ui_kit::NumberField::new(&mut self.draft.spectrogram_history_length)
                .range(32..=100_000)
                .width(110.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("ROI display duration");
            luracs_ui_kit::NumberField::new(&mut self.draft.spectrogram_roi_display_duration_s)
                .range(1.0..=3600.0)
                .speed(1.0)
                .suffix(" s")
                .width(110.0 * em)
                .show(ui);
            ui.end_row();
        });
    }

    fn render_logging(&mut self, ui: &mut egui::Ui) {
        let em = (luracs_ui_theme::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
        form_grid(ui, "settings_logging_grid", 2, |ui| {
            ui.label("Calculations");
            ui.checkbox(
                &mut self.draft.logging_verbose_calculations,
                "Verbose calculation logging",
            );
            ui.end_row();

            ui.label("Exceptions");
            ui.checkbox(&mut self.draft.logging_catch_exceptions, "Log exceptions");
            ui.end_row();

            ui.label("File output");
            ui.checkbox(&mut self.draft.logging_write_to_file, "Write logs to file");
            ui.end_row();

            ui.label("Console output");
            ui.checkbox(
                &mut self.draft.logging_write_to_console,
                "Write logs to console",
            );
            ui.end_row();

            ui.label("Log buffer length");
            luracs_ui_kit::NumberField::new(&mut self.draft.logging_buffer_length)
                .range(10..=100_000)
                .width(110.0 * em)
                .show(ui);
            ui.end_row();
        });
        ui.label(
            egui::RichText::new("Log buffer length requires a restart.")
                .small()
                .italics(),
        );
    }

    fn render_layouts(&mut self, layouts_path: &Path, ui: &mut egui::Ui) {
        form_grid(ui, "settings_layouts_grid", 2, |ui| {
            ui.label("Layouts file");
            ui.label(egui::RichText::new(layouts_path.display().to_string()).monospace());
            ui.end_row();

            ui.label("Built-in presets");
            if ui.button("Reset All Built-in Presets").clicked() {
                self.gui_actions
                    .push(crate::gui::GuiAction::ResetBuiltInLayouts);
            }
            ui.end_row();

            ui.label("Backup / transfer");
            ui.horizontal(|ui| {
                if ui.button("Export Layouts…").clicked() {
                    let mut dlg = rfd::FileDialog::new()
                        .set_title("Export Layouts")
                        .add_filter("JSON", &["json"])
                        .set_file_name("layouts.json");
                    if let Some(parent) = layouts_path.parent().filter(|p| p.exists()) {
                        dlg = dlg.set_directory(parent);
                    }
                    self.layout_file_slot
                        .spawn(ui.ctx(), move || LayoutFileResult::Export(dlg.save_file()));
                }
                if ui.button("Import Layouts…").clicked() {
                    let mut dlg = rfd::FileDialog::new()
                        .set_title("Import Layouts")
                        .add_filter("JSON", &["json"]);
                    if let Some(parent) = layouts_path.parent().filter(|p| p.exists()) {
                        dlg = dlg.set_directory(parent);
                    }
                    self.layout_file_slot
                        .spawn(ui.ctx(), move || LayoutFileResult::Import(dlg.pick_file()));
                }
            });
            ui.end_row();
        });
    }

    pub fn request_cancel(
        &mut self,
        settings: &SharedSettings,
        modal_stack: &mut Vec<Modal>,
    ) -> bool {
        self.capturing_command = None;
        let settings_guard = settings.read_settings();
        let dirty = self.is_dirty(&settings_guard);
        drop(settings_guard);

        if !dirty {
            return true; // clean → close immediately
        }

        let viewport_id = egui::ViewportId::from_hash_of(VIEWPORT_ID);
        if !crate::gui::modals::has_modal_in_stack(modal_stack, viewport_id) {
            modal_stack.push(Modal::new(
                viewport_id,
                ModalKind::Confirm(ConfirmModal::new(
                    "Discard changes?",
                    "You have unapplied changes. Discard them and close the settings window?",
                    ConfirmAction::DiscardSettingsChanges,
                )),
            ));
        }
        false // keep dialog open until the modal decides
    }

    // -----------------------------------------------------------------------
    // Apply
    // -----------------------------------------------------------------------

    /// Commit every changed draft field through `Settings::update` and
    /// trigger the side-effects the old Python `edit_settings` /
    /// `edit_advanced_settings` performed on each change.
    fn apply(
        &mut self,
        ui: &egui::Ui,
        settings: &SharedSettings,
        registry: &luracs_core::theme::ThemeRegistry,
        modal_stack: &mut Vec<Modal>,
    ) -> SettingsSideEffects {
        self.capturing_command = None;
        let mut effects = SettingsSideEffects::default();
        let current_theme_name = settings.read_settings().theme.name.clone();
        let theme_name_changed = current_theme_name != self.draft.theme_name;

        // ---- 1. Apply appearance & commit theme/appearance/font state ----
        let appearance_changed = self.draft.appearance != self.committed_appearance;
        let font_size_changed = self.draft.font_size != self.committed_font_size;
        if theme_name_changed || appearance_changed || font_size_changed || self.live_preview_dirty
        {
            if let Some(theme_def) = registry
                .get(&self.draft.theme_name)
                .or_else(|| registry.iter().next())
            {
                crate::theme_egui::apply_appearance(
                    ui.ctx(),
                    theme_def,
                    self.draft.appearance,
                    self.draft.font_size as f32,
                );
            }
            self.committed_theme_name = self.draft.theme_name.clone();
            self.committed_appearance = self.draft.appearance;
            self.committed_font_size = self.draft.font_size;
            self.live_preview_dirty = false;
        }
        if theme_name_changed {
            self.gui_actions
                .push_cmd(luracs_core::AppCommand::SetTheme {
                    name: self.draft.theme_name.clone(),
                });
        }

        // ---- 2. Persist all settings under a single write lock ----
        let mut color_scheme_changed = false;
        let mut spectrogram_history_changed: Option<usize> = None;
        let mut logging_catch_changed: Option<bool> = None;
        let mut logging_file_changed: Option<bool> = None;
        let mut logging_console_changed: Option<bool> = None;
        let mut restart_fields: Vec<&'static str> = Vec::new();

        {
            let mut s = settings.write_settings();

            macro_rules! put {
                ($cat:expr, $field:literal, $val:expr) => {
                    drop(s.update($cat, $field, serde_json::to_value($val).unwrap()));
                };
            }

            // Theme
            if theme_name_changed {
                put!(Category::Theme, "name", self.draft.theme_name.clone());
            }
            if appearance_changed {
                let scheme_val = Some(
                    crate::theme_egui::format_craft_scheme(self.draft.appearance.scheme)
                        .to_owned(),
                );
                if s.theme.craft_scheme != scheme_val {
                    put!(Category::Theme, "craft_scheme", scheme_val);
                }
                let brightness_val =
                    crate::theme_egui::format_craft_brightness(self.draft.appearance.brightness)
                        .map(str::to_owned);
                if s.theme.craft_brightness != brightness_val {
                    put!(Category::Theme, "craft_brightness", brightness_val);
                }
                let density_val = Some(
                    crate::theme_egui::format_craft_density(self.draft.appearance.density)
                        .to_owned(),
                );
                if s.theme.craft_density != density_val {
                    put!(Category::Theme, "craft_density", density_val);
                }
            }
            if s.theme.color_rotator_scheme != self.draft.color_rotator_scheme {
                put!(
                    Category::Theme,
                    "color_rotator_scheme",
                    self.draft.color_rotator_scheme
                );
                color_scheme_changed = true;
            }
            if s.theme.font_size != self.draft.font_size {
                put!(Category::Theme, "font_size", self.draft.font_size);
            }

            // Plotting
            let (pen, brush) = self.draft.draw_mode.to_flags();
            if s.plotting.pen != pen {
                put!(Category::Plotting, "pen", pen);
            }
            if s.plotting.brush != brush {
                put!(Category::Plotting, "brush", brush);
            }
            if (s.plotting.energy_max - self.draft.energy_max).abs() > f64::EPSILON {
                put!(Category::Plotting, "energy_max", self.draft.energy_max);
            }
            if s.plotting.tabbed_spectrum_view != self.draft.tabbed_spectrum_view {
                put!(
                    Category::Plotting,
                    "tabbed_spectrum_view",
                    self.draft.tabbed_spectrum_view
                );
            }

            // Importing
            if s.importing.load_rois != self.draft.load_rois {
                put!(Category::Importing, "load_rois", self.draft.load_rois);
            }
            if s.importing.load_instrument != self.draft.load_instrument {
                put!(
                    Category::Importing,
                    "load_instrument",
                    self.draft.load_instrument
                );
            }
            if s.importing.load_calibration != self.draft.load_calibration {
                put!(
                    Category::Importing,
                    "load_calibration",
                    self.draft.load_calibration
                );
            }

            // Scanning
            if s.scanning.update_loop_delay_s != self.draft.update_loop_delay_s {
                put!(
                    Category::Scanning,
                    "update_loop_delay_s",
                    self.draft.update_loop_delay_s
                );
            }
            if s.scanning.spectrum_update_delay_s != self.draft.spectrum_update_delay_s {
                put!(
                    Category::Scanning,
                    "spectrum_update_delay_s",
                    self.draft.spectrum_update_delay_s
                );
            }
            if s.scanning.ui_scan_length != self.draft.ui_scan_length {
                put!(
                    Category::Scanning,
                    "ui_scan_length",
                    self.draft.ui_scan_length
                );
            }
            if s.scanning.headless_scan_length != self.draft.headless_scan_length {
                put!(
                    Category::Scanning,
                    "headless_scan_length",
                    self.draft.headless_scan_length
                );
            }

            // GPS
            if s.gps.sample_frequency != self.draft.gps_sample_frequency {
                put!(
                    Category::Gps,
                    "sample_frequency",
                    self.draft.gps_sample_frequency
                );
            }
            if s.gps.point_alpha != self.draft.gps_point_alpha {
                put!(Category::Gps, "point_alpha", self.draft.gps_point_alpha);
            }
            if s.gps.move_to_current_max_rate_s != self.draft.gps_move_to_current_max_rate_s {
                put!(
                    Category::Gps,
                    "move_to_current_max_rate_s",
                    self.draft.gps_move_to_current_max_rate_s
                );
            }
            if s.gps.save_extra_gps_data != self.draft.gps_save_extra_gps_data {
                put!(
                    Category::Gps,
                    "save_extra_gps_data",
                    self.draft.gps_save_extra_gps_data
                );
            }
            if s.gps.save_extra_measurement_time_data
                != self.draft.gps_save_extra_measurement_time_data
            {
                put!(
                    Category::Gps,
                    "save_extra_measurement_time_data",
                    self.draft.gps_save_extra_measurement_time_data
                );
            }

            // Optimizer
            if s.optimizer.max_iter != self.draft.optimizer_max_iter {
                put!(
                    Category::Optimizer,
                    "max_iter",
                    self.draft.optimizer_max_iter
                );
            }
            if s.optimizer.tolerance != self.draft.optimizer_tolerance {
                put!(
                    Category::Optimizer,
                    "tolerance",
                    self.draft.optimizer_tolerance
                );
            }
            if s.optimizer.use_chi2_weight != self.draft.optimizer_use_chi2_weight {
                put!(
                    Category::Optimizer,
                    "use_chi2_weight",
                    self.draft.optimizer_use_chi2_weight
                );
            }

            // Real-time
            if s.real_time.values_buffer_length != self.draft.real_time_values_buffer_length {
                put!(
                    Category::RealTime,
                    "values_buffer_length",
                    self.draft.real_time_values_buffer_length
                );
            }

            // Spectrogram
            if s.spectrogram.history_length != self.draft.spectrogram_history_length {
                put!(
                    Category::Spectrogram,
                    "history_length",
                    self.draft.spectrogram_history_length
                );
                spectrogram_history_changed = Some(self.draft.spectrogram_history_length);
            }
            if s.spectrogram.roi_display_duration_s != self.draft.spectrogram_roi_display_duration_s
            {
                put!(
                    Category::Spectrogram,
                    "roi_display_duration_s",
                    self.draft.spectrogram_roi_display_duration_s
                );
            }

            // Logging
            if s.logging.verbose_calculations != self.draft.logging_verbose_calculations {
                put!(
                    Category::Logging,
                    "verbose_calculations",
                    self.draft.logging_verbose_calculations
                );
            }
            if s.logging.buffer_length != self.draft.logging_buffer_length {
                put!(
                    Category::Logging,
                    "buffer_length",
                    self.draft.logging_buffer_length
                );
                restart_fields.push("logging.buffer_length");
            }
            if s.logging.catch_exceptions != self.draft.logging_catch_exceptions {
                put!(
                    Category::Logging,
                    "catch_exceptions",
                    self.draft.logging_catch_exceptions
                );
                logging_catch_changed = Some(self.draft.logging_catch_exceptions);
            }
            if s.logging.write_to_file != self.draft.logging_write_to_file {
                put!(
                    Category::Logging,
                    "write_to_file",
                    self.draft.logging_write_to_file
                );
                logging_file_changed = Some(self.draft.logging_write_to_file);
            }
            if s.logging.write_to_console != self.draft.logging_write_to_console {
                put!(
                    Category::Logging,
                    "write_to_console",
                    self.draft.logging_write_to_console
                );
                logging_console_changed = Some(self.draft.logging_write_to_console);
            }

            // Keybindings
            let normalized_kb = luracs_core::Keymap::from_overrides(&self.draft.keybindings)
                .overrides()
                .clone();
            if s.keybindings != normalized_kb {
                match s.set_keybindings(normalized_kb) {
                    Ok(()) => {
                        effects.keybindings = Some(s.keybindings.clone());
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "failed to update keybindings");
                    }
                }
            }

            if let Err(e) = s.save() {
                tracing::warn!(error = %e, "failed to persist settings after Apply");
            }
            drop(s);
        } // write lock released

        // ---- 3. Side effects ----
        if color_scheme_changed {
            effects.color_scheme = Some(self.draft.color_rotator_scheme);
            tracing::info!(
                scheme = ?self.draft.color_rotator_scheme,
                "colour scheme changed",
            );
        }
        if let Some(len) = spectrogram_history_changed {
            effects.spectrogram_history_len = Some(len);
            tracing::info!(length = len, "spectrogram history length changed");
        }
        if let Some(on) = logging_catch_changed {
            luracs_core::logging::set_catch_exceptions(on);
            tracing::info!(enabled = on, "catch_exceptions changed");
        }
        if let Some(on) = logging_file_changed {
            luracs_core::logging::set_write_to_file(on);
            tracing::info!(enabled = on, "write_to_file changed");
        }
        if let Some(on) = logging_console_changed {
            luracs_core::logging::set_write_to_console(on);
            tracing::info!(enabled = on, "write_to_console changed");
        }

        // ---- 4. Restart warning ----
        if !restart_fields.is_empty() {
            let message = format!(
                "The following settings require a restart of the program to \
                 take effect:\n{}",
                restart_fields.join("\n")
            );
            let viewport_id = egui::ViewportId::from_hash_of(VIEWPORT_ID);
            modal_stack.push(Modal::new(
                viewport_id,
                ModalKind::Info(InfoModal::new("Restart required", message)),
            ));
        }
        effects
    }
}

impl Default for SettingsDialog {
    fn default() -> Self {
        Self::new()
    }
}

// ===========================================================================
// Helpers
// ===========================================================================

/// Render a full-width Craft sidebar navigation row with rounded hover/selection highlight,
/// a 2 px left accent indicator bar when active, focus ring, disabled visuals, and ellipsis
/// truncation with hover tooltip.
fn settings_nav_item(ui: &mut egui::Ui, selected: bool, label: &str) -> egui::Response {
    let tokens = luracs_ui_theme::tokens_from_ctx(ui.ctx());
    let enabled = ui.is_enabled();
    let height = ui
        .spacing()
        .interact_size
        .y
        .max(tokens.typography.body + 10.0);
    let width = ui.available_width().max(1.0);
    let (rect, mut response) =
        ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, enabled, selected, label)
    });

    let mut elided = false;
    if ui.is_rect_visible(rect) {
        let cr = egui::CornerRadius::same(
            tokens.shape.control_radius.round().clamp(0.0, 255.0) as u8,
        );
        let bg = if selected {
            tokens.colors.accent.selected
        } else if enabled && response.is_pointer_button_down_on() {
            tokens.colors.state.pressed
        } else if enabled && response.hovered() {
            tokens.colors.state.hover
        } else {
            egui::Color32::TRANSPARENT
        };
        if bg != egui::Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, cr, bg);
        }
        if selected {
            let accent_bar = egui::Rect::from_min_max(
                egui::pos2(rect.left(), rect.top() + 3.0),
                egui::pos2(rect.left() + 2.0, rect.bottom() - 3.0),
            );
            ui.painter().rect_filled(
                accent_bar,
                egui::CornerRadius::ZERO,
                tokens.colors.accent.accent,
            );
        }
        if enabled && response.has_focus() {
            ui.painter().rect_stroke(
                rect,
                cr,
                egui::Stroke::new(1.5, tokens.colors.accent.accent),
                egui::StrokeKind::Inside,
            );
        }
        let fg = if !enabled {
            tokens.colors.text.disabled
        } else if selected || response.hovered() {
            tokens.colors.text.primary
        } else {
            tokens.colors.text.muted
        };
        let text_left = rect.left() + 10.0;
        let avail_w = (rect.right() - 6.0 - text_left).max(1.0);
        let mut job = egui::text::LayoutJob::single_section(
            label.to_owned(),
            egui::TextFormat::simple(egui::FontId::proportional(tokens.typography.body), fg),
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width(avail_w);
        let galley = ui.painter().layout_job(job);
        elided = galley.elided;
        let text_pos = egui::pos2(
            text_left,
            galley.size().y.mul_add(-0.5, rect.center().y),
        );
        ui.painter().galley(text_pos, galley, fg);
    }

    if elided {
        response = response.on_hover_text(label);
    }

    response
}

/// Render one settings section with a Craft heading and hairline divider.
fn section(ui: &mut egui::Ui, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    let tokens = luracs_ui_theme::tokens_from_ctx(ui.ctx());
    ui.label(
        egui::RichText::new(title)
            .size(tokens.typography.heading)
            .strong()
            .color(tokens.colors.text.primary),
    );
    ui.add_space(tokens.size.gap_xs);
    luracs_ui_kit::Divider::horizontal().show(ui);
    ui.add_space(tokens.size.gap_md);
    body(ui);
    ui.add_space(tokens.size.gap_md);
}

const fn is_function_key(key: egui::Key) -> bool {
    matches!(
        key,
        egui::Key::F1
            | egui::Key::F2
            | egui::Key::F3
            | egui::Key::F4
            | egui::Key::F5
            | egui::Key::F6
            | egui::Key::F7
            | egui::Key::F8
            | egui::Key::F9
            | egui::Key::F10
            | egui::Key::F11
            | egui::Key::F12
    )
}

fn color_scheme_label(scheme: ColorScheme) -> &'static str {
    color_scheme_choices()
        .into_iter()
        .find(|(s, _)| *s == scheme)
        .map(|(_, l)| l)
        .unwrap_or("(unknown)")
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use luracs_core::settings::{PathOverrides, Paths};
    use luracs_core::theme::ThemeRegistry;

    #[test]
    fn test_settings_dialog_kittest_sections_and_helpers() {
        assert_eq!(DrawMode::from_flags(true, false), DrawMode::Pen);
        assert_eq!(DrawMode::from_flags(false, true), DrawMode::Brush);
        assert_eq!(DrawMode::from_flags(true, true), DrawMode::Both);
        assert_eq!(DrawMode::Pen.to_flags(), (true, false));
        assert_eq!(DrawMode::Brush.to_flags(), (false, true));
        assert_eq!(DrawMode::Both.to_flags(), (true, true));
        assert_eq!(color_scheme_label(ColorScheme::Mpl), "Matplotlib");
        assert_eq!(color_scheme_label(ColorScheme::LibreOffice), "LibreOffice");
        assert_eq!(color_scheme_label(ColorScheme::Catppuccin), "Catppuccin");

        let dir = std::env::temp_dir().join("luracs_test_settings_dlg");
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::with_overrides(
            PathOverrides::new()
                .base(std::path::PathBuf::from(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../.."
                )))
                .config(dir.join("cfg"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.clone()),
        )
        .unwrap();
        let settings = Settings::builder().paths(paths).build().unwrap();
        let dlg = SettingsDialog::new_with(&settings);

        let registry = ThemeRegistry::with_builtins();

        let mut harness = Harness::builder()
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (dlg, reg): &mut (SettingsDialog, ThemeRegistry)| {
                    egui::ScrollArea::vertical()
                        .id_salt("settings_test_sections_scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            dlg.render_sections_with_registry(reg, ui);
                        });
                },
                (dlg, registry),
            );
        harness.run();
        assert!(harness.query_all_by_label("Theme").next().is_some());
        assert!(harness.query_by_label("Plotting").is_some());
        assert!(harness.query_by_label("Logging").is_some());

        // Toggle DrawMode radio buttons
        harness.get_by_label("Pen").click();
        harness.run();
        assert_eq!(harness.state().0.draft.draw_mode, DrawMode::Pen);
        harness.get_by_label("Brush").click();
        harness.run();
        assert_eq!(harness.state().0.draft.draw_mode, DrawMode::Brush);

        luracs_ui_theme::apply_tokens_to_ctx(
            &harness.ctx,
            &luracs_ui_theme::tokens_from_ctx(&harness.ctx),
            16.0,
        );
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn test_settings_dialog_two_pane_connected_detectors_isolation_and_disconnect() {
        use luracs_clients::driver::hv_and_amp_schema;
        use luracs_clients::link::MockLink;
        use luracs_clients::{
            ConnectedDriver, ConnectionType, DeviceAddress, DeviceDriver, DeviceError, DeviceInfo,
            DeviceKind, PollConfig, SettingValue, SupportedSetting, register_driver,
        };

        struct TwoPaneDriver(DeviceInfo);
        #[async_trait::async_trait]
        impl DeviceDriver for TwoPaneDriver {
            fn info(&self) -> DeviceInfo {
                self.0.clone()
            }
            async fn read_realtime(
                &self,
            ) -> Result<luracs_clients::WrappedRealTimePackage, DeviceError> {
                Ok(luracs_clients::WrappedRealTimePackage::default())
            }
            async fn read_status(
                &self,
            ) -> Result<luracs_clients::WrappedStatusPackage, DeviceError> {
                Ok(luracs_clients::WrappedStatusPackage::default())
            }
            async fn read_spectrum(
                &self,
            ) -> Result<luracs_clients::WrappedSpectrumPackage, DeviceError> {
                Ok(luracs_clients::WrappedSpectrumPackage::default())
            }
        }

        register_driver("TwoPaneDigiBase", |addr, conn| {
            let name = match addr {
                DeviceAddress::Other(s) => s,
                _ => "TwoPaneDigiBase".into(),
            };
            Ok(ConnectedDriver {
                driver: Box::new(TwoPaneDriver(DeviceInfo {
                    name,
                    model: "digiBase".into(),
                    kind: DeviceKind::DigiBase,
                    channels: 1024,
                    connection_type: conn,
                    supported_settings: vec![SupportedSetting::HvAndAmp],
                    settings_schema: hv_and_amp_schema(1200.0, 0.5, 2.0, 1024),
                })),
                link: Box::new(MockLink::usb_mock("MOCK:TwoPane")),
            })
        });

        let mut rm = RunManager::new(8, PollConfig::default()).unwrap();
        let j1 = rm.add_device(
            DeviceAddress::Other("DigiA".into()),
            DeviceKind::Custom("TwoPaneDigiBase".into()),
            ConnectionType::Usb,
        );
        let j2 = rm.add_device(
            DeviceAddress::Other("DigiB".into()),
            DeviceKind::Custom("TwoPaneDigiBase".into()),
            ConnectionType::Usb,
        );
        rm.runtime_handle().block_on(async {
            j1.await.unwrap();
            j2.await.unwrap();
        });

        let mut dlg = SettingsDialog::new();
        dlg.selected_nav = SettingsNavSelection::Detector("DigiA".into());
        let reg = ThemeRegistry::with_builtins();

        let mut harness = Harness::builder()
            .with_size(egui::vec2(660.0, 520.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (dlg, reg, rm): &mut (SettingsDialog, ThemeRegistry, RunManager)| {
                    dlg.render_two_pane_content(ui, reg, rm, Path::new("layouts.json"), false);
                },
                (dlg, reg, rm),
            );
        harness.run();

        // Both connected detectors appear as separate sidebar entries, and DigiA's HV controls render.
        assert!(harness.query_by_label("DigiA (digiBase)").is_some());
        assert!(harness.query_by_label("DigiB (digiBase)").is_some());
        assert!(harness.query_by_label("High Voltage").is_some());

        // Initial render of DigiA's settings pane queues RefreshSettings via AppCommand.
        let initial_cmds = harness.state_mut().0.gui_actions.drain();
        assert!(initial_cmds.iter().any(|act| matches!(
            act,
            crate::gui::GuiAction::Command(cmd)
                if matches!(
                    cmd.as_ref(),
                    luracs_core::AppCommand::SendDeviceCommand {
                        name,
                        command: luracs_clients::DeviceCommand::RefreshSettings,
                    } if name == "DigiA"
                )
        )));

        // Mutate DigiA's draft and switch to DigiB -> DigiB must remain isolated at default.
        harness
            .state_mut()
            .0
            .device_drafts
            .get_mut("DigiA")
            .unwrap()
            .values
            .insert("hv_volts".into(), SettingValue::Float(750.0));
        harness.get_by_label("DigiB (digiBase)").click();
        harness.run();
        assert_eq!(
            harness.state().0.selected_nav,
            SettingsNavSelection::Detector("DigiB".into())
        );
        assert_eq!(
            harness.state().0.device_drafts["DigiB"]
                .values
                .get("hv_volts"),
            Some(&SettingValue::Float(0.0))
        );

        // Disconnecting the active detector cleanly falls back to Application(Theme) and prunes draft.
        harness
            .state_mut()
            .2
            .remove_device("DigiB".to_string(), false);
        harness.run();
        assert_eq!(
            harness.state().0.selected_nav,
            SettingsNavSelection::App(AppSettingsSection::Theme)
        );
        assert!(!harness.state().0.device_drafts.contains_key("DigiB"));
    }

    #[test]
    fn settings_apply_gated_on_dirty_and_sidebar_non_movable() {
        use crate::app::tests::make_headless_app;
        use egui_kittest::kittest::NodeT;

        let dir = std::env::temp_dir().join("luracs_settings_t9_test");
        drop(std::fs::remove_dir_all(&dir));
        let app = make_headless_app(&dir);

        let mut dlg = SettingsDialog::new();
        dlg.open_with(&app.core.settings.read_settings());

        struct State {
            dlg: SettingsDialog,
            app: crate::app::EguiApp,
            modal_stack: Vec<Modal>,
        }

        let mut harness = Harness::builder()
            .with_size(egui::vec2(720.0, 560.0))
            .with_max_steps(10)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    st.dlg.render(
                        ui,
                        &st.app.core.settings,
                        st.app.core.theme_manager().unwrap(),
                        st.app.core.run_manager(),
                        &mut st.modal_stack,
                    );
                },
                State {
                    dlg,
                    app,
                    modal_stack: Vec::new(),
                },
            );
        harness.run();

        // 1. Apply must be disabled when !dirty.
        let apply_btn = harness.get_by_label("Apply");
        assert!(
            apply_btn.accesskit_node().is_disabled(),
            "Apply button must be disabled when settings are not dirty"
        );

        // 2. Sidebar and content render inside [720, 560] with resizable Split::horizontal
        // (no collapsible header toggle; heading + separator) and sidebar width clamped to [150, 220].
        let sidebar_w = harness.state().dlg.last_sidebar_rect.width();
        assert!(
            (150.0..=220.0).contains(&sidebar_w),
            "settings sidebar width ({sidebar_w}) must be clamped within [150, 220]"
        );
        harness.get_by_label("Plotting").click();
        harness.run();
        assert_eq!(
            harness.state().dlg.selected_nav,
            SettingsNavSelection::App(AppSettingsSection::Plotting)
        );

        // 3. Mutating a setting enables Apply.
        harness.get_by_label("Tabbed spectrum view").click();
        harness.run();
        let apply_btn = harness.get_by_label("Apply");
        assert!(
            !apply_btn.accesskit_node().is_disabled(),
            "Apply button must be enabled when settings are dirty"
        );

        // 4. Escape does not close while dirty; after Apply (clean), Escape closes via ViewportShell.
        harness.key_press(egui::Key::Escape);
        harness.step();
        assert!(
            harness.state().dlg.open,
            "Escape must not close Settings while dirty"
        );

        harness.get_by_label("Apply").click();
        harness.run();
        harness.key_press(egui::Key::Escape);
        harness.step();
        assert!(
            !harness.state().dlg.open,
            "Escape must close Settings via ViewportShell when clean"
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn repeated_os_close_while_dirty_does_not_push_duplicate_discard_modal() {
        use crate::app::tests::make_headless_app;
        use egui_kittest::kittest::Queryable;

        let dir = std::env::temp_dir().join(format!(
            "luracs_settings_dup_discard_test_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        let app = make_headless_app(&dir);
        let mut dlg = SettingsDialog::new();
        dlg.open_with(&app.core.settings.read_settings());

        struct HarnessState {
            dlg: SettingsDialog,
            app: crate::app::EguiApp,
            modals: Vec<Modal>,
        }

        let mut harness = Harness::builder()
            .with_size(egui::vec2(720.0, 560.0))
            .with_max_steps(10)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut HarnessState| {
                    st.dlg.render(
                        ui,
                        &st.app.core.settings,
                        st.app.core.theme_manager().unwrap(),
                        st.app.core.run_manager(),
                        &mut st.modals,
                    );
                },
                HarnessState {
                    dlg,
                    app,
                    modals: Vec::new(),
                },
            );

        harness.run();
        harness.get_by_label("Plotting").click();
        harness.run();
        harness.get_by_label("Tabbed spectrum view").click();
        harness.run();

        // First Cancel click pushes DiscardSettingsChanges.
        harness.get_by_label("Cancel").click();
        harness.run();
        assert_eq!(harness.state().modals.len(), 1);

        // Simulate a repeated OS close request while DiscardSettingsChanges is already open
        // (targeting both SettingsDialog's viewport ID and ROOT for single-viewport harnesses).
        let settings_vp = egui::ViewportId::from_hash_of(VIEWPORT_ID);
        harness
            .input_mut()
            .events
            .push(egui::Event::WindowFocused(true));
        harness
            .input_mut()
            .viewports
            .entry(settings_vp)
            .or_default()
            .events
            .push(egui::ViewportEvent::Close);
        harness
            .input_mut()
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .events
            .push(egui::ViewportEvent::Close);
        harness.step();
        assert_eq!(
            harness.state().modals.len(),
            1,
            "repeated OS close while DiscardSettingsChanges is open must not push duplicate modals"
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn theme_switch_then_reselect_same_craft_tone_preserves_explicit_tone_on_apply() {
        use crate::theme_egui::apply_startup_theme;
        use luracs_ui_theme::{Brightness, tokens_from_ctx};

        let dir = std::env::temp_dir().join(format!(
            "luracs_test_settings_reselect_tone_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        let app = crate::app::tests::make_headless_app(&dir);
        {
            let mut s = app.core.settings.write_settings();
            s.theme.craft_brightness = Some("dark".to_owned());
        }
        let initial_theme_settings = app.core.settings.read_settings().theme.clone();
        let initial_theme_def = app.core.theme_manager().unwrap().current().clone();
        let mut dlg = SettingsDialog::new();
        dlg.open_with(&app.core.settings.read_settings());

        struct HarnessState {
            dlg: SettingsDialog,
            app: crate::app::EguiApp,
            modals: Vec<Modal>,
        }

        let mut harness = Harness::builder()
            .with_size(egui::vec2(720.0, 560.0))
            .with_max_steps(10)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut HarnessState| {
                    st.dlg.render(
                        ui,
                        &st.app.core.settings,
                        st.app.core.theme_manager().unwrap(),
                        st.app.core.run_manager(),
                        &mut st.modals,
                    );
                },
                HarnessState {
                    dlg,
                    app,
                    modals: Vec::new(),
                },
            );

        apply_startup_theme(&harness.ctx, &initial_theme_def, &initial_theme_settings);
        harness.run();
        assert_eq!(
            harness.state().dlg.draft.appearance.brightness,
            Some(Brightness::Dark)
        );

        // 1. Switch Theme to Catppuccin Latte -> clears Craft Tone to None for live preview.
        harness
            .get_by_role_and_label(egui::accesskit::Role::ComboBox, "Theme")
            .click();
        harness.run();
        harness.get_by_label("Catppuccin Latte").click();
        harness.run();
        assert_eq!(harness.state().dlg.draft.appearance.brightness, None);

        // 2. Explicitly re-select the SAME Craft Tone (Dark) that was originally committed.
        harness
            .get_by_role_and_label(egui::accesskit::Role::ComboBox, "Craft Tone")
            .click();
        harness.run();
        harness.get_by_label("Dark").click();
        harness.run();
        assert_eq!(
            harness.state().dlg.draft.appearance.brightness,
            Some(Brightness::Dark)
        );
        assert_eq!(tokens_from_ctx(&harness.ctx).brightness, Brightness::Dark);

        // 3. Apply must preserve the user's explicit Dark tone rather than clearing it!
        harness.get_by_label("Apply").click();
        harness.run();
        assert_eq!(
            harness.state().dlg.draft.appearance.brightness,
            Some(Brightness::Dark)
        );
        assert_eq!(tokens_from_ctx(&harness.ctx).brightness, Brightness::Dark);
        assert_eq!(
            harness
                .state()
                .app
                .core
                .settings
                .read_settings()
                .theme
                .craft_brightness
                .as_deref(),
            Some("dark")
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn os_close_reverts_active_live_preview_after_discard_confirmation() {
        use crate::theme_egui::apply_startup_theme;
        use luracs_ui_theme::{Scheme, tokens_from_ctx};

        let dir = std::env::temp_dir().join(format!(
            "luracs_test_settings_os_close_revert_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        let app = crate::app::tests::make_headless_app(&dir);
        let initial_theme_settings = app.core.settings.read_settings().theme.clone();
        let initial_theme_def = app.core.theme_manager().unwrap().current().clone();
        let mut dlg = SettingsDialog::new();
        dlg.open_with(&app.core.settings.read_settings());

        struct HarnessState {
            dlg: SettingsDialog,
            app: crate::app::EguiApp,
            modals: Vec<Modal>,
        }

        let mut harness = Harness::builder()
            .with_size(egui::vec2(720.0, 560.0))
            .with_max_steps(10)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut HarnessState| {
                    st.dlg.render(
                        ui,
                        &st.app.core.settings,
                        st.app.core.theme_manager().unwrap(),
                        st.app.core.run_manager(),
                        &mut st.modals,
                    );
                },
                HarnessState {
                    dlg,
                    app,
                    modals: Vec::new(),
                },
            );

        apply_startup_theme(&harness.ctx, &initial_theme_def, &initial_theme_settings);
        harness.run();
        assert_eq!(tokens_from_ctx(&harness.ctx).scheme, Scheme::Flat);

        // Trigger a live preview change.
        harness.get_by_label("Quiet").click();
        harness.run();
        assert_eq!(tokens_from_ctx(&harness.ctx).scheme, Scheme::Quiet);
        assert!(harness.state().dlg.has_live_preview());

        // Simulate OS window close (×) -> opens discard modal.
        let settings_vp = egui::ViewportId::from_hash_of(VIEWPORT_ID);
        harness
            .input_mut()
            .viewports
            .entry(settings_vp)
            .or_default()
            .events
            .push(egui::ViewportEvent::Close);
        harness
            .input_mut()
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .events
            .push(egui::ViewportEvent::Close);
        harness.run();
        assert!(harness.state().dlg.open);
        assert_eq!(harness.state().modals.len(), 1);

        // Confirm discard -> closes dialog and reverts live preview to Flat.
        harness.get_by_label("OK").click();
        harness.run();
        assert!(!harness.state().dlg.open);
        assert!(!harness.state().dlg.has_live_preview());
        assert_eq!(tokens_from_ctx(&harness.ctx).scheme, Scheme::Flat);

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn settings_layouts_section_displays_path_and_emits_actions() {
        use crate::app::tests::make_headless_app;
        use crate::gui::GuiAction;

        let dir = std::env::temp_dir().join(format!(
            "luracs_settings_layouts_section_test_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        let app = make_headless_app(&dir);
        let expected_path = LayoutStore::layouts_path_from_persistence(
            &app.core.settings.read_settings().paths.persistence_file,
        );

        let mut dlg = SettingsDialog::new();
        dlg.open_with(&app.core.settings.read_settings());

        struct HarnessState {
            dlg: SettingsDialog,
            app: crate::app::EguiApp,
            modals: Vec<Modal>,
        }

        let mut harness = Harness::builder()
            .with_size(egui::vec2(720.0, 560.0))
            .with_max_steps(10)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut HarnessState| {
                    st.dlg.render(
                        ui,
                        &st.app.core.settings,
                        st.app.core.theme_manager().unwrap(),
                        st.app.core.run_manager(),
                        &mut st.modals,
                    );
                },
                HarnessState {
                    dlg,
                    app,
                    modals: Vec::new(),
                },
            );

        harness.run();
        harness.get_by_label("Layouts").click();
        harness.run();
        assert_eq!(
            harness.state().dlg.selected_nav,
            SettingsNavSelection::App(AppSettingsSection::Layouts)
        );
        assert!(
            harness
                .query_by_label(expected_path.display().to_string().as_str())
                .is_some(),
            "Layouts section must display layouts.json path"
        );
        assert!(harness.query_by_label("Export Layouts…").is_some());
        assert!(harness.query_by_label("Import Layouts…").is_some());

        harness.get_by_label("Reset All Built-in Presets").click();
        harness.run();
        let actions = harness.state_mut().dlg.gui_actions.drain();
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, GuiAction::ResetBuiltInLayouts)),
            "clicking Reset All Built-in Presets must emit GuiAction::ResetBuiltInLayouts"
        );

        let export_path = dir.join("exported_layouts.json");
        harness
            .state_mut()
            .dlg
            .layout_file_slot
            .set_ready_for_test(LayoutFileResult::Export(Some(export_path.clone())));
        harness.run();
        let actions = harness.state_mut().dlg.gui_actions.drain();
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, GuiAction::ExportLayouts(p) if p == &export_path)),
            "completed export file slot must emit GuiAction::ExportLayouts"
        );

        let import_path = dir.join("imported_layouts.json");
        harness
            .state_mut()
            .dlg
            .layout_file_slot
            .set_ready_for_test(LayoutFileResult::Import(Some(import_path.clone())));
        harness.run();
        let actions = harness.state_mut().dlg.gui_actions.drain();
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, GuiAction::ImportLayouts(p) if p == &import_path)),
            "completed import file slot must emit GuiAction::ImportLayouts"
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn settings_craft_appearance_live_preview_cancel_apply_and_startup_restore() {
        use crate::theme_egui::apply_startup_theme;
        use luracs_ui_theme::{Brightness, Density, Scheme, tokens_from_ctx};

        let dir = std::env::temp_dir().join(format!(
            "luracs_test_settings_craft_stage_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        let app = crate::app::tests::make_headless_app(&dir);
        let initial_theme_settings = app.core.settings.read_settings().theme.clone();
        let initial_theme_def = app.core.theme_manager().unwrap().current().clone();
        let mut dlg = SettingsDialog::new();
        dlg.open_with(&app.core.settings.read_settings());

        struct HarnessState {
            dlg: SettingsDialog,
            app: crate::app::EguiApp,
            modals: Vec<Modal>,
        }

        let mut harness = Harness::builder()
            .with_size(egui::vec2(720.0, 560.0))
            .with_max_steps(10)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut HarnessState| {
                    st.dlg.render(
                        ui,
                        &st.app.core.settings,
                        st.app.core.theme_manager().unwrap(),
                        st.app.core.run_manager(),
                        &mut st.modals,
                    );
                },
                HarnessState {
                    dlg,
                    app,
                    modals: Vec::new(),
                },
            );

        // Apply initial startup theme to the test harness ctx so tokens reflect committed state.
        apply_startup_theme(&harness.ctx, &initial_theme_def, &initial_theme_settings);
        let baseline_tokens = tokens_from_ctx(&harness.ctx);
        harness.run();
        assert_eq!(tokens_from_ctx(&harness.ctx).scheme, Scheme::Flat);
        assert_eq!(tokens_from_ctx(&harness.ctx).density, Density::Comfortable);
        assert_eq!(
            tokens_from_ctx(&harness.ctx).typography.body,
            initial_theme_settings.font_size as f32
        );
        assert!(
            !harness
                .state()
                .dlg
                .is_dirty(&harness.state().app.core.settings.read_settings())
        );

        // Live preview all 5 appearance controls:
        // 1. Surface Style -> Quiet
        harness.get_by_label("Quiet").click();
        harness.run();
        assert_eq!(tokens_from_ctx(&harness.ctx).scheme, Scheme::Quiet);

        // 2. UI Density -> Compact
        harness.get_by_label("Compact").click();
        harness.run();
        assert_eq!(tokens_from_ctx(&harness.ctx).density, Density::Compact);
        assert_eq!(tokens_from_ctx(&harness.ctx).size.rail_width, 36.0);

        // 3. Craft Tone -> Light (via CraftSelect popup)
        harness
            .get_by_role_and_label(egui::accesskit::Role::ComboBox, "Craft Tone")
            .click();
        harness.run();
        harness.get_by_label("Light").click();
        harness.run();
        assert_eq!(tokens_from_ctx(&harness.ctx).brightness, Brightness::Light);
        assert!(!tokens_from_ctx(&harness.ctx).dark_mode);

        // 4. Font size -> increment via slider keyboard step
        harness
            .get_by_role_and_label(egui::accesskit::Role::Slider, "Font size")
            .focus();
        harness.key_press(egui::Key::ArrowRight);
        harness.run();
        let previewed_font_size = harness.state().dlg.draft.font_size;
        assert_ne!(previewed_font_size, initial_theme_settings.font_size);
        assert_eq!(
            tokens_from_ctx(&harness.ctx).typography.body,
            previewed_font_size as f32
        );

        // 5. Theme -> Catppuccin Latte (clears Craft Tone override and shows light theme palette)
        harness
            .get_by_role_and_label(egui::accesskit::Role::ComboBox, "Theme")
            .click();
        harness.run();
        harness.get_by_label("Catppuccin Latte").click();
        harness.run();
        assert_eq!(
            harness.state().dlg.draft.theme_name,
            luracs_core::theme::names::CATPPUCCIN_LATTE
        );
        assert_eq!(harness.state().dlg.draft.appearance.brightness, None);
        assert!(!tokens_from_ctx(&harness.ctx).dark_mode);

        assert!(
            harness
                .state()
                .dlg
                .is_dirty(&harness.state().app.core.settings.read_settings()),
            "live-previewed appearance changes must mark settings dirty"
        );

        // Cancel -> opens discard modal; OK discard reverts ALL 5 back to committed baseline.
        harness.get_by_label("Cancel").click();
        harness.run();
        assert!(harness.state().dlg.open);
        harness.get_by_label("OK").click();
        harness.run();
        assert!(!harness.state().dlg.open);

        let reverted = tokens_from_ctx(&harness.ctx);
        assert_eq!(reverted.scheme, baseline_tokens.scheme);
        assert_eq!(reverted.brightness, baseline_tokens.brightness);
        assert_eq!(reverted.density, baseline_tokens.density);
        assert_eq!(reverted.dark_mode, baseline_tokens.dark_mode);
        assert_eq!(reverted.typography.body, baseline_tokens.typography.body);
        assert_eq!(
            reverted.colors.surface.panel,
            baseline_tokens.colors.surface.panel
        );

        // Reopen, select Quiet + Dark + Compact, and Apply -> commits to ctx, persists to disk,
        // and restores identically via apply_startup_theme.
        {
            let st = harness.state_mut();
            st.dlg.open_with(&st.app.core.settings.read_settings());
        }
        harness.run();
        harness.get_by_label("Quiet").click();
        harness.run();
        harness.get_by_label("Compact").click();
        harness.run();
        harness.state_mut().dlg.draft.appearance.brightness = Some(Brightness::Dark);
        harness.run();
        harness.get_by_label("Apply").click();
        harness.run();

        let applied_tokens = tokens_from_ctx(&harness.ctx);
        assert_eq!(applied_tokens.scheme, Scheme::Quiet);
        assert_eq!(applied_tokens.brightness, Brightness::Dark);
        assert_eq!(applied_tokens.density, Density::Compact);
        assert!(
            !harness
                .state()
                .dlg
                .is_dirty(&harness.state().app.core.settings.read_settings())
        );

        // Verify persisted into settings.theme, written to settings.json, and startup-restored identically.
        {
            let s = harness.state().app.core.settings.read_settings();
            assert_eq!(s.theme.craft_scheme.as_deref(), Some("quiet"));
            assert_eq!(s.theme.craft_brightness.as_deref(), Some("dark"));
            assert_eq!(s.theme.craft_density.as_deref(), Some("compact"));
            let paths = s.paths.clone();
            drop(s);
            let mut reloaded = Settings::with_paths(paths);
            reloaded.load().unwrap();
            assert_eq!(reloaded.theme.craft_scheme.as_deref(), Some("quiet"));
            assert_eq!(reloaded.theme.craft_brightness.as_deref(), Some("dark"));
            assert_eq!(reloaded.theme.craft_density.as_deref(), Some("compact"));

            let fresh_ctx = egui::Context::default();
            apply_startup_theme(&fresh_ctx, &initial_theme_def, &reloaded.theme);
            let restored = tokens_from_ctx(&fresh_ctx);
            assert_eq!(restored.scheme, applied_tokens.scheme);
            assert_eq!(restored.brightness, applied_tokens.brightness);
            assert_eq!(restored.density, applied_tokens.density);
            assert_eq!(restored.typography.body, applied_tokens.typography.body);
        }

        // Clearing craft_brightness back to Theme Default (None) omits it from settings.json.
        harness.state_mut().dlg.draft.appearance.brightness = None;
        harness.run();
        assert!(
            harness
                .state()
                .dlg
                .is_dirty(&harness.state().app.core.settings.read_settings())
        );
        harness.get_by_label("Apply").click();
        harness.run();

        {
            let s = harness.state().app.core.settings.read_settings();
            assert_eq!(s.theme.craft_brightness, None);
            let settings_path = s.paths.settings_file.clone();
            drop(s);
            let raw = std::fs::read_to_string(&settings_path).unwrap();
            assert!(
                !raw.contains("\"craft_brightness\""),
                "clearing craft_brightness to None must omit it from settings.json, got:\n{raw}"
            );
        }

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn test_settings_dialog_density_live_preview_cancel_apply_and_persist() {
        use luracs_ui_theme::{Density, tokens_from_ctx};

        let dir = std::env::temp_dir().join(format!(
            "luracs_test_settings_density_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        let app = crate::app::tests::make_headless_app(&dir);
        let mut dlg = SettingsDialog::new();
        dlg.open_with(&app.core.settings.read_settings());

        struct State {
            app: crate::app::EguiApp,
            dlg: SettingsDialog,
            modals: Vec<Modal>,
        }

        let mut harness = Harness::builder()
            .with_size(egui::vec2(820.0, 620.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    let tm = st.app.core.theme_manager().unwrap();
                    st.dlg.render(
                        ui,
                        &st.app.core.settings,
                        tm,
                        st.app.core.run_manager(),
                        &mut st.modals,
                    );
                },
                State {
                    app,
                    dlg,
                    modals: Vec::new(),
                },
            );

        harness.run();
        assert_eq!(tokens_from_ctx(&harness.ctx).density, Density::Comfortable);

        // Click "Compact" -> live previews Density::Compact and marks dirty.
        harness.get_by_label("Compact").click();
        harness.run();
        assert_eq!(tokens_from_ctx(&harness.ctx).density, Density::Compact);
        assert!(
            harness
                .state()
                .dlg
                .is_dirty(&harness.state().app.core.settings.read_settings())
        );

        // Cancel + OK discard -> reverts ctx back to Density::Comfortable.
        harness.get_by_label("Cancel").click();
        harness.run();
        harness.get_by_label("OK").click();
        harness.run();
        assert!(!harness.state().dlg.open);
        assert_eq!(tokens_from_ctx(&harness.ctx).density, Density::Comfortable);

        // Reopen, click Compact, and Apply -> commits and persists to settings.json.
        {
            let st = harness.state_mut();
            st.dlg.open_with(&st.app.core.settings.read_settings());
        }
        harness.run();
        harness.get_by_label("Compact").click();
        harness.run();
        harness.get_by_label("Apply").click();
        harness.run();

        assert_eq!(tokens_from_ctx(&harness.ctx).density, Density::Compact);
        assert!(
            !harness
                .state()
                .dlg
                .is_dirty(&harness.state().app.core.settings.read_settings())
        );
        {
            let s = harness.state().app.core.settings.read_settings();
            assert_eq!(s.theme.craft_density.as_deref(), Some("compact"));
            let paths = s.paths.clone();
            drop(s);
            let mut reloaded = Settings::with_paths(paths);
            reloaded.load().unwrap();
            assert_eq!(reloaded.theme.craft_density.as_deref(), Some("compact"));
        }

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn test_settings_dialog_shortcuts_editor_filter_capture_conflict_cancel_and_apply() {
        let dir = std::env::temp_dir().join(format!(
            "luracs_test_settings_shortcuts_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        let app = crate::app::tests::make_headless_app(&dir);
        let mut dlg = SettingsDialog::new();
        dlg.open_with(&app.core.settings.read_settings());

        struct State {
            app: crate::app::EguiApp,
            dlg: SettingsDialog,
            modals: Vec<Modal>,
        }

        let mut harness = Harness::builder()
            .with_size(egui::vec2(860.0, 640.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    let tm = st.app.core.theme_manager().unwrap();
                    st.dlg.render(
                        ui,
                        &st.app.core.settings,
                        tm,
                        st.app.core.run_manager(),
                        &mut st.modals,
                    );
                },
                State {
                    app,
                    dlg,
                    modals: Vec::new(),
                },
            );

        harness.run();

        // Navigate to Shortcuts pane.
        harness.get_by_label("Shortcuts").click();
        harness.run();

        // Filter to "file.import".
        harness.state_mut().dlg.shortcut_filter = "file.import".to_owned();
        harness.run();

        // Click the Ctrl+O pill to enter capture mode.
        let default_label = luracs_core::Keymap::new()
            .effective_label("file.import", cfg!(target_os = "macos"))
            .unwrap();
        harness.get_by_label(&default_label).click();
        harness.run();
        assert!(harness.state().dlg.is_capturing_shortcut());
        assert!(harness.query_by_label("Press keys…").is_some());

        // Press bare 'A' (no modifier, not a function key) -> must be rejected, stay capturing.
        harness.key_press(egui::Key::A);
        harness.run();
        assert!(
            harness.state().dlg.is_capturing_shortcut(),
            "bare printable key without modifier must not bind during capture"
        );

        // Press Ctrl+Shift+I -> captures override and marks dialog dirty.
        harness.key_press_modifiers(
            egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
            egui::Key::I,
        );
        harness.run();
        assert!(!harness.state().dlg.is_capturing_shortcut());
        assert_eq!(
            harness
                .state()
                .dlg
                .draft
                .keybindings
                .get("file.import")
                .map(String::as_str),
            Some("Ctrl+Shift+I")
        );
        assert!(
            harness
                .state()
                .dlg
                .is_dirty(&harness.state().app.core.settings.read_settings())
        );

        // Re-enter capture and press bare Backspace -> unbinds command cleanly.
        let new_label = luracs_core::KeyChord::parse("Ctrl+Shift+I")
            .unwrap()
            .format_display(cfg!(target_os = "macos"));
        harness.get_by_label(&new_label).click();
        harness.run();
        assert!(harness.state().dlg.is_capturing_shortcut());
        harness.key_press(egui::Key::Backspace);
        harness.run();
        assert!(!harness.state().dlg.is_capturing_shortcut());
        assert_eq!(
            harness
                .state()
                .dlg
                .draft
                .keybindings
                .get("file.import")
                .map(String::as_str),
            Some("")
        );

        // Re-bind file.import -> Ctrl+Shift+I and stage a conflicting binding on file.exit.
        harness
            .state_mut()
            .dlg
            .draft
            .keybindings
            .insert("file.import".to_owned(), "Ctrl+Shift+I".to_owned());
        harness
            .state_mut()
            .dlg
            .draft
            .keybindings
            .insert("file.exit".to_owned(), "Ctrl+Shift+I".to_owned());
        harness.state_mut().dlg.shortcut_filter = "file.exit".to_owned();
        harness.run();
        assert!(
            harness.query_by_label("Conflict").is_some(),
            "conflicting shortcut must display inline Conflict badge"
        );

        // Cancel + OK discard -> clears capturing_command & settings.keybindings remains empty.
        harness.state_mut().dlg.capturing_command = Some("file.exit");
        harness.get_by_label("Cancel").click();
        harness.run();
        assert!(
            !harness.state().dlg.is_capturing_shortcut(),
            "request_cancel must clear capturing_command before opening discard modal"
        );
        harness.get_by_label("OK").click();
        harness.run();
        assert!(!harness.state().dlg.open);
        assert!(
            harness
                .state()
                .app
                .core
                .settings
                .read_settings()
                .keybindings
                .is_empty()
        );

        // Reopen, stage file.import -> Ctrl+Shift+I, and Apply -> persists & emits side effect.
        {
            let st = harness.state_mut();
            st.dlg.open_with(&st.app.core.settings.read_settings());
            st.dlg.selected_nav = SettingsNavSelection::App(AppSettingsSection::Shortcuts);
            st.dlg
                .draft
                .keybindings
                .insert("file.import".to_owned(), "Ctrl+Shift+I".to_owned());
        }
        harness.run();
        harness.get_by_label("Apply").click();
        harness.run();

        let actions = harness.state_mut().dlg.gui_actions.drain();
        assert!(
            actions.iter().any(|a| matches!(
                a,
                crate::gui::GuiAction::SettingsApplied(eff)
                    if eff.keybindings.as_ref().and_then(|m| m.get("file.import")).map(String::as_str)
                        == Some("Ctrl+Shift+I")
            )),
            "Apply must emit SettingsApplied with updated keybindings"
        );
        {
            let s = harness.state().app.core.settings.read_settings();
            assert_eq!(
                s.keybindings.get("file.import").map(String::as_str),
                Some("Ctrl+Shift+I")
            );
            let paths = s.paths.clone();
            drop(s);
            let mut reloaded = Settings::with_paths(paths);
            reloaded.load().unwrap();
            assert_eq!(
                reloaded.keybindings.get("file.import").map(String::as_str),
                Some("Ctrl+Shift+I")
            );
        }

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn test_settings_shortcuts_tab_800x600_font_24_no_right_edge_clipping() {
        let dir = std::env::temp_dir().join(format!(
            "luracs_test_settings_shortcuts_24pt_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        let app = crate::app::tests::make_headless_app(&dir);
        let mut dlg = SettingsDialog::new();
        dlg.open_with(&app.core.settings.read_settings());
        dlg.selected_nav = SettingsNavSelection::App(AppSettingsSection::Shortcuts);
        dlg.shortcut_filter = "file.import".to_owned();
        dlg.draft
            .keybindings
            .insert("file.import".to_owned(), "Ctrl+Shift+I".to_owned());

        struct State {
            app: crate::app::EguiApp,
            dlg: SettingsDialog,
            modals: Vec<Modal>,
        }

        let mut harness = Harness::builder()
            .with_size(egui::vec2(800.0, 600.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    luracs_ui_theme::apply_tokens_to_ctx(
                        ui.ctx(),
                        &luracs_ui_theme::tokens_from_ctx(ui.ctx()),
                        24.0,
                    );
                    let tm = st.app.core.theme_manager().unwrap();
                    st.dlg.render(
                        ui,
                        &st.app.core.settings,
                        tm,
                        st.app.core.run_manager(),
                        &mut st.modals,
                    );
                },
                State {
                    app,
                    dlg,
                    modals: Vec::new(),
                },
            );

        harness.run();
        let content_rect = harness.state().dlg.last_content_rect;
        assert!(content_rect.width() > 100.0);

        let reset_all_rect = harness.get_by_label("Reset All Shortcuts").rect();
        assert!(
            reset_all_rect.right() <= content_rect.right() + 1.0,
            "Reset All Shortcuts button must stay inside content pane at 800x600@24pt ({} > {})",
            reset_all_rect.right(),
            content_rect.right()
        );

        let chord_label = luracs_core::KeyChord::parse("Ctrl+Shift+I")
            .unwrap()
            .format_display(cfg!(target_os = "macos"));
        let pill_rect = harness.get_by_label(&chord_label).rect();
        assert!(
            pill_rect.right() <= content_rect.right() + 1.0,
            "Shortcut pill must stay inside content pane at 800x600@24pt ({} > {})",
            pill_rect.right(),
            content_rect.right()
        );

        let reset_row_rect = harness.get_by_label("Reset").rect();
        assert!(
            reset_row_rect.right() <= content_rect.right() + 1.0,
            "Row Reset button must stay inside content pane at 800x600@24pt ({} > {})",
            reset_row_rect.right(),
            content_rect.right()
        );

        let unbind_rect = harness.get_by_label("×").rect();
        assert!(
            unbind_rect.right() <= content_rect.right() + 1.0,
            "Row Unbind button must stay inside content pane at 800x600@24pt ({} > {})",
            unbind_rect.right(),
            content_rect.right()
        );

        drop(std::fs::remove_dir_all(&dir));
    }
}
