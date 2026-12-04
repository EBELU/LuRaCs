use std::path::Path;

use eframe::egui::{self, Align2, Vec2};

use luracs_core::{AppCommand, Instrument, IoManager, SpectrogramManager};
use luracs_domain::{GenericInstrument, UniqueInstrument};
use luracs_io::XmlParser;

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
    pub(super) fn start_edit_spectrogram(&mut self, spectrogram_manager: &SpectrogramManager, path: &Path) {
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
    pub(super) fn start_edit_instrument(&mut self, io_manager: &IoManager, is_unique: bool, key: &str) {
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
                            self.gui_actions.push_cmd(
                                AppCommand::UpdateLibrarySpectrum {
                                    old_path: state.path.clone(),
                                    spectrum: Box::new(spec),
                                },
                            );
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
                            self.gui_actions.push_cmd(
                                AppCommand::RenameLibrarySpectrogram {
                                    old_path: state.path.clone(),
                                    new_path,
                                },
                            );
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
                            self.gui_actions.push_cmd(
                                AppCommand::UpdateLibraryRois {
                                    old_path: state.path.clone(),
                                    name: new_name.to_string(),
                                    rois,
                                },
                            );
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
    pub(super) fn render_edit_instrument_modal(&mut self, ctx: &egui::Context, io_manager: &IoManager) {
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
    pub(super) fn save_edited_instrument(&mut self, io_manager: &IoManager, state: &EditInstrumentState) {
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
