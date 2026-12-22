//! Dockable Data Library panel browsing saved spectra, spectrograms, ROIs, and
//! unique/generic instruments with multi-selection, export, and CRUD modals.
//!
//! Rendered inside the workbench via [`DataLibraryWindow::render_contents`].

mod actions;
mod export;
mod footer;
mod format;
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
use craft_ui_contract::contract::{Props as _, Show as _};
use craft_ui_widgets::buttons::Button;
use eframe::egui;

use luracs_core::settings::SharedSettings;
use luracs_core::{AppCommand, IoManager, SpectrogramManager, SpectrumManager};
use luracs_egui_kit::PendingFileSlot;
use luracs_egui_kit::chrome::{StatusMessage, render_footer_bar, render_status_strip};
use luracs_egui_kit::events::DataLibraryTab;
use luracs_egui_kit::layout::UiMetrics;

pub(super) use footer::FooterOptions;
use footer::{FooterEvent, render_footer_left_ui, render_footer_right_ui};
pub(super) use format::f64_to_f32;
use format::format_duration;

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

    /// Returns `true` if any deletion confirmation or metadata edit modal is open.
    #[must_use]
    pub const fn has_open_modal(&self) -> bool {
        self.pending_delete.is_some()
            || self.edit_spectrum.is_some()
            || self.edit_spectrogram.is_some()
            || self.edit_roi.is_some()
            || self.edit_instrument.is_some()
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

    fn prepare_frame(&mut self) {
        self.poll_export();

        if self.needs_refresh {
            self.gui_actions.push_cmd(AppCommand::RunFileIndex);
            self.needs_refresh = false;
        }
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

        let pad_sm = crate::f32_to_i8_clamped(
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
