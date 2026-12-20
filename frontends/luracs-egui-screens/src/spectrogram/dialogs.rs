//! Modal dialogs for the spectrogram screen (start recording, export spectrum,
//! add/edit/clear ROIs, and status notices).

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _, ShowContainer as _};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::{Radio, RadioGroup};
use craft_ui_widgets::text::TextField;
use eframe::egui;

use luracs_egui_kit::chrome::{ModalOutcome, ModalShell};
use luracs_egui_kit::events::SpectrogramCommand;
use luracs_egui_kit::widgets::form_grid::form_grid;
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
    pub(super) fn render_add_roi_dialog(
        &mut self,
        commands: &mut Vec<SpectrogramCommand>,
        ui: &mut egui::Ui,
    ) {
        let Some(mut dialog) = self.add_roi_dialog.take() else {
            return;
        };

        let outcome = ModalShell::new("sg_add_roi_dialog", "Add Spectrogram ROI")
            .primary_label("Add")
            .cancel_label(Some("Cancel"))
            .show(ui, |ui| {
                form_grid(ui, "sg_add_roi_grid", 2, |ui| {
                    ui.label("Low (keV):");
                    TextField::new("Low (keV)", Bind::bound(&mut dialog.low)).show(ui);
                    ui.end_row();

                    ui.label("High (keV):");
                    TextField::new("High (keV)", Bind::bound(&mut dialog.high)).show(ui);
                    ui.end_row();

                    ui.label("Alias (optional):");
                    TextField::new("Alias", Bind::bound(&mut dialog.alias)).show(ui);
                    ui.end_row();
                });
            });

        let keep_open = match outcome {
            ModalOutcome::Confirmed => {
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
                        false
                    }
                    _ => {
                        self.pending_message =
                            Some("Enter valid distinct low/high energies (keV)".into());
                        true
                    }
                }
            }
            ModalOutcome::Cancelled => false,
            ModalOutcome::None => true,
        };

        if keep_open {
            self.add_roi_dialog = Some(dialog);
        }
    }
    pub(super) fn render_confirm_clear_rois(
        &mut self,
        _spectrogram_manager: &SpectrogramManager,
        commands: &mut Vec<SpectrogramCommand>,
        ui: &mut egui::Ui,
    ) {
        if !self.pending_clear_rois_confirm {
            return;
        }
        let outcome = ModalShell::new("sg_clear_rois_confirm", "Clear ROIs")
            .destructive(true)
            .primary_label("Yes")
            .cancel_label(Some("No"))
            .show(ui, |ui| {
                ui.label("Clear all spectrogram ROIs?");
            });
        match outcome {
            ModalOutcome::Confirmed => {
                commands.push(SpectrogramCommand::ClearRois);
                self.pending_clear_rois_confirm = false;
            }
            ModalOutcome::Cancelled => {
                self.pending_clear_rois_confirm = false;
            }
            ModalOutcome::None => {}
        }
    }
    pub(super) fn render_edit_roi_dialog(&mut self, ui: &mut egui::Ui) {
        let Some(mut dialog) = self.edit_roi_dialog.take() else {
            return;
        };

        let mut delete_requested = false;
        let outcome = ModalShell::new("sg_edit_roi_dialog", "Edit Spectrogram ROI")
            .primary_label("Apply")
            .cancel_label(Some("Cancel"))
            .show_with_footer_left(
                ui,
                |ui| {
                    ui.weak(&dialog.tag);
                    form_grid(ui, "sg_edit_roi_grid", 2, |ui| {
                        ui.label("Alias:");
                        TextField::new("Alias", Bind::bound(&mut dialog.alias)).show(ui);
                        ui.end_row();

                        ui.label("Low (keV):");
                        TextField::new("Low (keV)", Bind::bound(&mut dialog.low)).show(ui);
                        ui.end_row();

                        ui.label("High (keV):");
                        TextField::new("High (keV)", Bind::bound(&mut dialog.high)).show(ui);
                        ui.end_row();
                    });

                    if let Some(err) = &dialog.error {
                        luracs_egui_kit::chrome::render_status_strip(
                            ui,
                            luracs_egui_kit::chrome::StatusMessage::error(err),
                        );
                    }
                },
                |ui| {
                    if Button::new("Delete")
                        .variant(Variant::look(Emphasis::Soft, Tone::Bad))
                        .show(ui)
                        .clicked()
                    {
                        delete_requested = true;
                    }
                },
            );

        let keep_open = if delete_requested {
            let tag = dialog.tag.clone();
            if self.selected_roi.as_deref() == Some(tag.as_str()) {
                self.selected_roi = None;
            }
            self.gui_actions
                .push_cmd(AppCommand::RemoveSpectrogramRoi { tag });
            false
        } else {
            match outcome {
                ModalOutcome::Confirmed => {
                    let low = dialog.low.trim().parse::<f64>();
                    let high = dialog.high.trim().parse::<f64>();
                    match (low, high) {
                        (Ok(l), Ok(h))
                            if l.is_finite()
                                && h.is_finite()
                                && (h - l).abs() >= MIN_SG_ROI_WIDTH =>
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
                            false
                        }
                        _ => {
                            dialog.error =
                                Some("Enter valid distinct low/high energies (keV).".into());
                            true
                        }
                    }
                }
                ModalOutcome::Cancelled => false,
                ModalOutcome::None => true,
            }
        };

        if keep_open {
            self.edit_roi_dialog = Some(dialog);
        }
    }
    pub(super) fn render_export_dialog(
        &mut self,
        commands: &mut Vec<SpectrogramCommand>,
        ui: &mut egui::Ui,
    ) {
        let Some(mut dialog) = self.export_dialog.take() else {
            return;
        };

        let outcome = ModalShell::new("sg_export_dialog", "Export Spectrum from Spectrogram")
            .primary_label("OK")
            .cancel_label(Some("Cancel"))
            .show(ui, |ui| {
                form_grid(ui, "sg_export_grid", 2, |ui| {
                    ui.label("Name:");
                    TextField::new("Name", Bind::bound(&mut dialog.spectrum_name)).show(ui);
                    ui.end_row();
                    ui.label("Remark:");
                    TextField::new("Remark", Bind::bound(&mut dialog.remark)).show(ui);
                    ui.end_row();
                });
            });

        let keep_open = match outcome {
            ModalOutcome::Confirmed => {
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
                false
            }
            ModalOutcome::Cancelled => false,
            ModalOutcome::None => true,
        };

        if keep_open {
            self.export_dialog = Some(dialog);
        }
    }

    pub(super) fn render_pending_message(&mut self, ui: &mut egui::Ui) {
        let Some(message) = self.pending_message.clone() else {
            return;
        };
        let outcome = ModalShell::new("sg_pending_message_modal", "Spectrogram")
            .primary_label("OK")
            .cancel_label(None)
            .show(ui, |ui| {
                ui.label(&message);
            });
        if matches!(outcome, ModalOutcome::Confirmed | ModalOutcome::Cancelled) {
            self.pending_message = None;
        }
    }
    pub(super) fn render_start_dialog(
        &mut self,
        commands: &mut Vec<SpectrogramCommand>,
        ui: &mut egui::Ui,
    ) {
        let Some(mut dialog) = self.start_dialog.take() else {
            return;
        };
        // App fills the device list when it detects the dialog is open;
        // see the App-side handler for that plumbing.

        let outcome = ModalShell::new("sg_start_dialog", "Start Spectrogram")
            .primary_label("OK")
            .cancel_label(Some("Cancel"))
            .show(ui, |ui| {
                let em =
                    (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
                form_grid(ui, "sg_start_grid", 2, |ui| {
                    ui.label("Instrument:");
                    luracs_egui_kit::widgets::CraftSelect::pairs(
                        "sg_start_device",
                        &mut dialog.device,
                        dialog.devices.iter().map(|d| (d.clone(), d.as_str())),
                    )
                    .a11y_label("Instrument")
                    .show(ui);
                    ui.end_row();

                    ui.label("File name:");
                    TextField::new("File name", Bind::bound(&mut dialog.db_name)).show(ui);
                    ui.end_row();

                    ui.label("Interval (s):");
                    luracs_egui_kit::widgets::NumberField::new(&mut dialog.interval)
                        .id_salt("sg_start_interval")
                        .speed(0.1)
                        .range(0.001..=1_000_000.0)
                        .width(110.0 * em)
                        .show(ui);
                    ui.end_row();

                    ui.label("Channel trunc:");
                    RadioGroup::new(
                        "Channel truncation",
                        Bind::bound(&mut dialog.channel_truncation),
                    )
                    .show(ui, |ui, _cx| {
                        ui.horizontal(|ui| {
                            for &v in &[1usize, 2, 4, 8] {
                                Radio::new(v).label(v.to_string()).show(ui);
                            }
                        });
                    });
                    ui.end_row();
                });
            });

        let keep_open = match outcome {
            ModalOutcome::Confirmed => {
                if !dialog.device.is_empty() {
                    commands.push(SpectrogramCommand::Start {
                        db_name: dialog.db_name.replace(':', "-"),
                        device: dialog.device.clone(),
                        interval: dialog.interval,
                        channel_truncation: dialog.channel_truncation,
                    });
                    false
                } else {
                    true
                }
            }
            ModalOutcome::Cancelled => false,
            ModalOutcome::None => true,
        };

        if keep_open {
            self.start_dialog = Some(dialog);
        }
    }
}
