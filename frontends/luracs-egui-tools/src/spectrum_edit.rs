//! Dockable Spectrum Edit workbench panel for editing a spectrum's name,
//! remark, energy calibration coefficients, attached background (with mini
//! preview plot and loaded/library picker), and instrument assignment.

use std::path::PathBuf;

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _, Sizing};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::display::{Shade, Text};
use craft_ui_widgets::notices::{Notice, NoticeLayout};
use craft_ui_widgets::text::TextField;
use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, Stroke, Vec2};
use luracs_core::{AppCommand, IoManager, SpectrumManager};
use luracs_egui_kit::chrome::render_footer_bar;
use luracs_egui_kit::events::GuiAction;
use luracs_egui_kit::widgets::CraftSelect;

#[derive(Debug, Clone, PartialEq, Eq)]
enum BackgroundCandidate {
    Library {
        name: String,
        path: PathBuf,
    },
    Loaded {
        instrument: String,
        live_time: String,
        name: String,
    },
}

impl BackgroundCandidate {
    fn display_name(&self) -> &str {
        match self {
            Self::Loaded { name, .. } | Self::Library { name, .. } => name,
        }
    }

    fn live_time(&self) -> &str {
        match self {
            Self::Loaded { live_time, .. } => live_time,
            Self::Library { .. } => "—",
        }
    }

    fn source_label(&self) -> &str {
        match self {
            Self::Loaded { instrument, .. } => {
                if instrument.is_empty() {
                    "Loaded"
                } else {
                    instrument
                }
            }
            Self::Library { .. } => "Library",
        }
    }

    fn to_pending(&self) -> PendingBackground {
        match self {
            Self::Loaded { name, .. } => PendingBackground::FromLoaded(name.clone()),
            Self::Library { name, path } => PendingBackground::FromLibrary {
                name: name.clone(),
                path: path.clone(),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PendingBackground {
    Clear,
    FromLibrary { name: String, path: PathBuf },
    FromLoaded(String),
    Unchanged,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PendingInstrument {
    Clear,
    Set(String),
}

#[derive(Debug, Clone, Copy)]
struct RowLayout {
    field_w: f32,
    label_w: f32,
}

/// Dockable Spectrum Edit workbench panel.
#[derive(Debug, Default)]
pub struct SpectrumEditWindow {
    calibration_draft: String,
    calibration_error: Option<String>,
    calibration_initial: String,
    /// Outbound GUI actions and core commands queued during `render`.
    pub gui_actions: luracs_egui_kit::GuiActionQueue,
    name_draft: String,
    /// Staged background change applied on OK.
    pending_bkg: Option<PendingBackground>,
    /// Staged instrument key (`None` = unchanged, `Some(Clear)` = clear, `Some(Set(key))` = set).
    pending_instrument: Option<PendingInstrument>,
    remark_draft: String,
    /// Highlighted row in the background candidates table.
    selected_bkg_row: Option<usize>,
    /// Highlighted row in the instrument list.
    selected_instrument_row: Option<usize>,
    /// Currently edited spectrum key in `SpectrumManager`.
    target_spectrum: Option<String>,
}

impl SpectrumEditWindow {
    fn collect_bkg_candidates(
        current_name: &str,
        names: &[String],
        spec: &luracs_domain::Spectrum,
        spectrum_manager: &SpectrumManager,
        io_manager: &IoManager,
    ) -> Vec<BackgroundCandidate> {
        let mut bkg_candidates: Vec<BackgroundCandidate> = Vec::new();
        for candidate_name in names {
            if candidate_name == current_name {
                continue;
            }
            if let Some(other) = spectrum_manager.spectrum_registry.get(candidate_name)
                && other.channels == spec.channels
                && let Some(fg) = other.foreground.as_ref()
            {
                let instrument = other
                    .instrument
                    .as_ref()
                    .map(|inst| inst.name.clone())
                    .or_else(|| other.instrument_model.clone())
                    .unwrap_or_default();
                bkg_candidates.push(BackgroundCandidate::Loaded {
                    name: candidate_name.clone(),
                    live_time: format_hms(fg.live_time),
                    instrument,
                });
            }
        }
        let mut lib_paths: Vec<(String, PathBuf)> = io_manager
            .file_index
            .spectrum
            .paths()
            .filter_map(|path| {
                Some((
                    path.file_stem()?.to_string_lossy().into_owned(),
                    path.clone(),
                ))
            })
            .collect();
        lib_paths.sort_by(|lhs, rhs| lhs.0.cmp(&rhs.0));
        for (stem, path) in lib_paths {
            bkg_candidates.push(BackgroundCandidate::Library { name: stem, path });
        }
        bkg_candidates
    }

    fn commit_ok(
        &mut self,
        current_name: &str,
        spec: &luracs_domain::Spectrum,
        spectrum_manager: &SpectrumManager,
    ) -> bool {
        let mut valid = true;
        let parsed_cal = if self.calibration_draft == self.calibration_initial {
            self.calibration_error = None;
            None
        } else {
            match parse_calibration_lines(&self.calibration_draft) {
                Ok(coeffs) => {
                    self.calibration_error = None;
                    Some(coeffs)
                }
                Err(err) => {
                    self.calibration_error = Some(err);
                    valid = false;
                    None
                }
            }
        };

        if !valid {
            return false;
        }

        if self.remark_draft != spec.remark {
            self.gui_actions.push_cmd(AppCommand::SetSpectrumRemark {
                name: current_name.to_owned(),
                remark: self.remark_draft.clone(),
            });
        }
        if let Some(coefficients) = parsed_cal {
            self.gui_actions.push_cmd(AppCommand::CalibrateSpectrum {
                name: current_name.to_owned(),
                coefficients,
            });
        }
        match self.pending_bkg.take() {
            Some(PendingBackground::Clear) => {
                self.gui_actions
                    .push_cmd(AppCommand::ClearSpectrumBackground {
                        name: current_name.to_owned(),
                    });
            }
            Some(PendingBackground::FromLoaded(source_name)) => {
                self.gui_actions
                    .push_cmd(AppCommand::SetSpectrumBackgroundFromLoaded {
                        target_name: current_name.to_owned(),
                        source_name,
                    });
            }
            Some(PendingBackground::FromLibrary { path, .. }) => {
                self.gui_actions
                    .push_cmd(AppCommand::ImportSpectrumBackgroundFile {
                        target_name: current_name.to_owned(),
                        path,
                    });
            }
            _ => {}
        }
        match self.pending_instrument.take() {
            Some(PendingInstrument::Clear) => {
                self.gui_actions
                    .push_cmd(AppCommand::SetSpectrumInstrumentFromLibrary {
                        spectrum_name: current_name.to_owned(),
                        instrument_key: None,
                    });
            }
            Some(PendingInstrument::Set(key)) => {
                self.gui_actions
                    .push_cmd(AppCommand::SetSpectrumInstrumentFromLibrary {
                        spectrum_name: current_name.to_owned(),
                        instrument_key: Some(key),
                    });
            }
            None => {}
        }
        let trimmed_name = self.name_draft.trim().to_owned();
        if !trimmed_name.is_empty()
            && trimmed_name != current_name
            && !spectrum_manager
                .spectrum_registry
                .contains_key(&trimmed_name)
        {
            self.gui_actions.push_cmd(AppCommand::RenameSpectrum {
                current_name: current_name.to_owned(),
                new_name: trimmed_name.clone(),
            });
            self.target_spectrum = Some(trimmed_name);
        }
        self.pending_bkg = Some(PendingBackground::Unchanged);
        self.calibration_initial.clone_from(&self.calibration_draft);
        true
    }

    /// Creates a new Spectrum Edit panel.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Selects `spectrum_name` for editing and reloads its draft fields on the next frame.
    pub fn open_for_spectrum(&mut self, spectrum_name: String) {
        self.target_spectrum = Some(spectrum_name);
        self.reset_drafts();
    }

    /// Renders the Spectrum Edit panel.
    ///
    /// Returns `true` when the user clicks `Cancel` or `OK` (with valid inputs) to close the tab.
    pub fn render(
        &mut self,
        ui: &mut egui::Ui,
        spectrum_manager: &SpectrumManager,
        io_manager: &IoManager,
    ) -> bool {
        let mut names: Vec<String> = spectrum_manager.spectrum_registry.keys().cloned().collect();
        names.sort();

        if names.is_empty() {
            Notice::new(
                Tone::Neutral,
                "Import a spectrum or connect a detector to edit its metadata, calibration, background, or instrument.",
            )
            .layout(NoticeLayout::Centred)
            .title("No spectra loaded")
            .show(ui);
            return false;
        }

        let active_name = self.resolve_active_name(&names, spectrum_manager);
        if self.pending_bkg.is_none()
            && let Some(spec) = spectrum_manager.spectrum_registry.get(&active_name)
        {
            self.sync_from_spectrum(&active_name, spec);
        }

        self.render_target_switcher(ui, &names, &active_name, spectrum_manager);

        let current_name = self.target_spectrum.clone().unwrap_or(active_name);
        let Some(spec) = spectrum_manager.spectrum_registry.get(&current_name) else {
            return false;
        };

        let bkg_candidates =
            Self::collect_bkg_candidates(&current_name, &names, spec, spectrum_manager, io_manager);
        let mut instruments = io_manager.unique_instrument_library.get_instrument_names();
        instruments.sort();

        let displayed_bkg_name = self.resolve_displayed_bkg_name(spec);
        let preview_y = self.resolve_preview_y(&bkg_candidates, spec, spectrum_manager);
        let displayed_instr_name = self.resolve_displayed_instr_name(spec);

        let footer_h = 38.0;
        let scroll_h = (ui.available_height() - footer_h).max(160.0);

        egui::ScrollArea::vertical()
            .id_salt("spectrum_edit_scroll")
            .max_height(scroll_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let inner_w = ui.available_width();
                ui.set_max_width(inner_w);
                let layout = RowLayout {
                    field_w: (inner_w - 112.0 - 16.0).max(160.0),
                    label_w: 112.0,
                };

                self.render_metadata_rows(ui, layout);
                self.render_background_row(
                    ui,
                    layout,
                    &current_name,
                    &displayed_bkg_name,
                    preview_y,
                    &bkg_candidates,
                );
                ui.add_space(8.0);
                self.render_instrument_row(ui, layout, &displayed_instr_name, &instruments);
            });

        self.render_footer(ui, &current_name, spec, spectrum_manager)
    }

    fn render_background_buttons(
        &mut self,
        ui: &mut egui::Ui,
        current_name: &str,
        displayed_bkg_name: &str,
        bkg_candidates: &[BackgroundCandidate],
    ) {
        ui.horizontal_wrapped(|ui| {
            let can_select = self
                .selected_bkg_row
                .is_some_and(|idx| idx < bkg_candidates.len());
            if Button::new("Select")
                .variant(Variant::SECONDARY)
                .enabled(can_select)
                .show(ui)
                .clicked()
                && let Some(idx) = self.selected_bkg_row
                && let Some(cand) = bkg_candidates.get(idx)
            {
                self.pending_bkg = Some(cand.to_pending());
            }
            if Button::new("Import")
                .variant(Variant::SECONDARY)
                .show(ui)
                .clicked()
            {
                self.gui_actions.push(GuiAction::OpenImportBackgroundDialog(
                    current_name.to_owned(),
                ));
            }
            if Button::new("Clear Bkg")
                .variant(Variant::SECONDARY)
                .enabled(!displayed_bkg_name.is_empty())
                .show(ui)
                .clicked()
            {
                self.pending_bkg = Some(PendingBackground::Clear);
                self.selected_bkg_row = None;
            }
        });
    }

    fn render_background_row(
        &mut self,
        ui: &mut egui::Ui,
        layout: RowLayout,
        current_name: &str,
        displayed_bkg_name: &str,
        preview_y: Option<&[f64]>,
        bkg_candidates: &[BackgroundCandidate],
    ) {
        ui.horizontal_top(|ui| {
            render_row_label(ui, layout.label_w, "Background");
            ui.vertical(|ui| {
                ui.set_max_width(layout.field_w);

                let mut bkg_display = displayed_bkg_name.to_owned();
                TextField::new("Background", Bind::bound(&mut bkg_display))
                    .id_salt("spectrum_edit_bkg_display")
                    .placeholder("No background attached")
                    .read_only(true)
                    .sizing(Sizing::FillWidth)
                    .show(ui);
                ui.add_space(4.0);

                draw_background_preview(ui, preview_y, layout.field_w, 132.0);
                ui.add_space(4.0);

                self.render_background_buttons(
                    ui,
                    current_name,
                    displayed_bkg_name,
                    bkg_candidates,
                );
                ui.add_space(4.0);
                self.render_background_table(ui, layout.field_w, bkg_candidates);
            });
        });
    }

    fn render_background_table(
        &mut self,
        ui: &mut egui::Ui,
        field_w: f32,
        bkg_candidates: &[BackgroundCandidate],
    ) {
        egui::Frame::group(ui.style())
            .inner_margin(egui::Margin::same(4))
            .show(ui, |ui| {
                ui.set_min_width((field_w - 10.0).max(120.0));
                egui::ScrollArea::vertical()
                    .id_salt("spectrum_edit_bkg_table")
                    .max_height(136.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if bkg_candidates.is_empty() {
                            Text::new("No matching loaded or library spectra.")
                                .shade(Shade::Muted)
                                .show(ui);
                            return;
                        }
                        egui::Grid::new("spectrum_edit_bkg_grid")
                            .num_columns(3)
                            .striped(true)
                            .spacing([14.0, 4.0])
                            .show(ui, |ui| {
                                Text::new("Spectrum").shade(Shade::Muted).show(ui);
                                Text::new("Live Time").shade(Shade::Muted).show(ui);
                                Text::new("Source").shade(Shade::Muted).show(ui);
                                ui.end_row();

                                for (idx, cand) in bkg_candidates.iter().enumerate() {
                                    let selected = self.selected_bkg_row == Some(idx);
                                    let resp = Button::new(cand.display_name().to_owned())
                                        .id_salt(("spectrum_edit_bkg_row", idx))
                                        .variant(if selected {
                                            Variant::look(Emphasis::Soft, Tone::Accent)
                                        } else {
                                            Variant::GHOST
                                        })
                                        .show(ui);
                                    if resp.clicked() {
                                        self.selected_bkg_row = Some(idx);
                                    }
                                    if resp.double_clicked() {
                                        self.selected_bkg_row = Some(idx);
                                        self.pending_bkg = Some(cand.to_pending());
                                    }
                                    ui.label(cand.live_time());
                                    Text::new(cand.source_label().to_owned())
                                        .shade(Shade::Muted)
                                        .show(ui);
                                    ui.end_row();
                                }
                            });
                    });
            });
    }

    fn render_footer(
        &mut self,
        ui: &mut egui::Ui,
        current_name: &str,
        spec: &luracs_domain::Spectrum,
        spectrum_manager: &SpectrumManager,
    ) -> bool {
        ui.add_space(4.0);
        let mut ok_clicked = false;
        let mut cancel_clicked = false;
        render_footer_bar(
            ui,
            |_| {},
            |ui| {
                if Button::new("Cancel")
                    .variant(Variant::SECONDARY)
                    .show(ui)
                    .clicked()
                {
                    cancel_clicked = true;
                }
                if Button::new("OK")
                    .variant(Variant::PRIMARY)
                    .show(ui)
                    .clicked()
                {
                    ok_clicked = true;
                }
            },
        );

        if cancel_clicked {
            self.sync_from_spectrum(current_name, spec);
            true
        } else if ok_clicked {
            self.commit_ok(current_name, spec, spectrum_manager)
        } else {
            false
        }
    }

    fn render_instrument_buttons(
        &mut self,
        ui: &mut egui::Ui,
        displayed_instr_name: &str,
        instruments: &[String],
    ) {
        ui.horizontal_wrapped(|ui| {
            let can_select = self
                .selected_instrument_row
                .is_some_and(|idx| idx < instruments.len());
            if Button::new("Select")
                .variant(Variant::SECONDARY)
                .enabled(can_select)
                .show(ui)
                .clicked()
                && let Some(idx) = self.selected_instrument_row
                && let Some(instr) = instruments.get(idx)
            {
                self.pending_instrument = Some(PendingInstrument::Set(instr.clone()));
            }
            if Button::new("Clear Instrument")
                .variant(Variant::SECONDARY)
                .enabled(!displayed_instr_name.is_empty())
                .show(ui)
                .clicked()
            {
                self.pending_instrument = Some(PendingInstrument::Clear);
                self.selected_instrument_row = None;
            }
        });
    }

    fn render_instrument_list(&mut self, ui: &mut egui::Ui, field_w: f32, instruments: &[String]) {
        egui::Frame::group(ui.style())
            .inner_margin(egui::Margin::same(4))
            .show(ui, |ui| {
                ui.set_min_width((field_w - 10.0).max(120.0));
                egui::ScrollArea::vertical()
                    .id_salt("spectrum_edit_instrument_list")
                    .max_height(128.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if instruments.is_empty() {
                            Text::new("No instruments in library.")
                                .shade(Shade::Muted)
                                .show(ui);
                            return;
                        }
                        for (idx, instr) in instruments.iter().enumerate() {
                            let selected = self.selected_instrument_row == Some(idx);
                            let resp = Button::new(instr.clone())
                                .id_salt(("spectrum_edit_instrument_row", idx))
                                .variant(if selected {
                                    Variant::look(Emphasis::Soft, Tone::Accent)
                                } else {
                                    Variant::GHOST
                                })
                                .sizing(Sizing::FillWidth)
                                .show(ui);
                            if resp.clicked() {
                                self.selected_instrument_row = Some(idx);
                            }
                            if resp.double_clicked() {
                                self.selected_instrument_row = Some(idx);
                                self.pending_instrument =
                                    Some(PendingInstrument::Set(instr.clone()));
                            }
                        }
                    });
            });
    }

    fn render_instrument_row(
        &mut self,
        ui: &mut egui::Ui,
        layout: RowLayout,
        displayed_instr_name: &str,
        instruments: &[String],
    ) {
        ui.horizontal_top(|ui| {
            render_row_label(ui, layout.label_w, "Instrument");
            ui.vertical(|ui| {
                ui.set_max_width(layout.field_w);

                let mut instr_display = displayed_instr_name.to_owned();
                TextField::new("Instrument", Bind::bound(&mut instr_display))
                    .id_salt("spectrum_edit_instr_display")
                    .placeholder("No instrument assigned")
                    .read_only(true)
                    .sizing(Sizing::FillWidth)
                    .show(ui);
                ui.add_space(4.0);

                self.render_instrument_buttons(ui, displayed_instr_name, instruments);
                ui.add_space(4.0);
                self.render_instrument_list(ui, layout.field_w, instruments);
            });
        });
    }

    fn render_metadata_rows(&mut self, ui: &mut egui::Ui, layout: RowLayout) {
        let target_key = self.target_spectrum.clone().unwrap_or_default();
        ui.horizontal(|ui| {
            render_row_label(ui, layout.label_w, "Spectrum Name");
            ui.vertical(|ui| {
                ui.set_max_width(layout.field_w);
                TextField::new("Spectrum Name", Bind::bound(&mut self.name_draft))
                    .id_salt("spectrum_edit_name")
                    .edit_target(&target_key)
                    .sizing(Sizing::FillWidth)
                    .show(ui);
            });
        });
        ui.add_space(6.0);

        ui.horizontal_top(|ui| {
            render_row_label(ui, layout.label_w, "Remark");
            ui.vertical(|ui| {
                ui.set_max_width(layout.field_w);
                TextField::new("Remark", Bind::bound(&mut self.remark_draft))
                    .id_salt("spectrum_edit_remark")
                    .edit_target(&target_key)
                    .lines(4)
                    .wraps()
                    .placeholder("Optional measurement remark...")
                    .sizing(Sizing::FillWidth)
                    .show(ui);
            });
        });
        ui.add_space(6.0);

        ui.horizontal_top(|ui| {
            render_row_label(ui, layout.label_w, "Calibration");
            ui.vertical(|ui| {
                ui.set_max_width(layout.field_w);
                TextField::new("Calibration", Bind::bound(&mut self.calibration_draft))
                    .id_salt("spectrum_edit_calibration")
                    .edit_target(&target_key)
                    .mono()
                    .lines(4)
                    .placeholder("a0 = 0.0\na1 = 1.0\na2 = 0.0")
                    .sizing(Sizing::FillWidth)
                    .show(ui);
                if let Some(err) = &self.calibration_error {
                    ui.label(
                        egui::RichText::new(err)
                            .small()
                            .color(ui.visuals().error_fg_color),
                    );
                }
            });
        });
        ui.add_space(8.0);
    }

    fn render_target_switcher(
        &mut self,
        ui: &mut egui::Ui,
        names: &[String],
        active_name: &str,
        spectrum_manager: &SpectrumManager,
    ) {
        if names.len() <= 1 {
            return;
        }
        let mut chosen = active_name.to_owned();
        ui.horizontal(|ui| {
            Text::new("Editing Spectrum:").shade(Shade::Muted).show(ui);
            CraftSelect::pairs(
                "spectrum_edit_target_select",
                &mut chosen,
                names.iter().map(|name| (name.clone(), name.as_str())),
            )
            .a11y_label("Spectrum to edit")
            .width(ui.available_width().clamp(140.0, 280.0))
            .show(ui);
        });
        ui.add_space(6.0);
        if chosen != active_name
            && let Some(spec) = spectrum_manager.spectrum_registry.get(&chosen)
        {
            self.sync_from_spectrum(&chosen, spec);
        }
    }

    fn reset_drafts(&mut self) {
        self.name_draft.clear();
        self.remark_draft.clear();
        self.calibration_draft.clear();
        self.calibration_initial.clear();
        self.calibration_error = None;
        self.selected_bkg_row = None;
        self.pending_bkg = None;
        self.selected_instrument_row = None;
        self.pending_instrument = None;
    }

    fn resolve_active_name(
        &mut self,
        names: &[String],
        spectrum_manager: &SpectrumManager,
    ) -> String {
        match self.target_spectrum.as_deref() {
            Some(name) if spectrum_manager.spectrum_registry.contains_key(name) => name.to_owned(),
            _ => {
                let first = names.first().cloned().unwrap_or_default();
                if let Some(spec) = spectrum_manager.spectrum_registry.get(&first) {
                    self.sync_from_spectrum(&first, spec);
                }
                first
            }
        }
    }

    fn resolve_displayed_bkg_name(&self, spec: &luracs_domain::Spectrum) -> String {
        let current_bkg_name = spec.background.as_ref().map(|bkg| {
            bkg.spectrum_name
                .as_deref()
                .filter(|name| !name.trim().is_empty())
                .unwrap_or("Loaded Background")
                .to_owned()
        });
        match self.pending_bkg.as_ref() {
            Some(PendingBackground::Clear) => String::new(),
            Some(
                PendingBackground::FromLoaded(name) | PendingBackground::FromLibrary { name, .. },
            ) => name.clone(),
            _ => current_bkg_name.unwrap_or_default(),
        }
    }

    fn resolve_displayed_instr_name(&self, spec: &luracs_domain::Spectrum) -> String {
        let current_instr_name = spec
            .instrument
            .as_ref()
            .map(|inst| inst.name.clone())
            .or_else(|| spec.instrument_model.clone())
            .unwrap_or_default();
        match &self.pending_instrument {
            Some(PendingInstrument::Set(key)) => key.clone(),
            Some(PendingInstrument::Clear) => String::new(),
            None => current_instr_name,
        }
    }

    fn resolve_preview_y<'mgr>(
        &self,
        bkg_candidates: &[BackgroundCandidate],
        spec: &'mgr luracs_domain::Spectrum,
        spectrum_manager: &'mgr SpectrumManager,
    ) -> Option<&'mgr [f64]> {
        match self.pending_bkg.as_ref() {
            Some(PendingBackground::Clear) => None,
            Some(PendingBackground::FromLoaded(name)) => spectrum_manager
                .spectrum_registry
                .get(name)
                .and_then(|loaded| loaded.foreground.as_ref())
                .and_then(|fg| fg.y_axis.as_slice()),
            _ => self
                .selected_bkg_row
                .and_then(|idx| bkg_candidates.get(idx))
                .and_then(|cand| match cand {
                    BackgroundCandidate::Loaded { name, .. } => spectrum_manager
                        .spectrum_registry
                        .get(name)
                        .and_then(|loaded| loaded.foreground.as_ref())
                        .and_then(|fg| fg.y_axis.as_slice()),
                    BackgroundCandidate::Library { .. } => None,
                })
                .or_else(|| {
                    spec.background
                        .as_ref()
                        .and_then(|bkg| bkg.y_axis.as_slice())
                }),
        }
    }

    fn sync_from_spectrum(&mut self, name: &str, spec: &luracs_domain::Spectrum) {
        self.target_spectrum = Some(name.to_owned());
        name.clone_into(&mut self.name_draft);
        self.remark_draft.clone_from(&spec.remark);
        self.calibration_initial =
            format_calibration_lines(spec.calibration_coefficients.as_deref());
        self.calibration_draft.clone_from(&self.calibration_initial);
        self.calibration_error = None;
        self.selected_bkg_row = None;
        self.pending_bkg = Some(PendingBackground::Unchanged);
        self.selected_instrument_row = None;
        self.pending_instrument = None;
    }
}

/// Draws a lightweight filled blue histogram preview of `y_data` inside a framed canvas.
fn draw_background_preview(ui: &mut egui::Ui, y_data: Option<&[f64]>, width: f32, height: f32) {
    let (rect, _resp) = ui.allocate_exact_size(Vec2::new(width, height), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let visuals = ui.visuals();

    painter.rect_filled(rect, CornerRadius::same(4), visuals.extreme_bg_color);
    painter.rect_stroke(
        rect,
        CornerRadius::same(4),
        visuals.widgets.noninteractive.bg_stroke,
        egui::StrokeKind::Inside,
    );

    let plot_rect = rect.shrink2(Vec2::new(8.0, 8.0));
    if plot_rect.width() <= 4.0 || plot_rect.height() <= 4.0 {
        return;
    }

    let grid_stroke = Stroke::new(
        1.0,
        visuals
            .widgets
            .noninteractive
            .bg_stroke
            .color
            .linear_multiply(0.45),
    );
    for row_idx in 1_u8..4_u8 {
        let y_pos = plot_rect
            .height()
            .mul_add(f32::from(row_idx) / 4.0, plot_rect.top());
        painter.line_segment(
            [
                Pos2::new(plot_rect.left(), y_pos),
                Pos2::new(plot_rect.right(), y_pos),
            ],
            grid_stroke,
        );
    }
    for col_idx in 1_u8..5_u8 {
        let x_pos = plot_rect
            .width()
            .mul_add(f32::from(col_idx) / 5.0, plot_rect.left());
        painter.line_segment(
            [
                Pos2::new(x_pos, plot_rect.top()),
                Pos2::new(x_pos, plot_rect.bottom()),
            ],
            grid_stroke,
        );
    }

    let Some(y_slice) = y_data.filter(|slice| !slice.is_empty()) else {
        painter.text(
            plot_rect.center(),
            egui::Align2::CENTER_CENTER,
            "No background preview",
            egui::TextStyle::Small.resolve(ui.style()),
            visuals.weak_text_color(),
        );
        return;
    };

    let y_max = y_slice
        .iter()
        .copied()
        .filter(|val| val.is_finite() && *val > 0.0_f64)
        .fold(0.0_f64, f64::max);
    if y_max <= 0.0_f64 {
        return;
    }

    // Downsample to ~1 column per pixel for crisp, fast rendering.
    let cols = crate::f64_to_usize_saturating(f64::from(plot_rect.width().floor())).clamp(1, 512);
    let len = y_slice.len();
    let fill_color = Color32::from_rgb(0x1E, 0x62, 0xE8);
    let cols_u16 = u16::try_from(cols).unwrap_or(512);
    let col_w = plot_rect.width() / f32::from(cols_u16);

    for col in 0..cols {
        let start = col.saturating_mul(len).checked_div(cols).unwrap_or(0);
        let end = col
            .saturating_add(1)
            .saturating_mul(len)
            .checked_div(cols)
            .unwrap_or(len)
            .max(start.saturating_add(1))
            .min(len);
        let peak = y_slice
            .get(start..end)
            .unwrap_or(&[])
            .iter()
            .copied()
            .filter(|val| val.is_finite() && *val > 0.0_f64)
            .fold(0.0_f64, f64::max);
        let frac = crate::f64_to_f32((peak / y_max).clamp(0.0_f64, 1.0_f64));
        if frac > 0.0 {
            let col_u16 = u16::try_from(col).unwrap_or(512);
            let x0 = f32::from(col_u16).mul_add(col_w, plot_rect.left());
            let x1 = (x0 + col_w.max(1.0)).min(plot_rect.right());
            let top = frac.mul_add(-plot_rect.height(), plot_rect.bottom());
            painter.rect_filled(
                Rect::from_min_max(Pos2::new(x0, top), Pos2::new(x1, plot_rect.bottom())),
                CornerRadius::ZERO,
                fill_color,
            );
        }
    }
}

/// Formats polynomial calibration coefficients (stored highest-degree first) into
/// ascending `a0 = ...`, `a1 = ...`, `a2 = ...` lines.
#[must_use]
fn format_calibration_lines(coeffs: Option<&[f64]>) -> String {
    let Some(coeffs) = coeffs else {
        return String::new();
    };
    coeffs
        .iter()
        .rev()
        .enumerate()
        .map(|(power, val)| format!("a{power} = {val:.7}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn format_hms(secs: f64) -> String {
    if !secs.is_finite() || secs < 0.0_f64 {
        return "0:00:00".to_owned();
    }
    let total = crate::f64_to_u64_saturating(secs.round());
    let hours = total / 3600;
    let mins = (total % 3600) / 60;
    let rem_secs = total % 60;
    format!("{hours}:{mins:02}:{rem_secs:02}")
}

/// Parses ascending `a0 = ...` / `a1 = ...` / `a2 = ...` (or bare numeric lines)
/// into highest-degree-first polynomial coefficients for [`AppCommand::CalibrateSpectrum`].
fn parse_calibration_lines(text: &str) -> Result<Vec<f64>, String> {
    let mut ascending: Vec<f64> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let val_str = line.split_once('=').map_or(line, |(_, rhs)| rhs).trim();
        let val = val_str
            .parse::<f64>()
            .map_err(|err| format!("Invalid coefficient {val_str:?}: {err}"))?;
        if !val.is_finite() {
            return Err("Coefficients must be finite numbers".to_owned());
        }
        ascending.push(val);
    }
    if ascending.len() < 2 {
        return Err("Enter at least a0 and a1 (2 coefficients)".to_owned());
    }
    ascending.reverse();
    Ok(ascending)
}

fn render_row_label(ui: &mut egui::Ui, label_w: f32, text: &'static str) {
    ui.allocate_ui_with_layout(
        Vec2::new(label_w, 24.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            Text::new(text).shade(Shade::Muted).show(ui);
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calibration_lines_roundtrip_highest_degree_first() {
        let coeffs = [0.000_370_5_f64, 2.369_497_5_f64, 4.258_308_9_f64];
        let text = format_calibration_lines(Some(&coeffs));
        assert!(text.contains("a0 = 4.2583089"));
        assert!(text.contains("a1 = 2.3694975"));
        assert!(text.contains("a2 = 0.0003705"));

        let parsed = parse_calibration_lines(&text).expect("valid calibration lines");
        assert_eq!(parsed.len(), 3);
        for (actual, expected) in parsed.iter().zip(coeffs.iter()) {
            assert!((actual - expected).abs() < 1e-9_f64);
        }

        drop(parse_calibration_lines("a0 = 1.0").unwrap_err());
        drop(parse_calibration_lines("a0 = nope\na1 = 1.0").unwrap_err());
    }

    #[test]
    fn spectrum_edit_window_renders_empty_state() {
        use std::path::Path;

        use egui_kittest::Harness;
        use luracs_core::theme::ColorScheme;

        let dir = std::env::temp_dir().join(format!("luracs_spec_edit_{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let sm = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            Path::new("/nonexistent"),
        )
        .unwrap();
        let noop = || -> luracs_core::SaveFn { Box::new(|_| Err("noop".into())) };
        let io = IoManager::new(&dir, dir.clone(), false, noop(), noop(), noop(), noop());

        let mut win = SpectrumEditWindow::new();
        win.open_for_spectrum("Missing".to_owned());

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(640.0, 480.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (win, sm, io): &mut (SpectrumEditWindow, SpectrumManager, IoManager)| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let _ = win.render(ui, sm, io);
                    });
                },
                (win, sm, io),
            );
        harness.run();
        drop(std::fs::remove_dir_all(&dir));
    }
}
