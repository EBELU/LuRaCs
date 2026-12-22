//! Persistence and live side-effect application for staged [`SettingsDialog`] drafts.

use eframe::egui;

use luracs_core::settings::{Category, Settings, SharedSettings, SharedSettingsExt as _};
use luracs_egui_kit::events::SettingsSideEffects;
use luracs_egui_kit::{InfoModal, Modal, ModalKind};

use super::draft::SettingsDraft;
use super::{SettingsDialog, VIEWPORT_ID, font_size_f32};

#[derive(Default)]
struct LoggingSideEffects {
    catch_exceptions: Option<bool>,
    write_to_console: Option<bool>,
    write_to_file: Option<bool>,
}

impl SettingsDialog {
    /// Commits every changed draft field through `Settings::update` and emits
    /// the corresponding live UI side effects and restart warnings.
    pub(super) fn apply(
        &mut self,
        ui: &egui::Ui,
        settings: &SharedSettings,
        registry: &luracs_core::theme::ThemeRegistry,
        modal_stack: &mut Vec<Modal>,
    ) -> SettingsSideEffects {
        self.capturing_command = None;
        let mut effects = SettingsSideEffects::default();
        let current_theme_name = settings.read_settings().theme.name.clone();
        let theme_name_changed = current_theme_name != self.draft.theme.name;
        let appearance_changed = self.draft.theme.appearance != self.committed_appearance;
        self.apply_theme_preview(ui, registry, theme_name_changed, appearance_changed);

        // INVARIANT: Persist all changed fields under a single `SharedSettings`
        // write lock and explicitly drop the guard before running logging or
        // modal side effects so nothing can deadlock on re-entrant reads.
        let mut restart_fields: Vec<&'static str> = Vec::new();
        let (color_scheme_changed, spectrogram_history_changed, logging_changes) = {
            let mut settings_guard = settings.write_settings();
            let color_scheme_changed = self.apply_theme_fields(
                &mut settings_guard,
                theme_name_changed,
                appearance_changed,
            );
            apply_plotting_and_importing(&mut settings_guard, &self.draft);
            apply_scanning_and_gps(&mut settings_guard, &mut self.draft);
            let spectrogram_history_changed =
                apply_optimizer_realtime_and_spectrogram(&mut settings_guard, &self.draft);
            let logging_changes = apply_logging_and_keybindings(
                &mut settings_guard,
                &self.draft,
                &mut effects,
                &mut restart_fields,
            );

            if let Err(err) = settings_guard.save() {
                tracing::warn!(error = %err, "failed to persist settings after Apply");
            }
            drop(settings_guard);
            (
                color_scheme_changed,
                spectrogram_history_changed,
                logging_changes,
            )
        };

        self.emit_apply_side_effects(
            color_scheme_changed,
            spectrogram_history_changed,
            &logging_changes,
            &restart_fields,
            &mut effects,
            modal_stack,
        );
        effects
    }

    fn apply_theme_fields(
        &self,
        settings_guard: &mut Settings,
        theme_name_changed: bool,
        appearance_changed: bool,
    ) -> bool {
        if theme_name_changed {
            put_setting(
                settings_guard,
                Category::Theme,
                "name",
                serde_json::json!(self.draft.theme.name),
            );
        }
        if appearance_changed {
            let brightness_val = luracs_egui_kit::theme_egui::format_craft_brightness(
                self.draft.theme.appearance.brightness,
            )
            .map(str::to_owned);
            if settings_guard.theme.craft_brightness != brightness_val {
                put_setting(
                    settings_guard,
                    Category::Theme,
                    "craft_brightness",
                    serde_json::json!(brightness_val),
                );
            }
            let density_val = Some(
                luracs_egui_kit::theme_egui::format_craft_density(
                    self.draft.theme.appearance.density,
                )
                .to_owned(),
            );
            if settings_guard.theme.craft_density != density_val {
                put_setting(
                    settings_guard,
                    Category::Theme,
                    "craft_density",
                    serde_json::json!(density_val),
                );
            }
            let ui_font_val = Some(
                luracs_egui_kit::theme_egui::format_craft_ui_font(
                    self.draft.theme.appearance.ui_font,
                )
                .to_owned(),
            );
            if settings_guard.theme.craft_ui_font != ui_font_val {
                put_setting(
                    settings_guard,
                    Category::Theme,
                    "craft_ui_font",
                    serde_json::json!(ui_font_val),
                );
            }
        }
        let color_scheme_changed =
            if settings_guard.theme.color_rotator_scheme == self.draft.theme.color_rotator_scheme {
                false
            } else {
                put_setting(
                    settings_guard,
                    Category::Theme,
                    "color_rotator_scheme",
                    serde_json::json!(self.draft.theme.color_rotator_scheme),
                );
                true
            };
        if settings_guard.theme.font_size != self.draft.theme.font_size {
            put_setting(
                settings_guard,
                Category::Theme,
                "font_size",
                serde_json::json!(self.draft.theme.font_size),
            );
        }
        color_scheme_changed
    }

    fn apply_theme_preview(
        &mut self,
        ui: &egui::Ui,
        registry: &luracs_core::theme::ThemeRegistry,
        theme_name_changed: bool,
        appearance_changed: bool,
    ) {
        let font_size_changed = self.draft.theme.font_size != self.committed_font_size;
        if theme_name_changed || appearance_changed || font_size_changed || self.live_preview_dirty
        {
            if let Some(theme_def) = registry
                .get(&self.draft.theme.name)
                .or_else(|| registry.iter().next())
            {
                luracs_egui_kit::theme_egui::apply_appearance(
                    ui.ctx(),
                    theme_def,
                    self.draft.theme.appearance,
                    font_size_f32(self.draft.theme.font_size),
                );
            }
            self.committed_theme_name = self.draft.theme.name.clone();
            self.committed_appearance = self.draft.theme.appearance;
            self.committed_font_size = self.draft.theme.font_size;
            self.live_preview_dirty = false;
        }
        if theme_name_changed {
            self.gui_actions
                .push_cmd(luracs_core::AppCommand::SetTheme {
                    name: self.draft.theme.name.clone(),
                });
        }
    }

    fn emit_apply_side_effects(
        &self,
        color_scheme_changed: bool,
        spectrogram_history_changed: Option<usize>,
        logging_changes: &LoggingSideEffects,
        restart_fields: &[&'static str],
        effects: &mut SettingsSideEffects,
        modal_stack: &mut Vec<Modal>,
    ) {
        if color_scheme_changed {
            effects.color_scheme = Some(self.draft.theme.color_rotator_scheme);
            tracing::info!(
                scheme = ?self.draft.theme.color_rotator_scheme,
                "colour scheme changed",
            );
        }
        if let Some(len) = spectrogram_history_changed {
            effects.spectrogram_history_len = Some(len);
            tracing::info!(length = len, "spectrogram history length changed");
        }
        emit_logging_side_effects(logging_changes);
        push_restart_modal(restart_fields, modal_stack);
    }
}

fn apply_logging_and_keybindings(
    settings_guard: &mut Settings,
    draft: &SettingsDraft,
    effects: &mut SettingsSideEffects,
    restart_fields: &mut Vec<&'static str>,
) -> LoggingSideEffects {
    let mut changes = LoggingSideEffects::default();

    if settings_guard.logging.verbose_calculations != draft.logging.verbose_calculations {
        put_setting(
            settings_guard,
            Category::Logging,
            "verbose_calculations",
            serde_json::json!(draft.logging.verbose_calculations),
        );
    }
    if settings_guard.logging.buffer_length != draft.logging.buffer_length {
        put_setting(
            settings_guard,
            Category::Logging,
            "buffer_length",
            serde_json::json!(draft.logging.buffer_length),
        );
        restart_fields.push("logging.buffer_length");
    }
    if settings_guard.logging.catch_exceptions != draft.logging.catch_exceptions {
        put_setting(
            settings_guard,
            Category::Logging,
            "catch_exceptions",
            serde_json::json!(draft.logging.catch_exceptions),
        );
        changes.catch_exceptions = Some(draft.logging.catch_exceptions);
    }
    if settings_guard.logging.write_to_file != draft.logging.sinks.write_to_file {
        put_setting(
            settings_guard,
            Category::Logging,
            "write_to_file",
            serde_json::json!(draft.logging.sinks.write_to_file),
        );
        changes.write_to_file = Some(draft.logging.sinks.write_to_file);
    }
    if settings_guard.logging.write_to_console != draft.logging.sinks.write_to_console {
        put_setting(
            settings_guard,
            Category::Logging,
            "write_to_console",
            serde_json::json!(draft.logging.sinks.write_to_console),
        );
        changes.write_to_console = Some(draft.logging.sinks.write_to_console);
    }

    let normalized_kb = luracs_core::Keymap::from_overrides(&draft.keybindings)
        .overrides()
        .clone();
    if settings_guard.keybindings != normalized_kb {
        match settings_guard.set_keybindings(normalized_kb) {
            Ok(()) => {
                effects.keybindings = Some(settings_guard.keybindings.clone());
            }
            Err(err) => {
                tracing::warn!(error = %err, "failed to update keybindings");
            }
        }
    }

    changes
}

fn apply_logging_bool(setting: Option<bool>, setter: fn(bool), field_name: &'static str) {
    if let Some(enabled) = setting {
        setter(enabled);
        tracing::info!(enabled, field = field_name, "logging setting changed");
    }
}

fn apply_optimizer_realtime_and_spectrogram(
    settings_guard: &mut Settings,
    draft: &SettingsDraft,
) -> Option<usize> {
    if settings_guard.optimizer.max_iter != draft.optimizer.max_iter {
        put_setting(
            settings_guard,
            Category::Optimizer,
            "max_iter",
            serde_json::json!(draft.optimizer.max_iter),
        );
    }
    if (settings_guard.optimizer.tolerance - draft.optimizer.tolerance).abs() > f64::EPSILON {
        put_setting(
            settings_guard,
            Category::Optimizer,
            "tolerance",
            serde_json::json!(draft.optimizer.tolerance),
        );
    }
    if settings_guard.optimizer.use_chi2_weight != draft.optimizer.use_chi2_weight {
        put_setting(
            settings_guard,
            Category::Optimizer,
            "use_chi2_weight",
            serde_json::json!(draft.optimizer.use_chi2_weight),
        );
    }
    if settings_guard.optimizer.integrate_bins != draft.optimizer.integrate_bins {
        put_setting(
            settings_guard,
            Category::Optimizer,
            "integrate_bins",
            serde_json::json!(draft.optimizer.integrate_bins),
        );
    }

    if settings_guard.real_time.values_buffer_length != draft.real_time.values_buffer_length {
        put_setting(
            settings_guard,
            Category::RealTime,
            "values_buffer_length",
            serde_json::json!(draft.real_time.values_buffer_length),
        );
    }

    let spectrogram_history_changed =
        if settings_guard.spectrogram.history_length == draft.spectrogram.history_length {
            None
        } else {
            put_setting(
                settings_guard,
                Category::Spectrogram,
                "history_length",
                serde_json::json!(draft.spectrogram.history_length),
            );
            Some(draft.spectrogram.history_length)
        };
    if (settings_guard.spectrogram.roi_display_duration_s
        - draft.spectrogram.roi_display_duration_s)
        .abs()
        > f64::EPSILON
    {
        put_setting(
            settings_guard,
            Category::Spectrogram,
            "roi_display_duration_s",
            serde_json::json!(draft.spectrogram.roi_display_duration_s),
        );
    }
    spectrogram_history_changed
}

fn apply_plotting_and_importing(settings_guard: &mut Settings, draft: &SettingsDraft) {
    let (pen, brush) = draft.plotting.draw_mode.to_flags();
    if settings_guard.plotting.pen != pen {
        put_setting(
            settings_guard,
            Category::Plotting,
            "pen",
            serde_json::json!(pen),
        );
    }
    if settings_guard.plotting.brush != brush {
        put_setting(
            settings_guard,
            Category::Plotting,
            "brush",
            serde_json::json!(brush),
        );
    }
    if (settings_guard.plotting.energy_max - draft.plotting.energy_max).abs() > f64::EPSILON {
        put_setting(
            settings_guard,
            Category::Plotting,
            "energy_max",
            serde_json::json!(draft.plotting.energy_max),
        );
    }
    if settings_guard.plotting.tabbed_spectrum_view != draft.plotting.tabbed_spectrum_view {
        put_setting(
            settings_guard,
            Category::Plotting,
            "tabbed_spectrum_view",
            serde_json::json!(draft.plotting.tabbed_spectrum_view),
        );
    }

    if settings_guard.importing.load_rois != draft.importing.load_rois {
        put_setting(
            settings_guard,
            Category::Importing,
            "load_rois",
            serde_json::json!(draft.importing.load_rois),
        );
    }
    if settings_guard.importing.load_instrument != draft.importing.load_instrument {
        put_setting(
            settings_guard,
            Category::Importing,
            "load_instrument",
            serde_json::json!(draft.importing.load_instrument),
        );
    }
    if settings_guard.importing.load_calibration != draft.importing.load_calibration {
        put_setting(
            settings_guard,
            Category::Importing,
            "load_calibration",
            serde_json::json!(draft.importing.load_calibration),
        );
    }
}

fn apply_scanning_and_gps(settings_guard: &mut Settings, draft: &mut SettingsDraft) {
    if (settings_guard.scanning.update_loop_delay_s - draft.scanning.update_loop_delay_s).abs()
        > f64::EPSILON
    {
        put_setting(
            settings_guard,
            Category::Scanning,
            "update_loop_delay_s",
            serde_json::json!(draft.scanning.update_loop_delay_s),
        );
    }
    if (settings_guard.scanning.spectrum_update_delay_s - draft.scanning.spectrum_update_delay_s)
        .abs()
        > f64::EPSILON
    {
        put_setting(
            settings_guard,
            Category::Scanning,
            "spectrum_update_delay_s",
            serde_json::json!(draft.scanning.spectrum_update_delay_s),
        );
    }
    if settings_guard.scanning.ui_scan_length != draft.scanning.ui_scan_length {
        put_setting(
            settings_guard,
            Category::Scanning,
            "ui_scan_length",
            serde_json::json!(draft.scanning.ui_scan_length),
        );
    }
    if settings_guard.scanning.headless_scan_length != draft.scanning.headless_scan_length {
        put_setting(
            settings_guard,
            Category::Scanning,
            "headless_scan_length",
            serde_json::json!(draft.scanning.headless_scan_length),
        );
    }
    let next_ortec_rbf_dir = {
        let trimmed = draft.scanning.ortec_rbf_dir.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    };
    if settings_guard.scanning.ortec_rbf_dir != next_ortec_rbf_dir {
        put_setting(
            settings_guard,
            Category::Scanning,
            "ortec_rbf_dir",
            serde_json::json!(next_ortec_rbf_dir),
        );
    }
    draft.scanning.ortec_rbf_dir = settings_guard
        .scanning
        .ortec_rbf_dir
        .clone()
        .unwrap_or_default();

    if (settings_guard.gps.sample_frequency - draft.gps.sample_frequency).abs() > f64::EPSILON {
        put_setting(
            settings_guard,
            Category::Gps,
            "sample_frequency",
            serde_json::json!(draft.gps.sample_frequency),
        );
    }
    if settings_guard.gps.point_alpha != draft.gps.point_alpha {
        put_setting(
            settings_guard,
            Category::Gps,
            "point_alpha",
            serde_json::json!(draft.gps.point_alpha),
        );
    }
    if (settings_guard.gps.move_to_current_max_rate_s - draft.gps.move_to_current_max_rate_s).abs()
        > f64::EPSILON
    {
        put_setting(
            settings_guard,
            Category::Gps,
            "move_to_current_max_rate_s",
            serde_json::json!(draft.gps.move_to_current_max_rate_s),
        );
    }
    if settings_guard.gps.save_extra_gps_data != draft.gps.save_extra_gps_data {
        put_setting(
            settings_guard,
            Category::Gps,
            "save_extra_gps_data",
            serde_json::json!(draft.gps.save_extra_gps_data),
        );
    }
    if settings_guard.gps.save_extra_measurement_time_data
        != draft.gps.save_extra_measurement_time_data
    {
        put_setting(
            settings_guard,
            Category::Gps,
            "save_extra_measurement_time_data",
            serde_json::json!(draft.gps.save_extra_measurement_time_data),
        );
    }
}

fn emit_logging_side_effects(logging_changes: &LoggingSideEffects) {
    apply_logging_bool(
        logging_changes.catch_exceptions,
        luracs_core::logging::set_catch_exceptions,
        "catch_exceptions",
    );
    apply_logging_bool(
        logging_changes.write_to_file,
        luracs_core::logging::set_write_to_file,
        "write_to_file",
    );
    apply_logging_bool(
        logging_changes.write_to_console,
        luracs_core::logging::set_write_to_console,
        "write_to_console",
    );
}

fn push_restart_modal(restart_fields: &[&'static str], modal_stack: &mut Vec<Modal>) {
    if restart_fields.is_empty() {
        return;
    }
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

fn put_setting(
    settings_guard: &mut Settings,
    category: Category,
    field: &str,
    value: serde_json::Value,
) {
    drop(settings_guard.update(category, field, value));
}
