//! Polynomial energy calibration panel fitting channel centroids to reference
//! gamma-ray energies with optional ODR uncertainty weighting.

use luracs_egui_kit::chrome::{StatusLevel, StatusMessage, render_footer_bar, render_status_strip};
use luracs_egui_kit::layout::{UiMetrics, toolbar};
use luracs_egui_kit::widgets::apply_default_y_margins;
use luracs_egui_kit::widgets::form_grid::{MISSING_VALUE, data_table, select_all_checkbox};
use luracs_egui_kit::widgets::table_sort::{SortDir, SortState, cmp_opt_f64, cmp_str_ci};
use luracs_egui_kit::theme_egui::ResolvedPlotColorsExt;
use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::Checkbox;
use eframe::egui::{self, Color32};
use eframe::egui_wgpu::RenderState;
use rsplot::{Marker, Plot1D, YAxis};

use luracs_core::{IoManager, SpectrumManager};
use luracs_domain::CountField;
use luracs_numerics::calibration::calibrate_x_axis_with_uncertainties;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CalRowCol {
    Roi,
    Nuclide,
    Measured,
    Reference,
    Difference,
}

/// Single measured-to-reference peak pair in the calibration table.
#[derive(Debug, Clone)]
pub struct CalibrationRow {
    /// Backing ROI tag, or `None` for a manually added calibration point.
    pub tag: Option<String>,
    /// Whether this point is included in the polynomial fit.
    pub checked: bool,
    /// Display name of the ROI (or `"—"` for manual points).
    pub roi_name: String,
    /// Assigned nuclide name, if known.
    pub nuclide: String,
    /// Measured peak centroid in current X-axis units (channels or keV).
    pub measured: f64,
    /// 1-sigma uncertainty of `measured`, used for ODR weighting when available.
    pub measured_err: Option<f64>,
    /// Reference emission energy in keV.
    pub reference: f64,
    last_emission_ref: Option<f64>,
}

/// Dockable panel for polynomial energy calibration of spectra and instruments.
pub struct CalibrationWindow {
    sort: SortState<CalRowCol>,
    selected_spectrum: String,
    rows: Vec<CalibrationRow>,
    poly_degree: usize,
    /// Coefficients in ascending degree order (`[a0, a1, a2, a3]`).
    poly_coeffs_asc: [f64; 4],
    ref_channels: Vec<f64>,
    ref_energies: Vec<f64>,
    status_level: StatusLevel,
    status_msg: String,
    plot: Option<Plot1D>,
    /// Outbound UI actions and core commands queued when assigning calibration.
    pub gui_actions: luracs_egui_kit::GuiActionQueue,
}

impl CalibrationWindow {
    fn apply_actions(
        &mut self,
        spectrum_manager: &SpectrumManager,
        io_manager: &IoManager,
        do_get_instr: bool,
        do_calc: bool,
        do_assign_spec: bool,
        do_assign_instr: bool,
    ) {
        if do_get_instr {
            self.load_instrument_calibration(spectrum_manager);
        }
        if do_calc {
            self.calculate(spectrum_manager);
        }
        if do_assign_spec {
            self.assign_to_spectrum(spectrum_manager);
        }
        if do_assign_instr {
            self.assign_to_instrument(spectrum_manager, io_manager);
        }
    }
    fn assign_to_instrument(&mut self, spectrum_manager: &SpectrumManager, io_manager: &IoManager) {
        let coeffs = self.coeffs_high_first();
        if !coeffs.iter().any(|&c| c != 0.0) {
            self.set_status(
                StatusLevel::Warning,
                "No calibration coefficients to assign.",
            );
            return;
        }
        let Some(bundle) = spectrum_manager
            .spectrum_registry
            .get(&self.selected_spectrum)
        else {
            self.set_status(StatusLevel::Warning, "No spectrum selected.");
            return;
        };
        let Some(instr) = &bundle.instrument else {
            self.set_status(StatusLevel::Warning, "No instrument attached to spectrum.");
            return;
        };
        let instr_name = instr.name.clone();
        if io_manager
            .unique_instrument_library
            .get_instrument_by_name(&instr_name)
            .is_none()
        {
            self.set_status(
                StatusLevel::Error,
                format!("Instrument assign failed: '{instr_name}' not found."),
            );
            return;
        }
        self.gui_actions
            .push_cmd(luracs_core::AppCommand::SetInstrumentCalibration {
                instrument_name: instr_name.clone(),
                degree: self.poly_degree as u32,
                coefficients: coeffs,
                ref_channels: self.ref_channels.clone(),
                ref_energies: self.ref_energies.clone(),
            });
        self.set_status(
            StatusLevel::Info,
            format!("Assigned calibration to '{instr_name}'."),
        );
    }
    fn assign_to_spectrum(&mut self, spectrum_manager: &SpectrumManager) {
        let coeffs = self.coeffs_high_first();
        if !coeffs.iter().any(|&c| c != 0.0) {
            self.set_status(
                StatusLevel::Warning,
                "No calibration coefficients to assign.",
            );
            return;
        }
        if !spectrum_manager
            .spectrum_registry
            .contains_key(&self.selected_spectrum)
        {
            self.set_status(
                StatusLevel::Error,
                format!(
                    "Assign failed: unknown spectrum '{}'.",
                    self.selected_spectrum
                ),
            );
            return;
        }
        self.gui_actions
            .push_cmd(luracs_core::AppCommand::CalibrateSpectrum {
                name: self.selected_spectrum.clone(),
                coefficients: coeffs,
            });
        self.set_status(
            StatusLevel::Info,
            format!("Calibrated spectrum '{}'.", self.selected_spectrum),
        );
    }
    fn calculate(&mut self, spectrum_manager: &SpectrumManager) {
        let Some(bundle) = spectrum_manager
            .spectrum_registry
            .get(&self.selected_spectrum)
        else {
            self.set_status(StatusLevel::Warning, "No spectrum selected.");
            return;
        };

        let mut centroids = Vec::new();
        let mut centroid_sigmas = Vec::new();
        let mut refs = Vec::new();
        for row in &self.rows {
            if row.checked {
                centroids.push(row.measured);
                centroid_sigmas.push(row.measured_err.unwrap_or(0.0));
                refs.push(row.reference);
            }
        }
        if centroids.is_empty() {
            self.set_status(StatusLevel::Warning, "Select at least one peak.");
            return;
        }

        let Some(fg) = &bundle.foreground else {
            self.set_status(StatusLevel::Warning, "Spectrum has no foreground data.");
            return;
        };
        let current_x = if bundle.calibrated {
            bundle.x_axis.as_slice()
        } else {
            None
        };
        // NOTE: ODR requires finite positive centroid uncertainties for every
        // selected peak; if any point lacks an error estimate (e.g., manual
        // points), fall back to unweighted polynomial least squares.
        let use_odr = centroid_sigmas.iter().all(|&s| s.is_finite() && s > 0.0);

        match calibrate_x_axis_with_uncertainties(
            &centroids,
            &refs,
            use_odr.then_some(centroid_sigmas.as_slice()),
            self.poly_degree,
            fg.channels,
            current_x,
        ) {
            Ok(res) => {
                self.set_coeffs_from_high_first(&res.coefficients);
                self.ref_channels = res.reference_channels;
                self.ref_energies = res.reference_energies;

                if let Some(plot) = &mut self.plot {
                    plot.clear();
                    let ch_x: Vec<f64> = (0..res.x_axis.len()).map(|i| i as f64).collect();
                    let y_axis: Vec<f64> = res.x_axis.iter().copied().collect();
                    plot.add_curve(&ch_x, &y_axis, Color32::from_rgb(230, 159, 0));
                    if let Some(band) = &res.confidence_band {
                        let band_color = Color32::from_rgba_unmultiplied(230, 159, 0, 96);
                        plot.add_curve(&band.x, &band.lower, band_color);
                        plot.add_curve(&band.x, &band.upper, band_color);
                    }
                    for (&cx, &ey) in self.ref_channels.iter().zip(self.ref_energies.iter()) {
                        let mut m = Marker::point(cx, ey);
                        m.color = Color32::from_rgb(43, 158, 224);
                        plot.add_marker_data(&m);
                    }
                    plot.set_auto_reset_zoom(true);
                }
                let msg = if use_odr {
                    format!("Calibrated degree-{} polynomial (ODR).", self.poly_degree)
                } else {
                    format!("Calibrated degree-{} polynomial.", self.poly_degree)
                };
                self.set_status(StatusLevel::Info, msg);
                tracing::info!(
                    spectrum = %self.selected_spectrum,
                    degree = self.poly_degree,
                    points = self.ref_channels.len(),
                    "Energy calibration fitted"
                );
            }
            Err(e) => {
                tracing::warn!(
                    spectrum = %self.selected_spectrum,
                    degree = self.poly_degree,
                    error = %e,
                    "Energy calibration failed"
                );
                self.set_status(StatusLevel::Error, format!("Calibration failed: {e}"));
            }
        }
    }
    /// Returns polynomial coefficients in highest-degree-first order (`[a_n, ..., a_0]`).
    #[must_use]
    pub fn coeffs_high_first(&self) -> Vec<f64> {
        self.poly_coeffs_asc[..=self.poly_degree]
            .iter()
            .copied()
            .rev()
            .collect()
    }
    fn load_instrument_calibration(&mut self, spectrum_manager: &SpectrumManager) {
        if let Some(coeffs) = spectrum_manager
            .spectrum_registry
            .get(&self.selected_spectrum)
            .and_then(|b| {
                b.instrument
                    .as_ref()
                    .and_then(|i| i.calibration_coefficients.clone())
            })
            && !coeffs.is_empty()
        {
            self.poly_degree = (coeffs.len() - 1).min(3);
            self.set_coeffs_from_high_first(&coeffs);
            self.set_status(StatusLevel::Info, "Loaded calibration from instrument.");
        } else {
            self.set_status(StatusLevel::Warning, "No instrument calibration found.");
        }
    }

    /// Creates a new calibration panel with an optional GPU-backed preview plot.
    #[must_use]
    pub fn new(render_state: Option<&RenderState>) -> Self {
        let plot = render_state.map(|rs| {
            let mut plot = Plot1D::new(rs, 0x3002);
            apply_default_y_margins(&mut plot);
            plot.set_graph_x_label("Channels");
            plot.set_graph_y_label("Energy [keV]", YAxis::Left);
            plot
        });
        Self {
            sort: SortState::new(CalRowCol::Measured, SortDir::Asc),
            selected_spectrum: String::new(),
            rows: Vec::new(),
            poly_degree: 2,
            poly_coeffs_asc: [0.0; 4],
            ref_channels: Vec::new(),
            ref_energies: Vec::new(),
            status_level: StatusLevel::Info,
            status_msg: String::new(),
            plot,
            gui_actions: luracs_egui_kit::GuiActionQueue::new(),
        }
    }

    fn populate_table(&mut self, spectrum_manager: &SpectrumManager) {
        self.rows.clear();
        self.sync_rows(spectrum_manager);
    }
    fn prepare_frame(&mut self, spectrum_manager: &SpectrumManager) -> (Vec<String>, String) {
        let mut spectra: Vec<String> = spectrum_manager.spectrum_registry.keys().cloned().collect();
        spectra.sort();
        if self.selected_spectrum.is_empty()
            || !spectrum_manager
                .spectrum_registry
                .contains_key(&self.selected_spectrum)
        {
            self.selected_spectrum = spectra.first().cloned().unwrap_or_default();
            self.populate_table(spectrum_manager);
        } else {
            self.sync_rows(spectrum_manager);
        }

        let instr_name = spectrum_manager
            .spectrum_registry
            .get(&self.selected_spectrum)
            .and_then(|b| b.instrument.as_ref().map(|i| i.name.clone()))
            .unwrap_or_else(|| MISSING_VALUE.to_string());

        (spectra, instr_name)
    }

    fn render_body(
        &mut self,
        ui: &mut egui::Ui,
        spectrum_manager: &SpectrumManager,
        spectra: &[String],
        instr_name: &str,
        do_get_instr: &mut bool,
        do_calc: &mut bool,
    ) {
        self.render_spectrum_bar(ui, spectrum_manager, spectra);
        craft_ui_widgets::display::Divider::horizontal().show(ui);
        self.render_points_table(ui);
        craft_ui_widgets::display::Divider::horizontal().show(ui);
        self.render_coeff_controls(ui);

        ui.horizontal_wrapped(|ui| {
            ui.label(format!("Instrument: {instr_name}"));
            if Button::new("Get calibration from instrument")
                .variant(Variant::SECONDARY)
                .show(ui)
                .clicked()
            {
                *do_get_instr = true;
            }
            if Button::new("Calculate")
                .variant(Variant::look(Emphasis::Soft, Tone::Accent))
                .show(ui)
                .clicked()
            {
                *do_calc = true;
            }
        });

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
    fn render_coeff_controls(&mut self, ui: &mut egui::Ui) {
        let em = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
        ui.horizontal_wrapped(|ui| {
            ui.label("Degree:");
            luracs_egui_kit::widgets::NumberField::new(&mut self.poly_degree)
                .id_salt("cal_poly_degree")
                .range(0..=3)
                .width(60.0 * em)
                .show(ui);
            for i in 0..4 {
                ui.add_enabled_ui(i <= self.poly_degree, |ui| {
                    luracs_egui_kit::widgets::NumberField::new(&mut self.poly_coeffs_asc[i])
                        .id_salt(("cal_poly_coeff", i))
                        .prefix(format!("a{i}"))
                        .speed(0.01)
                        .decimals(6)
                        .width(132.0 * em)
                        .show(ui);
                });
            }
        });
    }

    /// Renders the calibration panel inline inside a docked tab or container.
    /// Returns `true` if the user clicked the Close button.
    pub fn render_contents(
        &mut self,
        ui: &mut egui::Ui,
        spectrum_manager: &SpectrumManager,
        io_manager: &IoManager,
        allow_close: bool,
    ) -> bool {
        let (spectra, instr_name) = self.prepare_frame(spectrum_manager);

        let mut close_requested = false;
        let mut do_calc = false;
        let mut do_assign_spec = false;
        let mut do_assign_instr = false;
        let mut do_get_instr = false;

        let status_text = self.status_msg.clone();
        let status = (!status_text.is_empty()).then_some(StatusMessage {
            level: self.status_level,
            text: &status_text,
        });

        egui::Panel::bottom(ui.make_persistent_id("calibration_dock_footer"))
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
                        if Button::new("Assign to spectrum")
                            .variant(Variant::PRIMARY)
                            .show(ui)
                            .clicked()
                        {
                            do_assign_spec = true;
                        }
                        if Button::new("Assign to instrument")
                            .variant(Variant::SECONDARY)
                            .show(ui)
                            .clicked()
                        {
                            do_assign_instr = true;
                        }
                    },
                );
            });

        let pad_sm = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx()).size.pad_sm as i8;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.inner_margin(egui::Margin::same(pad_sm)))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("calibration_dock_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        self.render_body(
                            ui,
                            spectrum_manager,
                            &spectra,
                            &instr_name,
                            &mut do_get_instr,
                            &mut do_calc,
                        );
                    });
            });

        self.apply_actions(
            spectrum_manager,
            io_manager,
            do_get_instr,
            do_calc,
            do_assign_spec,
            do_assign_instr,
        );
        close_requested
    }
    fn render_points_table(&mut self, ui: &mut egui::Ui) {
        let mut sort_changed = false;
        let mut delete_idx: Option<usize> = None;
        let table_max_h = (ui.available_height() * 0.30).clamp(90.0, 150.0);
        data_table(ui, "cal_roi_table", Some(table_max_h), |ui| {
            let selected_count = self.rows.iter().filter(|row| row.checked).count();
            if let Some(select_all) = select_all_checkbox(ui, selected_count, self.rows.len()) {
                for row in &mut self.rows {
                    row.checked = select_all;
                }
            }
            sort_changed |= self.sort.header(ui, CalRowCol::Roi, "ROI");
            sort_changed |= self.sort.header(ui, CalRowCol::Nuclide, "Nuclide");
            sort_changed |= self.sort.header(ui, CalRowCol::Measured, "Measured");
            sort_changed |= self.sort.header(ui, CalRowCol::Reference, "Reference");
            sort_changed |= self.sort.header(ui, CalRowCol::Difference, "Difference");
            ui.strong("");
            ui.end_row();
            let em = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
            for (idx, row) in self.rows.iter_mut().enumerate() {
                Checkbox::new(Bind::bound(&mut row.checked)).show(ui);
                ui.label(&row.roi_name);
                ui.label(&row.nuclide);
                luracs_egui_kit::widgets::NumberField::new(&mut row.measured)
                    .id_salt(("cal_measured", idx))
                    .speed(0.5)
                    .decimals(2)
                    .width(88.0 * em)
                    .show(ui);
                luracs_egui_kit::widgets::NumberField::new(&mut row.reference)
                    .id_salt(("cal_reference", idx))
                    .speed(0.5)
                    .decimals(2)
                    .width(88.0 * em)
                    .show(ui);
                ui.label(format!("{:.2}", row.reference - row.measured));
                if row.tag.is_none() {
                    if Button::new("Delete")
                        .variant(Variant::look(Emphasis::Soft, Tone::Bad))
                        .show(ui)
                        .response
                        .on_hover_text("Delete manual calibration point")
                        .clicked()
                    {
                        delete_idx = Some(idx);
                    }
                } else {
                    ui.label("");
                }
                ui.end_row();
            }
        });
        if let Some(idx) = delete_idx {
            self.rows.remove(idx);
        }
        if sort_changed {
            let sort = self.sort;
            self.rows.sort_by(|a, b| {
                let ord = match sort.column {
                    CalRowCol::Roi => cmp_str_ci(&a.roi_name, &b.roi_name, sort.dir),
                    CalRowCol::Nuclide => cmp_str_ci(&a.nuclide, &b.nuclide, sort.dir),
                    CalRowCol::Measured => {
                        cmp_opt_f64(Some(a.measured), Some(b.measured), sort.dir)
                    }
                    CalRowCol::Reference => {
                        cmp_opt_f64(Some(a.reference), Some(b.reference), sort.dir)
                    }
                    CalRowCol::Difference => cmp_opt_f64(
                        Some(a.reference - a.measured),
                        Some(b.reference - b.measured),
                        sort.dir,
                    ),
                };
                ord.then_with(|| a.tag.cmp(&b.tag))
            });
        }
    }
    fn render_spectrum_bar(
        &mut self,
        ui: &mut egui::Ui,
        spectrum_manager: &SpectrumManager,
        spectra: &[String],
    ) {
        toolbar(ui, |ui| {
            ui.label("Spectrum:");
            let prev = self.selected_spectrum.clone();
            luracs_egui_kit::widgets::CraftSelect::pairs(
                "cal_spec_combo",
                &mut self.selected_spectrum,
                spectra.iter().map(|s| (s.clone(), s.as_str())),
            )
            .a11y_label("Spectrum")
            .width(180.0)
            .show(ui);
            if self.selected_spectrum != prev {
                self.populate_table(spectrum_manager);
            }
            if Button::new("Add New Point")
                .variant(Variant::SECONDARY)
                .show(ui)
                .clicked()
            {
                self.rows.push(CalibrationRow {
                    tag: None,
                    checked: true,
                    roi_name: MISSING_VALUE.into(),
                    nuclide: MISSING_VALUE.into(),
                    measured: 0.0,
                    measured_err: None,
                    reference: 0.0,
                    last_emission_ref: None,
                });
            }
        });
    }
    /// Applies updated plot theme colors to the calibration curve preview plot.
    pub fn retheme(&mut self, colors: &luracs_core::theme::ResolvedPlotColors) {
        if let Some(plot) = &mut self.plot {
            colors.apply_to(plot);
        }
    }
    fn set_coeffs_from_high_first(&mut self, coeffs: &[f64]) {
        self.poly_coeffs_asc = [0.0; 4];
        for (i, &c) in coeffs.iter().rev().enumerate().take(4) {
            self.poly_coeffs_asc[i] = c;
        }
    }
    fn set_status(&mut self, level: StatusLevel, msg: impl Into<String>) {
        self.status_level = level;
        self.status_msg = msg.into();
    }

    fn sync_rows(&mut self, spectrum_manager: &SpectrumManager) {
        let Some(rois) = spectrum_manager
            .spectrum_registry
            .get(&self.selected_spectrum)
            .map(|s| &s.rois)
        else {
            self.rows.retain(|row| row.tag.is_none());
            return;
        };

        self.rows
            .retain(|row| row.tag.as_ref().is_none_or(|t| rois.contains_key(t)));

        let mut sorted: Vec<_> = rois.values().collect();
        sorted.sort_by(|a, b| {
            a.roi_bound
                .0
                .total_cmp(&b.roi_bound.0)
                .then_with(|| a.tag.cmp(&b.tag))
        });

        for roi in sorted {
            let measured = roi
                .get_count_data(CountField::Mu, false)
                .filter(|v| v.is_finite())
                .unwrap_or(0.5 * (roi.roi_bound.0 + roi.roi_bound.1));
            let measured_err = roi
                .get_count_data(CountField::Mu, true)
                .filter(|v| v.is_finite() && *v > 0.0);
            let (nuclide, emission_ref) = roi.emission.as_ref().map_or_else(
                || (MISSING_VALUE.to_string(), None),
                |em| {
                    let nuc = em
                        .parent_nuclide
                        .map_or_else(|| MISSING_VALUE.to_string(), |n| n.to_string());
                    let e = em.energy_kev.as_ref().map(|q| q.value.mean());
                    (nuc, e)
                },
            );

            if let Some(existing) = self
                .rows
                .iter_mut()
                .find(|row| row.tag.as_deref() == Some(roi.tag.as_str()))
            {
                existing.roi_name.clone_from(&roi.alias);
                existing.measured = measured;
                existing.measured_err = measured_err;
                existing.nuclide = nuclide;
                if emission_ref != existing.last_emission_ref {
                    if let Some(e) = emission_ref {
                        existing.reference = e;
                    }
                    existing.last_emission_ref = emission_ref;
                }
            } else {
                self.rows.push(CalibrationRow {
                    tag: Some(roi.tag.clone()),
                    checked: true,
                    roi_name: roi.alias.clone(),
                    nuclide,
                    measured,
                    measured_err,
                    reference: emission_ref.unwrap_or(0.0),
                    last_emission_ref: emission_ref,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calibration_manual_point_can_be_deleted_and_plot_expands() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;
        use luracs_core::theme::ColorScheme;
        use std::path::Path;

        let make_state = |tag: &str| {
            let dir = std::env::temp_dir().join(format!("luracs_test_cal_del_{tag}"));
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
            sm.create_spectrum("CalSpec", 1024, None, false).unwrap();
            let noop = || -> luracs_core::SaveFn { Box::new(|_| Err("noop".into())) };
            let io = IoManager::new(&dir, dir.clone(), false, noop(), noop(), noop(), noop());
            let win = CalibrationWindow::new(None);
            (dir, win, sm, io)
        };

        let (dir1, win1, sm1, io1) = make_state("480");
        let mut h_min = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(880.0, 480.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (w, sm, io): &mut (CalibrationWindow, SpectrumManager, IoManager)| {
                    let _ = w.render_contents(ui, sm, io, true);
                },
                (win1, sm1, io1),
            );
        h_min.run();

        // Add a manual point and delete it via its delete button.
        h_min.get_by_label("Add New Point").click();
        h_min.run();
        assert_eq!(h_min.state().0.rows.len(), 1);
        assert!(h_min.state().0.rows[0].tag.is_none());

        h_min.get_by_label("Delete").click();
        h_min.run();
        assert!(
            h_min.state().0.rows.is_empty(),
            "manual point should be removed after clicking Delete"
        );

        let calc_min = h_min.get_by_label("Calculate").rect();
        let assign_min = h_min.get_by_label("Assign to spectrum").rect();
        let plot_span_min = assign_min.min.y - calc_min.max.y;

        let (dir2, win2, sm2, io2) = make_state("600");
        let mut h_default = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(880.0, 600.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (w, sm, io): &mut (CalibrationWindow, SpectrumManager, IoManager)| {
                    let _ = w.render_contents(ui, sm, io, true);
                },
                (win2, sm2, io2),
            );
        h_default.run();

        let calc_default = h_default.get_by_label("Calculate").rect();
        let assign_default = h_default.get_by_label("Assign to spectrum").rect();
        let plot_span_default = assign_default.min.y - calc_default.max.y;

        assert!(
            plot_span_min >= 180.0 && plot_span_default > plot_span_min + 60.0,
            "plot area should expand dynamically with viewport height: min={plot_span_min}, default={plot_span_default}"
        );

        drop(std::fs::remove_dir_all(&dir1));
        drop(std::fs::remove_dir_all(&dir2));
    }

    #[test]
    fn test_calibration_coeffs_ordering() {
        let mut coeffs_asc = [0.0_f64; 4];
        let high_first = [0.001, 2.5, -10.0];
        for (i, &c) in high_first.iter().rev().enumerate().take(4) {
            coeffs_asc[i] = c;
        }
        assert!((coeffs_asc[0] - (-10.0)).abs() < 1e-12);
        assert!((coeffs_asc[1] - 2.5).abs() < 1e-12);
        assert!((coeffs_asc[2] - 0.001).abs() < 1e-12);

        let res = luracs_numerics::calibration::calibrate_x_axis(
            &[100.0, 500.0],
            &[300.0, 1500.0],
            1,
            1024,
            None,
        )
        .unwrap();
        assert_eq!(res.coefficients.len(), 2);
        assert!((res.coefficients[0] - 3.0).abs() < 1e-9);
        assert!(res.coefficients[1].abs() < 1e-9);
    }

    #[test]
    fn test_calibration_window_kittest_workflow() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;
        use luracs_core::ForegroundInput;
        use luracs_core::theme::ColorScheme;
        use luracs_domain::{GenericInstrument, SpectrumData, UniqueInstrument};
        use ndarray::Array1;
        use std::path::Path;

        let dir = std::env::temp_dir().join("luracs_test_cal_win");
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
        sm.create_spectrum("CalSpec", 1024, None, false).unwrap();
        sm.set_foreground_spectrum(
            "CalSpec",
            ForegroundInput::Raw(SpectrumData {
                y_axis: Array1::zeros(1024),
                channels: 1024,
                total_counts: 0,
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

        let noop = || -> luracs_core::SaveFn { Box::new(|_| Err("noop".into())) };
        let mut io = IoManager::new(&dir, dir.clone(), false, noop(), noop(), noop(), noop());
        let mut u = UniqueInstrument::from_template("CalDet", &GenericInstrument::default());
        u.name = "CalDet".to_string();
        u.calibration_coefficients = Some(vec![2.0, 0.0]);
        io.unique_instrument_library
            .add_instrument(luracs_core::Instrument::Unique(u.clone()))
            .unwrap();
        sm.spectrum_registry
            .get_mut("CalSpec")
            .unwrap()
            .set_instrument(u);

        let mut win = CalibrationWindow::new(None);
        win.poly_degree = 1;

        let mut harness =
            Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
                .with_accessibility_check(false)
                .build_ui_state(
                    |ui,
                     (w, sm, io, closed): &mut (
                        CalibrationWindow,
                        SpectrumManager,
                        IoManager,
                        bool,
                    )| {
                        if !*closed && w.render_contents(ui, sm, io, true) {
                            *closed = true;
                        }
                        for ev in w.gui_actions.drain() {
                            if let luracs_egui_kit::GuiAction::Command(cmd) = ev {
                                sm.handle_command(&cmd, false);
                                io.handle_command(&cmd);
                            }
                        }
                    },
                    (win, sm, io, false),
                );

        // Initial render populates selected_spectrum
        harness.run();
        assert_eq!(harness.state().0.selected_spectrum, "CalSpec");

        // Error branches when empty
        harness.get_by_label("Calculate").click();
        harness.run();
        assert_eq!(harness.state().0.status_msg, "Select at least one peak.");

        harness.get_by_label("Assign to spectrum").click();
        harness.run();
        assert_eq!(
            harness.state().0.status_msg,
            "No calibration coefficients to assign."
        );

        // Get calibration from instrument
        harness
            .get_by_label("Get calibration from instrument")
            .click();
        harness.run();
        assert_eq!(
            harness.state().0.status_msg,
            "Loaded calibration from instrument."
        );

        // Add two calibration points and Calculate
        harness.get_by_label("Add New Point").click();
        harness.run();
        harness.get_by_label("Add New Point").click();
        harness.run();
        {
            let rows = &mut harness.state_mut().0.rows;
            rows[0].measured = 100.0;
            rows[0].reference = 300.0;
            rows[1].measured = 500.0;
            rows[1].reference = 1500.0;
        }
        harness.get_by_label("Calculate").click();
        harness.run();
        assert!(
            harness
                .state()
                .0
                .status_msg
                .starts_with("Calibrated degree-1 polynomial")
        );

        // Assign to spectrum & instrument
        harness.get_by_label("Assign to spectrum").click();
        harness.run();
        assert!(harness.state().1.spectrum_registry["CalSpec"].calibrated);

        harness.get_by_label("Assign to instrument").click();
        harness.run();
        assert!(
            harness
                .state()
                .0
                .status_msg
                .starts_with("Assigned calibration")
                || harness
                    .state()
                    .0
                    .status_msg
                    .starts_with("Instrument assign failed")
        );

        // Close
        harness.get_by_label("Close").click();
        harness.run();
        assert!(harness.state().3);

        // Add a real ROI, fit it onto CalSpec, reopen CalibrationWindow -> live sync adds it
        // while keeping the 2 manual rows
        let mut roi_mgr = luracs_core::RoiManager::new();
        {
            let sm = &mut harness.state_mut().1;
            let mut roi = luracs_core::NewRoi::new(40.0, 60.0);
            roi.alias = Some("CalPeak".into());
            let tag = roi_mgr.add_roi(roi);
            roi_mgr.on_roi_change(&mut sm.spectrum_registry, &tag, false, false);
        }
        harness.state_mut().3 = false;
        harness.run();
        assert_eq!(harness.state().0.rows.len(), 3);
        assert!(
            harness
                .state()
                .0
                .rows
                .iter()
                .any(|r| r.roi_name == "CalPeak")
        );

        // Adding another ROI while open live-updates on the next frame
        {
            let sm = &mut harness.state_mut().1;
            let mut roi = luracs_core::NewRoi::new(100.0, 120.0);
            roi.alias = Some("CalPeak2".into());
            let tag = roi_mgr.add_roi(roi);
            roi_mgr.on_roi_change(&mut sm.spectrum_registry, &tag, false, false);
        }
        harness.run();
        assert_eq!(harness.state().0.rows.len(), 4);
        assert!(
            harness
                .state()
                .0
                .rows
                .iter()
                .any(|r| r.roi_name == "CalPeak2")
        );

        drop(std::fs::remove_dir_all(&dir));
    }
}
