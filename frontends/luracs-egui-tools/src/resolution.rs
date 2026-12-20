//! Energy resolution calibration panel fitting `R(E) = k / sqrt(E)` to fitted
//! ROI peaks and assigning resolution curves to instruments.

use std::collections::HashSet;

use luracs_egui_kit::chrome::{StatusLevel, StatusMessage, render_footer_bar, render_status_strip};
use luracs_egui_kit::layout::UiMetrics;
use luracs_egui_kit::widgets::apply_default_y_margins;
use luracs_egui_kit::widgets::form_grid::{MISSING_VALUE, data_table, select_all_checkbox};
use luracs_egui_kit::widgets::table_sort::{SortDir, SortState, cmp_opt_f64, cmp_str_ci};
use luracs_egui_kit::theme_egui::ResolvedPlotColorsExt;
use craft_theme::Variant;
use craft_ui_contract::contract::{Bind, Props as _, Show as _, ShowContainer as _};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::{Checkbox, Radio, RadioGroup};
use eframe::egui::{self, Color32};
use eframe::egui_wgpu::RenderState;
use rsplot::{Marker, Plot1D, YAxis};

use luracs_core::{ConfidenceBand, IoManager, SpectrumManager, fit_resolution_curve_with_band};
use luracs_domain::CountField;
use luracs_numerics::ResolutionSignature;
use luracs_numerics::calibration::physics_models::resolution::lookup as lookup_resolution;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResPeakCol {
    Roi,
    Spectrum,
    Nuclide,
    Energy,
    Fwhm,
    Resolution,
}

#[derive(Debug, Clone)]
struct ResolutionPeakRow {
    tag: String,
    roi_alias: String,
    spectrum: String,
    nuclide: String,
    energy_kev: f64,
    fwhm_kev: f64,
    fwhm_err_kev: f64,
    resolution: f64,
}

/// Y/X axis representation for the resolution calibration plot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResolutionPlotMode {
    /// FWHM (keV) versus energy (keV).
    #[default]
    FwhmVsE,
    /// Relative resolution (%) versus energy (keV).
    ResVsE,
    /// Relative resolution (%) versus `1 / sqrt(E)` (`1 / sqrt(keV)`).
    ResVsInvSqrtE,
}

/// Dockable panel for fitting detector energy resolution curves from fitted ROIs.
pub struct ResolutionWindow {
    sort: SortState<ResPeakCol>,
    selected_peaks: HashSet<String>,
    selected_instrument: String,
    plot_mode: ResolutionPlotMode,
    energy_points: Vec<f64>,
    fwhm_points: Vec<(f64, f64)>,
    resolution_points: Vec<f64>,
    params: Vec<f64>,
    fit_band: Option<ConfidenceBand>,
    prediction_band: Option<ConfidenceBand>,
    result_text: String,
    status_level: StatusLevel,
    status_msg: String,
    plot: Option<Plot1D>,
    /// Outbound UI actions and core commands queued when assigning resolution curves.
    pub gui_actions: luracs_egui_kit::GuiActionQueue,
}

pub fn count_matching_instruments(
    io_manager: &IoManager,
    target_key: &str,
    include_all_of_model: bool,
) -> usize {
    let count_in = |lib: &luracs_core::InstrumentLibrary, model: &str| -> usize {
        lib.get_instrument_names()
            .into_iter()
            .filter(|k| {
                lib.get_instrument_by_name(k)
                    .is_some_and(|i| i.model() == model)
            })
            .count()
    };
    io_manager
        .unique_instrument_library
        .get_instrument_by_name(target_key)
        .map_or_else(
            || {
                io_manager
                    .generic_instrument_library
                    .get_instrument_by_name(target_key)
                    .map_or(0, |instr| {
                        if include_all_of_model {
                            count_in(&io_manager.generic_instrument_library, instr.model())
                        } else {
                            1
                        }
                    })
            },
            |instr| {
                if include_all_of_model {
                    let model = instr.model();
                    count_in(&io_manager.unique_instrument_library, model)
                        + count_in(&io_manager.generic_instrument_library, model)
                } else {
                    1
                }
            },
        )
}

impl ResolutionWindow {
    fn apply_actions(
        &mut self,
        io_manager: &IoManager,
        peaks: &[ResolutionPeakRow],
        do_calc: bool,
        do_assign_one: bool,
        do_assign_model: bool,
    ) {
        if do_calc {
            self.calculate(peaks);
        }
        if do_assign_one {
            self.assign_to_instruments(io_manager, false);
        }
        if do_assign_model {
            self.assign_to_instruments(io_manager, true);
        }
    }
    fn assign_to_instruments(&mut self, io_manager: &IoManager, include_all_of_model: bool) {
        if self.params.is_empty() {
            self.set_status(StatusLevel::Warning, "Calculate a resolution fit first.");
            return;
        }
        let target_key = self.selected_instrument.clone();
        let count = count_matching_instruments(io_manager, &target_key, include_all_of_model);
        if count > 0 {
            self.gui_actions
                .push_cmd(luracs_core::AppCommand::SetInstrumentResolution {
                    instrument_name: target_key,
                    include_all_of_model,
                    params: self.params.clone(),
                    energies: self.energy_points.clone(),
                    fwhms: self.fwhm_points.clone(),
                });
        }
        let level = if count == 0 {
            StatusLevel::Warning
        } else {
            StatusLevel::Info
        };
        self.set_status(
            level,
            format!("Assigned resolution curve to {count} instrument(s)."),
        );
    }
    fn calculate(&mut self, peaks: &[ResolutionPeakRow]) {
        self.energy_points.clear();
        self.fwhm_points.clear();
        self.resolution_points.clear();
        self.params.clear();
        self.fit_band = None;

        let mut res_sigmas = Vec::new();
        for row in peaks {
            if self.selected_peaks.contains(&row.tag) {
                self.energy_points.push(row.energy_kev);
                self.fwhm_points.push((row.fwhm_kev, row.fwhm_err_kev));
                self.resolution_points.push(row.resolution);
                let rel_sigma = row.fwhm_err_kev / row.energy_kev.max(1e-12);
                res_sigmas.push(rel_sigma);
            }
        }
        if self.energy_points.is_empty() {
            self.set_status(StatusLevel::Warning, "Select at least one fitted peak.");
            self.rebuild_plot();
            return;
        }

        let use_sigmas = res_sigmas.iter().all(|s| s.is_finite() && *s > 0.0);
        let max_e = self.energy_points.iter().copied().fold(100.0_f64, f64::max);
        let n_curve = 250usize;
        let e_hi = max_e + 500.0;
        // NOTE: clamp curve evaluation at 25 keV because `R(E) = k / sqrt(E)`
        // diverges as `E -> 0`.
        let x_curve: Vec<f64> = (0..n_curve)
            .map(|i| 25.0 + (i as f64) * (e_hi - 25.0) / ((n_curve - 1) as f64))
            .collect();

        let fit_res = fit_resolution_curve_with_band(
            ResolutionSignature::KOverSqrtE,
            &self.energy_points,
            &self.resolution_points,
            use_sigmas.then_some(res_sigmas.as_slice()),
            Some(&x_curve),
            0.95,
        );
        match fit_res {
            Ok(res) => {
                let k = res.params.first().copied().unwrap_or(0.0);
                let k_err = res
                    .robust_param_errs
                    .first()
                    .copied()
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .or_else(|| res.param_errs.first().copied());
                let r2 = res.r_squared;
                self.params = res.params;
                self.fit_band = res.confidence_band;
                self.prediction_band = res.prediction_band;
                self.result_text = k_err.map_or_else(
                    || format!("R(E) = {k:.4}/SQRT(E)   R² = {r2:.4}"),
                    |se| format!("R(E) = ({k:.4} ± {se:.4})/SQRT(E)   R² = {r2:.4}"),
                );
                self.clear_status();
                tracing::info!(
                    k,
                    r2,
                    points = self.energy_points.len(),
                    "Resolution curve fitted"
                );
            }
            Err(e) => {
                tracing::warn!(error = ?e, points = self.energy_points.len(), "Resolution fit failed");
                self.set_status(StatusLevel::Error, format!("Resolution fit failed: {e:?}"));
            }
        }
        self.rebuild_plot();
    }
    fn clear_status(&mut self) {
        self.status_level = StatusLevel::Info;
        self.status_msg.clear();
    }

    fn collect_peaks(spectrum_manager: &SpectrumManager) -> Vec<ResolutionPeakRow> {
        let mut out = Vec::new();
        for (spec_name, spec) in &spectrum_manager.spectrum_registry {
            for roi in spec.rois.values() {
                let Some(energy_kev) = roi
                    .get_count_data(CountField::Mu, false)
                    .filter(|v| v.is_finite() && *v > 0.0)
                else {
                    continue;
                };
                let Some(fwhm_kev) = roi
                    .get_count_data(CountField::Fwhm, false)
                    .filter(|v| v.is_finite() && *v > 0.0)
                else {
                    continue;
                };
                let fwhm_err_kev = roi
                    .get_count_data(CountField::FwhmErr, false)
                    .filter(|v| v.is_finite() && *v >= 0.0)
                    .unwrap_or(0.0);
                let nuclide = roi
                    .emission
                    .as_ref()
                    .and_then(|em| em.parent_nuclide)
                    .map_or_else(|| MISSING_VALUE.to_string(), |n| n.to_string());
                let spectrum = if roi.spectrum.is_empty() {
                    spec_name.clone()
                } else {
                    roi.spectrum.clone()
                };
                out.push(ResolutionPeakRow {
                    tag: format!("{spectrum}::{}", roi.tag),
                    roi_alias: roi.alias.clone(),
                    spectrum,
                    nuclide,
                    energy_kev,
                    fwhm_kev,
                    fwhm_err_kev,
                    resolution: fwhm_kev / energy_kev,
                });
            }
        }
        out.sort_by(|a, b| {
            a.spectrum
                .cmp(&b.spectrum)
                .then_with(|| a.energy_kev.total_cmp(&b.energy_kev))
                .then_with(|| a.tag.cmp(&b.tag))
        });
        out
    }

    /// Creates a new energy resolution calibration panel with an optional GPU-backed plot.
    #[must_use]
    pub fn new(render_state: Option<&RenderState>) -> Self {
        let plot = render_state.map(|rs| {
            let mut plot = Plot1D::new(rs, 0x3003);
            apply_default_y_margins(&mut plot);
            plot.set_graph_x_label("E [keV]");
            plot.set_graph_y_label("FWHM [keV]", YAxis::Left);
            plot
        });
        Self {
            sort: SortState::new(ResPeakCol::Energy, SortDir::Asc),
            selected_peaks: HashSet::new(),
            selected_instrument: String::new(),
            plot_mode: ResolutionPlotMode::FwhmVsE,
            energy_points: Vec::new(),
            fwhm_points: Vec::new(),
            resolution_points: Vec::new(),
            params: Vec::new(),
            fit_band: None,
            prediction_band: None,
            result_text: String::new(),
            status_level: StatusLevel::Info,
            status_msg: String::new(),
            plot,
            gui_actions: luracs_egui_kit::GuiActionQueue::new(),
        }
    }
    fn prepare_frame(
        &mut self,
        spectrum_manager: &SpectrumManager,
        io_manager: &IoManager,
    ) -> (Vec<ResolutionPeakRow>, Vec<String>) {
        let peaks = Self::collect_peaks(spectrum_manager);
        let mut instruments = io_manager.unique_instrument_library.get_instrument_names();
        instruments.extend(io_manager.generic_instrument_library.get_instrument_names());
        if self.selected_instrument.is_empty()
            && let Some(first) = instruments.first()
        {
            self.selected_instrument = first.clone();
        }
        (peaks, instruments)
    }
    fn rebuild_plot(&mut self) {
        let Some(plot) = &mut self.plot else {
            return;
        };
        plot.clear();
        if self.energy_points.is_empty() || self.params.is_empty() {
            return;
        }
        let eval_fn = lookup_resolution(ResolutionSignature::KOverSqrtE);
        let max_e = self.energy_points.iter().copied().fold(100.0_f64, f64::max);
        let n_curve = 250usize;
        let e_hi = max_e + 500.0;
        // NOTE: matches the 25 keV lower bound used during confidence-band evaluation.
        let x_curve: Vec<f64> = (0..n_curve)
            .map(|i| 25.0 + (i as f64) * (e_hi - 25.0) / ((n_curve - 1) as f64))
            .collect();
        let r_curve: Vec<f64> = x_curve
            .iter()
            .map(|&e| eval_fn(e, &self.params).unwrap_or(0.0))
            .collect();

        match self.plot_mode {
            ResolutionPlotMode::FwhmVsE => {
                plot.set_graph_x_label("E [keV]");
                plot.set_graph_y_label("FWHM [keV]", YAxis::Left);
                for (&e, &(fwhm, _)) in self.energy_points.iter().zip(self.fwhm_points.iter()) {
                    let mut m = Marker::point(e, fwhm);
                    m.color = Color32::from_rgb(43, 158, 224);
                    plot.add_marker_data(&m);
                }
                let y_curve: Vec<f64> = r_curve
                    .iter()
                    .zip(x_curve.iter())
                    .map(|(r, e)| r * e)
                    .collect();
                plot.add_curve(&x_curve, &y_curve, Color32::from_rgb(230, 159, 0));
                if let Some(band) = &self.fit_band {
                    let band_color = Color32::from_rgba_unmultiplied(230, 159, 0, 96);
                    let lo: Vec<f64> = band
                        .lower
                        .iter()
                        .zip(band.x.iter())
                        .map(|(r, e)| r * e)
                        .collect();
                    let hi: Vec<f64> = band
                        .upper
                        .iter()
                        .zip(band.x.iter())
                        .map(|(r, e)| r * e)
                        .collect();
                    plot.add_curve(&band.x, &lo, band_color);
                    plot.add_curve(&band.x, &hi, band_color);
                }
                if let Some(pband) = &self.prediction_band {
                    let pband_color = Color32::from_rgba_unmultiplied(160, 210, 255, 65);
                    let lo: Vec<f64> = pband
                        .lower
                        .iter()
                        .zip(pband.x.iter())
                        .map(|(r, e)| r * e)
                        .collect();
                    let hi: Vec<f64> = pband
                        .upper
                        .iter()
                        .zip(pband.x.iter())
                        .map(|(r, e)| r * e)
                        .collect();
                    plot.add_curve(&pband.x, &lo, pband_color);
                    plot.add_curve(&pband.x, &hi, pband_color);
                }
            }
            ResolutionPlotMode::ResVsE => {
                plot.set_graph_x_label("E [keV]");
                plot.set_graph_y_label("Resolution [%]", YAxis::Left);
                for (&e, &r) in self.energy_points.iter().zip(self.resolution_points.iter()) {
                    let mut m = Marker::point(e, r * 100.0);
                    m.color = Color32::from_rgb(43, 158, 224);
                    plot.add_marker_data(&m);
                }
                let y_curve: Vec<f64> = r_curve.iter().map(|r| r * 100.0).collect();
                plot.add_curve(&x_curve, &y_curve, Color32::from_rgb(230, 159, 0));
                if let Some(band) = &self.fit_band {
                    let band_color = Color32::from_rgba_unmultiplied(230, 159, 0, 96);
                    let lo: Vec<f64> = band.lower.iter().map(|r| r * 100.0).collect();
                    let hi: Vec<f64> = band.upper.iter().map(|r| r * 100.0).collect();
                    plot.add_curve(&band.x, &lo, band_color);
                    plot.add_curve(&band.x, &hi, band_color);
                }
                if let Some(pband) = &self.prediction_band {
                    let pband_color = Color32::from_rgba_unmultiplied(160, 210, 255, 65);
                    let lo: Vec<f64> = pband.lower.iter().map(|r| r * 100.0).collect();
                    let hi: Vec<f64> = pband.upper.iter().map(|r| r * 100.0).collect();
                    plot.add_curve(&pband.x, &lo, pband_color);
                    plot.add_curve(&pband.x, &hi, pband_color);
                }
            }
            ResolutionPlotMode::ResVsInvSqrtE => {
                plot.set_graph_x_label("1 / √(E) [1/√(keV)]");
                plot.set_graph_y_label("Resolution [%]", YAxis::Left);
                for (&e, &r) in self.energy_points.iter().zip(self.resolution_points.iter()) {
                    let mut m = Marker::point(1.0 / e.sqrt(), r * 100.0);
                    m.color = Color32::from_rgb(43, 158, 224);
                    plot.add_marker_data(&m);
                }
                let inv_x: Vec<f64> = x_curve.iter().map(|e| 1.0 / e.sqrt()).collect();
                let y_curve: Vec<f64> = r_curve.iter().map(|r| r * 100.0).collect();
                plot.add_curve(&inv_x, &y_curve, Color32::from_rgb(230, 159, 0));
                if let Some(band) = &self.fit_band {
                    let band_color = Color32::from_rgba_unmultiplied(230, 159, 0, 96);
                    let bx: Vec<f64> = band.x.iter().map(|e| 1.0 / e.sqrt()).collect();
                    let lo: Vec<f64> = band.lower.iter().map(|r| r * 100.0).collect();
                    let hi: Vec<f64> = band.upper.iter().map(|r| r * 100.0).collect();
                    plot.add_curve(&bx, &lo, band_color);
                    plot.add_curve(&bx, &hi, band_color);
                }
            }
        }
        plot.set_auto_reset_zoom(true);
    }

    fn render_body(
        &mut self,
        ui: &mut egui::Ui,
        peaks: &[ResolutionPeakRow],
        instruments: &[String],
        do_calc: &mut bool,
    ) {
        self.render_peaks_table(ui, peaks);
        craft_ui_widgets::display::Divider::horizontal().show(ui);

        ui.horizontal_wrapped(|ui| {
            ui.label("Instrument:");
            luracs_egui_kit::widgets::CraftSelect::pairs(
                "res_instr_combo",
                &mut self.selected_instrument,
                instruments.iter().map(|k| (k.clone(), k.as_str())),
            )
            .a11y_label("Instrument")
            .show(ui);
            if Button::new("Calculate")
                .variant(Variant::look(
                    craft_theme::variant::Emphasis::Soft,
                    craft_theme::variant::Tone::Accent,
                ))
                .show(ui)
                .clicked()
            {
                *do_calc = true;
            }
        });

        self.render_plot_mode_bar(ui);

        if !self.result_text.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label("Result fn:");
                ui.monospace(&self.result_text);
            });
        }

        let plot_h = ui.available_height().max(180.0);
        let plot_w = ui.available_width().max(1.0);
        ui.allocate_ui(egui::vec2(plot_w, plot_h), |ui| {
            if let Some(plot) = &mut self.plot {
                plot.show(ui);
            } else {
                ui.allocate_space(egui::vec2(plot_w, plot_h));
            }
        });
    }

    /// Renders the resolution panel inline inside a docked tab or container.
    /// Returns `true` if the user clicked the Close button.
    pub fn render_contents(
        &mut self,
        ui: &mut egui::Ui,
        spectrum_manager: &SpectrumManager,
        io_manager: &IoManager,
        allow_close: bool,
    ) -> bool {
        let (peaks, instruments) = self.prepare_frame(spectrum_manager, io_manager);

        let mut close_requested = false;
        let mut do_calc = false;
        let mut do_assign_one = false;
        let mut do_assign_model = false;

        let status_text = self.status_msg.clone();
        let status = (!status_text.is_empty()).then_some(StatusMessage {
            level: self.status_level,
            text: &status_text,
        });

        egui::Panel::bottom(ui.make_persistent_id("resolution_dock_footer"))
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
                            .clicked()
                        {
                            do_assign_model = true;
                        }
                        if Button::new("Assign to Selected Instrument")
                            .variant(Variant::PRIMARY)
                            .show(ui)
                            .clicked()
                        {
                            do_assign_one = true;
                        }
                    },
                );
            });

        let pad_sm = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx()).size.pad_sm as i8;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.inner_margin(egui::Margin::same(pad_sm)))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("resolution_dock_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        self.render_body(ui, &peaks, &instruments, &mut do_calc);
                    });
            });

        self.apply_actions(io_manager, &peaks, do_calc, do_assign_one, do_assign_model);
        close_requested
    }
    fn render_peaks_table(&mut self, ui: &mut egui::Ui, peaks: &[ResolutionPeakRow]) {
        ui.label("Peaks:");
        let mut sorted: Vec<&ResolutionPeakRow> = peaks.iter().collect();
        let sort = self.sort;
        sorted.sort_by(|a, b| {
            let ord = match sort.column {
                ResPeakCol::Roi => cmp_str_ci(&a.roi_alias, &b.roi_alias, sort.dir),
                ResPeakCol::Spectrum => cmp_str_ci(&a.spectrum, &b.spectrum, sort.dir),
                ResPeakCol::Nuclide => cmp_str_ci(&a.nuclide, &b.nuclide, sort.dir),
                ResPeakCol::Energy => cmp_opt_f64(Some(a.energy_kev), Some(b.energy_kev), sort.dir),
                ResPeakCol::Fwhm => cmp_opt_f64(Some(a.fwhm_kev), Some(b.fwhm_kev), sort.dir),
                ResPeakCol::Resolution => {
                    cmp_opt_f64(Some(a.resolution), Some(b.resolution), sort.dir)
                }
            };
            ord.then_with(|| a.tag.cmp(&b.tag))
        });

        let table_max_h = (ui.available_height() * 0.30).clamp(90.0, 150.0);
        data_table(ui, "res_peaks_table", Some(table_max_h), |ui| {
            let selected_count = peaks
                .iter()
                .filter(|row| self.selected_peaks.contains(&row.tag))
                .count();
            if let Some(select_all) = select_all_checkbox(ui, selected_count, peaks.len()) {
                if select_all {
                    for row in peaks {
                        self.selected_peaks.insert(row.tag.clone());
                    }
                } else {
                    self.selected_peaks.clear();
                }
            }
            self.sort.header(ui, ResPeakCol::Roi, "ROI");
            self.sort.header(ui, ResPeakCol::Spectrum, "Spectrum");
            self.sort.header(ui, ResPeakCol::Nuclide, "Nuclide");
            self.sort.header(ui, ResPeakCol::Energy, "Energy");
            self.sort.header(ui, ResPeakCol::Fwhm, "FWHM");
            self.sort.header(ui, ResPeakCol::Resolution, "Resolution");
            ui.end_row();
            for row in sorted {
                let mut checked = self.selected_peaks.contains(&row.tag);
                if Checkbox::new(Bind::bound(&mut checked))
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
                ui.label(&row.roi_alias);
                ui.label(&row.spectrum);
                ui.label(&row.nuclide);
                ui.label(format!("{:.2} keV", row.energy_kev));
                ui.label(format!("{:.2} keV", row.fwhm_kev));
                ui.label(format!("{:.2}%", row.resolution * 100.0));
                ui.end_row();
            }
        });
    }
    fn render_plot_mode_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label("Plot option:");
            let prev_mode = self.plot_mode;
            RadioGroup::new("Plot option", Bind::bound(&mut self.plot_mode)).show(
                ui,
                |ui, _cx| {
                ui.horizontal_wrapped(|ui| {
                    Radio::new(ResolutionPlotMode::FwhmVsE)
                        .label("FWHM / E")
                        .show(ui);
                    Radio::new(ResolutionPlotMode::ResVsE)
                        .label("R / E")
                        .show(ui);
                    Radio::new(ResolutionPlotMode::ResVsInvSqrtE)
                        .label("R / (1 / √(E))")
                        .show(ui);
                });
            });
            if self.plot_mode != prev_mode {
                self.rebuild_plot();
            }
        });
    }
    /// Applies updated plot theme colors to the resolution curve plot.
    pub fn retheme(&mut self, colors: &luracs_core::theme::ResolvedPlotColors) {
        if let Some(plot) = &mut self.plot {
            colors.apply_to(plot);
        }
    }
    fn set_status(&mut self, level: StatusLevel, msg: impl Into<String>) {
        self.status_level = level;
        self.status_msg = msg.into();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolution_footer_buttons_visible_at_default_and_min_size() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;
        use luracs_core::theme::ColorScheme;
        use luracs_core::{ForegroundInput, NewRoi};
        use luracs_domain::{GenericInstrument, SpectrumData};
        use luracs_numerics::FitType;
        use ndarray::Array1;
        use std::path::Path;

        for [width, height] in [[900.0_f32, 620.0], [720.0, 480.0]] {
            let dir = std::env::temp_dir().join(format!(
                "luracs_test_res_footer_{}_{}",
                width as u32, height as u32
            ));
            drop(std::fs::remove_dir_all(&dir));
            std::fs::create_dir_all(&dir).unwrap();

            let mut sm = SpectrumManager::new(
                ColorScheme::default(),
                dir.clone(),
                Path::new(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../resources/nuclide_data"
                )),
            )
            .unwrap();
            sm.create_spectrum("ResSpec", 200, None, false).unwrap();
            let y: Array1<f64> = (0..200)
                .map(|i| {
                    let mut val = 10.0;
                    for peak_idx in 0..8 {
                        let center = (peak_idx as f64).mul_add(20.0, 20.0);
                        let d = i as f64 - center;
                        val = 300.0f64.mul_add((-0.5 * d * d / 4.0).exp(), val);
                    }
                    val
                })
                .collect();
            sm.set_foreground_spectrum(
                "ResSpec",
                ForegroundInput::Raw(SpectrumData {
                    y_axis: y,
                    channels: 200,
                    total_counts: 10_000,
                    live_time: 10.0,
                    real_time: Some(10.0),
                    avg_dose_rate: None,
                    avg_cps: None,
                    start_date: None,
                    end_date: None,
                    spectrum_name: None,
                    instrument: None,
                }),
            )
            .unwrap();

            let mut roi_mgr = luracs_core::RoiManager::new();
            for peak_idx in 0..8 {
                let center = (peak_idx as f64).mul_add(20.0, 20.0);
                let mut roi = NewRoi::new(center - 8.0, center + 8.0);
                roi.alias = Some(format!("Peak{peak_idx}"));
                roi.fit_type = FitType::Gaussian;
                let tag = roi_mgr.add_roi(roi);
                roi_mgr.on_roi_change(&mut sm.spectrum_registry, &tag, false, false);
            }

            let noop = || -> luracs_core::SaveFn { Box::new(|_| Err("noop".into())) };
            let mut io = IoManager::new(&dir, dir.clone(), false, noop(), noop(), noop(), noop());
            let g = GenericInstrument {
                model: "ResGeneric".into(),
                ..GenericInstrument::default()
            };
            io.generic_instrument_library
                .add_instrument(luracs_core::Instrument::Generic(g))
                .unwrap();

            let mut win = ResolutionWindow::new(None);
            win.result_text = "R(E) = 1.8000/SQRT(E)   R² = 0.9999".into();

            let mut harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
                .with_size(egui::vec2(width, height))
                .with_accessibility_check(false)
                .build_ui_state(
                    |ui, (w, sm, io): &mut (ResolutionWindow, SpectrumManager, IoManager)| {
                        ui.ctx()
                            .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                        let _ = w.render_contents(ui, sm, io, true);
                    },
                    (win, sm, io),
                );
            harness.run();

            for label in [
                "Assign to Instrument Model",
                "Assign to Selected Instrument",
                "Close",
            ] {
                let rect = harness.get_by_label(label).rect();
                assert!(
                    rect.min.x >= 0.0
                        && rect.max.x <= width + 1.0
                        && rect.min.y >= height - 100.0
                        && rect.max.y <= height + 1.0,
                    "Button '{label}' must be pinned inside footer of viewport [{width}, {height}]: rect={rect:?}"
                );
            }

            drop(std::fs::remove_dir_all(&dir));
        }
    }

    #[test]
    fn test_resolution_fit_and_r_squared() {
        let energies = [100.0_f64, 500.0, 1000.0, 1500.0];
        let k_true = 1.8_f64;
        let res_obs: Vec<f64> = energies.iter().map(|e| k_true / e.sqrt()).collect();
        let fit = luracs_core::fit_resolution_curve(
            ResolutionSignature::KOverSqrtE,
            &energies,
            &res_obs,
            None,
        )
        .unwrap();
        let k_fit = fit.params[0];
        assert!((k_fit - k_true).abs() < 1e-6);
        assert!((fit.r_squared - 1.0).abs() < 1e-9);
    }

    #[test]
    fn test_resolution_window_kittest_workflow() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;
        use luracs_core::theme::ColorScheme;
        use luracs_core::{ForegroundInput, NewRoi};
        use luracs_domain::{GenericInstrument, SpectrumData, UniqueInstrument};
        use luracs_numerics::FitType;
        use ndarray::Array1;
        use std::path::Path;

        let dir = std::env::temp_dir().join("luracs_test_res_win");
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();

        let mut sm = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        sm.create_spectrum("ResSpec", 100, None, false).unwrap();
        let y: Array1<f64> = (0..100)
            .map(|i| {
                let d = i as f64 - 50.0;
                300.0f64.mul_add((-0.5 * d * d / 9.0).exp(), 10.0)
            })
            .collect();
        sm.set_foreground_spectrum(
            "ResSpec",
            ForegroundInput::Raw(SpectrumData {
                y_axis: y,
                channels: 100,
                total_counts: 1000,
                live_time: 10.0,
                real_time: Some(10.0),
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            }),
        )
        .unwrap();

        let mut roi = NewRoi::new(40.0, 60.0);
        roi.alias = Some("Peak50".into());
        roi.fit_type = FitType::Gaussian;
        let mut roi_mgr = luracs_core::RoiManager::new();
        let tag = roi_mgr.add_roi(roi);
        roi_mgr.on_roi_change(&mut sm.spectrum_registry, &tag, false, false);
        let collected = ResolutionWindow::collect_peaks(&sm);
        assert_eq!(collected.len(), 1);
        assert_eq!(collected[0].roi_alias, "Peak50");
        assert_eq!(collected[0].spectrum, "ResSpec");
        let noop = || -> luracs_core::SaveFn { Box::new(|_| Err("noop".into())) };
        let mut io = IoManager::new(&dir, dir.clone(), false, noop(), noop(), noop(), noop());
        let g = GenericInstrument {
            model: "ResGeneric".into(),
            ..GenericInstrument::default()
        };
        io.generic_instrument_library
            .add_instrument(luracs_core::Instrument::Generic(g.clone()))
            .unwrap();
        let u = UniqueInstrument::from_template("ResUnique", &g);
        io.unique_instrument_library
            .add_instrument(luracs_core::Instrument::Unique(u))
            .unwrap();

        let mut harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_accessibility_check(false)
            .build_ui_state(
            |ui, (w, sm, io, closed): &mut (ResolutionWindow, SpectrumManager, IoManager, bool)| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                if !*closed && w.render_contents(ui, sm, io, true) {
                    *closed = true;
                }
            },
            (ResolutionWindow::new(None), sm, io, false),
        );

        harness.run();

        // No peaks selected -> status_msg
        harness.get_by_label("Calculate").click();
        harness.run();
        assert_eq!(
            harness.state().0.status_msg,
            "Select at least one fitted peak."
        );

        // No fit yet -> Assign warns
        harness
            .get_by_label("Assign to Selected Instrument")
            .click();
        harness.run();
        assert_eq!(
            harness.state().0.status_msg,
            "Calculate a resolution fit first."
        );

        // Calculate using synthetic ResolutionPeakRows + exercise plot modes + assign
        let peaks = vec![
            ResolutionPeakRow {
                tag: "t1".into(),
                roi_alias: "P1".into(),
                spectrum: "ResSpec".into(),
                nuclide: "Cs-137".into(),
                energy_kev: 661.66,
                fwhm_kev: 45.0,
                fwhm_err_kev: 1.0,
                resolution: 45.0 / 661.66,
            },
            ResolutionPeakRow {
                tag: "t2".into(),
                roi_alias: "P2".into(),
                spectrum: "ResSpec".into(),
                nuclide: "K-40".into(),
                energy_kev: 1460.8,
                fwhm_kev: 66.0,
                fwhm_err_kev: 1.5,
                resolution: 66.0 / 1460.8,
            },
        ];
        {
            let w = &mut harness.state_mut().0;
            w.selected_peaks.insert("t1".into());
            w.selected_peaks.insert("t2".into());
            w.calculate(&peaks);
        }
        harness.run();
        assert!(harness.state().0.result_text.contains("SQRT(E)"));

        harness.get_by_label("R / E").click();
        harness.run();
        harness.get_by_label("R / (1 / √(E))").click();
        harness.run();

        harness
            .get_by_label("Assign to Selected Instrument")
            .click();
        harness.run();
        harness.get_by_label("Assign to Instrument Model").click();
        harness.run();
        assert!(
            harness
                .state()
                .0
                .status_msg
                .starts_with("Assigned resolution curve")
        );

        harness.get_by_label("Close").click();
        harness.run();
        assert!(harness.state().3);

        drop(std::fs::remove_dir_all(&dir));
    }
}
