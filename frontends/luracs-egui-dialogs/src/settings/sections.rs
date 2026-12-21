//! Per-category application settings section renderers.

use std::path::Path;

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _, ShowContainer as _};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::{Checkbox, Radio, RadioGroup};
use eframe::egui;
use luracs_core::theme::ColorScheme;

use super::draft::{DrawMode, color_scheme_choices};
use super::{LayoutFileResult, SettingsDialog};
use luracs_egui_kit::widgets::form_grid::form_grid;

pub(super) fn color_scheme_label(scheme: ColorScheme) -> &'static str {
    color_scheme_choices()
        .into_iter()
        .find(|(s, _)| *s == scheme)
        .map(|(_, l)| l)
        .unwrap_or("(unknown)")
}

pub(super) fn section(ui: &mut egui::Ui, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
    ui.label(
        egui::RichText::new(title)
            .size(tokens.typography.heading)
            .strong()
            .color(tokens.colors.text.primary),
    );
    ui.add_space(tokens.size.gap_xs);
    craft_ui_widgets::display::Divider::horizontal().show(ui);
    ui.add_space(tokens.size.gap_md);
    body(ui);
    ui.add_space(tokens.size.gap_md);
}

impl SettingsDialog {
    pub(super) fn render_gps(&mut self, ui: &mut egui::Ui) {
        let em = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
        form_grid(ui, "settings_gps_grid", 2, |ui| {
            ui.label("Sample frequency");
            luracs_egui_kit::widgets::NumberField::new(&mut self.draft.gps_sample_frequency)
                .range(0.1..=100.0)
                .speed(0.1)
                .suffix(" Hz")
                .width(110.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("Point alpha");
            ui.horizontal(|ui| {
                let mut alpha = f64::from(self.draft.gps_point_alpha);
                ui.push_id("settings_gps_point_alpha", |ui| {
                    craft_ui_widgets::value_drag::Slider::new(Bind::bound(&mut alpha), 0.0..=255.0)
                        .label("Point alpha")
                        .step(1.0)
                        .show(ui);
                });
                self.draft.gps_point_alpha = alpha.round().clamp(0.0, 255.0) as u8;
                ui.monospace(format!("{}", self.draft.gps_point_alpha));
            });
            ui.end_row();

            ui.label("Move-to-max rate");
            luracs_egui_kit::widgets::NumberField::new(&mut self.draft.gps_move_to_current_max_rate_s)
                .range(0.1..=60.0)
                .speed(0.1)
                .suffix(" s")
                .width(110.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("Extra GPS data");
            Checkbox::new(Bind::bound(&mut self.draft.gps_save_extra_gps_data))
                .label("Save extra GPS data")
                .show(ui);
            ui.end_row();

            ui.label("Measurement time data");
            Checkbox::new(Bind::bound(
                &mut self.draft.gps_save_extra_measurement_time_data,
            ))
            .label("Save extra measurement time data")
            .show(ui);
            ui.end_row();
        });
    }

    pub(super) fn render_importing(&mut self, ui: &mut egui::Ui) {
        form_grid(ui, "settings_importing_grid", 2, |ui| {
            ui.label("ROIs");
            Checkbox::new(Bind::bound(&mut self.draft.load_rois))
                .label("Load ROIs on import")
                .show(ui);
            ui.end_row();

            ui.label("Instrument");
            Checkbox::new(Bind::bound(&mut self.draft.load_instrument))
                .label("Load instrument on import")
                .show(ui);
            ui.end_row();

            ui.label("Calibration");
            Checkbox::new(Bind::bound(&mut self.draft.load_calibration))
                .label("Load calibration from instrument")
                .show(ui);
            ui.end_row();
        });
    }

    pub(super) fn render_layouts(&mut self, layouts_path: &Path, ui: &mut egui::Ui) {
        form_grid(ui, "settings_layouts_grid", 2, |ui| {
            ui.label("Layouts file");
            ui.label(egui::RichText::new(layouts_path.display().to_string()).monospace());
            ui.end_row();

            ui.label("Built-in presets");
            if Button::new("Reset All Built-in Presets")
                .variant(Variant::SECONDARY)
                .show(ui)
                .clicked()
            {
                self.gui_actions
                    .push(luracs_egui_kit::GuiAction::ResetBuiltInLayouts);
            }
            ui.end_row();

            ui.label("Backup / transfer");
            ui.horizontal(|ui| {
                if Button::new("Export Layouts…")
                    .variant(Variant::SECONDARY)
                    .show(ui)
                    .clicked()
                {
                    let mut dlg = luracs_egui_kit::FileDialog::save()
                        .title("Export Layouts")
                        .filter("JSON", &["json"])
                        .file_name("layouts.json");
                    if let Some(parent) = layouts_path.parent().filter(|p| p.exists()) {
                        dlg = dlg.directory(parent);
                    }
                    self.layout_file_slot
                        .ask_save(ui.ctx(), dlg, LayoutFileResult::Export);
                }
                if Button::new("Import Layouts…")
                    .variant(Variant::SECONDARY)
                    .show(ui)
                    .clicked()
                {
                    let mut dlg = luracs_egui_kit::FileDialog::open()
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
        let em = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
        form_grid(ui, "settings_logging_grid", 2, |ui| {
            ui.label("Calculations");
            Checkbox::new(Bind::bound(&mut self.draft.logging_verbose_calculations))
                .label("Verbose calculation logging")
                .show(ui);
            ui.end_row();

            ui.label("Exceptions");
            Checkbox::new(Bind::bound(&mut self.draft.logging_catch_exceptions))
                .label("Log exceptions")
                .show(ui);
            ui.end_row();

            ui.label("File output");
            Checkbox::new(Bind::bound(&mut self.draft.logging_write_to_file))
                .label("Write logs to file")
                .show(ui);
            ui.end_row();

            ui.label("Console output");
            Checkbox::new(Bind::bound(&mut self.draft.logging_write_to_console))
                .label("Write logs to console")
                .show(ui);
            ui.end_row();

            ui.label("Log buffer length");
            luracs_egui_kit::widgets::NumberField::new(&mut self.draft.logging_buffer_length)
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
        let em = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
        form_grid(ui, "settings_optimizer_grid", 2, |ui| {
            ui.label("Max iterations");
            luracs_egui_kit::widgets::NumberField::new(&mut self.draft.optimizer_max_iter)
                .range(1..=10_000)
                .width(110.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("Tolerance");
            luracs_egui_kit::widgets::NumberField::new(&mut self.draft.optimizer_tolerance)
                .range(1e-9..=1.0)
                .speed(1e-6)
                .decimals(9)
                .width(120.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("Weighting");
            Checkbox::new(Bind::bound(&mut self.draft.optimizer_use_chi2_weight))
                .label("Use χ² weight")
                .show(ui);
            ui.end_row();

            ui.label("Quadrature");
            Checkbox::new(Bind::bound(&mut self.draft.optimizer_integrate_bins))
                .label("Finite-bin integration")
                .tooltip(
                    "Integrate peak profiles across bin widths via 5-point Gauss–Legendre quadrature (eliminates Sheppard's dx²/12 width inflation on narrow peaks)",
                )
                .show(ui);
            ui.end_row();
        });
    }

    pub(super) fn render_plotting(&mut self, ui: &mut egui::Ui) {
        form_grid(ui, "settings_plotting_grid", 2, |ui| {
            ui.label("Draw mode");
            RadioGroup::new("Draw mode", Bind::bound(&mut self.draft.draw_mode)).show(
                ui,
                |ui, _cx| {
                ui.horizontal(|ui| {
                    Radio::new(DrawMode::Pen).label("Pen").show(ui);
                    Radio::new(DrawMode::Brush).label("Brush").show(ui);
                    Radio::new(DrawMode::Both).label("Pen + Brush").show(ui);
                });
            });
            ui.end_row();

            let em = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
            ui.label("Energy x max");
            luracs_egui_kit::widgets::NumberField::new(&mut self.draft.energy_max)
                .range(100.0..=10_000.0)
                .suffix(" keV")
                .speed(10.0)
                .width(120.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("Spectrum layout");
            Checkbox::new(Bind::bound(&mut self.draft.tabbed_spectrum_view))
                .label("Tabbed spectrum view")
                .show(ui);
            ui.end_row();
        });
    }

    pub(super) fn render_real_time(&mut self, ui: &mut egui::Ui) {
        let em = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
        form_grid(ui, "settings_real_time_grid", 2, |ui| {
            ui.label("Values buffer length");
            luracs_egui_kit::widgets::NumberField::new(&mut self.draft.real_time_values_buffer_length)
                .range(1..=10_000)
                .width(110.0 * em)
                .show(ui);
            ui.end_row();
        });
    }

    pub(super) fn render_scanning(&mut self, ui: &mut egui::Ui) {
        let em = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
        form_grid(ui, "settings_scanning_grid", 2, |ui| {
            ui.label("Update loop delay");
            luracs_egui_kit::widgets::NumberField::new(&mut self.draft.update_loop_delay_s)
                .range(0.5..=1024.0)
                .speed(0.5)
                .suffix(" s")
                .width(110.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("Spectrum update delay");
            luracs_egui_kit::widgets::NumberField::new(&mut self.draft.spectrum_update_delay_s)
                .range(0.5..=1024.0)
                .speed(0.5)
                .suffix(" s")
                .width(110.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("GUI scan length");
            luracs_egui_kit::widgets::NumberField::new(&mut self.draft.ui_scan_length)
                .range(1..=100)
                .suffix(" s")
                .width(110.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("Headless scan length");
            luracs_egui_kit::widgets::NumberField::new(&mut self.draft.headless_scan_length)
                .range(1..=100)
                .suffix(" s")
                .width(110.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("ORTEC .rbf folder");
            ui.vertical(|ui| {
                let field_w = ui.available_width().clamp(160.0, 320.0 * em);
                ui.allocate_ui(egui::vec2(field_w, ui.spacing().interact_size.y), |ui| {
                    craft_ui_widgets::text::TextField::new(
                        "ORTEC digiBASE Firmware (.rbf) Folder",
                        Bind::bound(&mut self.draft.ortec_rbf_dir),
                    )
                    .placeholder("Folder containing digiBase.rbf")
                    .sizing(craft_ui_contract::contract::Sizing::FillWidth)
                    .show(ui);
                });
                ui.horizontal(|ui| {
                    if Button::new("Browse…")
                        .variant(Variant::SECONDARY)
                        .show(ui)
                        .clicked()
                    {
                        let mut dlg = luracs_egui_kit::FileDialog::folder()
                            .title("Select ORTEC digiBASE Firmware (.rbf) Folder");
                        let trimmed = self.draft.ortec_rbf_dir.trim();
                        if !trimmed.is_empty() {
                            let dir = Path::new(trimmed);
                            if dir.is_dir() {
                                dlg = dlg.directory(dir);
                            }
                        }
                        self.layout_file_slot
                            .ask_file(ui.ctx(), dlg, LayoutFileResult::OrtecRbfDir);
                    }
                    if !self.draft.ortec_rbf_dir.trim().is_empty()
                        && Button::new("Clear")
                            .variant(Variant::GHOST)
                            .show(ui)
                            .clicked()
                    {
                        self.draft.ortec_rbf_dir.clear();
                    }
                });
            });
            ui.end_row();
        });
        ui.label(
            egui::RichText::new(
                "Optional folder containing digiBase.rbf / digiBaseRH.rbf FPGA bitstreams \
                 (overrides LURACS_ORTEC_RBF_DIR).",
            )
            .small()
            .italics(),
        );
    }

    pub(super) fn render_spectrogram(&mut self, ui: &mut egui::Ui) {
        let em = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
        form_grid(ui, "settings_spectrogram_grid", 2, |ui| {
            ui.label("History length");
            luracs_egui_kit::widgets::NumberField::new(&mut self.draft.spectrogram_history_length)
                .range(32..=100_000)
                .width(110.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("ROI display duration");
            luracs_egui_kit::widgets::NumberField::new(&mut self.draft.spectrogram_roi_display_duration_s)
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
            .map(|t| t.name.clone())
            .unwrap_or_else(|| self.draft.theme_name.clone());

        form_grid(ui, "settings_theme_grid", 2, |ui| {
            ui.label("Theme");
            let theme_entries: Vec<_> = registry
                .iter()
                .map(|theme| (theme.id.as_str().to_owned(), theme.name.clone()))
                .collect();
            luracs_egui_kit::widgets::CraftSelect::pairs(
                "settings_theme_combo",
                &mut self.draft.theme_name,
                theme_entries,
            )
            .width(180.0)
            .a11y_label("Theme")
            .unlisted_label(&label)
            .show(ui);
            ui.end_row();

            ui.label("Craft Tone");
            let mut tone_entries = vec![(None, "Theme Default")];
            for tone in luracs_egui_kit::theme_egui::Brightness::ALL {
                tone_entries.push((Some(tone), tone.label()));
            }
            luracs_egui_kit::widgets::CraftSelect::pairs(
                "settings_craft_brightness",
                &mut self.draft.appearance.brightness,
                tone_entries,
            )
            .width(180.0)
            .a11y_label("Craft Tone")
            .show(ui);
            ui.end_row();

            ui.label("UI Density");
            ui.push_id("settings_craft_density", |ui| {
                let entries = [
                    craft_ui_contract::contract::Entry::new(
                        luracs_egui_kit::theme_egui::Density::Compact,
                        "Compact",
                    ),
                    craft_ui_contract::contract::Entry::new(
                        luracs_egui_kit::theme_egui::Density::Comfortable,
                        "Comfortable",
                    ),
                ];
                craft_ui_widgets::choice::Segmented::new(
                    "UI Density",
                    Bind::bound(&mut self.draft.appearance.density),
                    &entries,
                )
                .layout(craft_ui_widgets::choice::SegmentedLayout::Row)
                .show(ui);
            });
            ui.end_row();

            ui.label("Plot Colour Scheme");
            luracs_egui_kit::widgets::CraftSelect::pairs(
                "settings_color_scheme_combo",
                &mut self.draft.color_rotator_scheme,
                color_scheme_choices(),
            )
            .width(180.0)
            .a11y_label("Plot Colour Scheme")
            .show(ui);
            ui.end_row();

            ui.label("UI Font");
            ui.push_id("settings_craft_ui_font", |ui| {
                let entries = [
                    craft_ui_contract::contract::Entry::new(
                        luracs_egui_kit::theme_egui::UiFont::Inter,
                        luracs_egui_kit::theme_egui::UiFont::Inter.label(),
                    ),
                    craft_ui_contract::contract::Entry::new(
                        luracs_egui_kit::theme_egui::UiFont::System,
                        luracs_egui_kit::theme_egui::UiFont::System.label(),
                    ),
                ];
                craft_ui_widgets::choice::Segmented::new(
                    "UI Font",
                    Bind::bound(&mut self.draft.appearance.ui_font),
                    &entries,
                )
                .layout(craft_ui_widgets::choice::SegmentedLayout::Row)
                .show(ui);
            });
            ui.end_row();

            ui.label("Font size");
            ui.horizontal(|ui| {
                let mut font_size = f64::from(self.draft.font_size);
                ui.push_id("settings_font_size_slider", |ui| {
                    craft_ui_widgets::value_drag::Slider::new(Bind::bound(&mut font_size), 8.0..=48.0)
                        .label("Font size")
                        .step(1.0)
                        .show(ui);
                });
                self.draft.font_size = font_size.round().clamp(8.0, 48.0) as u32;
                ui.monospace(format!("{} pt", self.draft.font_size));
            });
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
            luracs_egui_kit::theme_egui::apply_appearance(
                ui.ctx(),
                theme_def,
                self.draft.appearance,
                self.draft.font_size as f32,
            );
            self.live_preview_dirty = true;
        }

        // Collapsible live Craft Theme Inspector backed by `craft_theme::explain`.
        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
        ui.add_space(tokens.size.gap_md);
        ui.horizontal(|ui| {
            let toggle_label = if self.show_theme_inspector {
                "Hide Craft Theme Inspector"
            } else {
                "Inspect Craft Theme Tokens…"
            };
            if Button::new(toggle_label)
                .variant(if self.show_theme_inspector {
                    Variant::look(Emphasis::Soft, Tone::Accent)
                } else {
                    Variant::GHOST
                })
                .show(ui)
                .clicked()
            {
                self.show_theme_inspector = !self.show_theme_inspector;
            }
            if self.show_theme_inspector {
                ui.push_id("settings_theme_inspector_tab", |ui| {
                    let entries = [
                        craft_ui_contract::contract::Entry::new(
                            super::ThemeInspectorTab::Tokens,
                            "Tokens",
                        ),
                        craft_ui_contract::contract::Entry::new(
                            super::ThemeInspectorTab::Problems,
                            "Contrast",
                        ),
                    ];
                    craft_ui_widgets::choice::Segmented::new(
                        "Theme Inspector Tab",
                        Bind::bound(&mut self.theme_inspector_tab),
                        &entries,
                    )
                    .layout(craft_ui_widgets::choice::SegmentedLayout::Row)
                    .show(ui);
                });
            }
        });

        if self.show_theme_inspector
            && let Some(theme_def) = registry
                .get(&self.draft.theme_name)
                .or_else(|| registry.iter().next())
        {
            let dark_mode =
                luracs_core::theme::default_mode_for(theme_def) == craft_theme::Mode::Dark;
            let appearance = self.draft.appearance.to_craft_appearance(dark_mode);
            let explained = craft_theme::explain(theme_def, appearance, None);

            ui.add_space(tokens.size.gap_sm);
            let control_cr = egui::CornerRadius::same(
                tokens.shape.control_radius.round().clamp(0.0, 255.0) as u8,
            );
            egui::Frame::NONE
                .fill(tokens.colors.surface.panel)
                .stroke(egui::Stroke::new(
                    tokens.shape.stroke_width,
                    tokens.colors.line.border,
                ))
                .corner_radius(control_cr)
                .inner_margin(egui::Margin::same(tokens.size.pad_sm as i8))
                .show(ui, |ui| {
                    ui.set_min_height(260.0);
                    ui.set_max_height(320.0);
                    match self.theme_inspector_tab {
                        super::ThemeInspectorTab::Tokens => {
                            ui.columns(2, |cols| {
                                egui::ScrollArea::vertical()
                                    .id_salt("settings_theme_tokens_list")
                                    .show(&mut cols[0], |ui| {
                                        for origin in &explained.colors {
                                            let [r, g, b, a] = origin.value.0;
                                            let swatch = egui::Color32::from_rgba_unmultiplied(
                                                r, g, b, a,
                                            );
                                            let selected =
                                                self.selected_theme_token == Some(origin.token);
                                            ui.horizontal(|ui| {
                                                let (rect, _) = ui.allocate_exact_size(
                                                    egui::vec2(12.0, 12.0),
                                                    egui::Sense::hover(),
                                                );
                                                ui.painter().rect_filled(rect, 2.0, swatch);
                                                if Button::new(origin.token.path())
                                                    .variant(if selected {
                                                        Variant::look(Emphasis::Soft, Tone::Accent)
                                                    } else {
                                                        Variant::GHOST
                                                    })
                                                    .show(ui)
                                                    .clicked()
                                                {
                                                    self.selected_theme_token = Some(origin.token);
                                                }
                                            });
                                        }
                                    });
                                egui::ScrollArea::vertical()
                                    .id_salt("settings_theme_token_detail")
                                    .show(&mut cols[1], |ui| {
                                        if let Some(token) = self.selected_theme_token
                                            && let Some(origin) = explained.color(token)
                                        {
                                            let [r, g, b, a] = origin.value.0;
                                            ui.strong(token.path());
                                            ui.monospace(format!(
                                                "#{r:02x}{g:02x}{b:02x} (a={a})"
                                            ));
                                            ui.label(origin.source_words());
                                            if let Some(pin) = origin.pin {
                                                ui.label(format!("Pinned ({pin:?})"));
                                            }
                                            let pairs: Vec<_> =
                                                explained.pairs_of(token).collect();
                                            if !pairs.is_empty() {
                                                ui.add_space(tokens.size.gap_xs);
                                                ui.strong("Contrast pairs");
                                                for report in pairs {
                                                    let status = if report.pair.passes() {
                                                        "OK"
                                                    } else {
                                                        "FAIL"
                                                    };
                                                    ui.small(format!(
                                                        "{status} {:.2}:1 (min {:.1}:1) {} on {}",
                                                        report.pair.ratio,
                                                        report.pair.minimum,
                                                        report.pair.fg.path(),
                                                        report.pair.bg.path(),
                                                    ));
                                                }
                                            }
                                        } else {
                                            ui.weak("Select a token to inspect its derivation.");
                                        }
                                    });
                            });
                        }
                        super::ThemeInspectorTab::Problems => {
                            egui::ScrollArea::vertical()
                                .id_salt("settings_theme_contrast_problems")
                                .show(ui, |ui| {
                                    let failing: Vec<_> = explained
                                        .pairs
                                        .iter()
                                        .filter(|report| !report.pair.passes())
                                        .collect();
                                    if failing.is_empty() {
                                        ui.label(format!(
                                            "All {} measured contrast pairs pass.",
                                            explained.pairs.len()
                                        ));
                                    } else {
                                        for report in failing {
                                            if Button::new(format!(
                                                "{:.2}:1 (min {:.1}:1) — {} on {}",
                                                report.pair.ratio,
                                                report.pair.minimum,
                                                report.pair.fg.path(),
                                                report.pair.bg.path(),
                                            ))
                                            .variant(Variant::GHOST)
                                            .show(ui)
                                            .clicked()
                                            {
                                                self.selected_theme_token = Some(report.pair.fg);
                                                self.theme_inspector_tab =
                                                    super::ThemeInspectorTab::Tokens;
                                            }
                                        }
                                    }
                                });
                        }
                    }
                });
        }
    }
}
