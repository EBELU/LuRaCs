//! egui rendering for the efficiency calibration panel.

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _, Sizing};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::Checkbox;
use craft_ui_widgets::text::TextField;
use eframe::egui;
use iridium::{ActivityUnit, TimeUnit};
use luracs_core::{IoManager, SpectrumManager};
use luracs_egui_kit::chrome::{StatusLevel, StatusMessage, render_footer_bar, render_status_strip};
use luracs_egui_kit::layout::{ScrollMode, SizeSpec, Split, UiMetrics};
use luracs_egui_kit::widgets::form_grid::{
    MISSING_VALUE, data_table, form_grid, select_all_checkbox,
};
use luracs_egui_kit::widgets::table_sort::{cmp_opt_f64, cmp_str_ci};

use super::EfficiencyWindow;
use super::model::{EffPeakCol, EfficiencySource, PeakRow, SourceUiDraft};

impl EfficiencyWindow {
    /// Render the window body inside the central panel.
    fn render_body(
        &mut self,
        ui: &mut egui::Ui,
        spectrum_manager: &SpectrumManager,
        io_manager: &IoManager,
    ) {
        let peaks = Self::collect_peaks(spectrum_manager);
        let mut generic_instruments = io_manager.generic_instrument_library.get_instrument_names();
        generic_instruments.sort();
        let mut unique_instruments = io_manager.unique_instrument_library.get_instrument_names();
        unique_instruments.sort();

        if self.needs_init {
            self.needs_init = false;
            self.init_on_open(
                spectrum_manager,
                &peaks,
                &generic_instruments,
                &unique_instruments,
            );
        }

        self.sync_draft_to_selected();

        let mut nuclides = vec!["Other".to_owned()];
        nuclides.extend(spectrum_manager.nuclide_library.sorted_nuclide_names(false));
        let mut spec_keys: Vec<String> =
            spectrum_manager.spectrum_registry.keys().cloned().collect();
        spec_keys.sort();
        let spectra: Vec<String> = std::iter::once("None".to_owned())
            .chain(spec_keys)
            .collect();

        if self.selected_instrument.is_empty()
            && let Some(first) = generic_instruments
                .first()
                .or_else(|| unique_instruments.first())
        {
            self.selected_instrument.clone_from(first);
        }

        self.poll_json_dialogs(spectrum_manager);

        let win_cell = std::cell::RefCell::new(&mut *self);
        Split::vertical("efficiency_main_split")
            .resizable(true)
            .pane(
                SizeSpec::Fraction {
                    ratio: 0.70,
                    min: 180.0,
                    max: None,
                },
                ScrollMode::Both,
                |pane_ui| {
                    let mut win = win_cell.borrow_mut();
                    win.last_controls_rect = pane_ui.clip_rect();
                    win.render_peaks_table(pane_ui, &peaks);
                    craft_ui_widgets::display::Divider::horizontal().show(pane_ui);
                    win.render_sources_toolbar(pane_ui);
                    win.render_sources_panel(pane_ui, spectrum_manager, &nuclides, &spectra);
                    craft_ui_widgets::display::Divider::horizontal().show(pane_ui);
                    win.render_instrument_and_calc(
                        pane_ui,
                        &generic_instruments,
                        &unique_instruments,
                        &peaks,
                    );
                },
            )
            .pane(SizeSpec::Fill { min: 160.0 }, ScrollMode::None, |pane_ui| {
                let mut win = win_cell.borrow_mut();
                win.last_plot_rect = pane_ui.max_rect();
                let plot_w = pane_ui.available_width().max(1.0);
                let plot_h = pane_ui.available_height().max(1.0);
                pane_ui.allocate_ui(egui::vec2(plot_w, plot_h), |alloc_ui| {
                    if let Some(plot) = &mut win.plot {
                        drop(luracs_egui_kit::widgets::show_plot_1d(alloc_ui, plot));
                    } else {
                        alloc_ui.allocate_space(egui::vec2(plot_w, plot_h));
                    }
                });
            })
            .show(ui);
    }

    /// Renders the efficiency panel inline inside a docked tab or container.
    /// Returns `true` if the user clicked the Close button.
    pub fn render_contents(
        &mut self,
        ui: &mut egui::Ui,
        spectrum_manager: &SpectrumManager,
        io_manager: &IoManager,
        allow_close: bool,
    ) -> bool {
        let mut close_requested = false;
        let mut do_assign_one = false;
        let mut do_assign_model = false;

        let status_text = self.status_msg.clone();
        let status = (!status_text.is_empty()).then_some(StatusMessage {
            level: self.status_level,
            text: &status_text,
        });

        egui::Panel::bottom(ui.make_persistent_id("efficiency_dock_footer"))
            .resizable(false)
            .show(ui, |ui| {
                let metrics = UiMetrics::from_ui(ui);
                if let Some(status) = status {
                    render_status_strip(ui, status);
                    if !status.text.is_empty() {
                        ui.add_space(metrics.gap.y * 0.5);
                    }
                }
                render_footer_bar(
                    ui,
                    |_| {},
                    |ui| {
                        if allow_close
                            && Button::new("Close")
                                .variant(Variant::SECONDARY)
                                .show(ui)
                                .clicked()
                        {
                            close_requested = true;
                        }
                        if Button::new("Assign to Instrument Model")
                            .variant(Variant::SECONDARY)
                            .show(ui)
                            .response
                            .on_hover_text(
                                "Assign the calculation to all instruments of the same model as the selected instrument",
                            )
                            .clicked()
                        {
                            do_assign_model = true;
                        }
                        if Button::new("Assign to Selected Instrument")
                            .variant(Variant::PRIMARY)
                            .show(ui)
                            .response
                            .on_hover_text("Assign the calculation to only the selected Instrument")
                            .clicked()
                        {
                            do_assign_one = true;
                        }
                    },
                );
            });

        let pad_sm = crate::f32_to_i8_clamped(
            luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
                .size
                .pad_sm,
        );
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.inner_margin(egui::Margin::same(pad_sm)))
            .show(ui, |ui| {
                self.render_body(ui, spectrum_manager, io_manager);
            });

        if do_assign_one {
            self.assign_to_instruments(io_manager, false);
        }
        if do_assign_model {
            self.assign_to_instruments(io_manager, true);
        }
        close_requested
    }

    fn render_instrument_and_calc(
        &mut self,
        ui: &mut egui::Ui,
        generic_instruments: &[String],
        unique_instruments: &[String],
        peaks: &[PeakRow],
    ) {
        let mut area_changed = false;
        let em = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
            .typography
            .body
            / 13.5)
            .max(1.0);
        ui.horizontal_wrapped(|ui| {
            ui.label("Instrument:");
            let mut instr_entries: Vec<craft_ui_contract::contract::Entry<String>> =
                generic_instruments
                    .iter()
                    .map(|key| craft_ui_contract::contract::Entry::new(key.clone(), key.clone()))
                    .collect();
            if !generic_instruments.is_empty() && !unique_instruments.is_empty() {
                instr_entries.push(craft_ui_contract::contract::Entry::separator());
            }
            for key in unique_instruments {
                instr_entries.push(craft_ui_contract::contract::Entry::new(
                    key.clone(),
                    key.clone(),
                ));
            }
            luracs_egui_kit::widgets::CraftSelect::new(
                "eff_instr_combo",
                &mut self.selected_instrument,
                instr_entries,
            )
            .a11y_label("Instrument")
            .show(ui);
            ui.label("Detector area:");
            if luracs_egui_kit::widgets::NumberField::new(&mut self.detector_area_cm2)
                .id_salt("eff_detector_area")
                .range(0.0_f64..=1e12_f64)
                .speed(0.1)
                .suffix(" cm²")
                .width(120.0 * em)
                .show(ui)
                .changed()
            {
                area_changed = true;
            }
            if luracs_egui_kit::widgets::NumberField::new(&mut self.detector_area_unc_cm2)
                .id_salt("eff_detector_area_unc")
                .a11y_label("Detector area uncertainty (± cm²)")
                .range(0.0_f64..=1e12_f64)
                .speed(0.01)
                .prefix("± ")
                .suffix(" cm²")
                .width(130.0 * em)
                .show(ui)
                .changed()
            {
                area_changed = true;
            }
        });
        if area_changed {
            self.recompute_all_auto_solid_angles();
        }

        let mut do_calc = false;
        ui.horizontal(|ui| {
            if Button::new("Calculate")
                .variant(Variant::look(Emphasis::Soft, Tone::Accent))
                .show(ui)
                .clicked()
            {
                do_calc = true;
            }
            Checkbox::new(Bind::bound(&mut self.weighted_fit))
                .label("Weighted Fit")
                .tooltip(
                    "Apply a 1/s² weight to each point where s is the \nstandard deviation during optimization",
                )
                .show(ui);
            Checkbox::new(Bind::bound(&mut self.use_pspline))
                .label("P-Spline")
                .tooltip(
                    "Fit an automatically REML-smoothed penalized cubic B-spline in log-log space (captures sharp low-energy knees)",
                )
                .show(ui);
        });
        if do_calc {
            self.calculate(peaks);
        }
    }

    fn render_peak_table_row(
        &mut self,
        ui: &mut egui::Ui,
        row: &PeakRow,
        source_labels: &[String],
    ) {
        let selectable = row.is_selectable();
        let mut checked = selectable && self.selected_peaks.contains(&row.tag);
        if Checkbox::new(Bind::bound(&mut checked))
            .enabled(selectable)
            .show(ui)
            .value()
            .is_some()
        {
            if checked {
                self.selected_peaks.insert(row.tag.clone());
            } else {
                self.selected_peaks.remove(&row.tag);
            }
        }

        let current_src_idx = self.peak_sources.get(&row.tag).copied().or({
            if source_labels.is_empty() {
                None
            } else {
                Some(0)
            }
        });
        let mut src_sel = current_src_idx;
        let resp = luracs_egui_kit::widgets::CraftSelect::pairs(
            ("eff_peak_src", &row.tag),
            &mut src_sel,
            source_labels
                .iter()
                .enumerate()
                .map(|(si, label)| (Some(si), label.as_str())),
        )
        .a11y_label("Source")
        .unlisted_label(MISSING_VALUE)
        .show(ui);
        if resp.changed()
            && let Some(si) = src_sel
        {
            self.peak_sources.insert(row.tag.clone(), si);
        }

        ui.label(&row.roi_alias);
        ui.label(&row.spectrum);
        if let Some(cps) = row.display_cps {
            ui.label(format!("{cps:.3} CPS"));
        } else {
            ui.label(MISSING_VALUE);
        }
        if row.has_fit && row.has_emission {
            ui.label(format!("{:.2} %", row.yield_frac * 100.0_f64));
            ui.label(format!("{:.2} keV", row.energy_kev));
            ui.label(&row.nuclide);
        } else {
            ui.label(MISSING_VALUE);
            ui.label(MISSING_VALUE);
            ui.label(MISSING_VALUE);
        }
        ui.end_row();
    }

    fn render_peaks_table(&mut self, ui: &mut egui::Ui, peaks: &[PeakRow]) {
        ui.label("Peaks:");
        let source_labels: Vec<String> = self
            .sources
            .iter()
            .map(EfficiencySource::display_label)
            .collect();

        let mut sorted: Vec<&PeakRow> = peaks.iter().collect();
        let sort = self.sort;
        let src_label_for = |row: &PeakRow| -> &str {
            let idx = self
                .peak_sources
                .get(&row.tag)
                .copied()
                .or_else(|| (!source_labels.is_empty()).then_some(0));
            idx.and_then(|src_idx| source_labels.get(src_idx))
                .map_or("", String::as_str)
        };
        sorted.sort_by(|lhs, rhs| {
            let ord = match sort.column {
                EffPeakCol::Source => cmp_str_ci(src_label_for(lhs), src_label_for(rhs), sort.dir),
                EffPeakCol::Roi => cmp_str_ci(&lhs.roi_alias, &rhs.roi_alias, sort.dir),
                EffPeakCol::Spectrum => cmp_str_ci(&lhs.spectrum, &rhs.spectrum, sort.dir),
                EffPeakCol::Counts => cmp_opt_f64(lhs.display_cps, rhs.display_cps, sort.dir),
                EffPeakCol::Yield => {
                    cmp_opt_f64(Some(lhs.yield_frac), Some(rhs.yield_frac), sort.dir)
                }
                EffPeakCol::Energy => {
                    cmp_opt_f64(Some(lhs.energy_kev), Some(rhs.energy_kev), sort.dir)
                }
                EffPeakCol::Nuclide => cmp_str_ci(&lhs.nuclide, &rhs.nuclide, sort.dir),
            };
            ord.then_with(|| lhs.tag.cmp(&rhs.tag))
        });

        let table_max_h = (ui.available_height() * 0.22).clamp(90.0, 140.0);
        data_table(ui, "eff_peaks_table", Some(table_max_h), |ui| {
            let selectable_peaks: Vec<&PeakRow> =
                peaks.iter().filter(|row| row.is_selectable()).collect();
            let selected_count = selectable_peaks
                .iter()
                .filter(|row| self.selected_peaks.contains(&row.tag))
                .count();
            if let Some(select_all) =
                select_all_checkbox(ui, selected_count, selectable_peaks.len())
            {
                if select_all {
                    for row in &selectable_peaks {
                        self.selected_peaks.insert(row.tag.clone());
                    }
                } else {
                    self.selected_peaks.clear();
                }
            }
            self.sort.header(ui, EffPeakCol::Source, "Source");
            self.sort.header(ui, EffPeakCol::Roi, "ROI");
            self.sort.header(ui, EffPeakCol::Spectrum, "Spectrum");
            self.sort.header(ui, EffPeakCol::Counts, "Counts");
            self.sort.header(ui, EffPeakCol::Yield, "Yield");
            self.sort.header(ui, EffPeakCol::Energy, "Energy");
            self.sort.header(ui, EffPeakCol::Nuclide, "Nuclide");
            ui.end_row();
            for row in sorted {
                self.render_peak_table_row(ui, row, &source_labels);
            }
        });
    }

    fn render_source_activity_and_spectrum_row(
        ui: &mut egui::Ui,
        draft: &mut SourceUiDraft,
        spectrum_manager: &SpectrumManager,
        spectra: &[String],
        em: f32,
    ) {
        ui.label("Ref Activity:");
        ui.horizontal(|ui| {
            luracs_egui_kit::widgets::NumberField::new(&mut draft.activity_val)
                .id_salt("eff_src_activity")
                .range(0.0_f64..=1e9_f64)
                .speed(1.0)
                .width(96.0 * em)
                .show(ui);
            ui.label("±");
            luracs_egui_kit::widgets::NumberField::new(&mut draft.activity_uncert)
                .id_salt("eff_src_activity_unc")
                .range(0.0_f64..=1e9_f64)
                .speed(0.5)
                .width(88.0 * em)
                .show(ui);
            luracs_egui_kit::widgets::CraftSelect::pairs(
                "eff_act_u",
                &mut draft.activity_unit,
                ActivityUnit::ALL.iter().map(|&unit| (unit, unit.symbol())),
            )
            .a11y_label("Activity Unit")
            .width(68.0 * em)
            .show(ui);
        });
        ui.label("Spectrum:");
        let prev_spec = draft.spectrum.clone();
        luracs_egui_kit::widgets::CraftSelect::pairs(
            "eff_src_spec",
            &mut draft.spectrum,
            spectra.iter().map(|spec| (spec.clone(), spec.as_str())),
        )
        .a11y_label("Spectrum")
        .show(ui);
        if draft.spectrum != prev_spec {
            draft.apply_spectrum_timestamps(spectrum_manager);
        }
        ui.end_row();
    }

    fn render_source_form(
        ui: &mut egui::Ui,
        draft: &mut SourceUiDraft,
        spectrum_manager: &SpectrumManager,
        nuclides: &[String],
        spectra: &[String],
        detector_area_cm2: f64,
        detector_area_unc_cm2: f64,
    ) {
        let (act_start_txt, act_end_txt) = draft.live_activity_texts();
        let meas_dur_txt = draft.measurement_duration_text();

        let em = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
            .typography
            .body
            / 13.5)
            .max(1.0);
        form_grid(ui, "eff_source_form", 4, |ui| {
            Self::render_source_nuclide_and_half_life_row(
                ui,
                draft,
                spectrum_manager,
                nuclides,
                em,
            );
            Self::render_source_activity_and_spectrum_row(ui, draft, spectrum_manager, spectra, em);
            Self::render_source_timestamps_rows(
                ui,
                draft,
                meas_dur_txt,
                act_start_txt,
                act_end_txt,
            );
            Self::render_source_geometry_rows(
                ui,
                draft,
                detector_area_cm2,
                detector_area_unc_cm2,
                em,
            );
        });
    }

    fn render_source_geometry_rows(
        ui: &mut egui::Ui,
        draft: &mut SourceUiDraft,
        detector_area_cm2: f64,
        detector_area_unc_cm2: f64,
        em: f32,
    ) {
        // Row 6: Decay Correction + Distance
        ui.label("");
        Checkbox::new(Bind::bound(&mut draft.measurement_decay_compensate))
            .label("Decay Correction")
            .show(ui);
        ui.label("Distance:");
        let mut dist_changed = false;
        let mut dist_u_changed = false;
        ui.horizontal(|ui| {
            dist_changed = luracs_egui_kit::widgets::NumberField::new(&mut draft.distance_cm)
                .id_salt("eff_src_distance")
                .range(0.0_f64..=1e6_f64)
                .speed(0.1)
                .suffix(" cm")
                .width(110.0 * em)
                .show(ui)
                .changed();
            dist_u_changed =
                luracs_egui_kit::widgets::NumberField::new(&mut draft.distance_uncert_cm)
                    .id_salt("eff_src_distance_unc")
                    .a11y_label("Distance uncertainty (± cm)")
                    .range(0.0_f64..=1e6_f64)
                    .speed(0.05)
                    .prefix("± ")
                    .suffix(" cm")
                    .width(120.0 * em)
                    .show(ui)
                    .changed();
        });
        ui.end_row();

        // Row 7: Manual Ω + Solid Angle
        ui.label("");
        let manual_changed = Checkbox::new(Bind::bound(&mut draft.manual_solid_angle))
            .label("Manual Ω")
            .show(ui)
            .value()
            .is_some();
        if !draft.manual_solid_angle && (dist_changed || dist_u_changed || manual_changed) {
            draft.recompute_auto_solid_angle(detector_area_cm2, detector_area_unc_cm2);
        }
        ui.label("Solid Angle:");
        ui.horizontal(|ui| {
            ui.add_enabled_ui(draft.manual_solid_angle, |ui| {
                luracs_egui_kit::widgets::NumberField::new(&mut draft.solid_angle)
                    .id_salt("eff_src_solid_angle")
                    .range(0.0_f64..=1e6_f64)
                    .speed(1e-5)
                    .fixed_decimals(7)
                    .suffix(" sr")
                    .width(120.0 * em)
                    .show(ui);
                luracs_egui_kit::widgets::NumberField::new(&mut draft.solid_angle_uncert)
                    .id_salt("eff_src_solid_angle_unc")
                    .range(0.0_f64..=1e6_f64)
                    .speed(1e-6)
                    .fixed_decimals(7)
                    .prefix("± ")
                    .suffix(" sr")
                    .a11y_label("Solid angle uncertainty (± sr)")
                    .width(130.0 * em)
                    .show(ui);
            });
        });
        ui.end_row();
    }

    fn render_source_nuclide_and_half_life_row(
        ui: &mut egui::Ui,
        draft: &mut SourceUiDraft,
        spectrum_manager: &SpectrumManager,
        nuclides: &[String],
        em: f32,
    ) {
        ui.label("Nuclide:");
        let prev_nuc = draft.nuclide.clone();
        luracs_egui_kit::widgets::CraftSelect::pairs(
            "eff_src_nuc",
            &mut draft.nuclide,
            nuclides.iter().map(|nuc| (nuc.clone(), nuc.as_str())),
        )
        .a11y_label("Nuclide")
        .show(ui);
        if draft.nuclide != prev_nuc {
            if draft.nuclide == "Other" {
                draft.half_life_val = 0.0_f64;
            } else if let Some(nuc) = spectrum_manager
                .nuclide_library
                .get_nuclide_by_name(&draft.nuclide)
            {
                let half_life = nuc.half_life_s().value;
                if half_life.is_finite() && half_life > 0.0_f64 {
                    let (scaled_val, unit) = TimeUnit::scale(half_life);
                    draft.half_life_val = scaled_val;
                    draft.half_life_unit = unit;
                }
            }
        }
        ui.label("Half Life:");
        ui.horizontal(|ui| {
            luracs_egui_kit::widgets::NumberField::new(&mut draft.half_life_val)
                .id_salt("eff_src_half_life")
                .range(0.0_f64..=1e14_f64)
                .speed(0.1)
                .width(96.0 * em)
                .show(ui);
            luracs_egui_kit::widgets::CraftSelect::pairs(
                "eff_hl_u",
                &mut draft.half_life_unit,
                TimeUnit::ALL.iter().map(|&unit| (unit, unit.symbol())),
            )
            .a11y_label("Half Life Unit")
            .width(64.0 * em)
            .show(ui);
        });
        ui.end_row();
    }

    fn render_source_timestamps_rows(
        ui: &mut egui::Ui,
        draft: &mut SourceUiDraft,
        meas_dur_txt: String,
        act_start_txt: String,
        act_end_txt: String,
    ) {
        // Row 3: Calibration + Measurement Duration
        ui.label("Calibration:");
        ui.allocate_ui(egui::vec2(140.0, ui.spacing().interact_size.y), |ui| {
            TextField::new("Calibration", Bind::bound(&mut draft.calibration_str))
                .sizing(Sizing::FillWidth)
                .show(ui);
        });
        ui.label("Measurement Duration:");
        let mut dur_ro = meas_dur_txt;
        ui.allocate_ui(egui::vec2(140.0, ui.spacing().interact_size.y), |ui| {
            TextField::new("Measurement Duration", Bind::bound(&mut dur_ro))
                .read_only(true)
                .enabled(false)
                .sizing(Sizing::FillWidth)
                .show(ui);
        });
        ui.end_row();

        // Row 4: Measurement Start + Measurement End
        ui.label("Measurement Start:");
        ui.allocate_ui(egui::vec2(140.0, ui.spacing().interact_size.y), |ui| {
            TextField::new("Measurement Start", Bind::bound(&mut draft.meas_start_str))
                .sizing(Sizing::FillWidth)
                .show(ui);
        });
        ui.label("Measurement End:");
        ui.allocate_ui(egui::vec2(140.0, ui.spacing().interact_size.y), |ui| {
            TextField::new("Measurement End", Bind::bound(&mut draft.meas_end_str))
                .sizing(Sizing::FillWidth)
                .show(ui);
        });
        ui.end_row();

        // Row 5: Activity Start + Activity End
        ui.label("Activity Start:");
        let mut start_ro = act_start_txt;
        ui.allocate_ui(egui::vec2(140.0, ui.spacing().interact_size.y), |ui| {
            TextField::new("Activity Start", Bind::bound(&mut start_ro))
                .read_only(true)
                .enabled(false)
                .sizing(Sizing::FillWidth)
                .show(ui);
        });
        ui.label("Activity End:");
        let mut end_ro = act_end_txt;
        ui.allocate_ui(egui::vec2(140.0, ui.spacing().interact_size.y), |ui| {
            TextField::new("Activity End", Bind::bound(&mut end_ro))
                .read_only(true)
                .enabled(false)
                .sizing(Sizing::FillWidth)
                .show(ui);
        });
        ui.end_row();
    }

    fn render_sources_panel(
        &mut self,
        ui: &mut egui::Ui,
        spectrum_manager: &SpectrumManager,
        nuclides: &[String],
        spectra: &[String],
    ) {
        let area = self.detector_area_cm2;
        let area_unc = self.detector_area_unc_cm2;

        ui.horizontal_top(|ui| {
            ui.group(|ui| {
                ui.set_min_width(190.0);
                ui.set_max_width(220.0);
                ui.label("Sources:");
                let mut clicked_idx = None;
                egui::ScrollArea::vertical()
                    .id_salt("eff_sources_list_scroll")
                    .max_height(180.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for (idx, src) in self.sources.iter().enumerate() {
                            let label = src.display_label();
                            if Button::new(label)
                                .variant(if self.selected_source == Some(idx) {
                                    Variant::look(Emphasis::Soft, Tone::Accent)
                                } else {
                                    Variant::GHOST
                                })
                                .show(ui)
                                .clicked()
                            {
                                clicked_idx = Some(idx);
                            }
                        }
                    });
                if let Some(idx) = clicked_idx {
                    self.sync_draft_to_selected();
                    self.selected_source = Some(idx);
                    self.draft = self.sources.get(idx).map(SourceUiDraft::from_source);
                }
            });

            ui.group(|ui| {
                if let Some(draft) = &mut self.draft {
                    Self::render_source_form(
                        ui,
                        draft,
                        spectrum_manager,
                        nuclides,
                        spectra,
                        area,
                        area_unc,
                    );
                } else {
                    ui.add_enabled(
                        false,
                        egui::Label::new("Add or select a source to edit parameters."),
                    );
                }
            });
        });
    }

    fn render_sources_toolbar(&mut self, ui: &mut egui::Ui) {
        let mut add_clicked = false;
        let mut remove_clicked = false;
        let has_selected_source = self.selected_source.is_some();

        render_footer_bar(
            ui,
            |ui| {
                if Button::new("Add Source")
                    .variant(Variant::SECONDARY)
                    .show(ui)
                    .clicked()
                {
                    add_clicked = true;
                }
                if Button::new("Remove Source")
                    .variant(Variant::look(Emphasis::Outline, Tone::Bad))
                    .enabled(has_selected_source)
                    .show(ui)
                    .clicked()
                {
                    remove_clicked = true;
                }
            },
            |ui| {
                if Button::new("From JSON")
                    .variant(Variant::SECONDARY)
                    .show(ui)
                    .clicked()
                {
                    let dlg = luracs_egui_kit::FileDialog::open().filter("JSON", &["json"]);
                    self.import_slot.open_file(ui.ctx(), dlg);
                }
                if Button::new("To JSON")
                    .variant(Variant::SECONDARY)
                    .show(ui)
                    .clicked()
                {
                    if self.sources.is_empty() {
                        self.set_status(StatusLevel::Warning, "No sources to export.");
                    } else {
                        let dlg = luracs_egui_kit::FileDialog::save()
                            .filter("JSON", &["json"])
                            .file_name("sources.json");
                        self.export_slot.save_file(ui.ctx(), dlg);
                    }
                }
            },
        );

        if add_clicked {
            self.sync_draft_to_selected();
            let name = format!("Source {}", self.source_num);
            self.source_num = self.source_num.saturating_add(1);
            let mut src = EfficiencySource {
                name,
                ..EfficiencySource::default()
            };
            let mut draft = SourceUiDraft::from_source(&src);
            draft.recompute_auto_solid_angle(self.detector_area_cm2, self.detector_area_unc_cm2);
            src = draft.to_source(&src);
            self.sources.push(src);
            self.selected_source = Some(self.sources.len().saturating_sub(1));
            self.draft = Some(draft);
        }
        if remove_clicked {
            self.remove_selected_source();
        }
    }
}
