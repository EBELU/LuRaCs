//! Data Library window.
//!
//! Port of `luracs.gui.windows.data_library.DataLibrary`.
//! Renders as a multi-viewport native OS window with 5 library tabs:
//! - Spectrum Library
//! - Spectrogram Library
//! - ROI Library
//! - Instruments (Unique)
//! - Generic Instruments
//!
//! Features:
//! - Pinned bottom button bar with action handlers (Load, Export, Delete, Close).
//! - Viewport immediate mode (`.with_resizable(false)`).
//! - Support for single and multi-selection, file export (XML, CSV, XLSX, SQLite DB),
//!   and deletion with confirmation.

mod export;
mod modals;
mod tabs;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::path::PathBuf;

use crate::gui::widgets::table_sort::{SortDir, SortState};

use eframe::egui::{self, Color32};

use crate::gui::events::DataLibraryTab;
use crate::gui::{GuiAction, PendingFileSlot};
use luracs_core::settings::{SharedSettings, SharedSettingsExt};
use luracs_core::spectrogram::{Spectrogram, SpectrogramConfig, SpectrogramMode};
use luracs_core::{
    AppCommand, ImportOptions, IndexKind, IoManager, SpectrogramManager, SpectrumImportBundle,
    SpectrumManager,
};
use luracs_io::XmlParser;

enum PendingExport {
    Copy {
        selected: Vec<PathBuf>,
        ext: String,
    },
    CsvSpectrum {
        selected: Vec<PathBuf>,
    },
    XlsxSpectrum {
        selected: Vec<PathBuf>,
    },
    XlsxSpectrogram {
        selected: Vec<PathBuf>,
        export_spectrum_data: bool,
    },
}

pub const VIEWPORT_ID: &str = "data_library_window";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuickLoad {
    Spectrum(PathBuf),
    Spectrogram(PathBuf),
    Roi(PathBuf),
}

// ---------------------------------------------------------------------------
// Modals State
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum PendingDelete {
    Paths {
        kind: DataLibraryTab,
        paths: Vec<PathBuf>,
    },
    Instruments {
        kind: DataLibraryTab,
        keys: Vec<String>,
    },
}

#[derive(Debug, Clone)]
struct EditSpectrumState {
    path: PathBuf,
    name: String,
    remark: String,
}

#[derive(Debug, Clone)]
struct EditSpectrogramState {
    path: PathBuf,
    name: String,
}

#[derive(Debug, Clone)]
struct EditRoiState {
    path: PathBuf,
    name: String,
}

#[derive(Debug, Clone)]
struct EditInstrumentState {
    is_new: bool,
    is_unique: bool,
    key: Option<String>,
    name: String,
    model: String,
    manufacturer: String,
    remark: String,
    selected_generic_template: Option<String>,
}

// ---------------------------------------------------------------------------
// DataLibraryWindow
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SpectrumLibCol {
    Name,
    Date,
    LiveTime,
    Background,
    Rois,
    Instrument,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SpectrogramLibCol {
    Name,
    StartDate,
    EndDate,
    Duration,
    Instrument,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RoiLibCol {
    Name,
    Rois,
    Regions,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UniqueInstrCol {
    Name,
    Model,
    Calibration,
    Resolution,
    Efficiency,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GenericInstrCol {
    Model,
    Resolution,
    Efficiency,
}

pub struct DataLibraryWindow {
    pub open: bool,
    pub active_tab: DataLibraryTab,
    pub needs_refresh: bool,

    // Sort state per tab
    pub(super) spectrum_sort: SortState<SpectrumLibCol>,
    pub(super) spectrogram_sort: SortState<SpectrogramLibCol>,
    pub(super) roi_sort: SortState<RoiLibCol>,
    pub(super) unique_instr_sort: SortState<UniqueInstrCol>,
    pub(super) generic_instr_sort: SortState<GenericInstrCol>,

    // Selections per tab
    pub selected_spectrums: BTreeSet<PathBuf>,
    pub selected_spectrograms: BTreeSet<PathBuf>,
    pub selected_rois: BTreeSet<PathBuf>,
    pub selected_unique_instruments: BTreeSet<String>,
    pub selected_generic_instruments: BTreeSet<String>,

    // Tab options
    pub load_instrument: bool,
    pub load_rois: bool,
    pub export_spectrum_data: bool,

    // User feedback
    status_message: Option<(String, bool)>,

    // Modals
    pending_delete: Option<PendingDelete>,
    edit_spectrum: Option<EditSpectrumState>,
    edit_spectrogram: Option<EditSpectrogramState>,
    edit_roi: Option<EditRoiState>,
    edit_instrument: Option<EditInstrumentState>,
    export_slot: PendingFileSlot<Option<PathBuf>>,
    pending_export: Option<PendingExport>,
    pub gui_actions: crate::gui::GuiActionQueue,
}

impl Default for DataLibraryWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl DataLibraryWindow {
    pub fn new() -> Self {
        Self {
            open: false,
            active_tab: DataLibraryTab::Spectrum,
            needs_refresh: true,
            spectrum_sort: SortState::new(SpectrumLibCol::Date, SortDir::Desc),
            spectrogram_sort: SortState::new(SpectrogramLibCol::StartDate, SortDir::Desc),
            roi_sort: SortState::new(RoiLibCol::Name, SortDir::Asc),
            unique_instr_sort: SortState::new(UniqueInstrCol::Name, SortDir::Asc),
            generic_instr_sort: SortState::new(GenericInstrCol::Model, SortDir::Asc),
            selected_spectrums: BTreeSet::new(),
            selected_spectrograms: BTreeSet::new(),
            selected_rois: BTreeSet::new(),
            selected_unique_instruments: BTreeSet::new(),
            selected_generic_instruments: BTreeSet::new(),
            load_instrument: true,
            load_rois: true,
            export_spectrum_data: false,
            status_message: None,
            pending_delete: None,
            edit_spectrum: None,
            edit_spectrogram: None,
            edit_roi: None,
            edit_instrument: None,
            export_slot: PendingFileSlot::default(),
            pending_export: None,
            gui_actions: crate::gui::GuiActionQueue::new(),
        }
    }
    pub const fn open(&mut self) {
        self.open = true;
        self.needs_refresh = true;
    }
    pub const fn open_tab(&mut self, tab: usize) {
        self.open = true;
        self.needs_refresh = true;
        self.active_tab = match tab {
            1 => DataLibraryTab::Spectrogram,
            2 => DataLibraryTab::Roi,
            3 => DataLibraryTab::UniqueInstruments,
            4 => DataLibraryTab::GenericInstruments,
            _ => DataLibraryTab::Spectrum,
        };
    }
    pub fn render(
        &mut self,
        ui: &egui::Ui,
        io_manager: &IoManager,
        _spectrum_manager: &SpectrumManager,
        spectrogram_manager: &SpectrogramManager,
        settings: &SharedSettings,
    ) {
        if !self.open {
            return;
        }

        self.poll_export();

        if self.needs_refresh {
            self.gui_actions.push_cmd(AppCommand::RunFileIndex); // Ensure file index is up-to-date before rendering
            self.needs_refresh = false;
        }

        let viewport_id = egui::ViewportId::from_hash_of(VIEWPORT_ID);
        let builder = egui::ViewportBuilder::default()
            .with_title("Data Library")
            .with_inner_size([820.0, 540.0])
            .with_resizable(false);

        ui.ctx()
            .show_viewport_immediate(viewport_id, builder, |ui, _class| {
                if ui.input(|i| i.viewport().close_requested()) {
                    self.open = false;
                }

                let modal_open = self.has_open_modal();

                egui::Panel::bottom("data_library_buttons").show(ui, |ui| {
                    ui.add_enabled_ui(!modal_open, |ui| {
                        self.render_bottom_bar(ui, io_manager, spectrogram_manager, settings);
                    });
                });

                egui::CentralPanel::default().show(ui, |ui| {
                    ui.add_enabled_ui(!modal_open, |ui| {
                        self.render_content(ui, io_manager, settings);
                    });
                    self.render_modals(ui.ctx(), io_manager, spectrogram_manager);
                });
            });
    }
    pub fn render_tabs_table(
        &mut self,
        ui: &mut egui::Ui,
        io_manager: &luracs_core::IoManager,
    ) -> Option<QuickLoad> {
        let file_index = &io_manager.file_index;
        ui.horizontal(|ui| {
            ui.selectable_value(
                &mut self.active_tab,
                DataLibraryTab::Spectrum,
                "Spectrum Library",
            );
            ui.selectable_value(
                &mut self.active_tab,
                DataLibraryTab::Spectrogram,
                "Spectrogram Library",
            );
            ui.selectable_value(&mut self.active_tab, DataLibraryTab::Roi, "ROI Library");
            ui.selectable_value(
                &mut self.active_tab,
                DataLibraryTab::UniqueInstruments,
                "Instruments",
            );
            ui.selectable_value(
                &mut self.active_tab,
                DataLibraryTab::GenericInstruments,
                "Generic Instruments",
            );
        });

        ui.separator();

        if let Some((msg, is_err)) = &self.status_message {
            let color = if *is_err {
                Color32::from_rgb(220, 60, 60)
            } else {
                Color32::from_rgb(60, 180, 60)
            };
            ui.colored_label(color, msg);
            ui.separator();
        }

        match self.active_tab {
            DataLibraryTab::Spectrum => self
                .render_spectrum_tab(file_index, ui)
                .map(QuickLoad::Spectrum),
            DataLibraryTab::Spectrogram => self
                .render_spectrogram_tab(file_index, ui)
                .map(QuickLoad::Spectrogram),
            DataLibraryTab::Roi => self.render_roi_tab(file_index, ui).map(QuickLoad::Roi),
            DataLibraryTab::UniqueInstruments => {
                self.render_unique_instruments_tab(io_manager, ui);
                None
            }
            DataLibraryTab::GenericInstruments => {
                self.render_generic_instruments_tab(io_manager, ui);
                None
            }
        }
    }
    const fn has_open_modal(&self) -> bool {
        self.pending_delete.is_some()
            || self.edit_spectrum.is_some()
            || self.edit_spectrogram.is_some()
            || self.edit_roi.is_some()
            || self.edit_instrument.is_some()
    }
    fn render_content(
        &mut self,
        ui: &mut egui::Ui,
        io_manager: &IoManager,
        settings: &SharedSettings,
    ) {
        let quick = self.render_tabs_table(ui, io_manager);
        match quick {
            Some(QuickLoad::Spectrum(p)) => {
                self.load_spectrums(io_manager, &[p]);
            }
            Some(QuickLoad::Spectrogram(p)) => {
                self.load_spectrograms(settings, &[p]);
            }
            Some(QuickLoad::Roi(p)) => self.load_rois_to_spectrum(&[p]),
            None => {}
        }
    }
    fn render_bottom_bar(
        &mut self,
        ui: &mut egui::Ui,
        io_manager: &IoManager,
        spectrogram_manager: &SpectrogramManager,
        settings: &SharedSettings,
    ) {
        ui.horizontal(|ui| {
            let has_selection = match self.active_tab {
                DataLibraryTab::Spectrum => !self.selected_spectrums.is_empty(),
                DataLibraryTab::Spectrogram => !self.selected_spectrograms.is_empty(),
                DataLibraryTab::Roi => !self.selected_rois.is_empty(),
                DataLibraryTab::UniqueInstruments => !self.selected_unique_instruments.is_empty(),
                DataLibraryTab::GenericInstruments => !self.selected_generic_instruments.is_empty(),
            };

            if ui
                .add_enabled(has_selection, egui::Button::new("Delete"))
                .clicked()
            {
                self.initiate_delete();
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Close").clicked() {
                    self.open = false;
                }

                match self.active_tab {
                    DataLibraryTab::Spectrum => {
                        self.render_spectrum_actions(ui, io_manager);
                    }
                    DataLibraryTab::Spectrogram => {
                        self.render_spectrogram_actions(ui, spectrogram_manager, settings);
                    }
                    DataLibraryTab::Roi => {
                        self.render_roi_actions(ui);
                    }
                    DataLibraryTab::UniqueInstruments => {
                        self.render_instrument_actions(ui, io_manager, true);
                    }
                    DataLibraryTab::GenericInstruments => {
                        self.render_instrument_actions(ui, io_manager, false);
                    }
                }
            });
        });
    }
    fn render_spectrum_actions(&mut self, ui: &mut egui::Ui, io_manager: &IoManager) {
        let sel: Vec<PathBuf> = self.selected_spectrums.iter().cloned().collect();
        if ui
            .add_enabled(!sel.is_empty(), egui::Button::new("Load"))
            .clicked()
        {
            self.load_spectrums(io_manager, &sel);
        }

        ui.menu_button("Export", |ui| {
            if ui.button("LuRaCs XML (*.xml)").clicked() {
                self.start_export_same(ui.ctx(), &sel, "xml", "LuRaCs XML (*.xml)");
            }
            if ui.button("CSV (*.csv)").clicked() {
                self.start_export_csv_spectrum(ui.ctx(), &sel);
            }
            if ui.button("Excel Workbook (*.xlsx)").clicked() {
                self.start_export_xlsx_spectrum(ui.ctx(), &sel);
            }
        });

        if ui
            .add_enabled(sel.len() == 1, egui::Button::new("Edit"))
            .clicked()
        {
            self.start_edit_spectrum(io_manager, &sel[0]);
        }

        ui.checkbox(&mut self.load_rois, "Load ROIs");
        ui.checkbox(&mut self.load_instrument, "Load Instrument");
    }
    fn render_spectrogram_actions(
        &mut self,
        ui: &mut egui::Ui,
        spectrogram_manager: &SpectrogramManager,
        settings: &SharedSettings,
    ) {
        let sel: Vec<PathBuf> = self.selected_spectrograms.iter().cloned().collect();
        if ui
            .add_enabled(!sel.is_empty(), egui::Button::new("Load"))
            .clicked()
        {
            self.load_spectrograms(settings, &sel);
        }

        ui.menu_button("Export", |ui| {
            if ui.button("LuRaCs SQLite Database (*.db)").clicked() {
                self.start_export_same(ui.ctx(), &sel, "db", "LuRaCs SQLite Database (*.db)");
            }
            if ui.button("Excel Workbook (*.xlsx)").clicked() {
                self.start_export_xlsx_spectrogram(ui.ctx(), &sel);
            }
        });

        if ui
            .add_enabled(sel.len() == 1, egui::Button::new("Edit"))
            .clicked()
        {
            self.start_edit_spectrogram(spectrogram_manager, &sel[0]);
        }

        ui.checkbox(&mut self.export_spectrum_data, "Export Spectrum Data");
    }
    fn render_roi_actions(&mut self, ui: &mut egui::Ui) {
        let sel: Vec<PathBuf> = self.selected_rois.iter().cloned().collect();
        if ui
            .add_enabled(!sel.is_empty(), egui::Button::new("Load to Spectrogram"))
            .clicked()
        {
            self.load_rois_to_spectrogram(&sel);
        }
        if ui
            .add_enabled(!sel.is_empty(), egui::Button::new("Load to Spectrum"))
            .clicked()
        {
            self.load_rois_to_spectrum(&sel);
        }

        ui.menu_button("Export", |ui| {
            if ui.button("LuRaCs ROI File (*.xml)").clicked() {
                self.start_export_same(ui.ctx(), &sel, "xml", "LuRaCs ROI File (*.xml)");
            }
        });

        if ui
            .add_enabled(sel.len() == 1, egui::Button::new("Edit"))
            .clicked()
        {
            self.start_edit_roi(&sel[0]);
        }
    }
    fn render_instrument_actions(
        &mut self,
        ui: &mut egui::Ui,
        io_manager: &IoManager,
        is_unique: bool,
    ) {
        let sel: Vec<String> = if is_unique {
            self.selected_unique_instruments.iter().cloned().collect()
        } else {
            self.selected_generic_instruments.iter().cloned().collect()
        };

        if ui.button("New").clicked() {
            self.start_new_instrument(is_unique);
        }

        ui.menu_button("Export", |ui| {
            if ui.button("LuRaCs Instrument File (*.xml)").clicked() {
                let paths: Vec<PathBuf> = sel
                    .iter()
                    .map(PathBuf::from)
                    .filter(|p| p.exists())
                    .collect();
                self.start_export_same(ui.ctx(), &paths, "xml", "LuRaCs Instrument File (*.xml)");
            }
        });

        if ui
            .add_enabled(sel.len() == 1, egui::Button::new("Edit"))
            .clicked()
        {
            self.start_edit_instrument(io_manager, is_unique, &sel[0]);
        }
    }
    fn load_spectrums(&mut self, io_manager: &IoManager, paths: &[PathBuf]) {
        for path in paths {
            if let Some(parsed) = io_manager.importer.parse_spectrum(path) {
                let mut bundle = SpectrumImportBundle::from(parsed);
                if !self.load_rois {
                    bundle.peaks.clear();
                }
                if !self.load_instrument {
                    bundle.instrument = None;
                }
                let opts = ImportOptions {
                    external_import: true,
                    load_rois_on_import: self.load_rois,
                    load_instrument_on_import: self.load_instrument,
                    tabbed_spectrum_view: io_manager.importer.tabbed_spectrum_view,
                    load_calibration_from_instrument: true,
                };
                self.gui_actions.push_cmd(AppCommand::LoadLibrarySpectrum {
                    bundle: Box::new(bundle.clone()),
                    options: opts,
                });
            } else {
                self.status_message = Some((format!("Failed to parse {}", path.display()), true));
            }
        }
    }
    fn load_spectrograms(&mut self, settings: &SharedSettings, paths: &[PathBuf]) {
        for path in paths {
            let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            let library_dir = settings.read_settings().paths.spectrogram_library.clone();
            let config = {
                let s = settings.read_settings();
                SpectrogramConfig {
                    deque_length: s.spectrogram.history_length,
                    map_save_extra_gps_data: s.gps.save_extra_gps_data,
                    map_save_extra_measurement_time_data: s.gps.save_extra_measurement_time_data,
                }
            };

            match Spectrogram::open(&name, &library_dir, config, SpectrogramMode::Resume) {
                Ok(sp) => {
                    self.gui_actions.push_cmd(AppCommand::AddSpectrogram {
                        name: name.clone(),
                        spectrogram: std::sync::Arc::new(std::sync::Mutex::new(Some(sp))),
                    });

                    self.gui_actions.push(GuiAction::SelectSpectrogram(name));
                }
                Err(e) => {
                    self.status_message = Some((format!("Failed to open spectrogram: {e}"), true));
                }
            }
        }
    }
    fn load_rois_to_spectrum(&mut self, paths: &[PathBuf]) {
        for path in paths {
            if let Ok(parser) = XmlParser::open(path, false) {
                let rois = parser.get_rois();

                self.gui_actions
                    .push_cmd(AppCommand::LoadRoisToSpectrum(rois.to_vec()));
                self.status_message =
                    Some((format!("Loaded {} ROIs to Spectrum", rois.len()), false));
            }
        }
    }
    fn load_rois_to_spectrogram(&mut self, paths: &[PathBuf]) {
        for path in paths {
            if let Ok(parser) = XmlParser::open(path, false) {
                let rois = parser.get_rois();
                self.gui_actions
                    .push_cmd(AppCommand::LoadRoisToSpectrogram(rois.to_vec()));
                self.status_message =
                    Some((format!("Loaded {} ROIs to Spectrogram", rois.len()), false));
            }
        }
    }
    fn initiate_delete(&mut self) {
        match self.active_tab {
            DataLibraryTab::Spectrum => {
                let paths: Vec<PathBuf> = self.selected_spectrums.iter().cloned().collect();
                self.pending_delete = Some(PendingDelete::Paths {
                    kind: DataLibraryTab::Spectrum,
                    paths,
                });
            }
            DataLibraryTab::Spectrogram => {
                let paths: Vec<PathBuf> = self.selected_spectrograms.iter().cloned().collect();
                self.pending_delete = Some(PendingDelete::Paths {
                    kind: DataLibraryTab::Spectrogram,
                    paths,
                });
            }
            DataLibraryTab::Roi => {
                let paths: Vec<PathBuf> = self.selected_rois.iter().cloned().collect();
                self.pending_delete = Some(PendingDelete::Paths {
                    kind: DataLibraryTab::Roi,
                    paths,
                });
            }
            DataLibraryTab::UniqueInstruments => {
                let keys: Vec<String> = self.selected_unique_instruments.iter().cloned().collect();
                self.pending_delete = Some(PendingDelete::Instruments {
                    kind: DataLibraryTab::UniqueInstruments,
                    keys,
                });
            }
            DataLibraryTab::GenericInstruments => {
                let keys: Vec<String> = self.selected_generic_instruments.iter().cloned().collect();
                self.pending_delete = Some(PendingDelete::Instruments {
                    kind: DataLibraryTab::GenericInstruments,
                    keys,
                });
            }
        }
    }
    fn perform_delete(&mut self, spectrogram_manager: &SpectrogramManager, pending: PendingDelete) {
        match pending {
            PendingDelete::Paths { kind, paths } => match kind {
                DataLibraryTab::Spectrum => {
                    for path in paths {
                        self.gui_actions.push_cmd(AppCommand::DeleteLibraryFile {
                            kind: IndexKind::Spectrum,
                            path,
                            instrument_key: None,
                        });
                    }
                    self.selected_spectrums.clear();
                    self.needs_refresh = true;
                }
                DataLibraryTab::Spectrogram => {
                    for path in &paths {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        if spectrogram_manager
                            .spectrogram_registry
                            .contains(name.as_ref())
                        {
                            self.status_message = Some((
                                format!(
                                    "Spectrogram '{name}' must be unloaded from memory before it can be deleted."
                                ),
                                true,
                            ));
                            return;
                        }
                    }
                    for path in paths {
                        self.gui_actions.push_cmd(AppCommand::DeleteLibraryFile {
                            kind: IndexKind::Spectrogram,
                            path,
                            instrument_key: None,
                        });
                    }
                    self.selected_spectrograms.clear();
                    self.needs_refresh = true;
                }
                DataLibraryTab::Roi => {
                    for path in paths {
                        self.gui_actions.push_cmd(AppCommand::DeleteLibraryFile {
                            kind: IndexKind::Roi,
                            path,
                            instrument_key: None,
                        });
                    }
                    self.selected_rois.clear();
                    self.needs_refresh = true;
                }
                _ => {}
            },
            PendingDelete::Instruments { kind, keys } => match kind {
                DataLibraryTab::UniqueInstruments => {
                    for key in keys {
                        self.gui_actions.push_cmd(AppCommand::DeleteLibraryFile {
                            kind: IndexKind::UniqueInstrument,
                            path: PathBuf::from(&key),
                            instrument_key: Some(key),
                        });
                    }
                    self.selected_unique_instruments.clear();
                    self.needs_refresh = true;
                }
                DataLibraryTab::GenericInstruments => {
                    for key in keys {
                        self.gui_actions.push_cmd(AppCommand::DeleteLibraryFile {
                            kind: IndexKind::GenericInstrument,
                            path: PathBuf::from(&key),
                            instrument_key: Some(key),
                        });
                    }
                    self.selected_generic_instruments.clear();
                    self.needs_refresh = true;
                }
                _ => {}
            },
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn format_duration(seconds: f64) -> String {
    let s = if seconds > 0.0 { seconds as u64 } else { 0 };
    let hours = s / 3600;
    let minutes = (s % 3600) / 60;
    let secs = s % 60;
    if hours > 0 {
        format!("{hours:02}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes:02}:{secs:02}")
    }
}
