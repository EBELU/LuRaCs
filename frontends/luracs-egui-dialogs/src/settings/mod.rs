//! Two-pane Craft Settings dialog with a left navigation sidebar (Application
//! categories — Theme, Shortcuts, Plotting, Importing, Scanning, GPS & map,
//! Optimizer, Real-time values, Spectrogram, Logging, Layouts — plus connected
//! Detectors).
//!
//! Changes are staged in a `SettingsDraft` and committed on Apply via
//! [`Settings::update`](luracs_core::settings::Settings::update), which emits
//! `SettingChanged` events, and [`AppCommand::SetTheme`](luracs_core::AppCommand::SetTheme)
//! when the active theme name changes. All 6 appearance controls (Theme,
//! Craft Tone, UI Density, UI Font, and Font Size) live-preview through
//! [`luracs_egui_kit::theme_egui::apply_appearance`] and revert cleanly on Cancel/Discard.
//!
//! Fields whose new value only takes effect on next launch
//! (`logging.buffer_length` today) trigger a restart-required modal on Apply.

mod draft;
mod sections;
mod shortcuts;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use craft_theme::Variant;
use craft_ui_contract::contract::{Props as _, Show as _};
use craft_ui_widgets::buttons::Button;
use eframe::egui;

use luracs_core::RunManager;
use luracs_core::settings::{Category, Settings, SharedSettings, SharedSettingsExt};
use luracs_core::theme::ThemeManager;
use luracs_egui_kit::LayoutStore;
use luracs_egui_kit::chrome::{ViewportShell, WindowPolicy};
use luracs_egui_kit::events::SettingsSideEffects;
use luracs_egui_kit::layout::{ScrollMode, SizeSpec, Split, UiMetrics};
use luracs_egui_kit::{ConfirmAction, ConfirmModal, InfoModal, Modal, ModalKind, PendingFileSlot};

use super::detector_settings::{DeviceSettingsDraft, render_detector_settings_pane};

#[cfg(test)]
use draft::DrawMode;
use draft::SettingsDraft;
#[cfg(test)]
use sections::color_scheme_label;
use sections::section;

/// Persistent viewport identifier for the floating Settings window.
pub const VIEWPORT_ID: &str = luracs_egui_kit::chrome::SETTINGS_VIEWPORT_ID;

/// Application-level settings categories in the left navigation sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppSettingsSection {
    /// Theme palette, Craft surface style/tone/density, plot colors, and font size.
    Theme,
    /// Global keyboard shortcut overrides and conflict inspection.
    Shortcuts,
    /// Spectrum draw mode, maximum energy axis (`keV`), and tabbed/combined layout.
    Plotting,
    /// Default import behavior for ROIs, instruments, and calibrations.
    Importing,
    /// Acquisition polling intervals and USB/BLE scan durations (`s`).
    Scanning,
    /// GPS sampling frequency (`Hz`), track marker alpha, and extra metadata flags.
    Gps,
    /// Peak-fitting optimizer iteration limit, tolerance, and chi-squared weighting.
    Optimizer,
    /// Real-time count-rate and dose-rate ring-buffer length.
    RealTime,
    /// Spectrogram history length and ROI display window (`s`).
    Spectrogram,
    /// Log verbosity, ring-buffer size (restart required), and file/console sinks.
    Logging,
    /// Workbench layout preset reset and JSON import/export controls.
    Layouts,
}

pub(super) enum LayoutFileResult {
    Export(Option<PathBuf>),
    Import(Option<PathBuf>),
    OrtecRbfDir(Option<PathBuf>),
}

/// Active sub-view inside the collapsible Craft Theme Inspector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum ThemeInspectorTab {
    #[default]
    Tokens,
    Problems,
}

/// Floating two-pane Settings window with staged draft state and live theme preview.
pub struct SettingsDialog {
    /// Whether the window is currently open (`open_with` refreshes the draft and sets this to `true`).
    pub open: bool,
    draft: SettingsDraft,
    committed_theme_name: String,
    committed_appearance: luracs_egui_kit::theme_egui::CraftAppearance,
    committed_font_size: u32,
    live_preview_dirty: bool,
    show_theme_inspector: bool,
    theme_inspector_tab: ThemeInspectorTab,
    selected_theme_token: Option<craft_theme::ColorToken>,
    shortcut_filter: String,
    capturing_command: Option<&'static str>,
    selected_nav: SettingsNavSelection,
    device_drafts: HashMap<String, DeviceSettingsDraft>,
    layout_file_slot: PendingFileSlot<LayoutFileResult>,
    /// Outbox for `GuiAction`s (theme commands, layout import/export/reset, settings side effects).
    pub gui_actions: luracs_egui_kit::GuiActionQueue,
    #[cfg(test)]
    last_sidebar_rect: egui::Rect,
    #[cfg(test)]
    last_content_rect: egui::Rect,
}

/// Active item in the two-pane Settings window sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsNavSelection {
    /// An application-level settings category.
    App(AppSettingsSection),
    /// A connected detector's live hardware settings pane, identified by device name.
    Detector(String),
}

/// Renders a full-width Craft sidebar navigation row with rounded hover/selection highlight,
/// a 2 px left accent indicator bar when active, focus ring, disabled visuals, and ellipsis
/// truncation with hover tooltip.
fn settings_nav_item(ui: &mut egui::Ui, selected: bool, label: &str) -> egui::Response {
    let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
    let enabled = ui.is_enabled();
    let height = ui
        .spacing()
        .interact_size
        .y
        .max(tokens.typography.body + 10.0);
    let width = ui.available_width().max(1.0);
    let (rect, mut response) =
        ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, selected, label));

    let mut elided = false;
    if ui.is_rect_visible(rect) {
        let cr =
            egui::CornerRadius::same(tokens.shape.control_radius.round().clamp(0.0, 255.0) as u8);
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
        let text_pos = egui::pos2(text_left, galley.size().y.mul_add(-0.5, rect.center().y));
        ui.painter().galley(text_pos, galley, fg);
    }

    if elided {
        response = response.on_hover_text(label);
    }

    response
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

impl SettingsDialog {
    /// Persistent viewport identifier matching [`VIEWPORT_ID`].
    pub const VIEWPORT_ID: &'static str = VIEWPORT_ID;

    /// Commits every changed draft field through `Settings::update` and emits
    /// the corresponding live UI side effects and restart warnings.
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

        let appearance_changed = self.draft.appearance != self.committed_appearance;
        let font_size_changed = self.draft.font_size != self.committed_font_size;
        if theme_name_changed || appearance_changed || font_size_changed || self.live_preview_dirty
        {
            if let Some(theme_def) = registry
                .get(&self.draft.theme_name)
                .or_else(|| registry.iter().next())
            {
                luracs_egui_kit::theme_egui::apply_appearance(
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

        // INVARIANT: Persist all changed fields under a single `SharedSettings`
        // write lock and explicitly drop the guard before running logging or
        // modal side effects so nothing can deadlock on re-entrant reads.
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
                let brightness_val = luracs_egui_kit::theme_egui::format_craft_brightness(
                    self.draft.appearance.brightness,
                )
                .map(str::to_owned);
                if s.theme.craft_brightness != brightness_val {
                    put!(Category::Theme, "craft_brightness", brightness_val);
                }
                let density_val = Some(
                    luracs_egui_kit::theme_egui::format_craft_density(
                        self.draft.appearance.density,
                    )
                    .to_owned(),
                );
                if s.theme.craft_density != density_val {
                    put!(Category::Theme, "craft_density", density_val);
                }
                let ui_font_val = Some(
                    luracs_egui_kit::theme_egui::format_craft_ui_font(
                        self.draft.appearance.ui_font,
                    )
                    .to_owned(),
                );
                if s.theme.craft_ui_font != ui_font_val {
                    put!(Category::Theme, "craft_ui_font", ui_font_val);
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
            let next_ortec_rbf_dir = {
                let trimmed = self.draft.ortec_rbf_dir.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            };
            if s.scanning.ortec_rbf_dir != next_ortec_rbf_dir {
                put!(Category::Scanning, "ortec_rbf_dir", next_ortec_rbf_dir);
            }
            self.draft.ortec_rbf_dir = s.scanning.ortec_rbf_dir.clone().unwrap_or_default();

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
            if s.optimizer.integrate_bins != self.draft.optimizer_integrate_bins {
                put!(
                    Category::Optimizer,
                    "integrate_bins",
                    self.draft.optimizer_integrate_bins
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

    /// Revert any active live preview, clear shortcut capture, and close the dialog.
    pub fn discard_and_close(
        &mut self,
        ctx: &egui::Context,
        registry: &luracs_core::theme::ThemeRegistry,
    ) {
        self.revert_live_preview(ctx, registry);
        self.capturing_command = None;
        self.open = false;
    }

    /// Returns `true` when the Settings dialog is open and has an active
    /// unapplied appearance live preview.
    #[must_use]
    pub const fn has_live_preview(&self) -> bool {
        self.open && self.live_preview_dirty
    }

    /// Returns `true` while the Shortcuts pane is actively capturing a keypress.
    #[must_use]
    pub const fn is_capturing_shortcut(&self) -> bool {
        self.open && self.capturing_command.is_some()
    }

    fn is_dirty(&self, s: &Settings) -> bool {
        self.draft != SettingsDraft::from_settings(s)
    }

    /// Creates a closed [`SettingsDialog`] initialized with default draft values.
    pub fn new() -> Self {
        // Populate with defaults so `render` is well-defined before the
        // first `open_with` call. The draft is re-synced on every open.
        Self {
            open: false,
            draft: SettingsDraft::default(),
            committed_theme_name: luracs_core::theme::names::DEFAULT.to_owned(),
            committed_appearance: luracs_egui_kit::theme_egui::CraftAppearance::default(),
            committed_font_size: luracs_core::settings::Theme::default().font_size,
            live_preview_dirty: false,
            show_theme_inspector: false,
            theme_inspector_tab: ThemeInspectorTab::Tokens,
            selected_theme_token: None,
            shortcut_filter: String::new(),
            capturing_command: None,
            selected_nav: SettingsNavSelection::App(AppSettingsSection::Theme),
            device_drafts: HashMap::new(),
            layout_file_slot: PendingFileSlot::new(),
            gui_actions: luracs_egui_kit::GuiActionQueue::new(),
            #[cfg(test)]
            last_sidebar_rect: egui::Rect::NOTHING,
            #[cfg(test)]
            last_content_rect: egui::Rect::NOTHING,
        }
    }

    #[cfg(test)]
    #[allow(dead_code)]
    /// Internal workbench helper exposed across frontend crates.
    pub fn new_with(settings: &Settings) -> Self {
        let draft = SettingsDraft::from_settings(settings);
        Self {
            open: false,
            committed_theme_name: draft.theme_name.clone(),
            committed_appearance: draft.appearance,
            committed_font_size: draft.font_size,
            draft,
            live_preview_dirty: false,
            show_theme_inspector: false,
            theme_inspector_tab: ThemeInspectorTab::Tokens,
            selected_theme_token: None,
            shortcut_filter: String::new(),
            capturing_command: None,
            selected_nav: SettingsNavSelection::App(AppSettingsSection::Theme),
            device_drafts: HashMap::new(),
            layout_file_slot: PendingFileSlot::new(),
            gui_actions: luracs_egui_kit::GuiActionQueue::new(),
            #[cfg(test)]
            last_sidebar_rect: egui::Rect::NOTHING,
            #[cfg(test)]
            last_content_rect: egui::Rect::NOTHING,
        }
    }

    /// Opens the dialog directly on a connected detector's live settings pane.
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

    /// Opens the dialog after refreshing the staged draft from `settings`.
    pub fn open_with(&mut self, settings: &Settings) {
        self.draft = SettingsDraft::from_settings(settings);
        self.committed_theme_name = self.draft.theme_name.clone();
        self.committed_appearance = self.draft.appearance;
        self.committed_font_size = self.draft.font_size;
        self.live_preview_dirty = false;
        self.capturing_command = None;
        self.open = true;
    }

    /// Polls any pending asynchronous layout/folder file dialog and enqueues resulting actions.
    pub fn poll_layout_file_dialog(&mut self) {
        let Some(result) = self.layout_file_slot.take_ready() else {
            return;
        };
        match result {
            LayoutFileResult::Export(Some(path)) => {
                self.gui_actions
                    .push(luracs_egui_kit::GuiAction::ExportLayouts(path));
            }
            LayoutFileResult::Import(Some(path)) => {
                self.gui_actions
                    .push(luracs_egui_kit::GuiAction::ImportLayouts(path));
            }
            LayoutFileResult::OrtecRbfDir(Some(path)) => {
                self.draft.ortec_rbf_dir = path.display().to_string();
            }
            LayoutFileResult::Export(None)
            | LayoutFileResult::Import(None)
            | LayoutFileResult::OrtecRbfDir(None) => {}
        }
    }

    /// Renders the floating Settings viewport; no-ops when `open` is `false`.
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
        let modal_open = luracs_egui_kit::modals::has_modal_in_stack(modal_stack, viewport_id);
        let cancel_label = if dirty { "Cancel" } else { "Close" };

        let mut apply_clicked = false;
        let mut cancel_clicked = false;
        let mut close_from_modal = false;

        let outcome = ViewportShell::new(
            VIEWPORT_ID,
            "Settings",
            WindowPolicy::Fixed {
                base_size: [720.0, 560.0],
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
                    luracs_egui_kit::modals::render_modals_in_stack(ui, modal_stack, viewport_id),
                    Some(ConfirmAction::DiscardSettingsChanges)
                ) {
                    close_from_modal = true;
                }
            },
            |_| {},
            |ui| {
                ui.add_enabled_ui(!modal_open, |ui| {
                    if Button::new(cancel_label)
                        .variant(Variant::SECONDARY)
                        .show(ui)
                        .clicked()
                    {
                        cancel_clicked = true;
                    }
                    if Button::new("Apply")
                        .variant(Variant::PRIMARY)
                        .enabled(dirty)
                        .show(ui)
                        .clicked()
                    {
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
                .push(luracs_egui_kit::GuiAction::SettingsApplied(effects));
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn render_sections_with_registry(
        &mut self,
        registry: &luracs_core::theme::ThemeRegistry,
        ui: &mut egui::Ui,
    ) {
        section(ui, "Theme", |ui| {
            self.render_theme_with_registry(registry, ui);
        });
        section(ui, "Plotting", |ui| {
            self.render_plotting(ui);
        });
        section(ui, "Importing", |ui| {
            self.render_importing(ui);
        });
        section(ui, "Scanning", |ui| {
            self.render_scanning(ui);
        });
        section(ui, "GPS & map", |ui| {
            self.render_gps(ui);
        });
        section(ui, "Optimizer", |ui| {
            self.render_optimizer(ui);
        });
        section(ui, "Real-time values", |ui| {
            self.render_real_time(ui);
        });
        section(ui, "Spectrogram", |ui| {
            self.render_spectrogram(ui);
        });
        section(ui, "Logging", |ui| {
            self.render_logging(ui);
        });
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
        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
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
                    ui.painter().rect_filled(
                        pane_rect,
                        egui::CornerRadius::ZERO,
                        tokens.colors.surface.chrome,
                    );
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
                            craft_ui_widgets::display::Divider::horizontal().show(ui);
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
                .pane(SizeSpec::Fill { min: 240.0 }, ScrollMode::Vertical, |ui| {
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
                                let draft = self.device_drafts.entry(name.clone()).or_default();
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
                })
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

    /// Requests closing the Settings dialog, pushing a discard confirmation modal if the draft is dirty.
    ///
    /// Returns `true` when clean and safe to close immediately, or `false` when awaiting modal confirmation.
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
        if !luracs_egui_kit::modals::has_modal_in_stack(modal_stack, viewport_id) {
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

    /// Internal workbench helper exposed across frontend crates.
    pub fn revert_live_preview(
        &mut self,
        ctx: &egui::Context,
        registry: &luracs_core::theme::ThemeRegistry,
    ) {
        if self.live_preview_dirty {
            if let Some(theme_def) = registry
                .get(&self.committed_theme_name)
                .or_else(|| registry.iter().next())
            {
                luracs_egui_kit::theme_egui::apply_appearance(
                    ctx,
                    theme_def,
                    self.committed_appearance,
                    self.committed_font_size as f32,
                );
            }
            self.live_preview_dirty = false;
        }
    }

    /// Keeps `committed_theme_name` in sync when an external theme change occurs
    /// so canceling an active live preview reverts to the latest active theme.
    pub fn sync_external_theme_change(&mut self, theme_name: &str) {
        self.committed_theme_name = theme_name.to_owned();
    }
}

impl Default for SettingsDialog {
    fn default() -> Self {
        Self::new()
    }
}
