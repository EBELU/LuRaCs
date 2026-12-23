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

use luracs_core::{AppCommand, SpectrogramManager};
use luracs_egui_kit::chrome::{ModalOutcome, ModalShell};
use luracs_egui_kit::events::SpectrogramCommand;
use luracs_egui_kit::widgets::form_grid::form_grid;

use super::{ExportDialogState, MIN_SG_ROI_WIDTH, SpectrogramScreen};

impl SpectrogramScreen {
    pub(super) fn begin_export(&mut self, use_selection: bool) {
        let Some(name) = self.selected_spectrogram.clone() else {
            self.pending_message = Some("No spectrogram to export".into());
            return;
        };
        let row_range = (use_selection && self.time_selector_enabled)
            .then(|| self.normalise_selector(usize::MAX));
        // `normalise_selector(usize::MAX)` above is a hint; the actual range
        // is normalised against the live packet inside the dialog handler.
        self.export_dialog = Some(ExportDialogState {
            db_name: name.clone(),
            remark: String::new(),
            row_range,
            spectrum_name: name,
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
            .show(ui, |modal_ui| {
                form_grid(modal_ui, "sg_add_roi_grid", 2, |grid_ui| {
                    grid_ui.label("Low (keV):");
                    TextField::new("Low (keV)", Bind::bound(&mut dialog.low)).show(grid_ui);
                    grid_ui.end_row();

                    grid_ui.label("High (keV):");
                    TextField::new("High (keV)", Bind::bound(&mut dialog.high)).show(grid_ui);
                    grid_ui.end_row();

                    grid_ui.label("Alias (optional):");
                    TextField::new("Alias", Bind::bound(&mut dialog.alias)).show(grid_ui);
                    grid_ui.end_row();
                });
            });

        let keep_open = match outcome {
            ModalOutcome::Confirmed => {
                let low = dialog.low.trim().parse::<f64>();
                let high = dialog.high.trim().parse::<f64>();
                match (low, high) {
                    (Ok(lo), Ok(hi))
                        if lo.is_finite() && hi.is_finite() && (hi - lo).abs() > 0.0_f64 =>
                    {
                        let alias = {
                            let trimmed = dialog.alias.trim();
                            if trimmed.is_empty() {
                                None
                            } else {
                                Some(trimmed.to_owned())
                            }
                        };
                        commands.push(SpectrogramCommand::AddRoi {
                            alias,
                            e_region: (lo.min(hi), lo.max(hi)),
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
            .show(ui, |modal_ui| {
                modal_ui.label("Clear all spectrogram ROIs?");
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
                |body_ui| {
                    body_ui.weak(&dialog.tag);
                    form_grid(body_ui, "sg_edit_roi_grid", 2, |grid_ui| {
                        grid_ui.label("Alias:");
                        TextField::new("Alias", Bind::bound(&mut dialog.alias)).show(grid_ui);
                        grid_ui.end_row();

                        grid_ui.label("Low (keV):");
                        TextField::new("Low (keV)", Bind::bound(&mut dialog.low)).show(grid_ui);
                        grid_ui.end_row();

                        grid_ui.label("High (keV):");
                        TextField::new("High (keV)", Bind::bound(&mut dialog.high)).show(grid_ui);
                        grid_ui.end_row();
                    });

                    if let Some(err) = &dialog.error {
                        luracs_egui_kit::chrome::render_status_strip(
                            body_ui,
                            luracs_egui_kit::chrome::StatusMessage::error(err),
                        );
                    }
                },
                |footer_ui| {
                    if Button::new("Delete")
                        .variant(Variant::look(Emphasis::Outline, Tone::Bad))
                        .show(footer_ui)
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
                        (Ok(lo), Ok(hi))
                            if lo.is_finite()
                                && hi.is_finite()
                                && (hi - lo).abs() >= MIN_SG_ROI_WIDTH =>
                        {
                            self.gui_actions
                                .push_cmd(AppCommand::UpdateSpectrogramRoiBounds {
                                    e_region: (lo.min(hi), lo.max(hi)),
                                    recompute: true,
                                    tag: dialog.tag.clone(),
                                });
                            self.gui_actions
                                .push_cmd(AppCommand::UpdateSpectrogramRoiAlias {
                                    alias: dialog.alias.clone(),
                                    tag: dialog.tag.clone(),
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
            .show(ui, |modal_ui| {
                form_grid(modal_ui, "sg_export_grid", 2, |grid_ui| {
                    grid_ui.label("Name:");
                    TextField::new("Name", Bind::bound(&mut dialog.spectrum_name)).show(grid_ui);
                    grid_ui.end_row();
                    grid_ui.label("Remark:");
                    TextField::new("Remark", Bind::bound(&mut dialog.remark)).show(grid_ui);
                    grid_ui.end_row();
                });
            });

        let keep_open = match outcome {
            ModalOutcome::Confirmed => {
                if dialog.spectrum_name.trim().is_empty() {
                    self.pending_message = Some("Invalid name".into());
                } else if let Some(range) = dialog.row_range {
                    commands.push(SpectrogramCommand::ExportSelection {
                        db_name: dialog.db_name.clone(),
                        remark: dialog.remark.clone(),
                        row_range: range,
                        spectrum_name: dialog.spectrum_name.clone(),
                    });
                } else {
                    commands.push(SpectrogramCommand::ExportAccumulated {
                        db_name: dialog.db_name.clone(),
                        remark: dialog.remark.clone(),
                        spectrum_name: dialog.spectrum_name.clone(),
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
            .show(ui, |modal_ui| {
                modal_ui.label(&message);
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
            .show(ui, |modal_ui| {
                let em = (luracs_egui_kit::theme_egui::tokens_from_ctx(modal_ui.ctx())
                    .typography
                    .body
                    / 13.5_f32)
                    .max(1.0_f32);
                form_grid(modal_ui, "sg_start_grid", 2, |grid_ui| {
                    grid_ui.label("Instrument:");
                    luracs_egui_kit::widgets::CraftSelect::pairs(
                        "sg_start_device",
                        &mut dialog.device,
                        dialog.devices.iter().map(|dev| (dev.clone(), dev.as_str())),
                    )
                    .a11y_label("Instrument")
                    .show(grid_ui);
                    grid_ui.end_row();

                    grid_ui.label("File name:");
                    TextField::new("File name", Bind::bound(&mut dialog.db_name)).show(grid_ui);
                    grid_ui.end_row();

                    grid_ui.label("Interval (s):");
                    luracs_egui_kit::widgets::NumberField::new(&mut dialog.interval)
                        .id_salt("sg_start_interval")
                        .speed(0.1_f64)
                        .range(0.001_f64..=1_000_000.0_f64)
                        .width(110.0_f32 * em)
                        .show(grid_ui);
                    grid_ui.end_row();

                    grid_ui.label("Channel trunc:");
                    RadioGroup::new(
                        "Channel truncation",
                        Bind::bound(&mut dialog.channel_truncation),
                    )
                    .show(grid_ui, |grp_ui, _| {
                        grp_ui.horizontal(|row_ui| {
                            for &trunc in &[1_usize, 2, 4, 8] {
                                Radio::new(trunc).label(trunc.to_string()).show(row_ui);
                            }
                        });
                    });
                    grid_ui.end_row();
                });
            });

        let keep_open = match outcome {
            ModalOutcome::Confirmed => {
                if dialog.device.is_empty() {
                    true
                } else {
                    commands.push(SpectrogramCommand::Start {
                        channel_truncation: dialog.channel_truncation,
                        db_name: dialog.db_name.replace(':', "-"),
                        device: dialog.device.clone(),
                        interval: dialog.interval,
                    });
                    false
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
