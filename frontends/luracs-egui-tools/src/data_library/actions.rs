//! Library load and delete operations for [`DataLibraryWindow`].

use std::path::PathBuf;

use luracs_core::settings::{SharedSettings, SharedSettingsExt as _};
use luracs_core::spectrogram::{Spectrogram, SpectrogramConfig, SpectrogramMode};
use luracs_core::{
    AppCommand, ImportOptions, ImportSource, IndexKind, IoManager, SpectrogramManager,
    SpectrumImportBundle, SpectrumViewMode,
};
use luracs_egui_kit::GuiAction;
use luracs_egui_kit::events::DataLibraryTab;
use luracs_io::XmlParser;

use super::{DataLibraryWindow, PendingDelete};

impl DataLibraryWindow {
    fn delete_library_instruments(&mut self, kind: IndexKind, keys: Vec<String>) {
        for key in keys {
            self.gui_actions.push_cmd(AppCommand::DeleteLibraryFile {
                kind,
                path: PathBuf::from(&key),
                instrument_key: Some(key),
            });
        }
        self.needs_refresh = true;
    }

    fn delete_library_paths(&mut self, kind: IndexKind, paths: Vec<PathBuf>) {
        for path in paths {
            self.gui_actions.push_cmd(AppCommand::DeleteLibraryFile {
                kind,
                path,
                instrument_key: None,
            });
        }
        self.needs_refresh = true;
    }

    pub(super) fn initiate_delete(&mut self) {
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

    pub(super) fn load_rois_to_spectrogram(&mut self, paths: &[PathBuf]) {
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

    pub(super) fn load_rois_to_spectrum(&mut self, paths: &[PathBuf]) {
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

    pub(super) fn load_spectrograms(&mut self, settings: &SharedSettings, paths: &[PathBuf]) {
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

    pub(super) fn load_spectrums(&mut self, io_manager: &IoManager, paths: &[PathBuf]) {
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

    pub(super) fn perform_delete(
        &mut self,
        spectrogram_manager: &SpectrogramManager,
        pending: PendingDelete,
    ) {
        match pending {
            PendingDelete::Paths {
                kind: DataLibraryTab::Spectrum,
                paths,
            } => {
                self.delete_library_paths(IndexKind::Spectrum, paths);
                self.selected_spectrums.clear();
            }
            PendingDelete::Paths {
                kind: DataLibraryTab::Spectrogram,
                paths,
            } => {
                if let Some(name) = find_loaded_spectrogram(spectrogram_manager, &paths) {
                    self.status_message = Some((
                        format!(
                            "Spectrogram '{name}' must be unloaded from memory before it can be deleted."
                        ),
                        true,
                    ));
                    return;
                }
                self.delete_library_paths(IndexKind::Spectrogram, paths);
                self.selected_spectrograms.clear();
            }
            PendingDelete::Paths {
                kind: DataLibraryTab::Roi,
                paths,
            } => {
                self.delete_library_paths(IndexKind::Roi, paths);
                self.selected_rois.clear();
            }
            PendingDelete::Instruments {
                kind: DataLibraryTab::UniqueInstruments,
                keys,
            } => {
                self.delete_library_instruments(IndexKind::UniqueInstrument, keys);
                self.selected_unique_instruments.clear();
            }
            PendingDelete::Instruments {
                kind: DataLibraryTab::GenericInstruments,
                keys,
            } => {
                self.delete_library_instruments(IndexKind::GenericInstrument, keys);
                self.selected_generic_instruments.clear();
            }
            PendingDelete::Paths {
                kind: DataLibraryTab::UniqueInstruments | DataLibraryTab::GenericInstruments,
                ..
            }
            | PendingDelete::Instruments {
                kind: DataLibraryTab::Spectrum | DataLibraryTab::Spectrogram | DataLibraryTab::Roi,
                ..
            } => {}
        }
    }
}

fn find_loaded_spectrogram(
    spectrogram_manager: &SpectrogramManager,
    paths: &[PathBuf],
) -> Option<String> {
    for path in paths {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if spectrogram_manager
            .spectrogram_registry
            .contains(name.as_ref())
        {
            return Some(name.into_owned());
        }
    }
    None
}
