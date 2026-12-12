use std::path::PathBuf;

use eframe::egui;

use luracs_core::FileIndex;

use crate::gui::widgets::table_sort::{cmp_bool, cmp_opt_f64, cmp_opt_i64, cmp_str_ci};

use super::{
    DataLibraryWindow, GenericInstrCol, RoiLibCol, SpectrogramLibCol, SpectrumLibCol,
    UniqueInstrCol, format_duration,
};

impl DataLibraryWindow {
    pub(super) fn render_spectrum_tab(
        &mut self,
        file_index: &FileIndex,
        ui: &mut egui::Ui,
    ) -> Option<PathBuf> {
        struct Row {
            path: PathBuf,
            name: String,
            date_ts: Option<i64>,
            date_label: String,
            live_time_s: Option<f64>,
            live_time_label: String,
            has_bg: bool,
            rois_count: usize,
            instr: String,
        }

        let registry = &file_index.spectrum;
        let mut rows: Vec<Row> = registry
            .paths()
            .map(|path| {
                let item = registry.get(path);
                let xml = item.and_then(|f| f.as_xml());
                let header = xml.map(|x| x.get_header());
                let fg = xml.and_then(|x| x.get_foreground_spectrum());
                let bg = xml.and_then(|x| x.get_background_spectrum());
                let rois_count = xml.map_or(0, |x| x.get_rois().len());

                let stem = path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                let name = header
                    .as_ref()
                    .and_then(|h| (!h.name.is_empty()).then(|| h.name.clone()))
                    .unwrap_or(stem);

                let start_date = fg.as_ref().and_then(|f| f.start_date.as_ref());
                let date_ts = start_date.map(|d| d.timestamp().as_second());
                let date_label = start_date.map_or_else(
                    || "—".into(),
                    luracs_domain::datetime::to_local_string,
                );
                let live_time_s = fg.as_ref().map(|f| f.live_time);
                let live_time_label = live_time_s.map_or_else(|| "—".into(), format_duration);
                let instr = header
                    .as_ref()
                    .and_then(|h| h.instrument_model.as_ref().or(h.instrument_id.as_ref()))
                    .map_or_else(|| "None".to_string(), Clone::clone);

                Row {
                    path: path.clone(),
                    name,
                    date_ts,
                    date_label,
                    live_time_s,
                    live_time_label,
                    has_bg: bg.is_some(),
                    rois_count,
                    instr,
                }
            })
            .collect();

        let sort = self.spectrum_sort;
        rows.sort_by(|a, b| {
            let ord = match sort.column {
                SpectrumLibCol::Name => cmp_str_ci(&a.name, &b.name, sort.dir),
                SpectrumLibCol::Date => cmp_opt_i64(a.date_ts, b.date_ts, sort.dir),
                SpectrumLibCol::LiveTime => cmp_opt_f64(a.live_time_s, b.live_time_s, sort.dir),
                SpectrumLibCol::Background => cmp_bool(a.has_bg, b.has_bg, sort.dir),
                SpectrumLibCol::Rois => sort.dir.apply(a.rois_count.cmp(&b.rois_count)),
                SpectrumLibCol::Instrument => cmp_str_ci(&a.instr, &b.instr, sort.dir),
            };
            ord.then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.path.cmp(&b.path))
        });

        let all_selected = !rows.is_empty()
            && rows
                .iter()
                .all(|r| self.selected_spectrums.contains(&r.path));
        let mut toggle_all = all_selected;

        let mut double_clicked_path = None;

        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Grid::new("spectrum_lib_grid")
                    .striped(true)
                    .min_col_width(60.0)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        // Header
                        if ui.checkbox(&mut toggle_all, "").clicked() {
                            if all_selected {
                                self.selected_spectrums.clear();
                            } else {
                                self.selected_spectrums
                                    .extend(rows.iter().map(|r| r.path.clone()));
                            }
                        }
                        self.spectrum_sort.header(ui, SpectrumLibCol::Name, "Name");
                        self.spectrum_sort.header(ui, SpectrumLibCol::Date, "Date");
                        self.spectrum_sort
                            .header(ui, SpectrumLibCol::LiveTime, "Live Time");
                        self.spectrum_sort
                            .header(ui, SpectrumLibCol::Background, "Background");
                        self.spectrum_sort.header(ui, SpectrumLibCol::Rois, "ROIs");
                        self.spectrum_sort
                            .header(ui, SpectrumLibCol::Instrument, "Instrument");
                        ui.end_row();

                        // Rows
                        for row in &rows {
                            let is_sel = self.selected_spectrums.contains(&row.path);
                            let mut row_sel = is_sel;
                            if ui.checkbox(&mut row_sel, "").clicked() {
                                if row_sel {
                                    self.selected_spectrums.insert(row.path.clone());
                                } else {
                                    self.selected_spectrums.remove(&row.path);
                                }
                            }

                            let label_resp = ui.selectable_label(is_sel, &row.name);
                            if label_resp.double_clicked() {
                                double_clicked_path = Some(row.path.clone());
                            } else if label_resp.clicked() {
                                if is_sel {
                                    self.selected_spectrums.remove(&row.path);
                                } else {
                                    self.selected_spectrums.insert(row.path.clone());
                                }
                            }

                            ui.label(&row.date_label);
                            ui.label(&row.live_time_label);
                            ui.label(if row.has_bg { "Yes" } else { "No" });
                            ui.label(row.rois_count.to_string());
                            ui.label(&row.instr);
                            ui.end_row();
                        }
                    });
            });

        double_clicked_path
    }

    pub(super) fn render_spectrogram_tab(
        &mut self,
        file_index: &FileIndex,
        ui: &mut egui::Ui,
    ) -> Option<PathBuf> {
        struct Row {
            path: PathBuf,
            name: String,
            start_ts: Option<i64>,
            start_label: String,
            end_ts: Option<i64>,
            end_label: String,
            duration_s: Option<f64>,
            duration_label: String,
            instr: String,
        }

        let registry = &file_index.spectrogram;
        let mut rows: Vec<Row> = registry
            .paths()
            .map(|path| {
                let item = registry.get(path);
                let db = item.and_then(|f| f.as_db());
                let header = db.and_then(|p| p.get_header().ok());
                let summary = db.and_then(|p| p.get_summary().ok());

                let name = path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();

                let start_ts = header.as_ref().map(|h| h.created.timestamp().as_second());
                let start_label = header.as_ref().map_or_else(
                    || "—".into(),
                    |h| luracs_domain::datetime::to_local_string(&h.created),
                );
                let end_ts = summary
                    .as_ref()
                    .map(|s| s.last_update.timestamp().as_second());
                let end_label = summary.as_ref().map_or_else(
                    || "—".into(),
                    |s| luracs_domain::datetime::to_local_string(&s.last_update),
                );
                let duration_s = summary.as_ref().map(|s| s.total_duration);
                let duration_label = duration_s.map_or_else(|| "—".into(), format_duration);
                let instr = header
                    .as_ref()
                    .map_or_else(|| "—".into(), |h| h.device_id.clone());

                Row {
                    path: path.clone(),
                    name,
                    start_ts,
                    start_label,
                    end_ts,
                    end_label,
                    duration_s,
                    duration_label,
                    instr,
                }
            })
            .collect();

        let sort = self.spectrogram_sort;
        rows.sort_by(|a, b| {
            let ord = match sort.column {
                SpectrogramLibCol::Name => cmp_str_ci(&a.name, &b.name, sort.dir),
                SpectrogramLibCol::StartDate => cmp_opt_i64(a.start_ts, b.start_ts, sort.dir),
                SpectrogramLibCol::EndDate => cmp_opt_i64(a.end_ts, b.end_ts, sort.dir),
                SpectrogramLibCol::Duration => cmp_opt_f64(a.duration_s, b.duration_s, sort.dir),
                SpectrogramLibCol::Instrument => cmp_str_ci(&a.instr, &b.instr, sort.dir),
            };
            ord.then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.path.cmp(&b.path))
        });

        let all_selected = !rows.is_empty()
            && rows
                .iter()
                .all(|r| self.selected_spectrograms.contains(&r.path));
        let mut toggle_all = all_selected;

        let mut double_clicked_path = None;

        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Grid::new("spectrogram_lib_grid")
                    .striped(true)
                    .min_col_width(60.0)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        // Header
                        if ui.checkbox(&mut toggle_all, "").clicked() {
                            if all_selected {
                                self.selected_spectrograms.clear();
                            } else {
                                self.selected_spectrograms
                                    .extend(rows.iter().map(|r| r.path.clone()));
                            }
                        }
                        self.spectrogram_sort
                            .header(ui, SpectrogramLibCol::Name, "Name");
                        self.spectrogram_sort
                            .header(ui, SpectrogramLibCol::StartDate, "Start Date");
                        self.spectrogram_sort
                            .header(ui, SpectrogramLibCol::EndDate, "End Date");
                        self.spectrogram_sort
                            .header(ui, SpectrogramLibCol::Duration, "Duration");
                        self.spectrogram_sort
                            .header(ui, SpectrogramLibCol::Instrument, "Instrument");
                        ui.end_row();

                        // Rows
                        for row in &rows {
                            let is_sel = self.selected_spectrograms.contains(&row.path);
                            let mut row_sel = is_sel;
                            if ui.checkbox(&mut row_sel, "").clicked() {
                                if row_sel {
                                    self.selected_spectrograms.insert(row.path.clone());
                                } else {
                                    self.selected_spectrograms.remove(&row.path);
                                }
                            }

                            let label_resp = ui.selectable_label(is_sel, &row.name);
                            if label_resp.double_clicked() {
                                double_clicked_path = Some(row.path.clone());
                            } else if label_resp.clicked() {
                                if is_sel {
                                    self.selected_spectrograms.remove(&row.path);
                                } else {
                                    self.selected_spectrograms.insert(row.path.clone());
                                }
                            }

                            ui.label(&row.start_label);
                            ui.label(&row.end_label);
                            ui.label(&row.duration_label);
                            ui.label(&row.instr);
                            ui.end_row();
                        }
                    });
            });

        double_clicked_path
    }

    pub(super) fn render_roi_tab(
        &mut self,
        file_index: &FileIndex,
        ui: &mut egui::Ui,
    ) -> Option<PathBuf> {
        struct Row {
            path: PathBuf,
            name: String,
            rois_count: usize,
            regions: String,
        }

        let registry = &file_index.roi;
        let mut rows: Vec<Row> = registry
            .paths()
            .map(|path| {
                let item = registry.get(path);
                let xml = item.and_then(|f| f.as_xml());
                let name = path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                let rois = xml.map_or(&[][..], |x| x.get_rois());
                let rois_count = rois.len();
                let regions = rois
                    .iter()
                    .map(|r| format!("[{:.0}, {:.0}]", r.roi_bound.0, r.roi_bound.1))
                    .collect::<Vec<_>>()
                    .join(", ");
                Row {
                    path: path.clone(),
                    name,
                    rois_count,
                    regions,
                }
            })
            .collect();

        let sort = self.roi_sort;
        rows.sort_by(|a, b| {
            let ord = match sort.column {
                RoiLibCol::Name => cmp_str_ci(&a.name, &b.name, sort.dir),
                RoiLibCol::Rois => sort.dir.apply(a.rois_count.cmp(&b.rois_count)),
                RoiLibCol::Regions => cmp_str_ci(&a.regions, &b.regions, sort.dir),
            };
            ord.then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.path.cmp(&b.path))
        });

        let all_selected =
            !rows.is_empty() && rows.iter().all(|r| self.selected_rois.contains(&r.path));
        let mut toggle_all = all_selected;

        let mut double_clicked_path = None;

        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Grid::new("roi_lib_grid")
                    .striped(true)
                    .min_col_width(60.0)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        // Header
                        if ui.checkbox(&mut toggle_all, "").clicked() {
                            if all_selected {
                                self.selected_rois.clear();
                            } else {
                                self.selected_rois
                                    .extend(rows.iter().map(|r| r.path.clone()));
                            }
                        }
                        self.roi_sort.header(ui, RoiLibCol::Name, "Name");
                        self.roi_sort.header(ui, RoiLibCol::Rois, "ROIs");
                        self.roi_sort.header(ui, RoiLibCol::Regions, "Regions");
                        ui.end_row();

                        // Rows
                        for row in &rows {
                            let is_sel = self.selected_rois.contains(&row.path);
                            let mut row_sel = is_sel;
                            if ui.checkbox(&mut row_sel, "").clicked() {
                                if row_sel {
                                    self.selected_rois.insert(row.path.clone());
                                } else {
                                    self.selected_rois.remove(&row.path);
                                }
                            }

                            let label_resp = ui.selectable_label(is_sel, &row.name);
                            if label_resp.double_clicked() {
                                double_clicked_path = Some(row.path.clone());
                            } else if label_resp.clicked() {
                                if is_sel {
                                    self.selected_rois.remove(&row.path);
                                } else {
                                    self.selected_rois.insert(row.path.clone());
                                }
                            }

                            ui.label(row.rois_count.to_string());
                            ui.label(&row.regions);
                            ui.end_row();
                        }
                    });
            });

        double_clicked_path
    }

    pub(super) fn render_unique_instruments_tab(
        &mut self,
        io_manager: &luracs_core::IoManager,
        ui: &mut egui::Ui,
    ) {
        let mut items: Vec<(&String, &luracs_domain::UniqueInstrument)> = io_manager
            .unique_instrument_library
            .iter()
            .filter_map(|(k, v)| v.as_unique().map(|u| (k, u)))
            .collect();

        let sort = self.unique_instr_sort;
        items.sort_by(|(ka, a), (kb, b)| {
            let ord = match sort.column {
                UniqueInstrCol::Name => cmp_str_ci(&a.name, &b.name, sort.dir),
                UniqueInstrCol::Model => cmp_str_ci(&a.generic.model, &b.generic.model, sort.dir),
                UniqueInstrCol::Calibration => cmp_bool(
                    a.calibration_coefficients.is_some(),
                    b.calibration_coefficients.is_some(),
                    sort.dir,
                ),
                UniqueInstrCol::Resolution => cmp_bool(
                    a.generic.resolution_fn.is_some(),
                    b.generic.resolution_fn.is_some(),
                    sort.dir,
                ),
                UniqueInstrCol::Efficiency => cmp_bool(
                    a.generic.int_efficiency_fn.is_some(),
                    b.generic.int_efficiency_fn.is_some(),
                    sort.dir,
                ),
            };
            ord.then_with(|| ka.cmp(kb))
        });

        let all_selected = !items.is_empty()
            && items
                .iter()
                .all(|(k, _)| self.selected_unique_instruments.contains(*k));
        let mut toggle_all = all_selected;

        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Grid::new("unique_instruments_grid")
                    .striped(true)
                    .min_col_width(60.0)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        // Header
                        if ui.checkbox(&mut toggle_all, "").clicked() {
                            if all_selected {
                                self.selected_unique_instruments.clear();
                            } else {
                                self.selected_unique_instruments
                                    .extend(items.iter().map(|(k, _)| (*k).clone()));
                            }
                        }
                        self.unique_instr_sort
                            .header(ui, UniqueInstrCol::Name, "Name");
                        self.unique_instr_sort
                            .header(ui, UniqueInstrCol::Model, "Model");
                        self.unique_instr_sort
                            .header(ui, UniqueInstrCol::Calibration, "Calibration");
                        self.unique_instr_sort
                            .header(ui, UniqueInstrCol::Resolution, "Resolution");
                        self.unique_instr_sort
                            .header(ui, UniqueInstrCol::Efficiency, "Efficiency");
                        ui.end_row();

                        // Rows
                        for &(key, u) in &items {
                            let is_sel = self.selected_unique_instruments.contains(key);
                            let mut row_sel = is_sel;
                            if ui.checkbox(&mut row_sel, "").clicked() {
                                if row_sel {
                                    self.selected_unique_instruments.insert(key.clone());
                                } else {
                                    self.selected_unique_instruments.remove(key);
                                }
                            }

                            let label_resp = ui.selectable_label(is_sel, &u.name);
                            if label_resp.clicked() {
                                if is_sel {
                                    self.selected_unique_instruments.remove(key);
                                } else {
                                    self.selected_unique_instruments.insert(key.clone());
                                }
                            }

                            ui.label(&u.generic.model);
                            ui.label(if u.calibration_coefficients.is_some() {
                                "Yes"
                            } else {
                                "No"
                            });
                            ui.label(if u.generic.resolution_fn.is_some() {
                                "Yes"
                            } else {
                                "No"
                            });
                            ui.label(if u.generic.int_efficiency_fn.is_some() {
                                "Yes"
                            } else {
                                "No"
                            });
                            ui.end_row();
                        }
                    });
            });
    }

    pub(super) fn render_generic_instruments_tab(
        &mut self,
        io_manager: &luracs_core::IoManager,
        ui: &mut egui::Ui,
    ) {
        let mut items: Vec<(&String, &luracs_domain::GenericInstrument)> = io_manager
            .generic_instrument_library
            .iter()
            .filter_map(|(k, v)| v.as_generic().map(|g| (k, g)))
            .collect();

        let sort = self.generic_instr_sort;
        items.sort_by(|(ka, a), (kb, b)| {
            let ord = match sort.column {
                GenericInstrCol::Model => cmp_str_ci(&a.model, &b.model, sort.dir),
                GenericInstrCol::Resolution => cmp_bool(
                    a.resolution_fn.is_some(),
                    b.resolution_fn.is_some(),
                    sort.dir,
                ),
                GenericInstrCol::Efficiency => cmp_bool(
                    a.int_efficiency_fn.is_some(),
                    b.int_efficiency_fn.is_some(),
                    sort.dir,
                ),
            };
            ord.then_with(|| ka.cmp(kb))
        });

        let all_selected = !items.is_empty()
            && items
                .iter()
                .all(|(k, _)| self.selected_generic_instruments.contains(*k));
        let mut toggle_all = all_selected;

        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Grid::new("generic_instruments_grid")
                    .striped(true)
                    .min_col_width(60.0)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        // Header
                        if ui.checkbox(&mut toggle_all, "").clicked() {
                            if all_selected {
                                self.selected_generic_instruments.clear();
                            } else {
                                self.selected_generic_instruments
                                    .extend(items.iter().map(|(k, _)| (*k).clone()));
                            }
                        }
                        self.generic_instr_sort
                            .header(ui, GenericInstrCol::Model, "Model");
                        self.generic_instr_sort
                            .header(ui, GenericInstrCol::Resolution, "Resolution");
                        self.generic_instr_sort
                            .header(ui, GenericInstrCol::Efficiency, "Efficiency");
                        ui.end_row();

                        // Rows
                        for &(key, g) in &items {
                            let is_sel = self.selected_generic_instruments.contains(key);
                            let mut row_sel = is_sel;
                            if ui.checkbox(&mut row_sel, "").clicked() {
                                if row_sel {
                                    self.selected_generic_instruments.insert(key.clone());
                                } else {
                                    self.selected_generic_instruments.remove(key);
                                }
                            }

                            let label_resp = ui.selectable_label(is_sel, &g.model);
                            if label_resp.clicked() {
                                if is_sel {
                                    self.selected_generic_instruments.remove(key);
                                } else {
                                    self.selected_generic_instruments.insert(key.clone());
                                }
                            }

                            ui.label(if g.resolution_fn.is_some() {
                                "Yes"
                            } else {
                                "No"
                            });
                            ui.label(if g.int_efficiency_fn.is_some() {
                                "Yes"
                            } else {
                                "No"
                            });
                            ui.end_row();
                        }
                    });
            });
    }
}
