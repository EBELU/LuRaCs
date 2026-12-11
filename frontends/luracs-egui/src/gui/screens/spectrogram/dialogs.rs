use eframe::egui::{self, Color32};

use crate::gui::events::SpectrogramCommand;
use luracs_core::{AppCommand, SpectrogramManager};

use super::{ExportDialogState, MIN_SG_ROI_WIDTH, SpectrogramScreen};

impl SpectrogramScreen {
    pub(super) fn begin_export(&mut self, use_selection: bool) {
        let Some(name) = self.selected_spectrogram.clone() else {
            self.pending_message = Some("No spectrogram to export".into());
            return;
        };
        let row_range = if use_selection && self.time_selector_enabled {
            Some(self.normalise_selector(usize::MAX))
        } else {
            None
        };
        // `normalise_selector(usize::MAX)` above is a hint; the actual range
        // is normalised against the live packet inside the dialog handler.
        self.export_dialog = Some(ExportDialogState {
            db_name: name.clone(),
            spectrum_name: name,
            remark: String::new(),
            row_range,
        });
    }
    pub(super) fn render_start_dialog(
        &mut self,
        commands: &mut Vec<SpectrogramCommand>,
        ui: &egui::Ui,
    ) {
        let Some(mut dialog) = self.start_dialog.take() else {
            return;
        };
        // App fills the device list when it detects the dialog is open;
        // see the App-side handler for that plumbing.

        let mut open = true;
        let mut accepted = false;
        let mut close_requested = false;

        egui::Window::new("Start Spectrogram")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ui.ctx(), |ui| {
                egui::Grid::new("sg_start_grid")
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label("Instrument:");
                        egui::ComboBox::from_id_salt("sg_start_device")
                            .selected_text(&dialog.device)
                            .show_ui(ui, |ui| {
                                for d in &dialog.devices {
                                    ui.selectable_value(&mut dialog.device, d.clone(), d);
                                }
                            });
                        ui.end_row();

                        ui.label("File name:");
                        ui.text_edit_singleline(&mut dialog.db_name);
                        ui.end_row();

                        ui.label("Interval (s):");
                        ui.add(
                            egui::DragValue::new(&mut dialog.interval)
                                .speed(0.1)
                                .range(0.001..=1_000_000.0),
                        );
                        ui.end_row();

                        ui.label("Channel trunc:");
                        ui.horizontal(|ui| {
                            for &v in &[1usize, 2, 4, 8] {
                                ui.radio_value(&mut dialog.channel_truncation, v, v.to_string());
                            }
                        });
                        ui.end_row();
                    });

                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button("OK").clicked() {
                        accepted = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close_requested = true;
                    }
                });
            });

        if accepted && !dialog.device.is_empty() {
            commands.push(SpectrogramCommand::Start {
                db_name: dialog.db_name.replace(':', "-"),
                device: dialog.device.clone(),
                interval: dialog.interval,
                channel_truncation: dialog.channel_truncation,
            });
            close_requested = true;
        }

        if close_requested {
            open = false;
        }

        if open {
            self.start_dialog = Some(dialog);
        }
    }
    pub(super) fn render_export_dialog(
        &mut self,
        commands: &mut Vec<SpectrogramCommand>,
        ui: &egui::Ui,
    ) {
        let Some(mut dialog) = self.export_dialog.take() else {
            return;
        };
        let mut open = true;
        let mut accepted = false;
        let mut cancel_requested = false;

        egui::Window::new("Export Spectrum from Spectrogram")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ui.ctx(), |ui| {
                egui::Grid::new("sg_export_grid")
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label("Name:");
                        ui.text_edit_singleline(&mut dialog.spectrum_name);
                        ui.end_row();
                        ui.label("Remark:");
                        ui.text_edit_singleline(&mut dialog.remark);
                        ui.end_row();
                    });
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button("OK").clicked() {
                        accepted = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel_requested = true;
                    }
                });
            });

        if cancel_requested {
            open = false;
        }

        if accepted {
            if dialog.spectrum_name.trim().is_empty() {
                self.pending_message = Some("Invalid name".into());
            } else if let Some(range) = dialog.row_range {
                commands.push(SpectrogramCommand::ExportSelection {
                    db_name: dialog.db_name.clone(),
                    spectrum_name: dialog.spectrum_name.clone(),
                    remark: dialog.remark.clone(),
                    row_range: range,
                });
            } else {
                commands.push(SpectrogramCommand::ExportAccumulated {
                    db_name: dialog.db_name.clone(),
                    spectrum_name: dialog.spectrum_name.clone(),
                    remark: dialog.remark.clone(),
                });
            }
            open = false;
        }

        if open {
            self.export_dialog = Some(dialog);
        }
    }
    pub(super) fn render_add_roi_dialog(
        &mut self,
        commands: &mut Vec<SpectrogramCommand>,
        ui: &egui::Ui,
    ) {
        let Some(mut dialog) = self.add_roi_dialog.take() else {
            return;
        };

        let mut open = true;
        let mut accepted = false;
        let mut cancel_requested = false;

        egui::Window::new("Add Spectrogram ROI")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ui.ctx(), |ui| {
                egui::Grid::new("sg_add_roi_grid")
                    .num_columns(2)
                    .spacing([8.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("Low (keV):");
                        ui.text_edit_singleline(&mut dialog.low);
                        ui.end_row();

                        ui.label("High (keV):");
                        ui.text_edit_singleline(&mut dialog.high);
                        ui.end_row();

                        ui.label("Alias (optional):");
                        ui.text_edit_singleline(&mut dialog.alias);
                        ui.end_row();
                    });

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Add").clicked() {
                        accepted = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel_requested = true;
                    }
                });
            });

        if cancel_requested {
            open = false;
        }

        if accepted {
            let low = dialog.low.trim().parse::<f64>();
            let high = dialog.high.trim().parse::<f64>();
            match (low, high) {
                (Ok(l), Ok(h)) if l.is_finite() && h.is_finite() && (h - l).abs() > 0.0 => {
                    let alias = {
                        let t = dialog.alias.trim();
                        if t.is_empty() {
                            None
                        } else {
                            Some(t.to_string())
                        }
                    };
                    commands.push(SpectrogramCommand::AddRoi {
                        e_region: (l.min(h), l.max(h)),
                        alias,
                    });
                    open = false;
                }
                _ => {
                    self.pending_message =
                        Some("Enter valid distinct low/high energies (keV)".into());
                }
            }
        }

        if open {
            self.add_roi_dialog = Some(dialog);
        }
    }
    pub(super) fn render_edit_roi_dialog(&mut self, ui: &egui::Ui) {
        let Some(mut dialog) = self.edit_roi_dialog.take() else {
            return;
        };

        let mut open = true;
        let mut apply_requested = false;
        let mut delete_requested = false;
        let mut cancel_requested = false;

        egui::Window::new("Edit Spectrogram ROI")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ui.ctx(), |ui| {
                ui.weak(&dialog.tag);
                egui::Grid::new("sg_edit_roi_grid")
                    .num_columns(2)
                    .spacing([8.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("Alias:");
                        ui.text_edit_singleline(&mut dialog.alias);
                        ui.end_row();

                        ui.label("Low (keV):");
                        ui.text_edit_singleline(&mut dialog.low);
                        ui.end_row();

                        ui.label("High (keV):");
                        ui.text_edit_singleline(&mut dialog.high);
                        ui.end_row();
                    });

                if let Some(err) = &dialog.error {
                    ui.colored_label(Color32::from_rgb(240, 100, 100), err);
                }

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Apply").clicked() {
                        apply_requested = true;
                    }
                    if ui.button("Delete").clicked() {
                        delete_requested = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel_requested = true;
                    }
                });
            });

        if cancel_requested {
            open = false;
        }

        if delete_requested {
            let tag = dialog.tag.clone();
            if self.selected_roi.as_deref() == Some(tag.as_str()) {
                self.selected_roi = None;
            }
            self.gui_actions
                .push_cmd(AppCommand::RemoveSpectrogramRoi { tag });
            open = false;
        } else if apply_requested {
            let low = dialog.low.trim().parse::<f64>();
            let high = dialog.high.trim().parse::<f64>();
            match (low, high) {
                (Ok(l), Ok(h))
                    if l.is_finite() && h.is_finite() && (h - l).abs() >= MIN_SG_ROI_WIDTH =>
                {
                    self.gui_actions
                        .push_cmd(AppCommand::UpdateSpectrogramRoiBounds {
                            tag: dialog.tag.clone(),
                            e_region: (l.min(h), l.max(h)),
                            recompute: true,
                        });
                    self.gui_actions
                        .push_cmd(AppCommand::UpdateSpectrogramRoiAlias {
                            tag: dialog.tag.clone(),
                            alias: dialog.alias.clone(),
                        });
                    open = false;
                }
                _ => {
                    dialog.error = Some("Enter valid distinct low/high energies (keV).".into());
                }
            }
        }

        if open {
            self.edit_roi_dialog = Some(dialog);
        }
    }
    pub(super) fn render_confirm_clear_rois(
        &mut self,
        _spectrogram_manager: &SpectrogramManager,
        commands: &mut Vec<SpectrogramCommand>,
        ui: &egui::Ui,
    ) {
        if !self.pending_clear_rois_confirm {
            return;
        }
        let mut decision: Option<bool> = None;
        egui::Window::new("Clear ROIs")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ui.ctx(), |ui| {
                ui.label("Clear all spectrogram ROIs?");
                ui.horizontal(|ui| {
                    if ui.button("Yes").clicked() {
                        decision = Some(true);
                    }
                    if ui.button("No").clicked() {
                        decision = Some(false);
                    }
                });
            });
        match decision {
            Some(true) => {
                commands.push(SpectrogramCommand::ClearRois);
                self.pending_clear_rois_confirm = false;
            }
            Some(false) => self.pending_clear_rois_confirm = false,
            None => {}
        }
    }
}
