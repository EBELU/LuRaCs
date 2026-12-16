//! File indexing, import/export coordination, and instrument library persistence.
//!
//! [`IoManager`] owns the five-library [`FileIndex`], [`Importer`], [`Exporter`],
//! and both unique and generic [`InstrumentLibrary`] instances.

mod exporter;
mod importer;
mod indexer;
#[cfg(test)]
mod tests;

pub use exporter::{ExportFilter, ExportFormat, ExportOutcome, Exporter};
pub use importer::{ImportFilter, ImportOutcome, Importer, initial_dialog_dir};
pub use indexer::{FileIndex, IndexedFile, Indexer, ParserKind, SaveFn, SaveInput};

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use thiserror::Error;

use crate::core::events::{
    AppCommand, AppEvent, FileIndexEvent, IndexKind, IoManagerEvent, SpectrumManagerEvent,
};
use crate::core::instrument_library::{Instrument, InstrumentLibrary, LibraryKind};
use crate::settings::{Paths, Settings};
use luracs_domain::Spectrum;
use luracs_io::{
    DbParseError, InstrumentRef, LibraryZipError, SpeParseError, TkaParseError, XmlParseError,
    save_instrument_to_library, save_rois_to_library, save_spectrum_to_library,
};

/// Errors returned by file indexing, parsing, ZIP archive, and library persistence operations.
#[derive(Debug, Error)]
pub enum IoManagerError {
    /// Underlying filesystem I/O error.
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    /// Invalid or failed glob pattern match.
    #[error("glob: {0}")]
    Glob(String),
    /// N42/XML file parsing error.
    #[error("XML parse: {0}")]
    Xml(#[from] XmlParseError),
    /// Spectrogram SQLite database parsing error.
    #[error("DB parse: {0}")]
    Db(#[from] DbParseError),
    /// ORTEC `.Spe` file parsing error.
    #[error("Spe parse: {0}")]
    Spe(#[from] SpeParseError),
    /// Canberra `.TKA` file parsing error.
    #[error("Tka parse: {0}")]
    Tka(#[from] TkaParseError),
    /// Library ZIP export/import error.
    #[error("zip: {0}")]
    Zip(#[from] LibraryZipError),
    /// Save callback returned a persistence error.
    #[error("save: {0}")]
    Save(String),
    /// File path had an unsupported or unrecognized extension.
    #[error("unknown file kind: {0}")]
    UnknownKind(PathBuf),
    /// [`Indexer::save_file`] was called on an index without a configured [`SaveFn`].
    #[error("no save function set for this indexer")]
    NoSaveFn,
    /// Requested file path was not found in the index.
    #[error("key not found in index: {0}")]
    MissingKey(PathBuf),
}

/// Convenience result alias for I/O manager operations.
pub type Result<T> = std::result::Result<T, IoManagerError>;

/// Coordinates library file indexing, user file import/export, and instrument libraries.
pub struct IoManager {
    /// Five-category on-disk library file index.
    pub file_index: FileIndex,
    /// User file importer supporting XML/N42, SPE, TKA, DB, ROI, instrument, and ZIP files.
    pub importer: Importer,
    /// User file and ZIP library exporter.
    pub exporter: Exporter,
    /// In-memory registry of per-serial-number unique instruments.
    pub unique_instrument_library: InstrumentLibrary,
    /// In-memory registry of shared generic instrument models.
    pub generic_instrument_library: InstrumentLibrary,
    unique_instrument_library_dir: PathBuf,
    events: VecDeque<IoManagerEvent>,
}

/// Builds the four [`SaveFn`] persistence callbacks (spectrum, ROI, unique instrument, generic instrument) for `paths`.
pub fn library_save_fns(paths: &Paths) -> (SaveFn, SaveFn, SaveFn, SaveFn) {
    let spectrum_lib = paths.spectrum_library.clone();
    let roi_lib = paths.roi_library.clone();
    let unique_lib = paths.unique_instrument_library.clone();
    let generic_lib = paths.generic_instrument_library.clone();
    let unique_lib_for_generic = unique_lib.clone();
    let generic_lib_for_generic = generic_lib.clone();

    let spectrum_save: SaveFn = Box::new(move |input| match input {
        SaveInput::Spectrum(spec) => {
            save_spectrum_to_library(spec, &spectrum_lib).map_err(|e| e.to_string())
        }
        _ => Err("wrong input for spectrum indexer".into()),
    });
    let roi_save: SaveFn = Box::new(move |input| match input {
        SaveInput::Rois { rois, name } => {
            let mut dummy = Spectrum::new(1, name);
            for r in rois {
                dummy.set_roi(r.clone());
            }
            save_rois_to_library(&dummy, &roi_lib).map_err(|e| e.to_string())
        }
        _ => Err("wrong input for roi indexer".into()),
    });
    let unique_save: SaveFn = Box::new(move |input| match input {
        SaveInput::UniqueInstrument(u) => {
            save_instrument_to_library(InstrumentRef::Unique(u), &unique_lib, &generic_lib)
                .map_err(|e| e.to_string())
        }
        _ => Err("wrong input for unique-instrument indexer".into()),
    });
    let generic_save: SaveFn = Box::new(move |input| match input {
        SaveInput::GenericInstrument(g) => save_instrument_to_library(
            InstrumentRef::Generic(g),
            &unique_lib_for_generic,
            &generic_lib_for_generic,
        )
        .map_err(|e| e.to_string()),
        _ => Err("wrong input for generic-instrument indexer".into()),
    });

    (spectrum_save, roi_save, unique_save, generic_save)
}

impl IoManager {
    /// Constructs an [`IoManager`] configured from application [`Settings`].
    pub fn from_settings(settings: &Settings) -> Self {
        let (spectrum_save, roi_save, unique_save, generic_save) =
            library_save_fns(&settings.paths);
        Self::new(
            &settings.paths.appdata,
            settings.paths.last_opened_dir.clone(),
            settings.plotting.tabbed_spectrum_view,
            spectrum_save,
            roi_save,
            unique_save,
            generic_save,
        )
    }

    /// Constructs an [`IoManager`] with explicit directories and library save callbacks.
    pub fn new(
        appdata: &Path,
        last_opened_dir: PathBuf,
        tabbed_spectrum_view: bool,
        spectrum_save: SaveFn,
        roi_save: SaveFn,
        unique_instrument_save: SaveFn,
        generic_instrument_save: SaveFn,
    ) -> Self {
        let file_index = FileIndex::new(
            appdata,
            spectrum_save,
            roi_save,
            unique_instrument_save,
            generic_instrument_save,
        );
        Self {
            file_index,
            importer: Importer::new(last_opened_dir.clone(), tabbed_spectrum_view),
            exporter: Exporter::new(last_opened_dir),
            unique_instrument_library: InstrumentLibrary::new(LibraryKind::Unique),
            generic_instrument_library: InstrumentLibrary::new(LibraryKind::Generic),
            unique_instrument_library_dir: appdata.join("unique_instrument_library"),
            events: VecDeque::new(),
        }
    }

    /// Drains and returns all pending [`IoManagerEvent`] values in FIFO order.
    pub fn drain_events(&mut self) -> Vec<IoManagerEvent> {
        self.events.drain(..).collect()
    }

    /// Enqueues a status or error [`IoManagerEvent`] for frontend display.
    pub fn emit(&mut self, ev: IoManagerEvent) {
        self.events.push_back(ev);
    }

    /// Zips `appdata` into `zip_path`, updates the exporter's last directory, and emits a status event.
    pub fn export_data_library(&mut self, appdata: &Path, zip_path: &Path) {
        if let Some(parent) = zip_path.parent() {
            self.exporter.set_last_opened_dir(parent.to_path_buf());
        }
        match self.exporter.do_export_library(appdata, zip_path) {
            Ok(()) => {
                tracing::info!(path = %zip_path.display(), "Exported data library");
                self.emit(IoManagerEvent::StatusMessage(format!(
                    "Exported library to {}",
                    zip_path.display()
                )));
            }
            Err(e) => {
                tracing::error!(path = %zip_path.display(), error = %e, "Library export failed");
                self.emit(IoManagerEvent::StatusMessage(format!(
                    "Library export failed: {e}"
                )));
            }
        }
    }

    /// Extracts a library archive at `zip_path` into `appdata` and emits a status event.
    pub fn import_data_library(&mut self, zip_path: &Path, appdata: &Path) {
        match self.importer.do_import_library(zip_path, appdata) {
            Ok(()) => {
                tracing::info!(path = %zip_path.display(), "Imported data library");
                self.emit(IoManagerEvent::StatusMessage(
                    "Imported data library".into(),
                ));
            }
            Err(e) => {
                tracing::error!(path = %zip_path.display(), error = %e, "Library import failed");
                self.emit(IoManagerEvent::StatusMessage(format!(
                    "Library import failed: {e}"
                )));
            }
        }
    }

    /// Copies third-party detector driver `files` into `library_dir`, logging any I/O errors.
    pub fn import_driver_files(&self, files: &[PathBuf], library_dir: &Path) {
        if let Err(e) = std::fs::create_dir_all(library_dir) {
            tracing::error!("Could not create driver library: {e}");
            return;
        }
        for src in files {
            if !src.is_file() {
                continue;
            }
            let Some(file_name) = src.file_name() else {
                continue;
            };
            let dst = library_dir.join(file_name);
            if let Err(e) = std::fs::copy(src, &dst) {
                tracing::error!("Could not copy {}: {e}", src.display());
            }
        }
    }

    /// Drains startup file-index events and populates the unique and generic instrument libraries.
    pub fn load_indexed_instruments(&mut self) {
        // NOTE: Startup indexing populates `file_index` before the event loop begins; drain
        // those initial `ItemAdded` events here so instrument libraries are warm on frame 0.
        for ev in self.file_index.drain_events() {
            if let FileIndexEvent::ItemAdded { which, path } = ev {
                match which {
                    IndexKind::UniqueInstrument => {
                        if let Some(p) = self
                            .file_index
                            .unique_instrument
                            .get(&path)
                            .and_then(|f| f.as_xml())
                        {
                            let key = path.to_string_lossy().into_owned();
                            drop(
                                self.unique_instrument_library
                                    .set_instrument_from_parser(&key, p),
                            );
                        }
                    }
                    IndexKind::GenericInstrument => {
                        if let Some(p) = self
                            .file_index
                            .generic_instrument
                            .get(&path)
                            .and_then(|f| f.as_xml())
                        {
                            let key = path.to_string_lossy().into_owned();
                            drop(
                                self.generic_instrument_library
                                    .set_instrument_from_parser(&key, p),
                            );
                        }
                    }
                    IndexKind::Spectrum | IndexKind::Spectrogram | IndexKind::Roi => {}
                }
            }
        }
    }

    /// Reacts to file-index and spectrum instrument-discovery [`AppEvent`]s.
    pub fn handle_event(&mut self, event: &AppEvent) {
        match event {
            AppEvent::FileIndex(FileIndexEvent::ItemAdded { which, path }) => match which {
                IndexKind::UniqueInstrument => {
                    if let Some(p) = self
                        .file_index
                        .unique_instrument
                        .get(path)
                        .and_then(|f| f.as_xml())
                    {
                        let key = path.to_string_lossy().into_owned();
                        drop(
                            self.unique_instrument_library
                                .set_instrument_from_parser(&key, p),
                        );
                    }
                }
                IndexKind::GenericInstrument => {
                    if let Some(p) = self
                        .file_index
                        .generic_instrument
                        .get(path)
                        .and_then(|f| f.as_xml())
                    {
                        let key = path.to_string_lossy().into_owned();
                        drop(
                            self.generic_instrument_library
                                .set_instrument_from_parser(&key, p),
                        );
                    }
                }
                IndexKind::Spectrum | IndexKind::Spectrogram | IndexKind::Roi => {}
            },
            AppEvent::Spectrum(SpectrumManagerEvent::InstrumentDiscovered(instr)) => {
                if self
                    .unique_instrument_library
                    .get_instrument_by_name(&instr.name)
                    .is_some()
                {
                    return;
                }
                if let Err(e) = std::fs::create_dir_all(&self.unique_instrument_library_dir) {
                    tracing::warn!("create unique_instrument_library_dir failed: {e}");
                    return;
                }
                let file_path = self
                    .unique_instrument_library_dir
                    .join(&instr.name)
                    .with_extension("xml");
                let mut dummy = Spectrum::new(1, "Dummy");
                dummy.instrument = Some(Arc::new((**instr).clone()));
                if let Err(e) = luracs_io::N42Writer::new(
                    &dummy,
                    &file_path,
                    luracs_io::WriteOptions {
                        export_spectrum: false,
                        export_rois: false,
                        export_instrument: true,
                        comment: None,
                    },
                )
                .and_then(|w| w.write_out())
                {
                    tracing::warn!(instrument = %instr.name, "persist instrument failed: {e}");
                    return;
                }
                if let Err(e) = self.unique_instrument_library.set_raw(
                    file_path.to_string_lossy().into_owned(),
                    Instrument::Unique((**instr).clone()),
                ) {
                    tracing::warn!(instrument = %instr.name, "register instrument failed: {e}");
                }
            }
            _ => {}
        }
    }

    /// Executes an [`AppCommand`] targeting file indexing, persistence, or instrument libraries.
    pub fn handle_command(&mut self, cmd: &AppCommand) {
        match cmd {
            AppCommand::SetTabbedSpectrumView(tabbed) => {
                self.importer.tabbed_spectrum_view = *tabbed;
            }
            AppCommand::SetInstrumentCalibration {
                instrument_name,
                degree,
                coefficients,
                ref_channels,
                ref_energies,
            } => {
                if let Err(e) = self.unique_instrument_library.set_calibration(
                    instrument_name,
                    *degree,
                    coefficients,
                    ref_channels,
                    ref_energies,
                ) {
                    tracing::warn!(instrument = %instrument_name, "set_calibration failed: {e}");
                }
            }
            AppCommand::SetInstrumentResolution {
                instrument_name,
                include_all_of_model,
                params,
                energies,
                fwhms,
            } => {
                self.apply_to_instruments(instrument_name, *include_all_of_model, |lib, key| {
                    if let Err(e) = lib.set_resolution(key, params, energies, fwhms) {
                        tracing::warn!(instrument = %key, error = %e, "set_resolution failed");
                    }
                });
            }
            AppCommand::SetInstrumentEfficiency {
                instrument_name,
                include_all_of_model,
                params,
                energies,
                efficiencies,
            } => {
                self.apply_to_instruments(instrument_name, *include_all_of_model, |lib, key| {
                    if let Err(e) = lib.set_efficiency(key, params, energies, efficiencies) {
                        tracing::warn!(instrument = %key, error = %e, "set_efficiency failed");
                    }
                });
            }
            AppCommand::RunFileIndex => {
                self.file_index.run_index_all();
            }
            AppCommand::DeleteLibraryFile {
                kind,
                path,
                instrument_key,
            } => {
                let res = match kind {
                    IndexKind::Spectrum => self.file_index.spectrum.delete_file(path),
                    IndexKind::Spectrogram => self.file_index.spectrogram.delete_file(path),
                    IndexKind::Roi => self.file_index.roi.delete_file(path),
                    IndexKind::UniqueInstrument => {
                        if let Some(key) = instrument_key {
                            self.unique_instrument_library.remove_instrument(key);
                        }
                        if path.exists() {
                            self.file_index.unique_instrument.delete_file(path)
                        } else {
                            Ok(())
                        }
                    }
                    IndexKind::GenericInstrument => {
                        if let Some(key) = instrument_key {
                            self.generic_instrument_library.remove_instrument(key);
                        }
                        if path.exists() {
                            self.file_index.generic_instrument.delete_file(path)
                        } else {
                            Ok(())
                        }
                    }
                };
                if let Err(e) = res {
                    tracing::warn!(kind = ?kind, path = %path.display(), error = %e, "Delete library file failed");
                    self.events.push_back(IoManagerEvent::Error {
                        title: "Delete Library File Error".into(),
                        message: format!("Failed to delete {}: {e}", path.display()),
                    });
                }
            }
            AppCommand::UpdateLibrarySpectrum { old_path, spectrum } => {
                if let Err(e) = self
                    .file_index
                    .spectrum
                    .update_file(old_path, SaveInput::Spectrum(spectrum))
                {
                    tracing::warn!(old_path = %old_path.display(), error = %e, "Update library spectrum failed");
                    self.events.push_back(IoManagerEvent::Error {
                        title: "Update Spectrum Error".into(),
                        message: format!("Failed to update spectrum {}: {e}", old_path.display()),
                    });
                }
            }
            AppCommand::RenameLibrarySpectrogram { old_path, new_path } => {
                if let Err(e) = self.file_index.spectrogram.rename_file(old_path, new_path) {
                    tracing::warn!(
                        old_path = %old_path.display(),
                        new_path = %new_path.display(),
                        error = %e,
                        "Rename spectrogram failed"
                    );
                    self.events.push_back(IoManagerEvent::Error {
                        title: "Rename Spectrogram Error".into(),
                        message: format!("Failed to rename {}: {e}", old_path.display()),
                    });
                }
            }
            AppCommand::UpdateLibraryRois {
                old_path,
                name,
                rois,
            } => {
                if let Err(e) = self
                    .file_index
                    .roi
                    .update_file(old_path, SaveInput::Rois { rois, name })
                {
                    tracing::warn!(old_path = %old_path.display(), name = %name, error = %e, "Update library ROIs failed");
                    self.events.push_back(IoManagerEvent::Error {
                        title: "Update ROIs Error".into(),
                        message: format!("Failed to update ROIs {}: {e}", old_path.display()),
                    });
                }
            }
            AppCommand::SaveLibraryInstrument {
                old_key,
                instrument,
            } => match instrument.as_ref() {
                Instrument::Unique(u) => {
                    if let Err(e) = self
                        .file_index
                        .unique_instrument
                        .save_file(SaveInput::UniqueInstrument(u))
                    {
                        tracing::warn!(instrument = %u.name, error = %e, "Save unique instrument failed");
                        self.events.push_back(IoManagerEvent::Error {
                            title: "Save Instrument Error".into(),
                            message: format!("Failed to save instrument {}: {e}", u.name),
                        });
                    } else if let Some(old) = old_key {
                        if let Err(e) = self
                            .unique_instrument_library
                            .rename_instrument(old, Instrument::Unique(u.clone()))
                        {
                            tracing::warn!(old_key = %old, instrument = %u.name, error = %e, "Rename unique instrument in library failed");
                        }
                        if let Err(e) = self
                            .file_index
                            .unique_instrument
                            .delete_file(Path::new(old))
                        {
                            tracing::warn!(old_key = %old, error = %e, "Delete old unique instrument file failed");
                        }
                    } else if let Err(e) = self
                        .unique_instrument_library
                        .add_instrument(Instrument::Unique(u.clone()))
                    {
                        tracing::warn!(instrument = %u.name, error = %e, "Add unique instrument to library failed");
                    }
                }
                Instrument::Generic(g) => {
                    if let Err(e) = self
                        .file_index
                        .generic_instrument
                        .save_file(SaveInput::GenericInstrument(g))
                    {
                        tracing::warn!(instrument = %g.model, error = %e, "Save generic instrument failed");
                        self.events.push_back(IoManagerEvent::Error {
                            title: "Save Instrument Error".into(),
                            message: format!("Failed to save instrument {}: {e}", g.model),
                        });
                    } else if let Some(old) = old_key {
                        if let Err(e) = self
                            .generic_instrument_library
                            .rename_instrument(old, Instrument::Generic(g.clone()))
                        {
                            tracing::warn!(old_key = %old, instrument = %g.model, error = %e, "Rename generic instrument in library failed");
                        }
                        if let Err(e) = self
                            .file_index
                            .generic_instrument
                            .delete_file(Path::new(old))
                        {
                            tracing::warn!(old_key = %old, error = %e, "Delete old generic instrument file failed");
                        }
                    } else if let Err(e) = self
                        .generic_instrument_library
                        .add_instrument(Instrument::Generic(g.clone()))
                    {
                        tracing::warn!(instrument = %g.model, error = %e, "Add generic instrument to library failed");
                    }
                }
            },
            _ => {}
        }
    }

    fn apply_to_instruments(
        &mut self,
        target_key: &str,
        include_all_of_model: bool,
        mut f: impl FnMut(&mut InstrumentLibrary, &str),
    ) {
        let model_matching = |lib: &InstrumentLibrary, model: &str| -> Vec<String> {
            lib.get_instrument_names()
                .into_iter()
                .filter(|k| {
                    lib.get_instrument_by_name(k)
                        .is_some_and(|i| i.model() == model)
                })
                .collect()
        };

        if let Some(instr) = self
            .unique_instrument_library
            .get_instrument_by_name(target_key)
        {
            let model = instr.model().to_string();
            let u_keys = if include_all_of_model {
                model_matching(&self.unique_instrument_library, &model)
            } else {
                vec![target_key.to_string()]
            };
            for k in &u_keys {
                f(&mut self.unique_instrument_library, k);
            }
            if include_all_of_model {
                let g_keys = model_matching(&self.generic_instrument_library, &model);
                for k in &g_keys {
                    f(&mut self.generic_instrument_library, k);
                }
            }
        } else if let Some(instr) = self
            .generic_instrument_library
            .get_instrument_by_name(target_key)
        {
            let model = instr.model().to_string();
            let g_keys = if include_all_of_model {
                model_matching(&self.generic_instrument_library, &model)
            } else {
                vec![target_key.to_string()]
            };
            for k in &g_keys {
                f(&mut self.generic_instrument_library, k);
            }
        }
    }
}
