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
//! - Resizable secondary viewport via [`ViewportShell`].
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

use eframe::egui;

use crate::gui::chrome::{
    StatusMessage, ViewportShell, WindowPolicy, render_footer_bar, render_status_strip,
};
use crate::gui::layout::UiMetrics;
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
    fn prepare_frame(&mut self) {
        self.poll_export();

        if self.needs_refresh {
            self.gui_actions.push_cmd(AppCommand::RunFileIndex);
            self.needs_refresh = false;
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "shared footer state commit between docked and viewport shells"
    )]
    fn finish_footer_frame(
        &mut self,
        ctx: &egui::Context,
        load_instrument: bool,
        load_rois: bool,
        export_spectrum_data: bool,
        action: Option<FooterEvent>,
        io_manager: &IoManager,
        spectrogram_manager: &SpectrogramManager,
        settings: &SharedSettings,
    ) -> bool {
        self.load_instrument = load_instrument;
        self.load_rois = load_rois;
        self.export_spectrum_data = export_spectrum_data;

        let mut close_requested = false;
        if let Some(ev) = action {
            if matches!(ev, FooterEvent::Close) {
                close_requested = true;
            }
            self.handle_footer_event(ctx, ev, io_manager, spectrogram_manager, settings);
        }
        close_requested
    }

    /// Renders the data library panel inline inside a docked tab or container.
    /// Returns `true` if the user clicked the Close button.
    pub fn render_contents(
        &mut self,
        ui: &mut egui::Ui,
        io_manager: &IoManager,
        _spectrum_manager: &SpectrumManager,
        spectrogram_manager: &SpectrogramManager,
        settings: &SharedSettings,
        allow_close: bool,
    ) -> bool {
        self.prepare_frame();

        let modal_open = self.has_open_modal();
        let status_owned = self.status_message.clone();
        let status = status_owned.as_ref().map(|(msg, is_err)| {
            if *is_err {
                StatusMessage::error(msg.as_str())
            } else {
                StatusMessage::info(msg.as_str())
            }
        });

        let active_tab = self.active_tab;
        let sel_count = self.active_selection_count();
        let mut load_instrument = self.load_instrument;
        let mut load_rois = self.load_rois;
        let mut export_spectrum_data = self.export_spectrum_data;
        let mut left_action: Option<FooterEvent> = None;
        let mut right_action: Option<FooterEvent> = None;

        egui::Panel::bottom(ui.make_persistent_id("data_library_dock_footer"))
            .resizable(false)
            .show(ui, |ui| {
                let metrics = UiMetrics::from_ui(ui);
                if let Some(status) = status {
                    render_status_strip(ui, status);
                    if !status.text.is_empty() {
                        ui.add_space(metrics.gap.y * 0.5);
                    }
                }
                ui.add_enabled_ui(!modal_open, |ui| {
                    render_footer_bar(
                        ui,
                        |ui| {
                            render_footer_left_ui(
                                ui,
                                active_tab,
                                sel_count > 0,
                                &mut load_instrument,
                                &mut load_rois,
                                &mut export_spectrum_data,
                                &mut left_action,
                            );
                        },
                        |ui| {
                            render_footer_right_ui(
                                ui,
                                active_tab,
                                sel_count,
                                allow_close,
                                &mut right_action,
                            );
                        },
                    );
                });
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.inner_margin(egui::Margin::same(6)))
            .show(ui, |ui| {
                ui.add_enabled_ui(!modal_open, |ui| {
                    self.render_content(ui, io_manager, settings);
                });
                self.render_modals(ui, io_manager, spectrogram_manager);
            });

        self.finish_footer_frame(
            ui.ctx(),
            load_instrument,
            load_rois,
            export_spectrum_data,
            left_action.or(right_action),
            io_manager,
            spectrogram_manager,
            settings,
        )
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

        self.prepare_frame();

        let modal_open = self.has_open_modal();
        let status_owned = self.status_message.clone();
        let status = status_owned.as_ref().map(|(msg, is_err)| {
            if *is_err {
                StatusMessage::error(msg.as_str())
            } else {
                StatusMessage::info(msg.as_str())
            }
        });

        let active_tab = self.active_tab;
        let sel_count = self.active_selection_count();
        let mut load_instrument = self.load_instrument;
        let mut load_rois = self.load_rois;
        let mut export_spectrum_data = self.export_spectrum_data;
        let mut left_action: Option<FooterEvent> = None;
        let mut right_action: Option<FooterEvent> = None;

        let outcome = ViewportShell::new(
            VIEWPORT_ID,
            "Data Library",
            WindowPolicy::Resizable {
                default: [900.0, 580.0],
                min: [720.0, 460.0],
            },
        )
        .status(status)
        .modal_open(modal_open)
        .show(
            ui,
            |ui| {
                ui.add_enabled_ui(!modal_open, |ui| {
                    self.render_content(ui, io_manager, settings);
                });
                self.render_modals(ui, io_manager, spectrogram_manager);
            },
            |ui| {
                ui.add_enabled_ui(!modal_open, |ui| {
                    render_footer_left_ui(
                        ui,
                        active_tab,
                        sel_count > 0,
                        &mut load_instrument,
                        &mut load_rois,
                        &mut export_spectrum_data,
                        &mut left_action,
                    );
                });
            },
            |ui| {
                ui.add_enabled_ui(!modal_open, |ui| {
                    render_footer_right_ui(ui, active_tab, sel_count, true, &mut right_action);
                });
            },
        );

        let _ = self.finish_footer_frame(
            ui.ctx(),
            load_instrument,
            load_rois,
            export_spectrum_data,
            left_action.or(right_action),
            io_manager,
            spectrogram_manager,
            settings,
        );
        if outcome.close_requested {
            self.open = false;
        }
    }
    pub fn render_tabs_table(
        &mut self,
        ui: &mut egui::Ui,
        io_manager: &luracs_core::IoManager,
    ) -> Option<QuickLoad> {
        let file_index = &io_manager.file_index;
        let prev_tab = self.active_tab;
        ui.horizontal_wrapped(|ui| {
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
        if self.active_tab != prev_tab {
            self.status_message = None;
        }

        luracs_ui_kit::Divider::horizontal().show(ui);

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
    #[must_use]
    pub const fn has_open_modal(&self) -> bool {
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
    fn active_selection_count(&self) -> usize {
        match self.active_tab {
            DataLibraryTab::Spectrum => self.selected_spectrums.len(),
            DataLibraryTab::Spectrogram => self.selected_spectrograms.len(),
            DataLibraryTab::Roi => self.selected_rois.len(),
            DataLibraryTab::UniqueInstruments => self.selected_unique_instruments.len(),
            DataLibraryTab::GenericInstruments => self.selected_generic_instruments.len(),
        }
    }
    #[cfg(test)]
    fn render_bottom_bar(
        &mut self,
        ui: &mut egui::Ui,
        io_manager: &IoManager,
        spectrogram_manager: &SpectrogramManager,
        settings: &SharedSettings,
    ) {
        let active_tab = self.active_tab;
        let sel_count = self.active_selection_count();
        let mut load_instrument = self.load_instrument;
        let mut load_rois = self.load_rois;
        let mut export_spectrum_data = self.export_spectrum_data;
        let mut left_action: Option<FooterEvent> = None;
        let mut right_action: Option<FooterEvent> = None;

        crate::gui::chrome::render_footer_bar(
            ui,
            |ui| {
                render_footer_left_ui(
                    ui,
                    active_tab,
                    sel_count > 0,
                    &mut load_instrument,
                    &mut load_rois,
                    &mut export_spectrum_data,
                    &mut left_action,
                );
            },
            |ui| {
                render_footer_right_ui(ui, active_tab, sel_count, true, &mut right_action);
            },
        );

        self.load_instrument = load_instrument;
        self.load_rois = load_rois;
        self.export_spectrum_data = export_spectrum_data;

        if let Some(ev) = left_action.or(right_action) {
            self.handle_footer_event(ui.ctx(), ev, io_manager, spectrogram_manager, settings);
        }
    }
    fn handle_footer_event(
        &mut self,
        ctx: &egui::Context,
        event: FooterEvent,
        io_manager: &IoManager,
        spectrogram_manager: &SpectrogramManager,
        settings: &SharedSettings,
    ) {
        match event {
            FooterEvent::Delete => self.initiate_delete(),
            FooterEvent::Close => self.open = false,
            FooterEvent::Edit => match self.active_tab {
                DataLibraryTab::Spectrum => {
                    if let Some(path) = self.selected_spectrums.iter().next().cloned() {
                        self.start_edit_spectrum(io_manager, &path);
                    }
                }
                DataLibraryTab::Spectrogram => {
                    if let Some(path) = self.selected_spectrograms.iter().next().cloned() {
                        self.start_edit_spectrogram(spectrogram_manager, &path);
                    }
                }
                DataLibraryTab::Roi => {
                    if let Some(path) = self.selected_rois.iter().next().cloned() {
                        self.start_edit_roi(&path);
                    }
                }
                DataLibraryTab::UniqueInstruments => {
                    if let Some(key) = self.selected_unique_instruments.iter().next().cloned() {
                        self.start_edit_instrument(io_manager, true, &key);
                    }
                }
                DataLibraryTab::GenericInstruments => {
                    if let Some(key) = self.selected_generic_instruments.iter().next().cloned() {
                        self.start_edit_instrument(io_manager, false, &key);
                    }
                }
            },
            FooterEvent::LoadSpectrum => {
                let sel: Vec<PathBuf> = self.selected_spectrums.iter().cloned().collect();
                self.load_spectrums(io_manager, &sel);
            }
            FooterEvent::LoadSpectrogram => {
                let sel: Vec<PathBuf> = self.selected_spectrograms.iter().cloned().collect();
                self.load_spectrograms(settings, &sel);
            }
            FooterEvent::LoadRoiToSpectrum => {
                let sel: Vec<PathBuf> = self.selected_rois.iter().cloned().collect();
                self.load_rois_to_spectrum(&sel);
            }
            FooterEvent::LoadRoiToSpectrogram => {
                let sel: Vec<PathBuf> = self.selected_rois.iter().cloned().collect();
                self.load_rois_to_spectrogram(&sel);
            }
            FooterEvent::NewInstrument(is_unique) => {
                self.start_new_instrument(is_unique);
            }
            FooterEvent::ExportSpectrumXml => {
                let sel: Vec<PathBuf> = self.selected_spectrums.iter().cloned().collect();
                self.start_export_same(ctx, &sel, "xml", "LuRaCs XML (*.xml)");
            }
            FooterEvent::ExportSpectrumCsv => {
                let sel: Vec<PathBuf> = self.selected_spectrums.iter().cloned().collect();
                self.start_export_csv_spectrum(ctx, &sel);
            }
            FooterEvent::ExportSpectrumXlsx => {
                let sel: Vec<PathBuf> = self.selected_spectrums.iter().cloned().collect();
                self.start_export_xlsx_spectrum(ctx, &sel);
            }
            FooterEvent::ExportSpectrogramDb => {
                let sel: Vec<PathBuf> = self.selected_spectrograms.iter().cloned().collect();
                self.start_export_same(ctx, &sel, "db", "LuRaCs SQLite Database (*.db)");
            }
            FooterEvent::ExportSpectrogramXlsx => {
                let sel: Vec<PathBuf> = self.selected_spectrograms.iter().cloned().collect();
                self.start_export_xlsx_spectrogram(ctx, &sel);
            }
            FooterEvent::ExportRoiXml => {
                let sel: Vec<PathBuf> = self.selected_rois.iter().cloned().collect();
                self.start_export_same(ctx, &sel, "xml", "LuRaCs ROI File (*.xml)");
            }
            FooterEvent::ExportInstrumentXml(is_unique) => {
                let paths: Vec<PathBuf> = if is_unique {
                    self.selected_unique_instruments.iter()
                } else {
                    self.selected_generic_instruments.iter()
                }
                .map(PathBuf::from)
                .filter(|p| p.exists())
                .collect();
                self.start_export_same(ctx, &paths, "xml", "LuRaCs Instrument File (*.xml)");
            }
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

#[derive(Debug, Clone, Copy)]
enum FooterEvent {
    Delete,
    Close,
    Edit,
    LoadSpectrum,
    LoadSpectrogram,
    LoadRoiToSpectrum,
    LoadRoiToSpectrogram,
    NewInstrument(bool),
    ExportSpectrumXml,
    ExportSpectrumCsv,
    ExportSpectrumXlsx,
    ExportSpectrogramDb,
    ExportSpectrogramXlsx,
    ExportRoiXml,
    ExportInstrumentXml(bool),
}

fn render_footer_left_ui(
    ui: &mut egui::Ui,
    active_tab: DataLibraryTab,
    has_selection: bool,
    load_instrument: &mut bool,
    load_rois: &mut bool,
    export_spectrum_data: &mut bool,
    action: &mut Option<FooterEvent>,
) {
    if ui
        .add_enabled(has_selection, egui::Button::new("Delete"))
        .clicked()
    {
        *action = Some(FooterEvent::Delete);
    }

    match active_tab {
        DataLibraryTab::Spectrum => {
            ui.checkbox(load_instrument, "Load Instrument");
            ui.checkbox(load_rois, "Load ROIs");
        }
        DataLibraryTab::Spectrogram => {
            ui.checkbox(export_spectrum_data, "Export Spectrum Data");
        }
        DataLibraryTab::Roi
        | DataLibraryTab::UniqueInstruments
        | DataLibraryTab::GenericInstruments => {}
    }
}

fn render_footer_right_ui(
    ui: &mut egui::Ui,
    active_tab: DataLibraryTab,
    sel_count: usize,
    allow_close: bool,
    action: &mut Option<FooterEvent>,
) {
    if ui
        .add_enabled(sel_count == 1, egui::Button::new("Edit"))
        .clicked()
    {
        *action = Some(FooterEvent::Edit);
    }

    ui.add_enabled_ui(sel_count > 0, |ui| {
        ui.menu_button("Export", |ui| match active_tab {
            DataLibraryTab::Spectrum => {
                if ui.button("LuRaCs XML (*.xml)").clicked() {
                    *action = Some(FooterEvent::ExportSpectrumXml);
                }
                if ui.button("CSV (*.csv)").clicked() {
                    *action = Some(FooterEvent::ExportSpectrumCsv);
                }
                if ui.button("Excel Workbook (*.xlsx)").clicked() {
                    *action = Some(FooterEvent::ExportSpectrumXlsx);
                }
            }
            DataLibraryTab::Spectrogram => {
                if ui.button("LuRaCs SQLite Database (*.db)").clicked() {
                    *action = Some(FooterEvent::ExportSpectrogramDb);
                }
                if ui.button("Excel Workbook (*.xlsx)").clicked() {
                    *action = Some(FooterEvent::ExportSpectrogramXlsx);
                }
            }
            DataLibraryTab::Roi => {
                if ui.button("LuRaCs ROI File (*.xml)").clicked() {
                    *action = Some(FooterEvent::ExportRoiXml);
                }
            }
            DataLibraryTab::UniqueInstruments => {
                if ui.button("LuRaCs Instrument File (*.xml)").clicked() {
                    *action = Some(FooterEvent::ExportInstrumentXml(true));
                }
            }
            DataLibraryTab::GenericInstruments => {
                if ui.button("LuRaCs Instrument File (*.xml)").clicked() {
                    *action = Some(FooterEvent::ExportInstrumentXml(false));
                }
            }
        });
    });

    match active_tab {
        DataLibraryTab::Spectrum => {
            if ui
                .add_enabled(sel_count > 0, egui::Button::new("Load"))
                .clicked()
            {
                *action = Some(FooterEvent::LoadSpectrum);
            }
        }
        DataLibraryTab::Spectrogram => {
            if ui
                .add_enabled(sel_count > 0, egui::Button::new("Load"))
                .clicked()
            {
                *action = Some(FooterEvent::LoadSpectrogram);
            }
        }
        DataLibraryTab::Roi => {
            if ui
                .add_enabled(sel_count > 0, egui::Button::new("Load to Spectrum"))
                .clicked()
            {
                *action = Some(FooterEvent::LoadRoiToSpectrum);
            }
            if ui
                .add_enabled(sel_count > 0, egui::Button::new("Load to Spectrogram"))
                .clicked()
            {
                *action = Some(FooterEvent::LoadRoiToSpectrogram);
            }
        }
        DataLibraryTab::UniqueInstruments => {
            if ui.button("New").clicked() {
                *action = Some(FooterEvent::NewInstrument(true));
            }
        }
        DataLibraryTab::GenericInstruments => {
            if ui.button("New").clicked() {
                *action = Some(FooterEvent::NewInstrument(false));
            }
        }
    }

    if allow_close && ui.button("Close").clicked() {
        *action = Some(FooterEvent::Close);
    }
}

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
