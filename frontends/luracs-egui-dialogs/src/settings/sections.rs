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
#[cfg(test)]
use luracs_core::theme::ColorScheme;

use super::draft::{DrawMode, color_scheme_choices};
use super::{
    LayoutFileResult, SettingsDialog, f32_to_i8_clamped, f32_to_u8_clamped, font_size_f32,
};
use luracs_egui_kit::widgets::form_grid::form_grid;

impl SettingsDialog {
    pub(super) fn render_gps(&mut self, ui: &mut egui::Ui) {
        let em_scale = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
            .typography
            .body
            / 13.5_f32)
            .max(1.0_f32);
        form_grid(ui, "settings_gps_grid", 2, |ui| {
            ui.label("Sample frequency");
            luracs_egui_kit::widgets::NumberField::new(&mut self.draft.gps.sample_frequency)
                .range(0.1_f64..=100.0_f64)
                .speed(0.1_f64)
                .suffix(" Hz")
                .width(110.0_f32 * em_scale)
                .show(ui);
            ui.end_row();

            ui.label("Point alpha");
            ui.horizontal(|ui| {
                let mut alpha = f64::from(self.draft.gps.point_alpha);
                ui.push_id("settings_gps_point_alpha", |ui| {
                    craft_ui_widgets::value_drag::Slider::new(
                        Bind::bound(&mut alpha),
                        0.0_f64..=255.0_f64,
                    )
                    .label("Point alpha")
                    .step(1.0_f64)
                    .show(ui);
                });
                self.draft.gps.point_alpha = f64_to_u8_clamped(alpha, 0.0_f64, 255.0_f64);
                ui.monospace(format!("{}", self.draft.gps.point_alpha));
            });
            ui.end_row();

            ui.label("Move-to-max rate");
            luracs_egui_kit::widgets::NumberField::new(
                &mut self.draft.gps.move_to_current_max_rate_s,
            )
            .range(0.1_f64..=60.0_f64)
            .speed(0.1_f64)
            .suffix(" s")
            .width(110.0_f32 * em_scale)
            .show(ui);
            ui.end_row();

            ui.label("Extra GPS data");
            Checkbox::new(Bind::bound(&mut self.draft.gps.save_extra_gps_data))
                .label("Save extra GPS data")
                .show(ui);
            ui.end_row();

            ui.label("Measurement time data");
            Checkbox::new(Bind::bound(
                &mut self.draft.gps.save_extra_measurement_time_data,
            ))
            .label("Save extra measurement time data")
            .show(ui);
            ui.end_row();
        });
    }

    pub(super) fn render_importing(&mut self, ui: &mut egui::Ui) {
        form_grid(ui, "settings_importing_grid", 2, |ui| {
            ui.label("ROIs");
            Checkbox::new(Bind::bound(&mut self.draft.importing.load_rois))
                .label("Load ROIs on import")
                .show(ui);
            ui.end_row();

            ui.label("Instrument");
            Checkbox::new(Bind::bound(&mut self.draft.importing.load_instrument))
                .label("Load instrument on import")
                .show(ui);
            ui.end_row();

            ui.label("Calibration");
            Checkbox::new(Bind::bound(&mut self.draft.importing.load_calibration))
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
                    if let Some(parent) = layouts_path.parent().filter(|path| path.exists()) {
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
                    if let Some(parent) = layouts_path.parent().filter(|path| path.exists()) {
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
        let em_scale = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
            .typography
            .body
            / 13.5_f32)
            .max(1.0_f32);
        form_grid(ui, "settings_logging_grid", 2, |ui| {
            ui.label("Calculations");
            Checkbox::new(Bind::bound(&mut self.draft.logging.verbose_calculations))
                .label("Verbose calculation logging")
                .show(ui);
            ui.end_row();

            ui.label("Exceptions");
            Checkbox::new(Bind::bound(&mut self.draft.logging.catch_exceptions))
                .label("Log exceptions")
                .show(ui);
            ui.end_row();

            ui.label("File output");
            Checkbox::new(Bind::bound(&mut self.draft.logging.sinks.write_to_file))
                .label("Write logs to file")
                .show(ui);
            ui.end_row();

            ui.label("Console output");
            Checkbox::new(Bind::bound(&mut self.draft.logging.sinks.write_to_console))
                .label("Write logs to console")
                .show(ui);
            ui.end_row();

            ui.label("Log buffer length");
            luracs_egui_kit::widgets::NumberField::new(&mut self.draft.logging.buffer_length)
                .range(10..=100_000)
                .width(110.0_f32 * em_scale)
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
        let em_scale = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
            .typography
            .body
            / 13.5_f32)
            .max(1.0_f32);
        form_grid(ui, "settings_optimizer_grid", 2, |ui| {
            ui.label("Max iterations");
            luracs_egui_kit::widgets::NumberField::new(&mut self.draft.optimizer.max_iter)
                .range(1..=10_000)
                .width(110.0_f32 * em_scale)
                .show(ui);
            ui.end_row();

            ui.label("Tolerance");
            luracs_egui_kit::widgets::NumberField::new(&mut self.draft.optimizer.tolerance)
                .range(1e-9_f64..=1.0_f64)
                .speed(1e-6_f64)
                .decimals(9)
                .width(120.0_f32 * em_scale)
                .show(ui);
            ui.end_row();

            ui.label("Weighting");
            Checkbox::new(Bind::bound(&mut self.draft.optimizer.use_chi2_weight))
                .label("Use χ² weight")
                .show(ui);
            ui.end_row();

            ui.label("Quadrature");
            Checkbox::new(Bind::bound(&mut self.draft.optimizer.integrate_bins))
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
            RadioGroup::new("Draw mode", Bind::bound(&mut self.draft.plotting.draw_mode)).show(
                ui,
                |ui, _cx| {
                    ui.horizontal(|ui| {
                        Radio::new(DrawMode::Pen).label("Pen").show(ui);
                        Radio::new(DrawMode::Brush).label("Brush").show(ui);
                        Radio::new(DrawMode::Both).label("Pen + Brush").show(ui);
                    });
                },
            );
            ui.end_row();

            let em_scale = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
                .typography
                .body
                / 13.5_f32)
                .max(1.0_f32);
            ui.label("Energy x max");
            luracs_egui_kit::widgets::NumberField::new(&mut self.draft.plotting.energy_max)
                .range(100.0_f64..=10_000.0_f64)
                .suffix(" keV")
                .speed(10.0_f64)
                .width(120.0_f32 * em_scale)
                .show(ui);
            ui.end_row();

            ui.label("Spectrum layout");
            Checkbox::new(Bind::bound(&mut self.draft.plotting.tabbed_spectrum_view))
                .label("Tabbed spectrum view")
                .show(ui);
            ui.end_row();
        });
    }

    pub(super) fn render_real_time(&mut self, ui: &mut egui::Ui) {
        let em_scale = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
            .typography
            .body
            / 13.5_f32)
            .max(1.0_f32);
        form_grid(ui, "settings_real_time_grid", 2, |ui| {
            ui.label("Values buffer length");
            luracs_egui_kit::widgets::NumberField::new(
                &mut self.draft.real_time.values_buffer_length,
            )
            .range(1..=10_000)
            .width(110.0_f32 * em_scale)
            .show(ui);
            ui.end_row();
        });
    }

    pub(super) fn render_scanning(&mut self, ui: &mut egui::Ui) {
        let em_scale = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
            .typography
            .body
            / 13.5_f32)
            .max(1.0_f32);
        form_grid(ui, "settings_scanning_grid", 2, |ui| {
            ui.label("Update loop delay");
            luracs_egui_kit::widgets::NumberField::new(
                &mut self.draft.scanning.update_loop_delay_s,
            )
            .range(0.5_f64..=1024.0_f64)
            .speed(0.5_f64)
            .suffix(" s")
            .width(110.0_f32 * em_scale)
            .show(ui);
            ui.end_row();

            ui.label("Spectrum update delay");
            luracs_egui_kit::widgets::NumberField::new(
                &mut self.draft.scanning.spectrum_update_delay_s,
            )
            .range(0.5_f64..=1024.0_f64)
            .speed(0.5_f64)
            .suffix(" s")
            .width(110.0_f32 * em_scale)
            .show(ui);
            ui.end_row();

            ui.label("GUI scan length");
            luracs_egui_kit::widgets::NumberField::new(&mut self.draft.scanning.ui_scan_length)
                .range(1..=100)
                .suffix(" s")
                .width(110.0_f32 * em_scale)
                .show(ui);
            ui.end_row();

            ui.label("Headless scan length");
            luracs_egui_kit::widgets::NumberField::new(
                &mut self.draft.scanning.headless_scan_length,
            )
            .range(1..=100)
            .suffix(" s")
            .width(110.0_f32 * em_scale)
            .show(ui);
            ui.end_row();

            ui.label("ORTEC .rbf folder");
            ui.vertical(|ui| {
                let field_w = ui.available_width().clamp(160.0_f32, 320.0_f32 * em_scale);
                ui.allocate_ui(egui::vec2(field_w, ui.spacing().interact_size.y), |ui| {
                    craft_ui_widgets::text::TextField::new(
                        "ORTEC digiBASE Firmware (.rbf) Folder",
                        Bind::bound(&mut self.draft.scanning.ortec_rbf_dir),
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
                        let trimmed = self.draft.scanning.ortec_rbf_dir.trim();
                        if !trimmed.is_empty() {
                            let dir = Path::new(trimmed);
                            if dir.is_dir() {
                                dlg = dlg.directory(dir);
                            }
                        }
                        self.layout_file_slot.ask_file(
                            ui.ctx(),
                            dlg,
                            LayoutFileResult::OrtecRbfDir,
                        );
                    }
                    if !self.draft.scanning.ortec_rbf_dir.trim().is_empty()
                        && Button::new("Clear")
                            .variant(Variant::GHOST)
                            .show(ui)
                            .clicked()
                    {
                        self.draft.scanning.ortec_rbf_dir.clear();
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
        let em_scale = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
            .typography
            .body
            / 13.5_f32)
            .max(1.0_f32);
        form_grid(ui, "settings_spectrogram_grid", 2, |ui| {
            ui.label("History length");
            luracs_egui_kit::widgets::NumberField::new(&mut self.draft.spectrogram.history_length)
                .range(32..=100_000)
                .width(110.0_f32 * em_scale)
                .show(ui);
            ui.end_row();

            ui.label("ROI display duration");
            luracs_egui_kit::widgets::NumberField::new(
                &mut self.draft.spectrogram.roi_display_duration_s,
            )
            .range(1.0_f64..=3600.0_f64)
            .speed(1.0_f64)
            .suffix(" s")
            .width(110.0_f32 * em_scale)
            .show(ui);
            ui.end_row();
        });
    }

    fn render_theme_contrast_problems(
        &mut self,
        ui: &mut egui::Ui,
        explained: &craft_theme::Explained,
    ) {
        egui::ScrollArea::vertical()
            .id_salt("settings_theme_contrast_problems")
            .show(ui, |scroll_ui| {
                let failing: Vec<_> = explained
                    .pairs
                    .iter()
                    .filter(|report| !report.pair.passes())
                    .collect();
                if failing.is_empty() {
                    scroll_ui.label(format!(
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
                        .show(scroll_ui)
                        .clicked()
                        {
                            self.selected_theme_token = Some(report.pair.fg);
                            self.theme_inspector_tab = super::ThemeInspectorTab::Tokens;
                        }
                    }
                }
            });
    }

    fn render_theme_controls(
        &mut self,
        registry: &luracs_core::theme::ThemeRegistry,
        ui: &mut egui::Ui,
    ) {
        let label = registry
            .get(&self.draft.theme.name)
            .map_or_else(|| self.draft.theme.name.clone(), |theme| theme.name.clone());

        form_grid(ui, "settings_theme_grid", 2, |ui| {
            ui.label("Theme");
            let theme_entries: Vec<_> = registry
                .iter()
                .map(|theme| (theme.id.as_str().to_owned(), theme.name.clone()))
                .collect();
            luracs_egui_kit::widgets::CraftSelect::pairs(
                "settings_theme_combo",
                &mut self.draft.theme.name,
                theme_entries,
            )
            .width(180.0_f32)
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
                &mut self.draft.theme.appearance.brightness,
                tone_entries,
            )
            .width(180.0_f32)
            .a11y_label("Craft Tone")
            .show(ui);
            ui.end_row();

            self.render_theme_density_and_font_rows(ui);
        });
    }

    fn render_theme_density_and_font_rows(&mut self, ui: &mut egui::Ui) {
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
                Bind::bound(&mut self.draft.theme.appearance.density),
                &entries,
            )
            .layout(craft_ui_widgets::choice::SegmentedLayout::Row)
            .show(ui);
        });
        ui.end_row();

        ui.label("Plot Colour Scheme");
        luracs_egui_kit::widgets::CraftSelect::pairs(
            "settings_color_scheme_combo",
            &mut self.draft.theme.color_rotator_scheme,
            color_scheme_choices(),
        )
        .width(180.0_f32)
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
                Bind::bound(&mut self.draft.theme.appearance.ui_font),
                &entries,
            )
            .layout(craft_ui_widgets::choice::SegmentedLayout::Row)
            .show(ui);
        });
        ui.end_row();

        ui.label("Font size");
        ui.horizontal(|ui| {
            let mut font_size = f64::from(self.draft.theme.font_size);
            ui.push_id("settings_font_size_slider", |ui| {
                craft_ui_widgets::value_drag::Slider::new(
                    Bind::bound(&mut font_size),
                    8.0_f64..=48.0_f64,
                )
                .label("Font size")
                .step(1.0_f64)
                .show(ui);
            });
            self.draft.theme.font_size = u32::from(f64_to_u8_clamped(font_size, 8.0_f64, 48.0_f64));
            ui.monospace(format!("{} pt", self.draft.theme.font_size));
        });
        ui.end_row();
    }

    fn render_theme_inspector(
        &mut self,
        registry: &luracs_core::theme::ThemeRegistry,
        ui: &mut egui::Ui,
    ) {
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

        if !self.show_theme_inspector {
            return;
        }
        let Some(theme_def) = registry
            .get(&self.draft.theme.name)
            .or_else(|| registry.iter().next())
        else {
            return;
        };
        let dark_mode = luracs_core::theme::default_mode_for(theme_def) == craft_theme::Mode::Dark;
        let appearance = self.draft.theme.appearance.to_craft_appearance(dark_mode);
        let explained = craft_theme::explain(theme_def, appearance, None);

        ui.add_space(tokens.size.gap_sm);
        let control_cr = egui::CornerRadius::same(f32_to_u8_clamped(tokens.shape.control_radius));
        egui::Frame::NONE
            .fill(tokens.colors.surface.panel)
            .stroke(egui::Stroke::new(
                tokens.shape.stroke_width,
                tokens.colors.line.border,
            ))
            .corner_radius(control_cr)
            .inner_margin(egui::Margin::same(f32_to_i8_clamped(tokens.size.pad_sm)))
            .show(ui, |frame_ui| {
                frame_ui.set_min_height(260.0_f32);
                frame_ui.set_max_height(320.0_f32);
                match self.theme_inspector_tab {
                    super::ThemeInspectorTab::Tokens => {
                        self.render_theme_tokens_columns(frame_ui, &tokens, &explained);
                    }
                    super::ThemeInspectorTab::Problems => {
                        self.render_theme_contrast_problems(frame_ui, &explained);
                    }
                }
            });
    }

    fn render_theme_tokens_columns(
        &mut self,
        ui: &mut egui::Ui,
        tokens: &luracs_egui_kit::theme_egui::Tokens,
        explained: &craft_theme::Explained,
    ) {
        ui.columns(2, |cols| {
            let [left_col, right_col] = cols else {
                return;
            };
            egui::ScrollArea::vertical()
                .id_salt("settings_theme_tokens_list")
                .show(left_col, |list_ui| {
                    for origin in &explained.colors {
                        let [red, green, blue, alpha] = origin.value.0;
                        let swatch = egui::Color32::from_rgba_unmultiplied(red, green, blue, alpha);
                        let selected = self.selected_theme_token == Some(origin.token);
                        list_ui.horizontal(|row_ui| {
                            let (rect, _) = row_ui.allocate_exact_size(
                                egui::vec2(12.0_f32, 12.0_f32),
                                egui::Sense::hover(),
                            );
                            row_ui.painter().rect_filled(rect, 2.0_f32, swatch);
                            if Button::new(origin.token.path())
                                .variant(if selected {
                                    Variant::look(Emphasis::Soft, Tone::Accent)
                                } else {
                                    Variant::GHOST
                                })
                                .show(row_ui)
                                .clicked()
                            {
                                self.selected_theme_token = Some(origin.token);
                            }
                        });
                    }
                });
            egui::ScrollArea::vertical()
                .id_salt("settings_theme_token_detail")
                .show(right_col, |detail_ui| {
                    if let Some(token) = self.selected_theme_token
                        && let Some(origin) = explained.color(token)
                    {
                        let [red, green, blue, alpha] = origin.value.0;
                        detail_ui.strong(token.path());
                        detail_ui.monospace(format!("#{red:02x}{green:02x}{blue:02x} (a={alpha})"));
                        detail_ui.label(origin.source_words());
                        if let Some(pin) = origin.pin {
                            detail_ui.label(format!("Pinned ({pin:?})"));
                        }
                        let pairs: Vec<_> = explained.pairs_of(token).collect();
                        if !pairs.is_empty() {
                            detail_ui.add_space(tokens.size.gap_xs);
                            detail_ui.strong("Contrast pairs");
                            for report in pairs {
                                let status = if report.pair.passes() { "OK" } else { "FAIL" };
                                detail_ui.small(format!(
                                    "{status} {:.2}:1 (min {:.1}:1) {} on {}",
                                    report.pair.ratio,
                                    report.pair.minimum,
                                    report.pair.fg.path(),
                                    report.pair.bg.path(),
                                ));
                            }
                        }
                    } else {
                        detail_ui.weak("Select a token to inspect its derivation.");
                    }
                });
        });
    }

    pub(super) fn render_theme_with_registry(
        &mut self,
        registry: &luracs_core::theme::ThemeRegistry,
        ui: &mut egui::Ui,
    ) {
        let prev_theme_name = self.draft.theme.name.clone();
        let prev_appearance = self.draft.theme.appearance;

        // Theme picker sourced from the live registry, so user-loaded
        // themes appear here automatically.
        self.render_theme_controls(registry, ui);

        let theme_name_changed = self.draft.theme.name != prev_theme_name;
        if theme_name_changed
            && self.draft.theme.appearance.brightness == prev_appearance.brightness
        {
            // INVARIANT: Switching to a named theme clears any active Craft Tone
            // override so the newly picked theme's own palette is immediately visible.
            self.draft.theme.appearance.brightness = None;
        }
        // Font size applies only on Apply/OK so dragging the slider never shifts it under the cursor.
        if (theme_name_changed || self.draft.theme.appearance != prev_appearance)
            && let Some(theme_def) = registry
                .get(&self.draft.theme.name)
                .or_else(|| registry.iter().next())
        {
            luracs_egui_kit::theme_egui::apply_appearance(
                ui.ctx(),
                theme_def,
                self.draft.theme.appearance,
                font_size_f32(self.committed_font_size),
            );
            self.live_preview_dirty = true;
        }

        // Collapsible live Craft Theme Inspector backed by `craft_theme::explain`.
        self.render_theme_inspector(registry, ui);
    }
}

#[cfg(test)]
pub(super) fn color_scheme_label(scheme: ColorScheme) -> &'static str {
    color_scheme_choices()
        .into_iter()
        .find(|(choice, _)| *choice == scheme)
        .map_or("(unknown)", |(_, label)| label)
}

fn f64_to_u8_clamped(val: f64, min_val: f64, max_val: f64) -> u8 {
    let clamped = val.round().clamp(min_val, max_val);
    let mut out = 0_u8;
    for bit in (0_u8..8_u8).rev() {
        let candidate = out | (1_u8 << bit);
        if f64::from(candidate) <= clamped {
            out = candidate;
        }
    }
    out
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
