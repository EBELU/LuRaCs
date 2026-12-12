use std::path::PathBuf;

use eframe::egui;

use luracs_core::FileIndex;

use super::{DataLibraryWindow, format_duration};

impl DataLibraryWindow {
    pub(super) fn render_spectrum_tab(
        &mut self,
        file_index: &FileIndex,
        ui: &mut egui::Ui,
    ) -> Option<PathBuf> {
        let registry = &file_index.spectrum;
        let mut paths: Vec<PathBuf> = registry.paths().cloned().collect();
        paths.sort();

        let all_selected =
            !paths.is_empty() && paths.iter().all(|p| self.selected_spectrums.contains(p));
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
                                self.selected_spectrums.extend(paths.iter().cloned());
                            }
                        }
                        ui.strong("Name");
                        ui.strong("Date");
                        ui.strong("Live Time");
                        ui.strong("Background");
                        ui.strong("ROIs");
                        ui.strong("Instrument");
                        ui.end_row();

                        // Rows
                        for path in &paths {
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
                                .and_then(|h| {
                                    if h.name.is_empty() {
                                        None
                                    } else {
                                        Some(h.name.clone())
                                    }
                                })
                                .unwrap_or(stem);

                            let date = fg.as_ref().and_then(|f| f.start_date.as_ref()).map_or_else(
                                || "—".into(),
                                luracs_domain::datetime::to_local_string,
                            );
                            let live_time = fg
                                .as_ref()
                                .map_or_else(|| "—".into(), |f| format_duration(f.live_time));
                            let has_bg = if bg.is_some() { "Yes" } else { "No" };
                            let instr = header
                                .as_ref()
                                .and_then(|h| {
                                    h.instrument_model.as_ref().or(h.instrument_id.as_ref())
                                })
                                .map_or("None", |s| s.as_str());

                            let is_sel = self.selected_spectrums.contains(path);
                            let mut row_sel = is_sel;
                            if ui.checkbox(&mut row_sel, "").clicked() {
                                if row_sel {
                                    self.selected_spectrums.insert(path.clone());
                                } else {
                                    self.selected_spectrums.remove(path);
                                }
                            }

                            let label_resp = ui.selectable_label(is_sel, &name);
                            if label_resp.double_clicked() {
                                double_clicked_path = Some(path.clone());
                            } else if label_resp.clicked() {
                                if is_sel {
                                    self.selected_spectrums.remove(path);
                                } else {
                                    self.selected_spectrums.insert(path.clone());
                                }
                            }

                            ui.label(date);
                            ui.label(live_time);
                            ui.label(has_bg);
                            ui.label(rois_count.to_string());
                            ui.label(instr);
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
        let registry = &file_index.spectrogram;
        let mut paths: Vec<PathBuf> = registry.paths().cloned().collect();
        paths.sort();

        let all_selected =
            !paths.is_empty() && paths.iter().all(|p| self.selected_spectrograms.contains(p));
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
                                self.selected_spectrograms.extend(paths.iter().cloned());
                            }
                        }
                        ui.strong("Name");
                        ui.strong("Start Date");
                        ui.strong("End Date");
                        ui.strong("Duration");
                        ui.strong("Instrument");
                        ui.end_row();

                        // Rows
                        for path in &paths {
                            let item = registry.get(path);
                            let db = item.and_then(|f| f.as_db());

                            let header = db.and_then(|p| p.get_header().ok());
                            let summary = db.and_then(|p| p.get_summary().ok());

                            let stem = path
                                .file_stem()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .to_string();

                            let start_date = header.as_ref().map_or_else(
                                || "—".into(),
                                |h| luracs_domain::datetime::to_local_string(&h.created),
                            );
                            let end_date = summary.as_ref().map_or_else(
                                || "—".into(),
                                |s| luracs_domain::datetime::to_local_string(&s.last_update),
                            );
                            let duration = summary
                                .as_ref()
                                .map_or_else(|| "—".into(), |s| format_duration(s.total_duration));
                            let instr = header
                                .as_ref()
                                .map_or_else(|| "—".into(), |h| h.device_id.clone());

                            let is_sel = self.selected_spectrograms.contains(path);
                            let mut row_sel = is_sel;
                            if ui.checkbox(&mut row_sel, "").clicked() {
                                if row_sel {
                                    self.selected_spectrograms.insert(path.clone());
                                } else {
                                    self.selected_spectrograms.remove(path);
                                }
                            }

                            let label_resp = ui.selectable_label(is_sel, &stem);
                            if label_resp.double_clicked() {
                                double_clicked_path = Some(path.clone());
                            } else if label_resp.clicked() {
                                if is_sel {
                                    self.selected_spectrograms.remove(path);
                                } else {
                                    self.selected_spectrograms.insert(path.clone());
                                }
                            }

                            ui.label(start_date);
                            ui.label(end_date);
                            ui.label(duration);
                            ui.label(instr);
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
        let registry = &file_index.roi;
        let mut paths: Vec<PathBuf> = registry.paths().cloned().collect();
        paths.sort();

        let all_selected =
            !paths.is_empty() && paths.iter().all(|p| self.selected_rois.contains(p));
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
                                self.selected_rois.extend(paths.iter().cloned());
                            }
                        }
                        ui.strong("Name");
                        ui.strong("ROIs");
                        ui.strong("Regions");
                        ui.end_row();

                        // Rows
                        for path in &paths {
                            let item = registry.get(path);
                            let xml = item.and_then(|f| f.as_xml());

                            let stem = path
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

                            let is_sel = self.selected_rois.contains(path);
                            let mut row_sel = is_sel;
                            if ui.checkbox(&mut row_sel, "").clicked() {
                                if row_sel {
                                    self.selected_rois.insert(path.clone());
                                } else {
                                    self.selected_rois.remove(path);
                                }
                            }

                            let label_resp = ui.selectable_label(is_sel, &stem);
                            if label_resp.double_clicked() {
                                double_clicked_path = Some(path.clone());
                            } else if label_resp.clicked() {
                                if is_sel {
                                    self.selected_rois.remove(path);
                                } else {
                                    self.selected_rois.insert(path.clone());
                                }
                            }

                            ui.label(rois_count.to_string());
                            ui.label(regions);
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
        let mut keys: Vec<String> = io_manager
            .unique_instrument_library
            .iter()
            .map(|(k, _)| k.clone())
            .collect();
        keys.sort();

        let all_selected = !keys.is_empty()
            && keys
                .iter()
                .all(|k| self.selected_unique_instruments.contains(k));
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
                                    .extend(keys.iter().cloned());
                            }
                        }
                        ui.strong("Name");
                        ui.strong("Model");
                        ui.strong("Calibration");
                        ui.strong("Resolution");
                        ui.strong("Efficiency");
                        ui.end_row();

                        // Rows
                        for key in &keys {
                            let inst = io_manager
                                .unique_instrument_library
                                .get(key)
                                .and_then(|i| i.as_unique());

                            let Some(u) = inst else { continue };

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
        let mut keys: Vec<String> = io_manager
            .generic_instrument_library
            .iter()
            .map(|(k, _)| k.clone())
            .collect();
        keys.sort();

        let all_selected = !keys.is_empty()
            && keys
                .iter()
                .all(|k| self.selected_generic_instruments.contains(k));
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
                                    .extend(keys.iter().cloned());
                            }
                        }
                        ui.strong("Model");
                        ui.strong("Resolution");
                        ui.strong("Efficiency");
                        ui.end_row();

                        // Rows
                        for key in &keys {
                            let inst = io_manager
                                .generic_instrument_library
                                .get(key)
                                .and_then(|i| i.as_generic());

                            let Some(g) = inst else { continue };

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
