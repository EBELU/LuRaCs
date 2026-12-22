//! Dockable Spectrum Edit workbench panel for editing a spectrum's name,
//! remark, energy calibration coefficients, attached background (with mini
//! preview plot and loaded/library picker), and instrument assignment.

use std::path::PathBuf;

use craft_theme::Variant;
use craft_ui_contract::contract::{Props as _, Show as _};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::display::{Shade, Text};
use craft_ui_widgets::notices::{Notice, NoticeLayout};
use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, Stroke, Vec2};
use luracs_core::{AppCommand, IoManager, SpectrumManager};
use luracs_egui_kit::chrome::render_footer_bar;
use luracs_egui_kit::events::GuiAction;
use luracs_egui_kit::widgets::CraftSelect;

/// Formats polynomial calibration coefficients (stored highest-degree first) into
/// ascending `a0 = ...`, `a1 = ...`, `a2 = ...` lines.
#[must_use]
pub fn format_calibration_lines(coeffs: Option<&[f64]>) -> String {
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

/// Parses ascending `a0 = ...` / `a1 = ...` / `a2 = ...` (or bare numeric lines)
/// into highest-degree-first polynomial coefficients for [`AppCommand::CalibrateSpectrum`].
pub fn parse_calibration_lines(text: &str) -> Result<Vec<f64>, String> {
    let mut ascending: Vec<f64> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let val_str = line.split_once('=').map_or(line, |(_, rhs)| rhs).trim();
        let val = val_str
            .parse::<f64>()
            .map_err(|_| format!("Invalid coefficient: {val_str:?}"))?;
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

fn format_hms(secs: f64) -> String {
    if !secs.is_finite() || secs < 0.0 {
        return "0:00:00".to_owned();
    }
    let total = secs.round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    format!("{h}:{m:02}:{s:02}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BackgroundCandidate {
    Loaded {
        name: String,
        live_time: String,
        instrument: String,
    },
    Library {
        name: String,
        path: PathBuf,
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PendingBackground {
    Unchanged,
    Clear,
    FromLoaded(String),
    FromLibrary { name: String, path: PathBuf },
}

/// Dockable Spectrum Edit workbench panel.
#[derive(Default)]
pub struct SpectrumEditWindow {
    /// Currently edited spectrum key in `SpectrumManager`.
    target_spectrum: Option<String>,
    /// Draft fields synchronized from `target_spectrum`.
    name_draft: String,
    remark_draft: String,
    calibration_draft: String,
    calibration_initial: String,
    calibration_error: Option<String>,
    /// Highlighted row in the background candidates table.
    selected_bkg_row: Option<usize>,
    /// Staged background change applied on OK.
    pending_bkg: Option<PendingBackground>,
    /// Highlighted row in the instrument list.
    selected_instrument_row: Option<usize>,
    /// Staged instrument key (`None` = unchanged, `Some(None)` = clear, `Some(Some(k))` = set).
    pending_instrument: Option<Option<String>>,
    /// Outbound GUI actions and core commands queued during `render`.
    pub gui_actions: luracs_egui_kit::GuiActionQueue,
}

impl SpectrumEditWindow {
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

    fn sync_from_spectrum(&mut self, name: &str, spec: &luracs_domain::Spectrum) {
        self.target_spectrum = Some(name.to_owned());
        self.name_draft = name.to_owned();
        self.remark_draft = spec.remark.clone();
        self.calibration_initial =
            format_calibration_lines(spec.calibration_coefficients.as_deref());
        self.calibration_draft = self.calibration_initial.clone();
        self.calibration_error = None;
        self.selected_bkg_row = None;
        self.pending_bkg = Some(PendingBackground::Unchanged);
        self.selected_instrument_row = None;
        self.pending_instrument = None;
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
                craft_theme::variant::Tone::Neutral,
                "Import a spectrum or connect a detector to edit its metadata, calibration, background, or instrument.",
            )
            .layout(NoticeLayout::Centred)
            .title("No spectra loaded")
            .show(ui);
            return false;
        }

        // Ensure target_spectrum points to an existing loaded spectrum.
        let active_name = match self.target_spectrum.as_deref() {
            Some(name) if spectrum_manager.spectrum_registry.contains_key(name) => name.to_owned(),
            _ => {
                let first = names[0].clone();
                if let Some(spec) = spectrum_manager.spectrum_registry.get(&first) {
                    self.sync_from_spectrum(&first, spec);
                }
                first
            }
        };

        // First-time sync after `open_for_spectrum`.
        if self.pending_bkg.is_none()
            && let Some(spec) = spectrum_manager.spectrum_registry.get(&active_name)
        {
            self.sync_from_spectrum(&active_name, spec);
        }

        // Spectrum switcher when more than one spectrum is loaded.
        if names.len() > 1 {
            let mut chosen = active_name.clone();
            ui.horizontal(|ui| {
                Text::new("Editing Spectrum:").shade(Shade::Muted).show(ui);
                CraftSelect::pairs(
                    "spectrum_edit_target_select",
                    &mut chosen,
                    names.iter().map(|n| (n.clone(), n.as_str())),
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

        let current_name = self
            .target_spectrum
            .clone()
            .unwrap_or_else(|| active_name.clone());
        let Some(spec) = spectrum_manager.spectrum_registry.get(&current_name) else {
            return false;
        };

        // Gather background candidates (loaded spectra with matching channels + Data Library files).
        let mut bkg_candidates: Vec<BackgroundCandidate> = Vec::new();
        for n in &names {
            if n == &current_name {
                continue;
            }
            if let Some(other) = spectrum_manager.spectrum_registry.get(n)
                && other.channels == spec.channels
                && let Some(fg) = other.foreground.as_ref()
            {
                let instrument = other
                    .instrument
                    .as_ref()
                    .map(|i| i.name.clone())
                    .or_else(|| other.instrument_model.clone())
                    .unwrap_or_default();
                bkg_candidates.push(BackgroundCandidate::Loaded {
                    name: n.clone(),
                    live_time: format_hms(fg.live_time),
                    instrument,
                });
            }
        }
        let mut lib_paths: Vec<(String, PathBuf)> = io_manager
            .file_index
            .spectrum
            .paths()
            .filter_map(|p| Some((p.file_stem()?.to_string_lossy().into_owned(), p.clone())))
            .collect();
        lib_paths.sort_by(|a, b| a.0.cmp(&b.0));
        for (stem, path) in lib_paths {
            bkg_candidates.push(BackgroundCandidate::Library { name: stem, path });
        }

        let mut instruments = io_manager
            .unique_instrument_library
            .get_instrument_names();
        instruments.sort();

        // Determine displayed background name & preview curve.
        let current_bkg_name = spec.background.as_ref().map(|b| {
            b.spectrum_name
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("Loaded Background")
                .to_owned()
        });
        let displayed_bkg_name = match self.pending_bkg.as_ref() {
            Some(PendingBackground::Clear) => String::new(),
            Some(PendingBackground::FromLoaded(n)) => n.clone(),
            Some(PendingBackground::FromLibrary { name, .. }) => name.clone(),
            _ => current_bkg_name.unwrap_or_default(),
        };

        let preview_y: Option<&[f64]> = match self.pending_bkg.as_ref() {
            Some(PendingBackground::Clear) => None,
            Some(PendingBackground::FromLoaded(n)) => spectrum_manager
                .spectrum_registry
                .get(n)
                .and_then(|s| s.foreground.as_ref())
                .and_then(|fg| fg.y_axis.as_slice()),
            _ => {
                // If user highlighted a loaded candidate, preview it; otherwise show attached background.
                self.selected_bkg_row
                    .and_then(|idx| bkg_candidates.get(idx))
                    .and_then(|cand| match cand {
                        BackgroundCandidate::Loaded { name, .. } => spectrum_manager
                            .spectrum_registry
                            .get(name)
                            .and_then(|s| s.foreground.as_ref())
                            .and_then(|fg| fg.y_axis.as_slice()),
                        BackgroundCandidate::Library { .. } => None,
                    })
                    .or_else(|| {
                        spec.background
                            .as_ref()
                            .and_then(|b| b.y_axis.as_slice())
                    })
            }
        };

        let current_instr_name = spec
            .instrument
            .as_ref()
            .map(|i| i.name.clone())
            .or_else(|| spec.instrument_model.clone())
            .unwrap_or_default();
        let displayed_instr_name = match &self.pending_instrument {
            Some(Some(k)) => k.clone(),
            Some(None) => String::new(),
            None => current_instr_name,
        };

        let mut close_requested = false;
        let label_w = 112.0;

        // Reserve space at the bottom for the Cancel / OK footer bar.
        let footer_h = 38.0;
        let scroll_h = (ui.available_height() - footer_h).max(160.0);

        egui::ScrollArea::vertical()
            .id_salt("spectrum_edit_scroll")
            .max_height(scroll_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let inner_w = ui.available_width();
                ui.set_max_width(inner_w);
                let field_w = (inner_w - label_w - 16.0).max(160.0);

                // 1. Spectrum Name
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(label_w, 24.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            Text::new("Spectrum Name").shade(Shade::Muted).show(ui);
                        },
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut self.name_draft)
                            .id_salt("spectrum_edit_name")
                            .desired_width(field_w),
                    );
                });
                ui.add_space(6.0);

                // 2. Remark
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(label_w, 24.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            Text::new("Remark").shade(Shade::Muted).show(ui);
                        },
                    );
                    ui.add(
                        egui::TextEdit::multiline(&mut self.remark_draft)
                            .id_salt("spectrum_edit_remark")
                            .desired_rows(4)
                            .desired_width(field_w)
                            .hint_text("Optional measurement remark..."),
                    );
                });
                ui.add_space(6.0);

                // 3. Calibration
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(label_w, 24.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            Text::new("Calibration").shade(Shade::Muted).show(ui);
                        },
                    );
                    ui.vertical(|ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.calibration_draft)
                                .id_salt("spectrum_edit_calibration")
                                .code_editor()
                                .desired_rows(4)
                                .desired_width(field_w)
                                .hint_text("a0 = 0.0\na1 = 1.0\na2 = 0.0"),
                        );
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

                // 4. Background
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(label_w, 24.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            Text::new("Background").shade(Shade::Muted).show(ui);
                        },
                    );
                    ui.vertical(|ui| {
                        ui.set_max_width(field_w);

                        // Attached / selected background name box
                        let mut bkg_display = displayed_bkg_name.clone();
                        ui.add_enabled(
                            false,
                            egui::TextEdit::singleline(&mut bkg_display)
                                .desired_width(field_w)
                                .hint_text("No background attached"),
                        );
                        ui.add_space(4.0);

                        // Mini background preview histogram
                        draw_background_preview(ui, preview_y, field_w, 132.0);
                        ui.add_space(4.0);

                        // Select / Import / Clear Bkg buttons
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
                                self.pending_bkg = Some(match cand {
                                    BackgroundCandidate::Loaded { name, .. } => {
                                        PendingBackground::FromLoaded(name.clone())
                                    }
                                    BackgroundCandidate::Library { name, path } => {
                                        PendingBackground::FromLibrary {
                                            name: name.clone(),
                                            path: path.clone(),
                                        }
                                    }
                                });
                            }
                            if Button::new("Import")
                                .variant(Variant::SECONDARY)
                                .show(ui)
                                .clicked()
                            {
                                self.gui_actions.push(GuiAction::OpenImportBackgroundDialog(
                                    current_name.clone(),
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
                        ui.add_space(4.0);

                        // Background spectrum table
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
                                        } else {
                                            egui::Grid::new("spectrum_edit_bkg_grid")
                                                .num_columns(3)
                                                .striped(true)
                                                .spacing([14.0, 4.0])
                                                .show(ui, |ui| {
                                                    Text::new("Spectrum")
                                                        .shade(Shade::Muted)
                                                        .show(ui);
                                                    Text::new("Live Time")
                                                        .shade(Shade::Muted)
                                                        .show(ui);
                                                    Text::new("Source")
                                                        .shade(Shade::Muted)
                                                        .show(ui);
                                                    ui.end_row();

                                                    for (idx, cand) in
                                                        bkg_candidates.iter().enumerate()
                                                    {
                                                        let selected =
                                                            self.selected_bkg_row == Some(idx);
                                                        let resp = ui.selectable_label(
                                                            selected,
                                                            cand.display_name(),
                                                        );
                                                        if resp.clicked() {
                                                            self.selected_bkg_row = Some(idx);
                                                        }
                                                        if resp.double_clicked() {
                                                            self.selected_bkg_row = Some(idx);
                                                            self.pending_bkg = Some(match cand {
                                                                BackgroundCandidate::Loaded {
                                                                    name,
                                                                    ..
                                                                } => PendingBackground::FromLoaded(
                                                                    name.clone(),
                                                                ),
                                                                BackgroundCandidate::Library {
                                                                    name,
                                                                    path,
                                                                } => PendingBackground::FromLibrary {
                                                                    name: name.clone(),
                                                                    path: path.clone(),
                                                                },
                                                            });
                                                        }
                                                        ui.label(cand.live_time());
                                                        Text::new(cand.source_label().to_owned())
                                                            .shade(Shade::Muted)
                                                            .show(ui);
                                                        ui.end_row();
                                                    }
                                                });
                                        }
                                    });
                            });
                    });
                });
                ui.add_space(8.0);

                // 5. Instrument
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(label_w, 24.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            Text::new("Instrument").shade(Shade::Muted).show(ui);
                        },
                    );
                    ui.vertical(|ui| {
                        ui.set_max_width(field_w);

                        let mut instr_display = displayed_instr_name.clone();
                        ui.add_enabled(
                            false,
                            egui::TextEdit::singleline(&mut instr_display)
                                .desired_width(field_w)
                                .hint_text("No instrument assigned"),
                        );
                        ui.add_space(4.0);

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
                                self.pending_instrument = Some(Some(instr.clone()));
                            }
                            if Button::new("Clear Instrument")
                                .variant(Variant::SECONDARY)
                                .enabled(!displayed_instr_name.is_empty())
                                .show(ui)
                                .clicked()
                            {
                                self.pending_instrument = Some(None);
                                self.selected_instrument_row = None;
                            }
                        });
                        ui.add_space(4.0);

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
                                        } else {
                                            for (idx, instr) in instruments.iter().enumerate() {
                                                let selected =
                                                    self.selected_instrument_row == Some(idx);
                                                let resp = ui.selectable_label(selected, instr);
                                                if resp.clicked() {
                                                    self.selected_instrument_row = Some(idx);
                                                }
                                                if resp.double_clicked() {
                                                    self.selected_instrument_row = Some(idx);
                                                    self.pending_instrument =
                                                        Some(Some(instr.clone()));
                                                }
                                            }
                                        }
                                    });
                            });
                    });
                });
            });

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
            self.sync_from_spectrum(&current_name, spec);
            close_requested = true;
        } else if ok_clicked {
            let mut valid = true;

            // Validate calibration first if edited.
            let parsed_cal = if self.calibration_draft != self.calibration_initial {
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
            } else {
                self.calibration_error = None;
                None
            };

            if valid {
                if self.remark_draft != spec.remark {
                    self.gui_actions.push_cmd(AppCommand::SetSpectrumRemark {
                        name: current_name.clone(),
                        remark: self.remark_draft.clone(),
                    });
                }
                if let Some(coefficients) = parsed_cal {
                    self.gui_actions.push_cmd(AppCommand::CalibrateSpectrum {
                        name: current_name.clone(),
                        coefficients,
                    });
                }
                match self.pending_bkg.take() {
                    Some(PendingBackground::Clear) => {
                        self.gui_actions
                            .push_cmd(AppCommand::ClearSpectrumBackground {
                                name: current_name.clone(),
                            });
                    }
                    Some(PendingBackground::FromLoaded(source_name)) => {
                        self.gui_actions
                            .push_cmd(AppCommand::SetSpectrumBackgroundFromLoaded {
                                target_name: current_name.clone(),
                                source_name,
                            });
                    }
                    Some(PendingBackground::FromLibrary { path, .. }) => {
                        self.gui_actions
                            .push_cmd(AppCommand::ImportSpectrumBackgroundFile {
                                target_name: current_name.clone(),
                                path,
                            });
                    }
                    _ => {}
                }
                if let Some(instrument_key) = self.pending_instrument.take() {
                    self.gui_actions
                        .push_cmd(AppCommand::SetSpectrumInstrumentFromLibrary {
                            spectrum_name: current_name.clone(),
                            instrument_key,
                        });
                }
                let trimmed_name = self.name_draft.trim().to_owned();
                if !trimmed_name.is_empty()
                    && trimmed_name != current_name
                    && !spectrum_manager
                        .spectrum_registry
                        .contains_key(&trimmed_name)
                {
                    self.gui_actions.push_cmd(AppCommand::RenameSpectrum {
                        current_name: current_name.clone(),
                        new_name: trimmed_name.clone(),
                    });
                    self.target_spectrum = Some(trimmed_name);
                }
                self.pending_bkg = Some(PendingBackground::Unchanged);
                self.calibration_initial = self.calibration_draft.clone();
                close_requested = true;
            }
        }

        close_requested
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

    // Subtle gridlines
    let grid_stroke = Stroke::new(1.0, visuals.widgets.noninteractive.bg_stroke.color.linear_multiply(0.45));
    for i in 1..4 {
        let y = plot_rect.height().mul_add(i as f32 / 4.0, plot_rect.top());
        painter.line_segment([Pos2::new(plot_rect.left(), y), Pos2::new(plot_rect.right(), y)], grid_stroke);
    }
    for i in 1..5 {
        let x = plot_rect.width().mul_add(i as f32 / 5.0, plot_rect.left());
        painter.line_segment([Pos2::new(x, plot_rect.top()), Pos2::new(x, plot_rect.bottom())], grid_stroke);
    }

    let Some(y) = y_data.filter(|s| !s.is_empty()) else {
        painter.text(
            plot_rect.center(),
            egui::Align2::CENTER_CENTER,
            "No background preview",
            egui::TextStyle::Small.resolve(ui.style()),
            visuals.weak_text_color(),
        );
        return;
    };

    let y_max = y
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v > 0.0)
        .fold(0.0_f64, f64::max);
    if y_max <= 0.0 {
        return;
    }

    // Downsample to ~1 column per pixel for crisp, fast rendering.
    let cols = (plot_rect.width().floor() as usize).clamp(1, 512);
    let n = y.len();
    let fill_color = Color32::from_rgb(0x1E, 0x62, 0xE8);
    let col_w = plot_rect.width() / cols as f32;

    for col in 0..cols {
        let i0 = (col * n) / cols;
        let i1 = (((col + 1) * n) / cols).max(i0 + 1).min(n);
        let peak = y[i0..i1]
            .iter()
            .copied()
            .filter(|v| v.is_finite() && *v > 0.0)
            .fold(0.0_f64, f64::max);
        let frac = (peak / y_max).clamp(0.0, 1.0) as f32;
        if frac > 0.0 {
            let x0 = (col as f32).mul_add(col_w, plot_rect.left());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calibration_lines_roundtrip_highest_degree_first() {
        let coeffs = [0.000_370_5, 2.369_497_5, 4.258_308_9];
        let text = format_calibration_lines(Some(&coeffs));
        assert!(text.contains("a0 = 4.2583089"));
        assert!(text.contains("a1 = 2.3694975"));
        assert!(text.contains("a2 = 0.0003705"));

        let parsed = parse_calibration_lines(&text).expect("valid calibration lines");
        assert_eq!(parsed.len(), 3);
        for (a, b) in parsed.iter().zip(coeffs.iter()) {
            assert!((a - b).abs() < 1e-9);
        }

        assert!(parse_calibration_lines("a0 = 1.0").is_err());
        assert!(parse_calibration_lines("a0 = nope\na1 = 1.0").is_err());
    }
}
