use std::path::Path;

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Stroke, Vec2};

use luracs_core::{AppCommand, Instrument, IoManager, SpectrogramManager};
use luracs_domain::{GenericInstrument, UniqueInstrument};
use luracs_io::XmlParser;
use luracs_numerics::calibration::physics_models::efficiency::lookup as lookup_efficiency;
use luracs_numerics::calibration::physics_models::resolution::lookup as lookup_resolution;

use super::{
    DataLibraryWindow, EditInstrumentState, EditRoiState, EditSpectrogramState, EditSpectrumState,
    PendingDelete,
};

impl DataLibraryWindow {
    pub(super) fn start_edit_spectrum(&mut self, io_manager: &IoManager, path: &Path) {
        let xml = io_manager
            .file_index
            .spectrum
            .get(path)
            .and_then(|f| f.as_xml());
        let header = xml.map(|x| x.get_header());
        let name = header
            .as_ref()
            .and_then(|h| {
                if h.name.is_empty() {
                    None
                } else {
                    Some(h.name.clone())
                }
            })
            .unwrap_or_else(|| {
                path.file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string()
            });
        let remark = header.and_then(|h| h.remark).unwrap_or_default();

        self.edit_spectrum = Some(EditSpectrumState {
            path: path.to_path_buf(),
            name,
            remark,
        });
    }
    pub(super) fn start_edit_spectrogram(
        &mut self,
        spectrogram_manager: &SpectrogramManager,
        path: &Path,
    ) {
        let stem = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();

        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if spectrogram_manager
            .spectrogram_registry
            .contains(name.as_ref())
        {
            self.status_message = Some((
                "A loaded spectrogram cannot be renamed. Please unload before renaming.".into(),
                true,
            ));
            return;
        }

        self.edit_spectrogram = Some(EditSpectrogramState {
            path: path.to_path_buf(),
            name: stem,
        });
    }
    pub(super) fn start_edit_roi(&mut self, path: &Path) {
        let stem = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();

        self.edit_roi = Some(EditRoiState {
            path: path.to_path_buf(),
            name: stem,
        });
    }
    pub(super) fn start_new_instrument(&mut self, is_unique: bool) {
        self.edit_instrument = Some(EditInstrumentState {
            is_new: true,
            is_unique,
            key: None,
            name: String::new(),
            model: String::new(),
            manufacturer: String::new(),
            remark: String::new(),
            selected_generic_template: None,
        });
    }
    pub(super) fn start_edit_instrument(
        &mut self,
        io_manager: &IoManager,
        is_unique: bool,
        key: &str,
    ) {
        if is_unique {
            if let Some(inst) = io_manager
                .unique_instrument_library
                .get(key)
                .and_then(|i| i.as_unique())
            {
                self.edit_instrument = Some(EditInstrumentState {
                    is_new: false,
                    is_unique: true,
                    key: Some(key.to_string()),
                    name: inst.name.clone(),
                    model: inst.generic.model.clone(),
                    manufacturer: inst.generic.manufacturer.clone(),
                    remark: inst.generic.remark.clone(),
                    selected_generic_template: None,
                });
            }
        } else if let Some(inst) = io_manager
            .generic_instrument_library
            .get(key)
            .and_then(|i| i.as_generic())
        {
            self.edit_instrument = Some(EditInstrumentState {
                is_new: false,
                is_unique: false,
                key: Some(key.to_string()),
                name: String::new(),
                model: inst.model.clone(),
                manufacturer: inst.manufacturer.clone(),
                remark: inst.remark.clone(),
                selected_generic_template: None,
            });
        }
    }
    pub(super) fn render_modals(
        &mut self,
        ctx: &egui::Context,
        io_manager: &IoManager,
        spectrogram_manager: &SpectrogramManager,
    ) {
        self.render_confirm_delete_modal(ctx, spectrogram_manager);
        self.render_edit_spectrum_modal(ctx);
        self.render_edit_spectrogram_modal(ctx);
        self.render_edit_roi_modal(ctx);
        self.render_edit_instrument_modal(ctx, io_manager);
    }
    pub(super) fn render_confirm_delete_modal(
        &mut self,
        ctx: &egui::Context,
        spectrogram_manager: &SpectrogramManager,
    ) {
        let Some(pending) = self.pending_delete.clone() else {
            return;
        };
        let count = match &pending {
            PendingDelete::Paths { paths, .. } => paths.len(),
            PendingDelete::Instruments { keys, .. } => keys.len(),
        };

        let mut choice = None;
        egui::Window::new("Confirm Deletion")
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label(format!("Do you want to delete {count} selected item(s)?"));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Yes").clicked() {
                        choice = Some(true);
                    }
                    if ui.button("No").clicked() {
                        choice = Some(false);
                    }
                });
            });

        if let Some(confirm) = choice {
            if confirm {
                self.perform_delete(spectrogram_manager, pending);
            }
            self.pending_delete = None;
        }
    }
    pub(super) fn render_edit_spectrum_modal(&mut self, ctx: &egui::Context) {
        let Some(mut state) = self.edit_spectrum.clone() else {
            return;
        };
        let mut close_dialog = false;
        egui::Window::new("Edit Spectrum")
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                egui::Grid::new("edit_spectrum_grid")
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label("Name:");
                        ui.text_edit_singleline(&mut state.name);
                        ui.end_row();

                        ui.label("Remark:");
                        ui.text_edit_multiline(&mut state.remark);
                        ui.end_row();
                    });

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Save").clicked() {
                        if !state.name.trim().is_empty()
                            && let Ok(parser) = XmlParser::open(&state.path, false)
                            && let Some(mut spec) = parser.get_spectrum()
                        {
                            spec.name.clone_from(&state.name);
                            spec.remark.clone_from(&state.remark);
                            self.gui_actions
                                .push_cmd(AppCommand::UpdateLibrarySpectrum {
                                    old_path: state.path.clone(),
                                    spectrum: Box::new(spec),
                                });
                            self.needs_refresh = true;
                            self.status_message = Some(("Spectrum updated".into(), false));
                        }
                        close_dialog = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close_dialog = true;
                    }
                });
            });

        self.edit_spectrum = if close_dialog { None } else { Some(state) };
    }
    pub(super) fn render_edit_spectrogram_modal(&mut self, ctx: &egui::Context) {
        let Some(mut state) = self.edit_spectrogram.clone() else {
            return;
        };
        let mut close_dialog = false;
        egui::Window::new("Edit Spectrogram")
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                egui::Grid::new("edit_spectrogram_grid")
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label("Name:");
                        ui.text_edit_singleline(&mut state.name);
                        ui.end_row();
                    });

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Save").clicked() {
                        let new_name = state.name.trim();
                        if !new_name.is_empty() {
                            let new_path = state.path.with_file_name(format!("{new_name}.db"));
                            self.gui_actions
                                .push_cmd(AppCommand::RenameLibrarySpectrogram {
                                    old_path: state.path.clone(),
                                    new_path,
                                });
                            self.needs_refresh = true;
                            self.status_message = Some(("Spectrogram renamed".into(), false));
                        }
                        close_dialog = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close_dialog = true;
                    }
                });
            });

        self.edit_spectrogram = if close_dialog { None } else { Some(state) };
    }
    pub(super) fn render_edit_roi_modal(&mut self, ctx: &egui::Context) {
        let Some(mut state) = self.edit_roi.clone() else {
            return;
        };
        let mut close_dialog = false;
        egui::Window::new("Edit ROI File")
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                egui::Grid::new("edit_roi_grid")
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label("Name:");
                        ui.text_edit_singleline(&mut state.name);
                        ui.end_row();
                    });

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Save").clicked() {
                        let new_name = state.name.trim();
                        if !new_name.is_empty()
                            && let Ok(parser) = XmlParser::open(&state.path, false)
                        {
                            let rois = parser.get_rois().to_vec();
                            self.gui_actions.push_cmd(AppCommand::UpdateLibraryRois {
                                old_path: state.path.clone(),
                                name: new_name.to_string(),
                                rois,
                            });
                            self.needs_refresh = true;
                            self.status_message = Some(("ROI file updated".into(), false));
                        }
                        close_dialog = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close_dialog = true;
                    }
                });
            });

        self.edit_roi = if close_dialog { None } else { Some(state) };
    }
    pub(super) fn render_edit_instrument_modal(
        &mut self,
        ctx: &egui::Context,
        io_manager: &IoManager,
    ) {
        let Some(mut state) = self.edit_instrument.clone() else {
            return;
        };
        let mut close_dialog = false;
        let title = match (state.is_new, state.is_unique) {
            (true, true) => "New Unique Instrument",
            (true, false) => "New Generic Instrument",
            (false, true) => "Edit Unique Instrument",
            (false, false) => "Edit Generic Instrument",
        };

        egui::Window::new(title)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                egui::Grid::new("edit_instrument_grid")
                    .num_columns(2)
                    .show(ui, |ui| {
                        if state.is_unique {
                            ui.label("Generic Template:");
                            let current_template = state
                                .selected_generic_template
                                .clone()
                                .unwrap_or_else(|| "None".into());
                            egui::ComboBox::from_id_salt("inst_template_combo")
                                .selected_text(&current_template)
                                .width(200.0)
                                .show_ui(ui, |ui| {
                                    if ui
                                        .selectable_label(
                                            state.selected_generic_template.is_none(),
                                            "None",
                                        )
                                        .clicked()
                                    {
                                        state.selected_generic_template = None;
                                    }
                                    for (key, inst) in io_manager.generic_instrument_library.iter()
                                    {
                                        let selected =
                                            state.selected_generic_template.as_deref() == Some(key);
                                        if ui
                                            .selectable_label(selected, inst.name_or_model())
                                            .clicked()
                                        {
                                            state.selected_generic_template = Some(key.clone());
                                            if let Some(g) = inst.as_generic() {
                                                state.model.clone_from(&g.model);
                                                state.manufacturer.clone_from(&g.manufacturer);
                                            }
                                        }
                                    }
                                });
                            ui.end_row();

                            ui.label("Name:");
                            ui.text_edit_singleline(&mut state.name);
                            ui.end_row();
                        }

                        ui.label("Model:");
                        ui.text_edit_singleline(&mut state.model);
                        ui.end_row();

                        ui.label("Manufacturer:");
                        ui.text_edit_singleline(&mut state.manufacturer);
                        ui.end_row();

                        ui.label("Remark:");
                        ui.text_edit_multiline(&mut state.remark);
                        ui.end_row();
                    });

                let preview_generic: Option<&GenericInstrument> = if state.is_unique {
                    state
                        .key
                        .as_deref()
                        .and_then(|k| io_manager.unique_instrument_library.get(k))
                        .and_then(|i| i.as_unique())
                        .map(|u| &u.generic)
                        .or_else(|| {
                            state
                                .selected_generic_template
                                .as_deref()
                                .and_then(|k| io_manager.generic_instrument_library.get(k))
                                .and_then(|i| i.as_generic())
                        })
                } else {
                    state
                        .key
                        .as_deref()
                        .and_then(|k| io_manager.generic_instrument_library.get(k))
                        .and_then(|i| i.as_generic())
                };
                if let Some(generic) = preview_generic {
                    render_instrument_calibration_plots(ui, generic);
                }

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Save").clicked() {
                        self.save_edited_instrument(io_manager, &state);
                        close_dialog = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close_dialog = true;
                    }
                });
            });

        self.edit_instrument = if close_dialog { None } else { Some(state) };
    }
    pub(super) fn save_edited_instrument(
        &mut self,
        io_manager: &IoManager,
        state: &EditInstrumentState,
    ) {
        if state.is_unique {
            if state.name.trim().is_empty() {
                return;
            }
            let base_generic = state
                .selected_generic_template
                .as_ref()
                .and_then(|k| io_manager.generic_instrument_library.get(k))
                .and_then(|i| i.as_generic().cloned())
                .unwrap_or_default();

            let mut u = UniqueInstrument::from_template(state.name.trim(), &base_generic);
            u.generic.model.clone_from(&state.model);
            u.generic.manufacturer.clone_from(&state.manufacturer);
            u.generic.remark.clone_from(&state.remark);

            self.gui_actions
                .push_cmd(AppCommand::SaveLibraryInstrument {
                    old_key: state.key.clone(),
                    instrument: Box::new(Instrument::Unique(u)),
                });
            self.needs_refresh = true;
            self.status_message = Some(("Unique instrument saved".into(), false));
        } else if !state.model.trim().is_empty() {
            let mut g = GenericInstrument {
                model: state.model.clone(),
                manufacturer: state.manufacturer.clone(),
                remark: state.remark.clone(),
                ..Default::default()
            };
            if let Some(old_key) = &state.key
                && let Some(orig) = io_manager
                    .generic_instrument_library
                    .get(old_key)
                    .and_then(|i| i.as_generic())
            {
                g = orig.clone();
                g.model.clone_from(&state.model);
                g.manufacturer.clone_from(&state.manufacturer);
                g.remark.clone_from(&state.remark);
            }
            self.gui_actions
                .push_cmd(AppCommand::SaveLibraryInstrument {
                    old_key: state.key.clone(),
                    instrument: Box::new(Instrument::Generic(g)),
                });
            self.needs_refresh = true;
            self.status_message = Some(("Generic instrument saved".into(), false));
        }
    }
}

fn render_instrument_calibration_plots(ui: &mut egui::Ui, generic: &GenericInstrument) {
    let res_plot = build_resolution_plot_data(generic);
    let eff_plot = build_efficiency_plot_data(generic);
    if res_plot.is_none() && eff_plot.is_none() {
        return;
    }

    ui.add_space(6.0);
    ui.separator();
    ui.strong("Saved Calibration Curves");
    ui.add_space(4.0);

    ui.horizontal(|ui| {
        if let Some(data) = &res_plot {
            paint_mini_curve_plot(ui, "Energy Resolution", "E [keV]", "FWHM [keV]", data);
        }
        if let Some(data) = &eff_plot {
            paint_mini_curve_plot(ui, "Intrinsic Efficiency", "E [keV]", "Eff.", data);
        }
    });
}

struct MiniPlotData {
    curve: Vec<(f64, f64)>,
    points: Vec<(f64, f64)>,
}

fn build_resolution_plot_data(generic: &GenericInstrument) -> Option<MiniPlotData> {
    let sig = generic.resolution_fn?;
    let params = generic.resolution_params.as_deref()?;
    let eval_fn = lookup_resolution(sig);

    let points: Vec<(f64, f64)> = generic
        .resolution_e_points
        .as_deref()
        .zip(generic.resolution_fwhm_points.as_deref())
        .map_or_else(Vec::new, |(es, fwhms)| {
            es.iter()
                .zip(fwhms.iter())
                .filter_map(|(&e, q)| {
                    let y = q.value.mean();
                    (e.is_finite() && e > 0.0 && y.is_finite() && y >= 0.0).then_some((e, y))
                })
                .collect()
        });

    let max_e = points
        .iter()
        .map(|(e, _)| *e)
        .fold(1500.0_f64, f64::max)
        + 150.0;
    let n = 120usize;
    let curve: Vec<(f64, f64)> = (0..n)
        .filter_map(|i| {
            let e = 25.0 + (i as f64) * (max_e - 25.0) / ((n - 1) as f64);
            let r = eval_fn(e, params).ok()?;
            let fwhm = r * e;
            (fwhm.is_finite() && fwhm >= 0.0).then_some((e, fwhm))
        })
        .collect();

    (!curve.is_empty() || !points.is_empty()).then_some(MiniPlotData { curve, points })
}

fn build_efficiency_plot_data(generic: &GenericInstrument) -> Option<MiniPlotData> {
    let sig = generic.int_efficiency_fn?;
    let param_means: Vec<f64> = generic
        .int_efficiency_params
        .as_deref()?
        .iter()
        .map(|q| q.value.mean())
        .collect();
    let eval_fn = lookup_efficiency(sig);

    let points: Vec<(f64, f64)> = generic
        .int_efficiency_e_points
        .as_deref()
        .zip(generic.int_efficiency_eff_points.as_deref())
        .map_or_else(Vec::new, |(es, effs)| {
            es.iter()
                .zip(effs.iter())
                .filter_map(|(&e, q)| {
                    let y = q.value.mean();
                    (e.is_finite() && e > 0.0 && y.is_finite() && y >= 0.0).then_some((e, y))
                })
                .collect()
        });

    let max_e = points
        .iter()
        .map(|(e, _)| *e)
        .fold(1500.0_f64, f64::max)
        + 150.0;
    let n = 120usize;
    let curve: Vec<(f64, f64)> = (0..n)
        .filter_map(|i| {
            let e = 25.0 + (i as f64) * (max_e - 25.0) / ((n - 1) as f64);
            let eff = eval_fn(e, &param_means).ok()?;
            (eff.is_finite() && eff >= 0.0).then_some((e, eff))
        })
        .collect();

    (!curve.is_empty() || !points.is_empty()).then_some(MiniPlotData { curve, points })
}

fn paint_mini_curve_plot(
    ui: &mut egui::Ui,
    title: &str,
    x_label: &str,
    y_label: &str,
    data: &MiniPlotData,
) {
    ui.vertical(|ui| {
        ui.label(egui::RichText::new(title).small().strong());
        let size = Vec2::new(220.0, 125.0);
        let (outer, _resp) = ui.allocate_exact_size(size, egui::Sense::hover());
        let painter = ui.painter_at(outer);

        let bg = ui.visuals().extreme_bg_color;
        let border = ui.visuals().widgets.noninteractive.bg_stroke;
        painter.rect(outer, 4.0, bg, border, egui::StrokeKind::Inside);

        let pad_left = 40.0;
        let pad_bottom = 18.0;
        let pad_top = 8.0;
        let pad_right = 8.0;
        let plot = Rect::from_min_max(
            Pos2::new(outer.left() + pad_left, outer.top() + pad_top),
            Pos2::new(outer.right() - pad_right, outer.bottom() - pad_bottom),
        );
        if plot.width() <= 4.0 || plot.height() <= 4.0 {
            return;
        }

        let mut x_min = f64::INFINITY;
        let mut x_max = f64::NEG_INFINITY;
        let mut y_min = 0.0_f64;
        let mut y_max = f64::NEG_INFINITY;
        for &(x, y) in data.curve.iter().chain(data.points.iter()) {
            x_min = x_min.min(x);
            x_max = x_max.max(x);
            y_min = y_min.min(y);
            y_max = y_max.max(y);
        }
        if !x_min.is_finite() || !x_max.is_finite() || !y_max.is_finite() {
            return;
        }
        let x_span = (x_max - x_min).max(1e-9);
        let y_hi = if y_max > y_min {
            y_max * 1.08
        } else {
            y_min + 1.0
        };
        let y_span = (y_hi - y_min).max(1e-9);

        let to_px = |x: f64, y: f64| -> Pos2 {
            let nx = ((x - x_min) / x_span).clamp(0.0, 1.0) as f32;
            let ny = ((y - y_min) / y_span).clamp(0.0, 1.0) as f32;
            Pos2::new(
                nx.mul_add(plot.width(), plot.left()),
                ny.mul_add(-plot.height(), plot.bottom()),
            )
        };

        // Subtle axes
        let axis_color = ui.visuals().weak_text_color().gamma_multiply(0.45);
        painter.line_segment(
            [plot.left_bottom(), plot.right_bottom()],
            Stroke::new(1.0, axis_color),
        );
        painter.line_segment(
            [plot.left_bottom(), plot.left_top()],
            Stroke::new(1.0, axis_color),
        );

        // Curve
        if data.curve.len() >= 2 {
            let pts: Vec<Pos2> = data.curve.iter().map(|&(x, y)| to_px(x, y)).collect();
            painter.add(egui::Shape::line(
                pts,
                Stroke::new(1.5, Color32::from_rgb(255, 200, 60)),
            ));
        }

        // Measured points
        for &(x, y) in &data.points {
            painter.circle_filled(to_px(x, y), 2.5, Color32::from_rgb(80, 200, 255));
        }

        // Compact axis labels
        let font = FontId::proportional(9.5);
        let label_color = ui.visuals().weak_text_color();
        painter.text(
            Pos2::new(plot.left() - 3.0, plot.top()),
            Align2::RIGHT_TOP,
            format_compact_axis(y_hi),
            font.clone(),
            label_color,
        );
        painter.text(
            Pos2::new(plot.left() - 3.0, plot.bottom()),
            Align2::RIGHT_BOTTOM,
            format_compact_axis(y_min),
            font.clone(),
            label_color,
        );
        painter.text(
            Pos2::new(plot.center().x, outer.bottom() - 2.0),
            Align2::CENTER_BOTTOM,
            format!("{x_label} ({x_min:.0}-{x_max:.0})"),
            font.clone(),
            label_color,
        );
        painter.text(
            Pos2::new(outer.left() + 3.0, plot.center().y),
            Align2::LEFT_CENTER,
            y_label,
            font,
            label_color.gamma_multiply(0.8),
        );
    });
}

fn format_compact_axis(v: f64) -> String {
    let av = v.abs();
    if av == 0.0 {
        "0".to_string()
    } else if av < 1e-2 || av >= 1e4 {
        format!("{v:.1e}")
    } else if av < 1.0 {
        format!("{v:.3}")
    } else {
        format!("{v:.1}")
    }
}
