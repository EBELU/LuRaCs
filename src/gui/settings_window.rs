//! Settings dialog: egui port of Python's `SettingsDialog` +
//! `AdvancedSettingsDialog`.
//!
//! Adapted to the categorised [`Settings`] layout: one collapsible section
//! per [`Category`], rendered in `Category::ALL` order. Changes are staged
//! in a [`SettingsDraft`] and only committed on Apply, matching the Python
//! "build a dict, then dispatch" pattern via
//! [`Settings::update`](crate::settings::Settings::update).
//!
//! Theme changes are applied through [`ThemeManager::apply`] (which also
//! emits `ThemeChanged`; the app's event loop then persists
//! `theme.name` back to settings). Every other field goes straight through
//! `Settings::update`, which emits `SettingChanged` as usual.
//!
//! Fields whose new value only takes effect on next launch
//! (`logging.buffer_length` today) trigger a restart-required modal on
//! Apply.

use eframe::egui;
use serde_json::Value;

use crate::gui::{ColorScheme, ConfirmAction, ConfirmModal, InfoModal, Modal, ModalKind};
use crate::settings::{Category, Settings, SharedSettings, SharedSettingsExt};
use crate::theme_manager::ThemeManager;

#[derive(Debug, Clone, Default)]
pub struct SettingsSideEffects {
    pub color_scheme: Option<ColorScheme>,
    pub spectrogram_history_len: Option<usize>,
}

// ===========================================================================
// Draw-mode helper
// ===========================================================================
//
// The Python dialog used three radio buttons that map to two bools. Keep
// the three-button UX, represent it as a discrete enum in the draft.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DrawMode {
    Pen,
    Brush,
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
// The exact variant names come from `crate::gui::ColorScheme`. Assumed here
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
/// [`crate::settings::Settings`] by [`SettingsDraft::from_settings`].
#[derive(Debug, Clone, PartialEq)]
struct SettingsDraft {
    // Theme
    theme_name: String,
    color_rotator_scheme: ColorScheme,
    font_size: u32,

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
    /// True when the draft differs from `s` in any field. Compares by
    /// constructing a fresh draft so adding a field to `SettingsDraft`
    /// automatically participates in the check — no second field list to
    /// forget to update.
    fn has_changes(&self, s: &Settings) -> bool {
        *self != Self::from_settings(s)
    }

    /// Create a new `SettingsDraft` from a `Settings` instance.
    fn from_settings(s: &Settings) -> Self {
        Self {
            theme_name: s.theme.name.clone(),
            color_rotator_scheme: s.theme.color_rotator_scheme,
            font_size: s.theme.font_size,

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

pub struct SettingsDialog {
    /// Whether the window should be shown. The window's X button and the
    /// Cancel button both flip this to `false`; the `open_with` constructor
    /// flips it back to `true` after refreshing the draft.
    pub open: bool,
    draft: SettingsDraft,
    close_after_modal: bool,
    pub gui_events: crate::gui::GuiEventQueue,
}

impl SettingsDialog {
    pub fn new() -> Self {
        // Populate with defaults so `render` is well-defined before the
        // first `open_with` call. The draft is re-synced on every open.
        Self {
            open: false,
            draft: SettingsDraft::from_settings(&Settings::with_paths(
                // A throwaway `Paths` is unnecessary here — the draft is
                // overwritten by `open_with` before any render occurs.
                // This line exists only to satisfy `from_settings` if the
                // caller renders before opening, which would be a bug.
                // In practice: `SettingsDialog::new()` then immediately
                // `.open_with(&app.settings.read_settings())`.
                // Keeping the panic-free default avoids unwraps in `new`.
                crate::settings::Paths::new().expect("paths must resolve"),
            )),
            close_after_modal: false,
            gui_events: crate::gui::GuiEventQueue::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn new_with(settings: &Settings) -> Self {
        Self {
            open: false,
            draft: SettingsDraft::from_settings(settings),
            close_after_modal: false,
            gui_events: crate::gui::GuiEventQueue::new(),
        }
    }

    /// Open the dialog, refreshing the draft from the current settings.
    /// Call this from a menu-item handler.
    pub fn open_with(&mut self, settings: &Settings) {
        self.draft = SettingsDraft::from_settings(settings);
        self.open = true;
        self.close_after_modal = false;
    }

    // -----------------------------------------------------------------------
    // Render
    // -----------------------------------------------------------------------

    /// Render the window. No-ops when `open` is `false`.
    pub fn render(
        &mut self,
        ui: &egui::Ui,
        settings: &SharedSettings,
        theme_manager: &mut ThemeManager,
        modal_stack: &mut Vec<Modal>,
    ) {
        let mut effects = SettingsSideEffects::default();
        if !self.open {
            return;
        }

        let viewport_id = egui::ViewportId::from_hash_of(VIEWPORT_ID);

        if self.close_after_modal && !crate::gui::modals::has_modal_in_stack(modal_stack, viewport_id)
        {
            self.open = false;
            self.close_after_modal = false;
            return;
        }

        let builder = egui::ViewportBuilder::default()
            .with_title("Settings")
            .with_inner_size([460.0, 620.0])
            .with_resizable(false);

        let mut close_from_buttons = false;
        ui.ctx()
            .show_viewport_immediate(viewport_id, builder, |ui, _class| {
                if ui.input(|i| i.viewport().close_requested()) {
                    if self.request_cancel(settings, modal_stack) {
                        self.open = false;
                    } else {
                        ui.ctx()
                            .send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    }
                }

                let modal_open = crate::gui::modals::has_modal_in_stack(modal_stack, viewport_id);

                egui::Panel::bottom("settings_buttons").show(ui, |ui| {
                    ui.add_enabled_ui(!modal_open, |ui| {
                        close_from_buttons =
                            self.render_buttons(ui, settings, theme_manager, modal_stack, &mut effects);
                    });
                });

                egui::CentralPanel::default().show(ui, |ui| {
                    ui.add_enabled_ui(!modal_open, |ui| {
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            self.render_sections_with_registry(theme_manager.registry(), ui);
                        });
                    });
                });

                if matches!(
                    crate::gui::modals::render_modals_in_stack(ui, modal_stack, viewport_id),
                    Some(ConfirmAction::DiscardSettingsChanges)
                ) {
                    self.open = false;
                }
            });

        if close_from_buttons {
            self.open = false;
        }
        if effects.color_scheme.is_some() || effects.spectrogram_history_len.is_some() {
            self.gui_events
                .push(crate::gui::GuiEvent::SettingsApplied(effects));
        }
    }

    fn render_sections_with_registry(
        &mut self,
        registry: &crate::theme_manager::ThemeRegistry,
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
        registry: &crate::theme_manager::ThemeRegistry,
        ui: &mut egui::Ui,
    ) {
        // Theme picker sourced from the live registry, so user-loaded
        // themes appear here automatically.
        let label = registry
            .get(&self.draft.theme_name)
            .map(|t| t.meta.label().to_string())
            .unwrap_or_else(|| self.draft.theme_name.clone());

        egui::ComboBox::from_label("Theme")
            .selected_text(label)
            .show_ui(ui, |ui| {
                for theme in registry.iter() {
                    ui.selectable_value(
                        &mut self.draft.theme_name,
                        theme.meta.name.clone(),
                        theme.meta.label(),
                    );
                }
            });

        egui::ComboBox::from_label("Plot Colour Scheme")
            .selected_text(color_scheme_label(self.draft.color_rotator_scheme))
            .show_ui(ui, |ui| {
                for (scheme, label) in color_scheme_choices() {
                    ui.selectable_value(&mut self.draft.color_rotator_scheme, scheme, label);
                }
            });

        ui.add(egui::Slider::new(&mut self.draft.font_size, 2..=48).text("Font size"));
    }

    fn render_plotting(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.radio_value(&mut self.draft.draw_mode, DrawMode::Pen, "Pen");
            ui.radio_value(&mut self.draft.draw_mode, DrawMode::Brush, "Brush");
            ui.radio_value(&mut self.draft.draw_mode, DrawMode::Both, "Pen + Brush");
        });

        if self.draft.draw_mode != DrawMode::Pen {
            ui.label(
                egui::RichText::new("Brush fill is disabled in logarithmic view.")
                    .small()
                    .italics()
                    .color(ui.visuals().weak_text_color()),
            );
        }
        ui.add(
            egui::DragValue::new(&mut self.draft.energy_max)
                .range(100.0..=10_000.0)
                .suffix(" keV")
                .speed(10.0)
                .prefix("x max: "),
        );
        ui.checkbox(&mut self.draft.tabbed_spectrum_view, "Tabbed spectrum view");
    }

    fn render_importing(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(&mut self.draft.load_rois, "Load ROIs on import");
        ui.checkbox(&mut self.draft.load_instrument, "Load instrument on import");
        ui.checkbox(
            &mut self.draft.load_calibration,
            "Load calibration from instrument",
        );
    }

    fn render_scanning(&mut self, ui: &mut egui::Ui) {
        ui.add(
            egui::DragValue::new(&mut self.draft.update_loop_delay_s)
                .range(0.5..=1024.0)
                .speed(0.5)
                .suffix(" s")
                .prefix("Update loop delay: "),
        );
        ui.add(
            egui::DragValue::new(&mut self.draft.spectrum_update_delay_s)
                .range(0.5..=1024.0)
                .speed(0.5)
                .suffix(" s")
                .prefix("Spectrum update delay: "),
        );
        ui.add(
            egui::DragValue::new(&mut self.draft.ui_scan_length)
                .range(1..=100)
                .suffix(" s")
                .prefix("GUI scan length: "),
        );
        ui.add(
            egui::DragValue::new(&mut self.draft.headless_scan_length)
                .range(1..=100)
                .suffix(" s")
                .prefix("Headless scan length: "),
        );
    }

    fn render_gps(&mut self, ui: &mut egui::Ui) {
        ui.add(
            egui::DragValue::new(&mut self.draft.gps_sample_frequency)
                .range(0.1..=100.0)
                .speed(0.1)
                .suffix(" Hz")
                .prefix("Sample frequency: "),
        );
        ui.add(egui::Slider::new(&mut self.draft.gps_point_alpha, 0..=255).text("Point alpha"));
        ui.add(
            egui::DragValue::new(&mut self.draft.gps_move_to_current_max_rate_s)
                .range(0.1..=60.0)
                .speed(0.1)
                .suffix(" s")
                .prefix("Move-to-max rate: "),
        );
        ui.checkbox(
            &mut self.draft.gps_save_extra_gps_data,
            "Save extra GPS data",
        );
        ui.checkbox(
            &mut self.draft.gps_save_extra_measurement_time_data,
            "Save extra measurement time data",
        );
    }

    fn render_optimizer(&mut self, ui: &mut egui::Ui) {
        ui.add(
            egui::DragValue::new(&mut self.draft.optimizer_max_iter)
                .range(1..=10_000)
                .prefix("Max iterations: "),
        );
        ui.add(
            egui::DragValue::new(&mut self.draft.optimizer_tolerance)
                .range(1e-9..=1.0)
                .speed(1e-6)
                .prefix("Tolerance: "),
        );
        ui.checkbox(&mut self.draft.optimizer_use_chi2_weight, "Use χ² weight");
    }

    fn render_real_time(&mut self, ui: &mut egui::Ui) {
        ui.add(
            egui::DragValue::new(&mut self.draft.real_time_values_buffer_length)
                .range(1..=10_000)
                .prefix("Values buffer length: "),
        );
    }

    fn render_spectrogram(&mut self, ui: &mut egui::Ui) {
        ui.add(
            egui::DragValue::new(&mut self.draft.spectrogram_history_length)
                .range(32..=100_000)
                .prefix("History length: "),
        );
        ui.add(
            egui::DragValue::new(&mut self.draft.spectrogram_roi_display_duration_s)
                .range(1.0..=3600.0)
                .speed(1.0)
                .suffix(" s")
                .prefix("ROI display duration: "),
        );
    }

    fn render_logging(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(
            &mut self.draft.logging_verbose_calculations,
            "Verbose calculation logging",
        );
        ui.checkbox(&mut self.draft.logging_catch_exceptions, "Log exceptions");
        ui.checkbox(&mut self.draft.logging_write_to_file, "Write logs to file");
        ui.checkbox(
            &mut self.draft.logging_write_to_console,
            "Write logs to console",
        );
        ui.add(
            egui::DragValue::new(&mut self.draft.logging_buffer_length)
                .range(10..=100_000)
                .prefix("Log buffer length: "),
        );
        ui.label(
            egui::RichText::new("Log buffer length requires a restart.")
                .small()
                .italics(),
        );
    }

    fn render_buttons(
        &self,
        ui: &mut egui::Ui,
        settings: &SharedSettings,
        theme_manager: &mut ThemeManager,
        modal_stack: &mut Vec<Modal>,
        effects: &mut SettingsSideEffects,
    ) -> bool {
        let mut close_requested = false;
        let dirty = self.draft.has_changes(&settings.read_settings());
        let cancel_label = if dirty { "Cancel" } else { "Close" };
        ui.horizontal(|ui| {
            if ui.button("Apply").clicked() {
                *effects = self.apply(ui, settings, theme_manager, modal_stack);
            }
            if ui.button(cancel_label).clicked() {
                close_requested = self.request_cancel(settings, modal_stack);
            }
        });
        close_requested
    }

    fn request_cancel(&self, settings: &SharedSettings, modal_stack: &mut Vec<Modal>) -> bool {
        let settings_guard = settings.read_settings();
        let dirty = self.draft.has_changes(&settings_guard);
        drop(settings_guard);

        if !dirty {
            return true; // clean → close immediately
        }

        let viewport_id = egui::ViewportId::from_hash_of(VIEWPORT_ID);
        modal_stack.push(Modal::new(
            viewport_id,
            ModalKind::Confirm(ConfirmModal::new(
                "Discard changes?",
                "You have unapplied changes. Discard them and close the settings window?",
                ConfirmAction::DiscardSettingsChanges,
            )),
        ));
        false // keep dialog open until the modal decides
    }

    // -----------------------------------------------------------------------
    // Apply
    // -----------------------------------------------------------------------

    /// Commit every changed draft field through `Settings::update` and
    /// trigger the side-effects the old Python `edit_settings` /
    /// `edit_advanced_settings` performed on each change.
    fn apply(
        &self,
        ui: &egui::Ui,
        settings: &SharedSettings,
        theme_manager: &mut ThemeManager,
        modal_stack: &mut Vec<Modal>,
    ) -> SettingsSideEffects {
        let mut effects = SettingsSideEffects::default();
        // ---- 1. Theme (outside settings lock: ThemeManager::apply emits
        //         ThemeChanged, and the app's event loop persists it) ----
        let current_theme_name = settings.read_settings().theme.name.clone();
        if current_theme_name != self.draft.theme_name {
            if let Err(e) = theme_manager.apply(ui, &self.draft.theme_name) {
                tracing::warn!(theme = %self.draft.theme_name, "apply theme: {e}");
            }
            // Belt-and-braces: also persist here so `settings.theme.name`
            // is correct on this frame even before the event queue drains.
            let mut s = settings.write_settings();
            drop(s.update(
                Category::Theme,
                "name",
                Value::String(self.draft.theme_name.clone()),
            ));
            drop(s);
        }

        // ---- 2. Everything else, under a single write lock ----
        let mut font_size_changed = false;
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

            // Theme (remaining)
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
                font_size_changed = true;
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

            drop(s);
        } // write lock released

        // ---- 3. Side effects ----
        if font_size_changed {
            apply_font_size_to_ctx(ui.ctx(), self.draft.font_size);
        }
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
            crate::logging::set_catch_exceptions(on);
            tracing::info!(enabled = on, "catch_exceptions changed");
        }
        if let Some(on) = logging_file_changed {
            crate::logging::set_write_to_file(on);
            tracing::info!(enabled = on, "write_to_file changed");
        }
        if let Some(on) = logging_console_changed {
            crate::logging::set_write_to_console(on);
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

/// Render one collapsible section, open by default.
fn section(ui: &mut egui::Ui, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    egui::CollapsingHeader::new(title)
        .default_open(true)
        .show(ui, body);
}

fn color_scheme_label(scheme: ColorScheme) -> &'static str {
    color_scheme_choices()
        .into_iter()
        .find(|(s, _)| *s == scheme)
        .map(|(_, l)| l)
        .unwrap_or("(unknown)")
}

/// Rebuild the text-style table at `size`, matching the private
/// `apply_font_size` in `application.rs`. Exposed here so the dialog can
/// react to a font-size change without touching `LuRaCsApp`.
fn apply_font_size_to_ctx(ctx: &egui::Context, size: u32) {
    let px = size as f32;
    ctx.all_styles_mut(move |style| {
        style.text_styles = [
            (
                egui::TextStyle::Heading,
                egui::FontId::proportional(px * 1.4),
            ),
            (egui::TextStyle::Body, egui::FontId::proportional(px)),
            (egui::TextStyle::Button, egui::FontId::proportional(px)),
            (egui::TextStyle::Monospace, egui::FontId::monospace(px)),
            (
                egui::TextStyle::Small,
                egui::FontId::proportional(px * 0.85),
            ),
        ]
        .into_iter()
        .collect();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{PathOverrides, Paths};
    use crate::theme_manager::ThemeRegistry;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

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
                .base(std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")))
                .config(dir.join("cfg"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.clone()),
        )
        .unwrap();
        let settings = Settings::builder().paths(paths).build().unwrap();
        let draft = SettingsDraft::from_settings(&settings);
        let dlg = SettingsDialog {
            open: false,
            draft,
            close_after_modal: false,
            gui_events: crate::gui::GuiEventQueue::new(),
        };

        let registry = ThemeRegistry::with_builtins();

        let mut harness = Harness::builder()
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (dlg, reg): &mut (SettingsDialog, ThemeRegistry)| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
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

        apply_font_size_to_ctx(&harness.ctx, 16);
        drop(std::fs::remove_dir_all(&dir));
    }
}
