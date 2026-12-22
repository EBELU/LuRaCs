//! Dockable Data Library panel browsing saved spectra, spectrograms, ROIs, and
//! unique/generic instruments with multi-selection, export, and CRUD modals.
//!
//! Rendered inside the workbench via [`DataLibraryWindow::render_contents`].

mod export;
mod modals;
mod tabs;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::fmt;
use std::path::PathBuf;

use luracs_egui_kit::widgets::table_sort::{SortDir, SortState};

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _, ShowContainer as _};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::Checkbox;
use eframe::egui;

use luracs_core::settings::{SharedSettings, SharedSettingsExt as _};
use luracs_core::spectrogram::{Spectrogram, SpectrogramConfig, SpectrogramMode};
use luracs_core::{
    AppCommand, ImportOptions, ImportSource, IndexKind, IoManager, SpectrogramManager,
    SpectrumImportBundle, SpectrumManager, SpectrumViewMode,
};
use luracs_egui_kit::chrome::{StatusMessage, render_footer_bar, render_status_strip};
use luracs_egui_kit::events::DataLibraryTab;
use luracs_egui_kit::layout::UiMetrics;
use luracs_egui_kit::{GuiAction, PendingFileSlot};
use luracs_io::XmlParser;

/// Persistent viewport identifier for the Data Library panel.
pub const VIEWPORT_ID: &str = "data_library_window";

/// Dockable browser for the local spectrum, spectrogram, ROI, and instrument libraries.
pub struct DataLibraryWindow {
    /// Currently selected library tab.
    pub active_tab: DataLibraryTab,
    edit_instrument: Option<EditInstrumentState>,
    edit_roi: Option<EditRoiState>,
    edit_spectrogram: Option<EditSpectrogramState>,
    edit_spectrum: Option<EditSpectrumState>,
    export_slot: PendingFileSlot<Option<PathBuf>>,
    generic_instr_sort: SortState<GenericInstrCol>,
    /// Outbound UI actions and core commands queued by load/delete/edit actions.
    pub gui_actions: luracs_egui_kit::GuiActionQueue,
    /// When `true`, triggers a file-index refresh on the next rendered frame.
    pub needs_refresh: bool,
    pub(super) options: FooterOptions,
    pending_delete: Option<PendingDelete>,
    pending_export: Option<PendingExport>,
    roi_sort: SortState<RoiLibCol>,
    /// Selected generic instrument keys in the Generic Instruments tab.
    pub selected_generic_instruments: BTreeSet<String>,
    /// Selected ROI XML file paths in the ROI Library tab.
    pub selected_rois: BTreeSet<PathBuf>,
    /// Selected spectrogram SQLite database paths in the Spectrogram Library tab.
    pub selected_spectrograms: BTreeSet<PathBuf>,
    /// Selected spectrum XML file paths in the Spectrum Library tab.
    pub selected_spectrums: BTreeSet<PathBuf>,
    /// Selected unique instrument keys in the Instruments tab.
    pub selected_unique_instruments: BTreeSet<String>,
    spectrogram_sort: SortState<SpectrogramLibCol>,
    spectrum_sort: SortState<SpectrumLibCol>,
    status_message: Option<(String, bool)>,
    unique_instr_sort: SortState<UniqueInstrCol>,
}

#[derive(Debug, Clone)]
struct EditInstrumentState {
    is_new: bool,
    is_unique: bool,
    key: Option<String>,
    manufacturer: String,
    model: String,
    name: String,
    remark: String,
    selected_generic_template: Option<String>,
}

#[derive(Debug, Clone)]
struct EditRoiState {
    name: String,
    path: PathBuf,
}

#[derive(Debug, Clone)]
struct EditSpectrogramState {
    name: String,
    path: PathBuf,
}

#[derive(Debug, Clone)]
struct EditSpectrumState {
    name: String,
    path: PathBuf,
    remark: String,
}

#[derive(Debug, Clone, Copy)]
enum FooterEvent {
    Close,
    Delete,
    Edit,
    ExportInstrumentXml(bool),
    ExportRoiXml,
    ExportSpectrogramDb,
    ExportSpectrogramXlsx,
    ExportSpectrumCsv,
    ExportSpectrumXlsx,
    ExportSpectrumXml,
    LoadRoiToSpectrogram,
    LoadRoiToSpectrum,
    LoadSpectrogram,
    LoadSpectrum,
    NewInstrument(bool),
}

#[derive(Debug, Clone, Copy)]
pub(super) struct FooterOptions {
    pub(super) export_spectrum_data: bool,
    pub(super) load_instrument: bool,
    pub(super) load_rois: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GenericInstrCol {
    Efficiency,
    Model,
    Resolution,
}

#[derive(Debug, Clone)]
enum PendingDelete {
    Instruments {
        keys: Vec<String>,
        kind: DataLibraryTab,
    },
    Paths {
        kind: DataLibraryTab,
        paths: Vec<PathBuf>,
    },
}

enum PendingExport {
    Copy {
        ext: String,
        selected: Vec<PathBuf>,
    },
    CsvSpectrum {
        selected: Vec<PathBuf>,
    },
    XlsxSpectrogram {
        export_spectrum_data: bool,
        selected: Vec<PathBuf>,
    },
    XlsxSpectrum {
        selected: Vec<PathBuf>,
    },
}

/// Library entry triggered for immediate loading via double-click.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuickLoad {
    /// Load an ROI XML file into the active spectrum view.
    Roi(PathBuf),
    /// Open a spectrogram SQLite database in the spectrogram screen.
    Spectrogram(PathBuf),
    /// Load a spectrum XML file into the spectrum workspace.
    Spectrum(PathBuf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoiLibCol {
    Name,
    Regions,
    Rois,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpectrogramLibCol {
    Duration,
    EndDate,
    Instrument,
    Name,
    StartDate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpectrumLibCol {
    Background,
    Date,
    Instrument,
    LiveTime,
    Name,
    Rois,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UniqueInstrCol {
    Calibration,
    Efficiency,
    Model,
    Name,
    Resolution,
}

impl DataLibraryWindow {
    fn active_selection_count(&self) -> usize {
        match self.active_tab {
            DataLibraryTab::Spectrum => self.selected_spectrums.len(),
            DataLibraryTab::Spectrogram => self.selected_spectrograms.len(),
            DataLibraryTab::Roi => self.selected_rois.len(),
            DataLibraryTab::UniqueInstruments => self.selected_unique_instruments.len(),
            DataLibraryTab::GenericInstruments => self.selected_generic_instruments.len(),
        }
    }

    fn finish_footer_frame(
        &mut self,
        ctx: &egui::Context,
        options: FooterOptions,
        action: Option<FooterEvent>,
        io_manager: &IoManager,
        spectrogram_manager: &SpectrogramManager,
        settings: &SharedSettings,
    ) -> bool {
        self.options = options;

        let mut close_requested = false;
        if let Some(ev) = action {
            if matches!(ev, FooterEvent::Close) {
                close_requested = true;
            }
            self.handle_footer_event(ctx, ev, io_manager, spectrogram_manager, settings);
        }
        close_requested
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
            FooterEvent::Close => {}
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
                .filter(|path| path.exists())
                .collect();
                self.start_export_same(ctx, &paths, "xml", "LuRaCs Instrument File (*.xml)");
            }
        }
    }

    /// Returns `true` if any deletion confirmation or metadata edit modal is open.
    #[must_use]
    pub const fn has_open_modal(&self) -> bool {
        self.pending_delete.is_some()
            || self.edit_spectrum.is_some()
            || self.edit_spectrogram.is_some()
            || self.edit_roi.is_some()
            || self.edit_instrument.is_some()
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

    fn load_spectrograms(&mut self, settings: &SharedSettings, paths: &[PathBuf]) {
        for path in paths {
            let Some(name) = path
                .file_name()
                .map(|file_name| file_name.to_string_lossy().into_owned())
            else {
                continue;
            };
            let library_dir = settings.read_settings().paths.spectrogram_library.clone();
            let config = {
                let guard = settings.read_settings();
                SpectrogramConfig {
                    deque_length: guard.spectrogram.history_length,
                    map_save_extra_gps_data: guard.gps.save_extra_gps_data,
                    map_save_extra_measurement_time_data: guard
                        .gps
                        .save_extra_measurement_time_data,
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
                Err(err) => {
                    self.status_message =
                        Some((format!("Failed to open spectrogram: {err}"), true));
                }
            }
        }
    }

    fn load_spectrums(&mut self, io_manager: &IoManager, paths: &[PathBuf]) {
        for path in paths {
            if let Some(parsed) = io_manager.importer.parse_spectrum(path) {
                let mut bundle = SpectrumImportBundle::from(parsed);
                if !self.options.load_rois {
                    bundle.peaks.clear();
                }
                if !self.options.load_instrument {
                    bundle.instrument = None;
                }
                let opts = ImportOptions {
                    load_calibration_from_instrument: true,
                    load_instrument_on_import: self.options.load_instrument,
                    load_rois_on_import: self.options.load_rois,
                    source: ImportSource::External,
                    view_mode: if io_manager.importer.tabbed_spectrum_view {
                        SpectrumViewMode::Tabbed
                    } else {
                        SpectrumViewMode::Combined
                    },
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

    /// Creates a new Data Library panel positioned on the Spectrum Library tab.
    #[must_use]
    pub fn new() -> Self {
        Self {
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
            options: FooterOptions {
                load_instrument: true,
                load_rois: true,
                export_spectrum_data: false,
            },
            status_message: None,
            pending_delete: None,
            edit_spectrum: None,
            edit_spectrogram: None,
            edit_roi: None,
            edit_instrument: None,
            export_slot: PendingFileSlot::default(),
            pending_export: None,
            gui_actions: luracs_egui_kit::GuiActionQueue::new(),
        }
    }

    /// Marks the library file index for refresh on the next frame.
    pub const fn open(&mut self) {
        self.needs_refresh = true;
    }

    /// Switches to the library tab at index `tab` (`0..=4`) and flags a refresh.
    pub const fn open_tab(&mut self, tab: usize) {
        self.needs_refresh = true;
        self.active_tab = match tab {
            1 => DataLibraryTab::Spectrogram,
            2 => DataLibraryTab::Roi,
            3 => DataLibraryTab::UniqueInstruments,
            4 => DataLibraryTab::GenericInstruments,
            _ => DataLibraryTab::Spectrum,
        };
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
                DataLibraryTab::UniqueInstruments | DataLibraryTab::GenericInstruments => {}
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
                DataLibraryTab::Spectrum | DataLibraryTab::Spectrogram | DataLibraryTab::Roi => {}
            },
        }
    }

    fn prepare_frame(&mut self) {
        self.poll_export();

        if self.needs_refresh {
            self.gui_actions.push_cmd(AppCommand::RunFileIndex);
            self.needs_refresh = false;
        }
    }

    #[cfg(test)]
    fn render_bottom_bar(
        &mut self,
        ui: &mut egui::Ui,
        io_manager: &IoManager,
        spectrogram_manager: &SpectrogramManager,
        settings: &SharedSettings,
    ) -> bool {
        let active_tab = self.active_tab;
        let sel_count = self.active_selection_count();
        let mut options = self.options;
        let mut left_action: Option<FooterEvent> = None;
        let mut right_action: Option<FooterEvent> = None;

        render_footer_bar(
            ui,
            |ui| {
                render_footer_left_ui(
                    ui,
                    active_tab,
                    sel_count > 0,
                    &mut options,
                    &mut left_action,
                );
            },
            |ui| {
                render_footer_right_ui(ui, active_tab, sel_count, true, &mut right_action);
            },
        );

        self.finish_footer_frame(
            ui.ctx(),
            options,
            left_action.or(right_action),
            io_manager,
            spectrogram_manager,
            settings,
        )
    }

    fn render_content(
        &mut self,
        ui: &mut egui::Ui,
        io_manager: &IoManager,
        settings: &SharedSettings,
    ) {
        let quick = self.render_tabs_table(ui, io_manager);
        match quick {
            Some(QuickLoad::Spectrum(path)) => {
                self.load_spectrums(io_manager, &[path]);
            }
            Some(QuickLoad::Spectrogram(path)) => {
                self.load_spectrograms(settings, &[path]);
            }
            Some(QuickLoad::Roi(path)) => self.load_rois_to_spectrum(&[path]),
            None => {}
        }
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
        let mut options = self.options;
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
                                &mut options,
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

        let pad_sm = f32_to_i8_clamped(
            luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
                .size
                .pad_sm,
        );
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.inner_margin(egui::Margin::same(pad_sm)))
            .show(ui, |ui| {
                ui.add_enabled_ui(!modal_open, |ui| {
                    self.render_content(ui, io_manager, settings);
                });
                self.render_modals(ui, io_manager, spectrogram_manager);
            });

        self.finish_footer_frame(
            ui.ctx(),
            options,
            left_action.or(right_action),
            io_manager,
            spectrogram_manager,
            settings,
        )
    }

    /// Renders the library tab strip and active table, returning a [`QuickLoad`]
    /// target if the user double-clicks a row.
    pub fn render_tabs_table(
        &mut self,
        ui: &mut egui::Ui,
        io_manager: &IoManager,
    ) -> Option<QuickLoad> {
        let file_index = &io_manager.file_index;
        let prev_tab = self.active_tab;
        ui.horizontal_wrapped(|ui| {
            for (tab, label) in [
                (DataLibraryTab::Spectrum, "Spectrum Library"),
                (DataLibraryTab::Spectrogram, "Spectrogram Library"),
                (DataLibraryTab::Roi, "ROI Library"),
                (DataLibraryTab::UniqueInstruments, "Instruments"),
                (DataLibraryTab::GenericInstruments, "Generic Instruments"),
            ] {
                if Button::new(label)
                    .variant(if self.active_tab == tab {
                        Variant::look(Emphasis::Soft, Tone::Accent)
                    } else {
                        Variant::GHOST
                    })
                    .show(ui)
                    .clicked()
                {
                    self.active_tab = tab;
                }
            }
        });
        if self.active_tab != prev_tab {
            self.status_message = None;
        }

        craft_ui_widgets::display::Divider::horizontal().show(ui);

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
}

impl fmt::Debug for DataLibraryWindow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DataLibraryWindow")
            .field("active_tab", &self.active_tab)
            .field("needs_refresh", &self.needs_refresh)
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

impl Default for DataLibraryWindow {
    fn default() -> Self {
        Self::new()
    }
}

fn f32_to_i8_clamped(val: f32) -> i8 {
    let clamped = val.round().clamp(0.0_f32, 127.0_f32);
    let mut out = 0_i8;
    for bit in (0_u8..7_u8).rev() {
        let candidate = out | (1_i8 << bit);
        if f32::from(candidate) <= clamped {
            out = candidate;
        }
    }
    out
}

pub(super) fn f64_to_f32(val: f64) -> f32 {
    if val == 0.0_f64 {
        return if val.is_sign_negative() {
            -0.0_f32
        } else {
            0.0_f32
        };
    }
    if val.is_nan() {
        return f32::NAN;
    }
    if val.is_infinite() {
        return if val.is_sign_negative() {
            f32::NEG_INFINITY
        } else {
            f32::INFINITY
        };
    }
    let bits = val.to_bits();
    let sign = u32::try_from((bits >> 63_u32) & 1_u64).unwrap_or(0) << 31_u32;
    let exp64 = i32::try_from((bits >> 52_u32) & 0x7FF_u64).unwrap_or(0_i32);
    if exp64 == 0_i32 {
        return f32::from_bits(sign);
    }
    let sig = (bits & 0x000F_FFFF_FFFF_FFFF_u64) | (1_u64 << 52_u32);
    let exp32 = exp64.saturating_sub(1023).saturating_add(127);
    if exp32 >= 255_i32 {
        return f32::from_bits(sign | 0x7F80_0000_u32);
    }
    if exp32 <= 0_i32 {
        return round_subnormal_f32(sign, sig, exp32);
    }
    let truncated = sig >> 29_u32;
    let round_bit = (sig >> 28_u32) & 1_u64;
    let sticky = (sig & 0x0FFF_FFFF_u64) != 0;
    let inc = u64::from(round_bit == 1_u64 && (sticky || (truncated & 1_u64) != 0));
    let rounded = truncated.saturating_add(inc);
    let (final_exp, mant) = if rounded >= (1_u64 << 24_u32) {
        (exp32.saturating_add(1), 0_u32)
    } else {
        (exp32, u32::try_from(rounded & 0x007F_FFFF_u64).unwrap_or(0))
    };
    if final_exp >= 255_i32 {
        return f32::from_bits(sign | 0x7F80_0000_u32);
    }
    let exp_bits = u32::try_from(final_exp).unwrap_or(0) << 23_u32;
    f32::from_bits(sign | exp_bits | mant)
}

fn f64_to_u64_saturating(val: f64) -> u64 {
    if val.is_nan() || val <= 0.0_f64 {
        return 0_u64;
    }
    let bits = val.to_bits();
    let biased_exp = (bits >> 52_u32) & 0x7FF_u64;
    if biased_exp < 1023_u64 {
        return 0_u64;
    }
    let exp = biased_exp.saturating_sub(1023_u64);
    if exp >= 64_u64 {
        return u64::MAX;
    }
    let mantissa = (bits & 0x000F_FFFF_FFFF_FFFF_u64) | (1_u64 << 52_u32);
    if exp >= 52_u64 {
        mantissa << u32::try_from(exp.saturating_sub(52_u64)).unwrap_or(0)
    } else {
        mantissa >> u32::try_from(52_u64.saturating_sub(exp)).unwrap_or(0)
    }
}

fn format_duration(seconds: f64) -> String {
    let total_secs = f64_to_u64_saturating(seconds);
    let hours = total_secs / 3600;
    let minutes = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours:02}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes:02}:{secs:02}")
    }
}

fn render_export_menu_items(
    ui: &mut egui::Ui,
    active_tab: DataLibraryTab,
    action: &mut Option<FooterEvent>,
    ran: &mut bool,
) {
    match active_tab {
        DataLibraryTab::Spectrum => {
            if craft_ui_widgets::menu::MenuItem::new("LuRaCs XML (*.xml)")
                .show(ui)
                .ran
            {
                *action = Some(FooterEvent::ExportSpectrumXml);
                *ran = true;
            }
            if craft_ui_widgets::menu::MenuItem::new("CSV (*.csv)")
                .show(ui)
                .ran
            {
                *action = Some(FooterEvent::ExportSpectrumCsv);
                *ran = true;
            }
            if craft_ui_widgets::menu::MenuItem::new("Excel Workbook (*.xlsx)")
                .show(ui)
                .ran
            {
                *action = Some(FooterEvent::ExportSpectrumXlsx);
                *ran = true;
            }
        }
        DataLibraryTab::Spectrogram => {
            if craft_ui_widgets::menu::MenuItem::new("LuRaCs SQLite Database (*.db)")
                .show(ui)
                .ran
            {
                *action = Some(FooterEvent::ExportSpectrogramDb);
                *ran = true;
            }
            if craft_ui_widgets::menu::MenuItem::new("Excel Workbook (*.xlsx)")
                .show(ui)
                .ran
            {
                *action = Some(FooterEvent::ExportSpectrogramXlsx);
                *ran = true;
            }
        }
        DataLibraryTab::Roi => {
            if craft_ui_widgets::menu::MenuItem::new("LuRaCs ROI File (*.xml)")
                .show(ui)
                .ran
            {
                *action = Some(FooterEvent::ExportRoiXml);
                *ran = true;
            }
        }
        DataLibraryTab::UniqueInstruments => {
            if craft_ui_widgets::menu::MenuItem::new("LuRaCs Instrument File (*.xml)")
                .show(ui)
                .ran
            {
                *action = Some(FooterEvent::ExportInstrumentXml(true));
                *ran = true;
            }
        }
        DataLibraryTab::GenericInstruments => {
            if craft_ui_widgets::menu::MenuItem::new("LuRaCs Instrument File (*.xml)")
                .show(ui)
                .ran
            {
                *action = Some(FooterEvent::ExportInstrumentXml(false));
                *ran = true;
            }
        }
    }
}

fn render_footer_left_ui(
    ui: &mut egui::Ui,
    active_tab: DataLibraryTab,
    has_selection: bool,
    options: &mut FooterOptions,
    action: &mut Option<FooterEvent>,
) {
    if Button::new("Delete")
        .variant(Variant::look(Emphasis::Soft, Tone::Bad))
        .enabled(has_selection)
        .show(ui)
        .clicked()
    {
        *action = Some(FooterEvent::Delete);
    }

    match active_tab {
        DataLibraryTab::Spectrum => {
            Checkbox::new(Bind::bound(&mut options.load_instrument))
                .label("Load Instrument")
                .show(ui);
            Checkbox::new(Bind::bound(&mut options.load_rois))
                .label("Load ROIs")
                .show(ui);
        }
        DataLibraryTab::Spectrogram => {
            Checkbox::new(Bind::bound(&mut options.export_spectrum_data))
                .label("Export Spectrum Data")
                .show(ui);
        }
        DataLibraryTab::Roi
        | DataLibraryTab::UniqueInstruments
        | DataLibraryTab::GenericInstruments => {}
    }
}

fn render_footer_primary_button(
    ui: &mut egui::Ui,
    active_tab: DataLibraryTab,
    sel_count: usize,
    action: &mut Option<FooterEvent>,
) {
    match active_tab {
        DataLibraryTab::Spectrum => {
            if Button::new("Load")
                .variant(Variant::SECONDARY)
                .enabled(sel_count > 0)
                .show(ui)
                .clicked()
            {
                *action = Some(FooterEvent::LoadSpectrum);
            }
        }
        DataLibraryTab::Spectrogram => {
            if Button::new("Load")
                .variant(Variant::SECONDARY)
                .enabled(sel_count > 0)
                .show(ui)
                .clicked()
            {
                *action = Some(FooterEvent::LoadSpectrogram);
            }
        }
        DataLibraryTab::Roi => {
            if Button::new("Load to Spectrum")
                .variant(Variant::SECONDARY)
                .enabled(sel_count > 0)
                .show(ui)
                .clicked()
            {
                *action = Some(FooterEvent::LoadRoiToSpectrum);
            }
            if Button::new("Load to Spectrogram")
                .variant(Variant::SECONDARY)
                .enabled(sel_count > 0)
                .show(ui)
                .clicked()
            {
                *action = Some(FooterEvent::LoadRoiToSpectrogram);
            }
        }
        DataLibraryTab::UniqueInstruments => {
            if Button::new("New")
                .variant(Variant::PRIMARY)
                .show(ui)
                .clicked()
            {
                *action = Some(FooterEvent::NewInstrument(true));
            }
        }
        DataLibraryTab::GenericInstruments => {
            if Button::new("New")
                .variant(Variant::PRIMARY)
                .show(ui)
                .clicked()
            {
                *action = Some(FooterEvent::NewInstrument(false));
            }
        }
    }
}

fn render_footer_right_ui(
    ui: &mut egui::Ui,
    active_tab: DataLibraryTab,
    sel_count: usize,
    allow_close: bool,
    action: &mut Option<FooterEvent>,
) {
    if Button::new("Edit")
        .variant(Variant::SECONDARY)
        .enabled(sel_count == 1)
        .show(ui)
        .clicked()
    {
        *action = Some(FooterEvent::Edit);
    }

    let export_menu_id = ui.scope_id().with("data_library_export_menu_open");
    let mut export_open = if sel_count == 0 {
        false
    } else {
        ui.data_mut(|data| data.get_temp::<bool>(export_menu_id).unwrap_or(false))
    };
    let export_anchor = Button::new("Export")
        .variant(Variant::SECONDARY)
        .enabled(sel_count > 0)
        .show(ui);
    if export_anchor.clicked() {
        export_open = !export_open;
    }
    if export_open {
        let mut ran = false;
        craft_ui_widgets::popover::Popover::new("Export", Bind::bound(&mut export_open))
            .opened_by(&export_anchor.response)
            .show(ui, |ui, _| {
                craft_ui_widgets::menu::Menu::inline("Export").show(ui, |ui, _| {
                    render_export_menu_items(ui, active_tab, action, &mut ran);
                });
            });
        if ran {
            export_open = false;
        }
    }
    ui.data_mut(|data| data.insert_temp(export_menu_id, export_open));

    render_footer_primary_button(ui, active_tab, sel_count, action);

    if allow_close
        && Button::new("Close")
            .variant(Variant::SECONDARY)
            .show(ui)
            .clicked()
    {
        *action = Some(FooterEvent::Close);
    }
}

fn round_subnormal_f32(sign: u32, sig: u64, exp32: i32) -> f32 {
    let shift = u32::try_from(30_i32.saturating_sub(exp32)).unwrap_or(64);
    if shift >= 54 {
        return f32::from_bits(sign);
    }
    let shifted = sig >> shift;
    let round_bit = (sig >> shift.saturating_sub(1)) & 1_u64;
    let sticky_mask = (1_u64 << shift.saturating_sub(1)).saturating_sub(1);
    let sticky = (sig & sticky_mask) != 0;
    let inc = u64::from(round_bit == 1_u64 && (sticky || (shifted & 1_u64) != 0));
    let rounded = shifted.saturating_add(inc);
    let mant = u32::try_from(rounded).unwrap_or(0);
    f32::from_bits(sign | mant)
}
