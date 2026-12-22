//! File library indexing, import/export coordination, and instrument library persistence.
//!
//! [`IoManager`] owns the five-library [`FileIndex`], [`Importer`], [`Exporter`], and
//! the unique and generic [`InstrumentLibrary`] registries.

mod exporter;
mod importer;
mod indexer;
#[cfg(test)]
mod tests;

pub use exporter::{ExportFilter, ExportFormat, ExportOutcome, Exporter};
pub use importer::{ImportFilter, ImportOutcome, Importer, initial_dialog_dir};
pub use indexer::{FileIndex, IndexedFile, Indexer, ParserKind, RoisSaveInput, SaveFn, SaveInput};

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use thiserror::Error;

use crate::core::events::{
    AppCommand, AppEvent, FileIndexEvent, IndexKind, IoManagerEvent, SpectrumManagerEvent,
};
use crate::core::instrument_library::{Instrument, InstrumentLibrary, LibraryKind};
use crate::settings::{Paths, Settings};
use luracs_domain::{GenericInstrument, Roi, Spectrum, UniqueInstrument};
use luracs_io::{
    DbParseError, InstrumentRef, LibraryZipError, SpeParseError, TkaParseError, XmlParseError,
    save_instrument_to_library, save_rois_to_library, save_spectrum_to_library,
};

/// Internal routing tag for [`AppCommand`] variants handled by [`IoManager`].
#[derive(Clone, Copy)]
enum IoCommandKind {
    DeleteLibraryFile,
    RenameLibrarySpectrogram,
    RunFileIndex,
    SaveLibraryInstrument,
    SetInstrumentCalibration,
    SetInstrumentEfficiency,
    SetInstrumentResolution,
    SetTabbedSpectrumView,
    UpdateLibraryRois,
    UpdateLibrarySpectrum,
}

/// Coordinates library file indexing, import/export flows, and persisted instrument libraries.
pub struct IoManager {
    events: VecDeque<IoManagerEvent>,
    /// Library zip exporter and dialog path tracker.
    pub exporter: Exporter,
    /// Directory-backed file indexes for spectra, spectrograms, ROIs, and instruments.
    pub file_index: FileIndex,
    /// In-memory registry of generic detector model templates.
    pub generic_instrument_library: InstrumentLibrary,
    /// Multi-format file importer and library zip extractor.
    pub importer: Importer,
    /// In-memory registry of serialized per-unit unique instruments.
    pub unique_instrument_library: InstrumentLibrary,
    unique_instrument_library_dir: PathBuf,
}

/// Error returned by [`IoManager`], [`FileIndex`], [`Importer`], or [`Exporter`] operations.
#[derive(Debug, Error)]
pub enum IoManagerError {
    /// SQLite spectrogram database parser error.
    #[error("DB parse: {0}")]
    Db(#[from] DbParseError),
    /// Invalid glob pattern during directory indexing.
    #[error("glob: {0}")]
    Glob(String),
    /// Filesystem I/O failure.
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    /// Requested file path was not present in the index.
    #[error("key not found in index: {0}")]
    MissingKey(PathBuf),
    /// [`Indexer::save_file`] was invoked on an indexer without a configured [`SaveFn`].
    #[error("no save function set for this indexer")]
    NoSaveFn,
    /// Save callback reported an error while writing an indexed item.
    #[error("save: {0}")]
    Save(String),
    /// IAEA `.Spe` spectrum parser error.
    #[error("Spe parse: {0}")]
    Spe(#[from] SpeParseError),
    /// Canberra `.TKA` spectrum parser error.
    #[error("Tka parse: {0}")]
    Tka(#[from] TkaParseError),
    /// File extension did not match any supported import format.
    #[error("unknown file kind: {0}")]
    UnknownKind(PathBuf),
    /// N42/XML parser error.
    #[error("XML parse: {0}")]
    Xml(#[from] XmlParseError),
    /// Library zip archive creation or extraction error.
    #[error("zip: {0}")]
    Zip(#[from] LibraryZipError),
}

/// Convenience result alias for [`IoManager`] and library I/O operations.
pub type IoManagerResult<T> = Result<T, IoManagerError>;

impl std::fmt::Debug for IoManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IoManager")
            .field("file_index", &self.file_index)
            .field("importer", &self.importer)
            .field("exporter", &self.exporter)
            .field(
                "unique_instrument_count",
                &self.unique_instrument_library.len(),
            )
            .field(
                "generic_instrument_count",
                &self.generic_instrument_library.len(),
            )
            .field(
                "unique_instrument_library_dir",
                &self.unique_instrument_library_dir,
            )
            .field("pending_events", &self.events.len())
            .finish()
    }
}

impl IoManager {
    fn apply_to_instruments(
        &mut self,
        target_key: &str,
        include_all_of_model: bool,
        mut apply_fn: impl FnMut(&mut InstrumentLibrary, &str),
    ) {
        let model_matching = |lib: &InstrumentLibrary, model: &str| -> Vec<String> {
            lib.get_instrument_names()
                .into_iter()
                .filter(|key| {
                    lib.get_instrument_by_name(key)
                        .is_some_and(|instr| instr.model() == model)
                })
                .collect()
        };

        if let Some(instr) = self
            .unique_instrument_library
            .get_instrument_by_name(target_key)
        {
            let model = instr.model().to_owned();
            let unique_keys = if include_all_of_model {
                model_matching(&self.unique_instrument_library, &model)
            } else {
                vec![target_key.to_owned()]
            };
            for key in &unique_keys {
                apply_fn(&mut self.unique_instrument_library, key);
            }
            if include_all_of_model {
                let generic_keys = model_matching(&self.generic_instrument_library, &model);
                for key in &generic_keys {
                    apply_fn(&mut self.generic_instrument_library, key);
                }
            }
        } else if let Some(instr) = self
            .generic_instrument_library
            .get_instrument_by_name(target_key)
        {
            let model = instr.model().to_owned();
            let generic_keys = if include_all_of_model {
                model_matching(&self.generic_instrument_library, &model)
            } else {
                vec![target_key.to_owned()]
            };
            for key in &generic_keys {
                apply_fn(&mut self.generic_instrument_library, key);
            }
        }
    }

    const fn classify_command(cmd: &AppCommand) -> Option<IoCommandKind> {
        use AppCommand as Cmd;

        match cmd {
            Cmd::SetTabbedSpectrumView(_) => Some(IoCommandKind::SetTabbedSpectrumView),
            Cmd::SetInstrumentCalibration { .. } => Some(IoCommandKind::SetInstrumentCalibration),
            Cmd::SetInstrumentResolution { .. } => Some(IoCommandKind::SetInstrumentResolution),
            Cmd::SetInstrumentEfficiency { .. } => Some(IoCommandKind::SetInstrumentEfficiency),
            Cmd::RunFileIndex => Some(IoCommandKind::RunFileIndex),
            Cmd::DeleteLibraryFile { .. } => Some(IoCommandKind::DeleteLibraryFile),
            Cmd::UpdateLibrarySpectrum { .. } => Some(IoCommandKind::UpdateLibrarySpectrum),
            Cmd::RenameLibrarySpectrogram { .. } => Some(IoCommandKind::RenameLibrarySpectrogram),
            Cmd::UpdateLibraryRois { .. } => Some(IoCommandKind::UpdateLibraryRois),
            Cmd::SaveLibraryInstrument { .. } => Some(IoCommandKind::SaveLibraryInstrument),
            Cmd::CreateSpectrum { .. }
            | Cmd::RemoveSpectrum { .. }
            | Cmd::UpdateForeground { .. }
            | Cmd::AddSpectrogram { .. }
            | Cmd::CloseSpectrogram { .. }
            | Cmd::ResizeSpectrogramDeque(_)
            | Cmd::SetSpectrogramPaused { .. }
            | Cmd::AddSpectrogramRoi { .. }
            | Cmd::RemoveSpectrogramRoi { .. }
            | Cmd::ClearSpectrogramRois
            | Cmd::SetSpectrogramRoiEditMode(_)
            | Cmd::UpdateSpectrogramRoiBounds { .. }
            | Cmd::UpdateSpectrogramRoiAlias { .. }
            | Cmd::StartAcquisitionAll
            | Cmd::StopAcquisitionAll
            | Cmd::ResetAllSpectra
            | Cmd::DisconnectAllDevices
            | Cmd::FitRoi { .. }
            | Cmd::SetRoiEmission { .. }
            | Cmd::RefitRois { .. }
            | Cmd::SetRoiOwner { .. }
            | Cmd::AddRoi(_)
            | Cmd::RemoveRoi { .. }
            | Cmd::CalibrateSpectrum { .. }
            | Cmd::ImportSpectrumBundle(_)
            | Cmd::SetTheme { .. }
            | Cmd::SetSpectrumVisibility { .. }
            | Cmd::SetSpectrumColor { .. }
            | Cmd::ClearSpectrumBackground { .. }
            | Cmd::RenameSpectrum { .. }
            | Cmd::SetSpectrumRemark { .. }
            | Cmd::SetSpectrumBackgroundFromLoaded { .. }
            | Cmd::ImportSpectrumBackgroundFile { .. }
            | Cmd::SetSpectrumInstrumentFromLibrary { .. }
            | Cmd::DisconnectDevice { .. }
            | Cmd::SetRoiCps(_)
            | Cmd::TrackSelectedNuclide { .. }
            | Cmd::AddAndSelectRoi(_)
            | Cmd::AddAndFitRoi(_)
            | Cmd::AddRois(_)
            | Cmd::AddAndFitRois(_)
            | Cmd::PasteRoiAt { .. }
            | Cmd::ClearAllRois
            | Cmd::SelectRoi(_)
            | Cmd::SetRoiBoundRaw { .. }
            | Cmd::SetRoiBkgSub(_)
            | Cmd::CreateDeconvolvedSpectrum { .. }
            | Cmd::LoadLibrarySpectrum { .. }
            | Cmd::LoadLibrarySpectrogram { .. }
            | Cmd::LoadRoisToSpectrum(_)
            | Cmd::LoadRoisToSpectrogram(_)
            | Cmd::ConnectDevice { .. }
            | Cmd::AddMockDevice
            | Cmd::RetryBluetooth { .. }
            | Cmd::ConnectSerialGps { .. }
            | Cmd::ConnectMockGps
            | Cmd::DisconnectGps
            | Cmd::PushExternalGpsData(_)
            | Cmd::StartSpectrogram { .. }
            | Cmd::ExportDataLibrary { .. }
            | Cmd::ImportDataLibrary { .. }
            | Cmd::ImportDriverFiles { .. }
            | Cmd::ImportPaths { .. }
            | Cmd::UpdateRoiSettings { .. }
            | Cmd::SendDeviceCommand { .. }
            | Cmd::SaveSpectrumToLibrary { .. }
            | Cmd::SaveRoisToLibrary { .. }
            | Cmd::SetSpectrumBackground { .. }
            | Cmd::EstimateContinuumBackground { .. }
            | Cmd::ExportSpectrogramToSpectrum { .. } => None,
        }
    }

    /// Drains and returns all pending [`IoManagerEvent`]s in FIFO order.
    pub fn drain_events(&mut self) -> Vec<IoManagerEvent> {
        self.events.drain(..).collect()
    }

    /// Enqueues a user-facing [`IoManagerEvent`] for the next dispatch cycle.
    pub fn emit(&mut self, ev: IoManagerEvent) {
        self.events.push_back(ev);
    }

    /// Exports the `appdata` data library tree to `zip_path` and emits a status notification.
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
            Err(err) => {
                tracing::error!(path = %zip_path.display(), error = %err, "Library export failed");
                self.emit(IoManagerEvent::StatusMessage(format!(
                    "Library export failed: {err}"
                )));
            }
        }
    }

    /// Constructs an [`IoManager`] wired to the library paths and preferences in `settings`.
    #[must_use]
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

    /// Executes an [`AppCommand`] targeting file indexing, library persistence, or instrument libraries.
    pub fn handle_command(&mut self, cmd: &AppCommand) {
        let Some(kind) = Self::classify_command(cmd) else {
            return;
        };
        match kind {
            IoCommandKind::SetTabbedSpectrumView => {
                if let AppCommand::SetTabbedSpectrumView(tabbed) = cmd {
                    self.importer.tabbed_spectrum_view = *tabbed;
                }
            }
            IoCommandKind::SetInstrumentCalibration => self.handle_set_instrument_calibration(cmd),
            IoCommandKind::SetInstrumentResolution => self.handle_set_instrument_resolution(cmd),
            IoCommandKind::SetInstrumentEfficiency => self.handle_set_instrument_efficiency(cmd),
            IoCommandKind::RunFileIndex => self.file_index.run_index_all(),
            IoCommandKind::DeleteLibraryFile => {
                if let AppCommand::DeleteLibraryFile {
                    kind: idx_kind,
                    path,
                    instrument_key,
                } = cmd
                {
                    self.handle_delete_library_file(*idx_kind, path, instrument_key.as_deref());
                }
            }
            IoCommandKind::UpdateLibrarySpectrum => {
                if let AppCommand::UpdateLibrarySpectrum { old_path, spectrum } = cmd {
                    self.handle_update_library_spectrum(old_path, spectrum);
                }
            }
            IoCommandKind::RenameLibrarySpectrogram => {
                if let AppCommand::RenameLibrarySpectrogram { old_path, new_path } = cmd {
                    self.handle_rename_library_spectrogram(old_path, new_path);
                }
            }
            IoCommandKind::UpdateLibraryRois => {
                if let AppCommand::UpdateLibraryRois {
                    old_path,
                    name,
                    rois,
                } = cmd
                {
                    self.handle_update_library_rois(old_path, name, rois);
                }
            }
            IoCommandKind::SaveLibraryInstrument => {
                if let AppCommand::SaveLibraryInstrument {
                    old_key,
                    instrument,
                } = cmd
                {
                    self.handle_save_library_instrument(old_key.as_deref(), instrument);
                }
            }
        }
    }

    fn handle_delete_library_file(
        &mut self,
        kind: IndexKind,
        path: &Path,
        instrument_key: Option<&str>,
    ) {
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
        if let Err(err) = res {
            tracing::warn!(kind = ?kind, path = %path.display(), error = %err, "Delete library file failed");
            self.events.push_back(IoManagerEvent::Error {
                title: "Delete Library File Error".into(),
                message: format!("Failed to delete {}: {err}", path.display()),
            });
        }
    }

    /// Reacts to file-index and discovered-instrument [`AppEvent`]s.
    pub fn handle_event(&mut self, event: &AppEvent) {
        match event {
            AppEvent::FileIndex(FileIndexEvent::ItemAdded { which, path }) => {
                self.index_instrument_from_path(*which, path);
            }
            AppEvent::Spectrum(SpectrumManagerEvent::InstrumentDiscovered(instr)) => {
                self.handle_instrument_discovered(instr);
            }
            AppEvent::Run(_)
            | AppEvent::Spectrum(_)
            | AppEvent::Roi(_)
            | AppEvent::Spectrogram(_)
            | AppEvent::FileIndex(FileIndexEvent::IndexUpdated { .. })
            | AppEvent::Io(_)
            | AppEvent::Theme(_)
            | AppEvent::Instrument(_)
            | AppEvent::Nuclide(_)
            | AppEvent::Settings(_) => {}
        }
    }

    fn handle_instrument_discovered(&mut self, instr: &UniqueInstrument) {
        if self
            .unique_instrument_library
            .get_instrument_by_name(&instr.name)
            .is_some()
        {
            return;
        }
        let Some(file_path) = self.persist_discovered_instrument(instr) else {
            return;
        };
        if let Err(err) = self.unique_instrument_library.set_raw(
            file_path.to_string_lossy().into_owned(),
            Instrument::Unique(instr.clone()),
        ) {
            tracing::warn!(instrument = %instr.name, "register instrument failed: {err}");
        }
    }

    fn handle_rename_library_spectrogram(&mut self, old_path: &Path, new_path: &Path) {
        if let Err(err) = self.file_index.spectrogram.rename_file(old_path, new_path) {
            tracing::warn!(
                old_path = %old_path.display(),
                new_path = %new_path.display(),
                error = %err,
                "Rename spectrogram failed"
            );
            self.events.push_back(IoManagerEvent::Error {
                title: "Rename Spectrogram Error".into(),
                message: format!("Failed to rename {}: {err}", old_path.display()),
            });
        }
    }

    fn handle_save_generic_instrument(
        &mut self,
        old_key: Option<&str>,
        generic: &GenericInstrument,
    ) {
        if let Err(err) = self
            .file_index
            .generic_instrument
            .save_file(SaveInput::GenericInstrument(generic))
        {
            tracing::warn!(instrument = %generic.model, error = %err, "Save generic instrument failed");
            self.events.push_back(IoManagerEvent::Error {
                title: "Save Instrument Error".into(),
                message: format!("Failed to save instrument {}: {err}", generic.model),
            });
        } else if let Some(old) = old_key {
            self.replace_old_generic_instrument(old, generic);
        } else if let Err(err) = self
            .generic_instrument_library
            .add_instrument(Instrument::Generic(generic.clone()))
        {
            tracing::warn!(instrument = %generic.model, error = %err, "Add generic instrument to library failed");
        }
    }

    fn handle_save_library_instrument(&mut self, old_key: Option<&str>, instrument: &Instrument) {
        match instrument {
            Instrument::Unique(unique) => self.handle_save_unique_instrument(old_key, unique),
            Instrument::Generic(generic) => self.handle_save_generic_instrument(old_key, generic),
        }
    }

    fn handle_save_unique_instrument(&mut self, old_key: Option<&str>, unique: &UniqueInstrument) {
        if let Err(err) = self
            .file_index
            .unique_instrument
            .save_file(SaveInput::UniqueInstrument(unique))
        {
            tracing::warn!(instrument = %unique.name, error = %err, "Save unique instrument failed");
            self.events.push_back(IoManagerEvent::Error {
                title: "Save Instrument Error".into(),
                message: format!("Failed to save instrument {}: {err}", unique.name),
            });
        } else if let Some(old) = old_key {
            self.replace_old_unique_instrument(old, unique);
        } else if let Err(err) = self
            .unique_instrument_library
            .add_instrument(Instrument::Unique(unique.clone()))
        {
            tracing::warn!(instrument = %unique.name, error = %err, "Add unique instrument to library failed");
        }
    }

    fn handle_set_instrument_calibration(&mut self, cmd: &AppCommand) {
        let AppCommand::SetInstrumentCalibration {
            instrument_name,
            degree,
            coefficients,
            ref_channels,
            ref_energies,
        } = cmd
        else {
            return;
        };
        if let Err(err) = self.unique_instrument_library.set_calibration(
            instrument_name,
            *degree,
            coefficients,
            ref_channels,
            ref_energies,
        ) {
            tracing::warn!(instrument = %instrument_name, "set_calibration failed: {err}");
        }
    }

    fn handle_set_instrument_efficiency(&mut self, cmd: &AppCommand) {
        let AppCommand::SetInstrumentEfficiency {
            instrument_name,
            include_all_of_model,
            params,
            energies,
            efficiencies,
        } = cmd
        else {
            return;
        };
        self.apply_to_instruments(instrument_name, *include_all_of_model, |lib, key| {
            if let Err(err) = lib.set_efficiency(key, params, energies, efficiencies) {
                tracing::warn!(instrument = %key, error = %err, "set_efficiency failed");
            }
        });
    }

    fn handle_set_instrument_resolution(&mut self, cmd: &AppCommand) {
        let AppCommand::SetInstrumentResolution {
            instrument_name,
            include_all_of_model,
            params,
            energies,
            fwhms,
        } = cmd
        else {
            return;
        };
        self.apply_to_instruments(instrument_name, *include_all_of_model, |lib, key| {
            if let Err(err) = lib.set_resolution(key, params, energies, fwhms) {
                tracing::warn!(instrument = %key, error = %err, "set_resolution failed");
            }
        });
    }

    fn handle_update_library_rois(&mut self, old_path: &Path, name: &str, rois: &[Roi]) {
        if let Err(err) = self.file_index.roi.update_file(
            old_path,
            SaveInput::Rois(Box::new(RoisSaveInput { name, rois })),
        ) {
            tracing::warn!(old_path = %old_path.display(), name = %name, error = %err, "Update library ROIs failed");
            self.events.push_back(IoManagerEvent::Error {
                title: "Update ROIs Error".into(),
                message: format!("Failed to update ROIs {}: {err}", old_path.display()),
            });
        }
    }

    fn handle_update_library_spectrum(&mut self, old_path: &Path, spectrum: &Spectrum) {
        if let Err(err) = self
            .file_index
            .spectrum
            .update_file(old_path, SaveInput::Spectrum(spectrum))
        {
            tracing::warn!(old_path = %old_path.display(), error = %err, "Update library spectrum failed");
            self.events.push_back(IoManagerEvent::Error {
                title: "Update Spectrum Error".into(),
                message: format!("Failed to update spectrum {}: {err}", old_path.display()),
            });
        }
    }

    /// Extracts a library zip archive from `zip_path` into `appdata` and emits a status notification.
    pub fn import_data_library(&mut self, zip_path: &Path, appdata: &Path) {
        match self.importer.do_import_library(zip_path, appdata) {
            Ok(()) => {
                tracing::info!(path = %zip_path.display(), "Imported data library");
                self.emit(IoManagerEvent::StatusMessage(
                    "Imported data library".into(),
                ));
            }
            Err(err) => {
                tracing::error!(path = %zip_path.display(), error = %err, "Library import failed");
                self.emit(IoManagerEvent::StatusMessage(format!(
                    "Library import failed: {err}"
                )));
            }
        }
    }

    /// Copies third-party driver files into `library_dir`, logging any per-file errors.
    pub fn import_driver_files(&self, files: &[PathBuf], library_dir: &Path) {
        if let Err(err) = std::fs::create_dir_all(library_dir) {
            tracing::error!("Could not create driver library: {err}");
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
            if let Err(err) = std::fs::copy(src, &dst) {
                tracing::error!("Could not copy {}: {err}", src.display());
            }
        }
    }

    fn index_instrument_from_path(&mut self, which: IndexKind, path: &Path) {
        match which {
            IndexKind::UniqueInstrument => {
                if let Some(parser) = self
                    .file_index
                    .unique_instrument
                    .get(path)
                    .and_then(|file| file.as_xml())
                {
                    let key = path.to_string_lossy().into_owned();
                    drop(
                        self.unique_instrument_library
                            .set_instrument_from_parser(&key, parser),
                    );
                }
            }
            IndexKind::GenericInstrument => {
                if let Some(parser) = self
                    .file_index
                    .generic_instrument
                    .get(path)
                    .and_then(|file| file.as_xml())
                {
                    let key = path.to_string_lossy().into_owned();
                    drop(
                        self.generic_instrument_library
                            .set_instrument_from_parser(&key, parser),
                    );
                }
            }
            IndexKind::Spectrum | IndexKind::Spectrogram | IndexKind::Roi => {}
        }
    }

    /// Drains startup file-index events and populates the unique and generic instrument libraries.
    pub fn load_indexed_instruments(&mut self) {
        for ev in self.file_index.drain_events() {
            if let FileIndexEvent::ItemAdded { which, path } = ev {
                self.index_instrument_from_path(which, &path);
            }
        }
    }

    /// Constructs an [`IoManager`] with explicit library directories and save callbacks.
    #[must_use]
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
            events: VecDeque::new(),
            exporter: Exporter::new(last_opened_dir.clone()),
            file_index,
            generic_instrument_library: InstrumentLibrary::new(LibraryKind::Generic),
            importer: Importer::new(last_opened_dir, tabbed_spectrum_view),
            unique_instrument_library: InstrumentLibrary::new(LibraryKind::Unique),
            unique_instrument_library_dir: appdata.join("unique_instrument_library"),
        }
    }

    fn persist_discovered_instrument(&self, instr: &UniqueInstrument) -> Option<PathBuf> {
        if let Err(err) = std::fs::create_dir_all(&self.unique_instrument_library_dir) {
            tracing::warn!("create unique_instrument_library_dir failed: {err}");
            return None;
        }
        let file_path = self
            .unique_instrument_library_dir
            .join(&instr.name)
            .with_extension("xml");
        let mut dummy = Spectrum::new(1, "Dummy");
        dummy.instrument = Some(Arc::new(instr.clone()));
        if let Err(err) = luracs_io::N42Writer::new(
            &dummy,
            &file_path,
            luracs_io::WriteOptions {
                export_spectrum: false,
                export_rois: false,
                export_instrument: true,
                comment: None,
            },
        )
        .and_then(|writer| writer.write_out())
        {
            tracing::warn!(instrument = %instr.name, "persist instrument failed: {err}");
            return None;
        }
        Some(file_path)
    }

    fn replace_old_generic_instrument(&mut self, old: &str, generic: &GenericInstrument) {
        if let Err(err) = self
            .generic_instrument_library
            .rename_instrument(old, Instrument::Generic(generic.clone()))
        {
            tracing::warn!(old_key = %old, instrument = %generic.model, error = %err, "Rename generic instrument in library failed");
        }
        if let Err(err) = self
            .file_index
            .generic_instrument
            .delete_file(Path::new(old))
        {
            tracing::warn!(old_key = %old, error = %err, "Delete old generic instrument file failed");
        }
    }

    fn replace_old_unique_instrument(&mut self, old: &str, unique: &UniqueInstrument) {
        if let Err(err) = self
            .unique_instrument_library
            .rename_instrument(old, Instrument::Unique(unique.clone()))
        {
            tracing::warn!(old_key = %old, instrument = %unique.name, error = %err, "Rename unique instrument in library failed");
        }
        if let Err(err) = self
            .file_index
            .unique_instrument
            .delete_file(Path::new(old))
        {
            tracing::warn!(old_key = %old, error = %err, "Delete old unique instrument file failed");
        }
    }
}

/// Builds the four library save callbacks `(spectrum, roi, unique_instrument, generic_instrument)`
/// rooted at `paths`.
pub fn library_save_fns(paths: &Paths) -> (SaveFn, SaveFn, SaveFn, SaveFn) {
    let spectrum_lib = paths.spectrum_library.clone();
    let roi_lib = paths.roi_library.clone();
    let unique_lib = paths.unique_instrument_library.clone();
    let generic_lib = paths.generic_instrument_library.clone();
    let unique_lib_for_generic = unique_lib.clone();
    let generic_lib_for_generic = generic_lib.clone();

    let spectrum_save: SaveFn = Box::new(move |input| match input {
        SaveInput::Spectrum(spec) => {
            save_spectrum_to_library(spec, &spectrum_lib).map_err(|err| err.to_string())
        }
        SaveInput::Rois(_) | SaveInput::UniqueInstrument(_) | SaveInput::GenericInstrument(_) => {
            Err("wrong input for spectrum indexer".into())
        }
    });
    let roi_save: SaveFn = Box::new(move |input| match input {
        SaveInput::Rois(roi_input) => {
            let mut dummy = Spectrum::new(1, roi_input.name);
            for roi in roi_input.rois {
                dummy.set_roi(roi.clone());
            }
            save_rois_to_library(&dummy, &roi_lib).map_err(|err| err.to_string())
        }
        SaveInput::Spectrum(_)
        | SaveInput::UniqueInstrument(_)
        | SaveInput::GenericInstrument(_) => Err("wrong input for roi indexer".into()),
    });
    let unique_save: SaveFn = Box::new(move |input| match input {
        SaveInput::UniqueInstrument(unique) => {
            save_instrument_to_library(InstrumentRef::Unique(unique), &unique_lib, &generic_lib)
                .map_err(|err| err.to_string())
        }
        SaveInput::Spectrum(_) | SaveInput::Rois(_) | SaveInput::GenericInstrument(_) => {
            Err("wrong input for unique-instrument indexer".into())
        }
    });
    let generic_save: SaveFn = Box::new(move |input| match input {
        SaveInput::GenericInstrument(generic) => save_instrument_to_library(
            InstrumentRef::Generic(generic),
            &unique_lib_for_generic,
            &generic_lib_for_generic,
        )
        .map_err(|err| err.to_string()),
        SaveInput::Spectrum(_) | SaveInput::Rois(_) | SaveInput::UniqueInstrument(_) => {
            Err("wrong input for generic-instrument indexer".into())
        }
    });

    (spectrum_save, roi_save, unique_save, generic_save)
}
