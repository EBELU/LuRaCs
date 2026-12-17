//! Per-category application settings section renderers.

use std::path::Path;

use eframe::egui;
use luracs_core::theme::ColorScheme;

use super::draft::{DrawMode, color_scheme_choices};
use super::{LayoutFileResult, SettingsDialog};
use crate::gui::widgets::form_grid::form_grid;

pub(super) fn color_scheme_label(scheme: ColorScheme) -> &'static str {
    color_scheme_choices()
        .into_iter()
        .find(|(s, _)| *s == scheme)
        .map(|(_, l)| l)
        .unwrap_or("(unknown)")
}

pub(super) fn section(ui: &mut egui::Ui, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    let tokens = crate::theme_egui::tokens_from_ctx(ui.ctx());
    ui.label(
        egui::RichText::new(title)
            .size(tokens.typography.heading)
            .strong()
            .color(tokens.colors.text.primary),
    );
    ui.add_space(tokens.size.gap_xs);
    crate::gui::widgets::Divider::horizontal().show(ui);
    ui.add_space(tokens.size.gap_md);
    body(ui);
    ui.add_space(tokens.size.gap_md);
}

impl SettingsDialog {
    pub(super) fn render_gps(&mut self, ui: &mut egui::Ui) {
        let em = (crate::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
        form_grid(ui, "settings_gps_grid", 2, |ui| {
            ui.label("Sample frequency");
            crate::gui::widgets::NumberField::new(&mut self.draft.gps_sample_frequency)
                .range(0.1..=100.0)
                .speed(0.1)
                .suffix(" Hz")
                .width(110.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("Point alpha");
            crate::gui::widgets::CraftSlider::new(&mut self.draft.gps_point_alpha, 0..=255)
                .id_salt("settings_gps_point_alpha")
                .a11y_label("Point alpha")
                .show(ui);
            ui.end_row();

            ui.label("Move-to-max rate");
            crate::gui::widgets::NumberField::new(&mut self.draft.gps_move_to_current_max_rate_s)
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

    pub(super) fn render_importing(&mut self, ui: &mut egui::Ui) {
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

    pub(super) fn render_layouts(&mut self, layouts_path: &Path, ui: &mut egui::Ui) {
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
                    let mut dlg = crate::gui::FileDialog::save()
                        .title("Export Layouts")
                        .filter("JSON", &["json"])
                        .file_name("layouts.json");
                    if let Some(parent) = layouts_path.parent().filter(|p| p.exists()) {
                        dlg = dlg.directory(parent);
                    }
                    self.layout_file_slot
                        .ask_save(ui.ctx(), dlg, LayoutFileResult::Export);
                }
                if ui.button("Import Layouts…").clicked() {
                    let mut dlg = crate::gui::FileDialog::open()
                        .title("Import Layouts")
                        .filter("JSON", &["json"]);
                    if let Some(parent) = layouts_path.parent().filter(|p| p.exists()) {
                        dlg = dlg.directory(parent);
                    }
                    self.layout_file_slot
                        .ask_file(ui.ctx(), dlg, LayoutFileResult::Import);
                }
            });
            ui.end_row();
        });
    }

    pub(super) fn render_logging(&mut self, ui: &mut egui::Ui) {
        let em = (crate::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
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
            crate::gui::widgets::NumberField::new(&mut self.draft.logging_buffer_length)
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

    pub(super) fn render_optimizer(&mut self, ui: &mut egui::Ui) {
        let em = (crate::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
        form_grid(ui, "settings_optimizer_grid", 2, |ui| {
            ui.label("Max iterations");
            crate::gui::widgets::NumberField::new(&mut self.draft.optimizer_max_iter)
                .range(1..=10_000)
                .width(110.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("Tolerance");
            crate::gui::widgets::NumberField::new(&mut self.draft.optimizer_tolerance)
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

    pub(super) fn render_plotting(&mut self, ui: &mut egui::Ui) {
        form_grid(ui, "settings_plotting_grid", 2, |ui| {
            ui.label("Draw mode");
            ui.horizontal(|ui| {
                ui.radio_value(&mut self.draft.draw_mode, DrawMode::Pen, "Pen");
                ui.radio_value(&mut self.draft.draw_mode, DrawMode::Brush, "Brush");
                ui.radio_value(&mut self.draft.draw_mode, DrawMode::Both, "Pen + Brush");
            });
            ui.end_row();

            let em = (crate::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
            ui.label("Energy x max");
            crate::gui::widgets::NumberField::new(&mut self.draft.energy_max)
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

    pub(super) fn render_real_time(&mut self, ui: &mut egui::Ui) {
        let em = (crate::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
        form_grid(ui, "settings_real_time_grid", 2, |ui| {
            ui.label("Values buffer length");
            crate::gui::widgets::NumberField::new(&mut self.draft.real_time_values_buffer_length)
                .range(1..=10_000)
                .width(110.0 * em)
                .show(ui);
            ui.end_row();
        });
    }

    pub(super) fn render_scanning(&mut self, ui: &mut egui::Ui) {
        let em = (crate::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
        form_grid(ui, "settings_scanning_grid", 2, |ui| {
            ui.label("Update loop delay");
            crate::gui::widgets::NumberField::new(&mut self.draft.update_loop_delay_s)
                .range(0.5..=1024.0)
                .speed(0.5)
                .suffix(" s")
                .width(110.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("Spectrum update delay");
            crate::gui::widgets::NumberField::new(&mut self.draft.spectrum_update_delay_s)
                .range(0.5..=1024.0)
                .speed(0.5)
                .suffix(" s")
                .width(110.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("GUI scan length");
            crate::gui::widgets::NumberField::new(&mut self.draft.ui_scan_length)
                .range(1..=100)
                .suffix(" s")
                .width(110.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("Headless scan length");
            crate::gui::widgets::NumberField::new(&mut self.draft.headless_scan_length)
                .range(1..=100)
                .suffix(" s")
                .width(110.0 * em)
                .show(ui);
            ui.end_row();
        });
    }

    pub(super) fn render_spectrogram(&mut self, ui: &mut egui::Ui) {
        let em = (crate::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
        form_grid(ui, "settings_spectrogram_grid", 2, |ui| {
            ui.label("History length");
            crate::gui::widgets::NumberField::new(&mut self.draft.spectrogram_history_length)
                .range(32..=100_000)
                .width(110.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("ROI display duration");
            crate::gui::widgets::NumberField::new(&mut self.draft.spectrogram_roi_display_duration_s)
                .range(1.0..=3600.0)
                .speed(1.0)
                .suffix(" s")
                .width(110.0 * em)
                .show(ui);
            ui.end_row();
        });
    }

    pub(super) fn render_theme_with_registry(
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
            crate::gui::widgets::CraftSelect::new("settings_theme_combo", &label)
                .width(180.0)
                .a11y_label("Theme")
                .show(ui, |ui| {
                    for theme in registry.iter() {
                        crate::gui::widgets::CraftSelect::option_value(
                            ui,
                            &mut self.draft.theme_name,
                            theme.meta.name.clone(),
                            theme.meta.label(),
                        );
                    }
                });
            ui.end_row();

            ui.label("Surface Style");
            crate::gui::widgets::Segmented::new("settings_craft_scheme").show(
                ui,
                &mut self.draft.appearance.scheme,
                &[
                    (crate::theme_egui::Scheme::Flat, "Flat"),
                    (crate::theme_egui::Scheme::Quiet, "Quiet"),
                ],
            );
            ui.end_row();

            ui.label("Craft Tone");
            let tone_label = self
                .draft
                .appearance
                .brightness
                .map_or("Theme Default", crate::theme_egui::Brightness::label);
            crate::gui::widgets::CraftSelect::new("settings_craft_brightness", tone_label)
                .width(180.0)
                .a11y_label("Craft Tone")
                .show(ui, |ui| {
                    crate::gui::widgets::CraftSelect::option_value(
                        ui,
                        &mut self.draft.appearance.brightness,
                        None,
                        "Theme Default",
                    );
                    for tone in crate::theme_egui::Brightness::ALL {
                        crate::gui::widgets::CraftSelect::option_value(
                            ui,
                            &mut self.draft.appearance.brightness,
                            Some(tone),
                            tone.label(),
                        );
                    }
                });
            ui.end_row();

            ui.label("UI Density");
            crate::gui::widgets::Segmented::new("settings_craft_density").show(
                ui,
                &mut self.draft.appearance.density,
                &[
                    (crate::theme_egui::Density::Compact, "Compact"),
                    (crate::theme_egui::Density::Comfortable, "Comfortable"),
                ],
            );
            ui.end_row();

            ui.label("Plot Colour Scheme");
            crate::gui::widgets::CraftSelect::new(
                "settings_color_scheme_combo",
                color_scheme_label(self.draft.color_rotator_scheme),
            )
            .width(180.0)
            .a11y_label("Plot Colour Scheme")
            .show(ui, |ui| {
                for (scheme, label) in color_scheme_choices() {
                    crate::gui::widgets::CraftSelect::option_value(
                        ui,
                        &mut self.draft.color_rotator_scheme,
                        scheme,
                        label,
                    );
                }
            });
            ui.end_row();

            ui.label("Font size");
            crate::gui::widgets::CraftSlider::new(&mut self.draft.font_size, 8..=48)
                .id_salt("settings_font_size_slider")
                .suffix(" pt")
                .a11y_label("Font size")
                .show(ui);
            ui.end_row();
        });

        let theme_name_changed = self.draft.theme_name != prev_theme_name;
        if theme_name_changed && self.draft.appearance.brightness == prev_appearance.brightness {
            // INVARIANT: Switching to a named theme clears any active Craft Tone
            // override so the newly picked theme's own palette is immediately visible.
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

        // Collapsible live Craft Theme Inspector powered by `craft-theme-editor`.
        let tokens = crate::theme_egui::tokens_from_ctx(ui.ctx());
        ui.add_space(tokens.size.gap_md);
        ui.horizontal(|ui| {
            let toggle_label = if self.show_theme_inspector {
                "Hide Craft Theme Inspector"
            } else {
                "Inspect Craft Theme Tokens…"
            };
            if ui.button(toggle_label).clicked() {
                self.show_theme_inspector = !self.show_theme_inspector;
            }
            if self.show_theme_inspector {
                crate::gui::widgets::Segmented::new("settings_theme_inspector_tab").show(
                    ui,
                    &mut self.theme_inspector_tab,
                    &[
                        (super::ThemeInspectorTab::Tokens, "Tokens"),
                        (super::ThemeInspectorTab::Problems, "Contrast"),
                    ],
                );
            }
        });

        if self.show_theme_inspector
            && let Some(theme_def) = registry
                .get(&self.draft.theme_name)
                .or_else(|| registry.iter().next())
        {
            let craft_def = craft_theme::builtins()
                .iter()
                .find(|t| t.id.as_str() == theme_def.meta.name)
                .cloned()
                .unwrap_or_else(|| theme_def.to_craft_theme());
            let dark_mode = matches!(theme_def.meta.variant, luracs_core::theme::Variant::Dark);
            let appearance = self.draft.appearance.to_craft_appearance(dark_mode);
            let subject = craft_theme_editor::ThemeSubject::new(&craft_def, appearance);
            self.theme_workspace.refresh(&subject);

            ui.add_space(tokens.size.gap_sm);
            egui::Frame::group(ui.style())
                .fill(tokens.colors.surface.darker)
                .show(ui, |ui| {
                    ui.set_min_height(260.0);
                    ui.set_max_height(320.0);
                    match self.theme_inspector_tab {
                        super::ThemeInspectorTab::Tokens => {
                            if let Some(explained) = self.theme_workspace.explained().cloned() {
                                ui.columns(2, |cols| {
                                    craft_theme_editor::TokenBrowser::new(
                                        &explained,
                                        craft_ui_contract::contract::Bind::bound(
                                            &mut self.theme_workspace.pick,
                                        ),
                                    )
                                    .show(&mut cols[0]);
                                    let mut detail = craft_theme_editor::TokenDetail::new(&explained);
                                    if let Some(pick) = self.theme_workspace.pick.as_ref() {
                                        detail = detail.pick(pick);
                                    }
                                    detail.show(&mut cols[1]);
                                });
                            }
                        }
                        super::ThemeInspectorTab::Problems => {
                            if let (Some(report), Some(explained)) = (
                                self.theme_workspace.report().cloned(),
                                self.theme_workspace.explained().cloned(),
                            ) {
                                let out = craft_theme_editor::Problems::new(
                                    &report, &explained, &subject,
                                )
                                .show(ui);
                                if let Some(pick) = out.picked {
                                    self.theme_workspace.pick = Some(pick);
                                    self.theme_inspector_tab = super::ThemeInspectorTab::Tokens;
                                }
                            }
                        }
                    }
                });
        }
    }
}
