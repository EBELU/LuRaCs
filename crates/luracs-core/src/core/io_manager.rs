//! IOManager: file indexing, import, and export.
//!
//! Port of `luracs.core.io_manager._IOManager`.
//!
//! ## Structure
//!
//! - `FileIndex` — five `Indexer`s tracking saved files under the app-data
//!   library directories. Emits `FileIndexEvent`s the `App` wires into the
//!   instrument libraries (replacing Python's global `sigItemAdded.connect`).
//! - `Importer` — file dialogs + dispatch, returns `ImportOutcome`s the app
//!   forwards to the spectrum manager.
//! - `Exporter` — dialogs + dispatch. Where Python wrote directly, this
//!   returns an `ExportOutcome` so the app can call into `SpectrumManager`
//!   and log consistently.
//!
//! ## Bugs fixed vs Python
//!
//! - `export_spectrogram_to_spectrum` referenced `current_spectrogram` in the
//!   log message even when `spectrogram_is_loaded == false` (would
//!   `UnboundLocalError`). Guarded.
//! - `Indexer::update_file` deleted the registry key but never the file on
//!   disk, so `run_index` immediately re-added it. Now we remove the on-disk
//!   file *after* a successful save when the new path differs from the old.
//! - `Indexer::get_key_from_attr` raised on the first item missing the
//!   attribute (Python `KeyError`). Now skips items that don't have it.
//! - `csv_writer.export_rois` combined ROIs from every spectrum into one
//!   list; the caller (`Exporter::export_rois`) now exposes this explicitly.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;
use thiserror::Error;

use luracs_domain::{GenericInstrument, Roi, Spectrum, UniqueInstrument};
use crate::core::events::{
    AppCommand, AppEvent, FileIndexEvent, IndexKind, IoManagerEvent, SpectrumManagerEvent,
};
use crate::core::instrument_library::{Instrument, InstrumentLibrary, LibraryKind};
use crate::settings::{Paths, Settings};
use luracs_io::{
    DbParseError, DbParser, InstrumentData, InstrumentRef, LibraryZipError, ParsedData,
    SpeParseError, SpeParser, TkaParseError, TkaParser, XmlParseError, XmlParser,
    save_instrument_to_library, save_rois_to_library, save_spectrum_to_library, unzip_library,
    zip_library,
};


// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug, Error)]
pub enum IoManagerError {
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("glob: {0}")]
    Glob(String),
    #[error("XML parse: {0}")]
    Xml(#[from] XmlParseError),
    #[error("DB parse: {0}")]
    Db(#[from] DbParseError),
    #[error("Spe parse: {0}")]
    Spe(#[from] SpeParseError),
    #[error("Tka parse: {0}")]
    Tka(#[from] TkaParseError),
    #[error("zip: {0}")]
    Zip(#[from] LibraryZipError),
    #[error("save: {0}")]
    Save(String),
    #[error("unknown file kind: {0}")]
    UnknownKind(PathBuf),
    #[error("no save function set for this indexer")]
    NoSaveFn,
    #[error("key not found in index: {0}")]
    MissingKey(PathBuf),
}

pub type Result<T> = std::result::Result<T, IoManagerError>;

// ---------------------------------------------------------------------------
// IndexedFile
// ---------------------------------------------------------------------------

pub enum IndexedFile {
    Xml(Box<XmlParser>),
    Db(DbParser),
}

impl IndexedFile {
    pub fn as_xml(&self) -> Option<&XmlParser> {
        if let Self::Xml(p) = self {
            Some(p)
        } else {
            None
        }
    }
    pub(crate) fn as_xml_mut(&mut self) -> Option<&mut XmlParser> {
        if let Self::Xml(p) = self {
            Some(p)
        } else {
            None
        }
    }
    pub const fn as_db(&self) -> Option<&DbParser> {
        if let Self::Db(p) = self {
            Some(p)
        } else {
            None
        }
    }

    /// Snapshot of attributes as JSON, for `get_key_from_attr`-style queries.
    /// `None` for kinds that don't expose uniform metadata (matches Python,
    /// where DbParser would `KeyError`).
    pub fn metadata(&self) -> Option<Value> {
        match self {
            // ParsedData has no serde derive; convert a small subset.
            Self::Xml(p) => {
                let h = p.get_header();
                Some(serde_json::json!({
                    "name": h.name,
                    "instrument_model": h.instrument_model,
                    "instrument_id": h.instrument_id,
                    "instrument_class_code": h.instrument_class_code,
                    "remark": h.remark,
                }))
            }
            Self::Db(_) => None,
        }
    }

    pub fn close(&mut self) {
        if let Self::Db(p) = self {
            p.close();
        }
    }
}

// ---------------------------------------------------------------------------
// Save input / callbacks
// ---------------------------------------------------------------------------

/// What the caller can ask an `Indexer` to persist. The app injects a save
/// function per index that knows how to write each of these to the library.
// `Rois` intentionally carries two borrowed dynamically sized values. Keep
// this public shape for callers instead of boxing the input and suppress the
// resulting enum-layout warning.
#[allow(variant_size_differences)]
pub enum SaveInput<'a> {
    Spectrum(&'a Spectrum),
    Rois { rois: &'a [Roi], name: &'a str },
    UniqueInstrument(&'a UniqueInstrument),
    GenericInstrument(&'a GenericInstrument),
}

pub type SaveFn = Box<dyn Fn(SaveInput<'_>) -> std::result::Result<PathBuf, String> + Send + Sync>;

// ---------------------------------------------------------------------------
// Indexer
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum ParserKind {
    Xml { meta_only: bool },
    Db,
}

pub struct Indexer {
    kind: IndexKind,
    parser_kind: ParserKind,
    /// Glob pattern (e.g. `/path/*.xml`).
    path_pattern: String,
    save_fn: Option<SaveFn>,
    registry: HashMap<PathBuf, IndexedFile>,
    events: VecDeque<FileIndexEvent>,
}

impl Indexer {
    pub fn new(
        kind: IndexKind,
        parser_kind: ParserKind,
        path_pattern: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            parser_kind,
            path_pattern: path_pattern.into(),
            save_fn: None,
            registry: HashMap::new(),
            events: VecDeque::new(),
        }
    }
    pub fn with_save_fn(mut self, f: SaveFn) -> Self {
        self.save_fn = Some(f);
        self
    }
    pub fn drain_events(&mut self) -> Vec<FileIndexEvent> {
        self.events.drain(..).collect()
    }
    pub fn get(&self, path: &Path) -> Option<&IndexedFile> {
        self.registry.get(path)
    }
    pub(crate) fn get_mut(&mut self, path: &Path) -> Option<&mut IndexedFile> {
        self.registry.get_mut(path)
    }
    pub fn paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.registry.keys()
    }
    pub fn len(&self) -> usize {
        self.registry.len()
    }
    /// Scan the glob and load any new files. Emits `ItemAdded` per new file
    /// and `IndexUpdated` once at the end if anything changed.
    pub fn run_index(&mut self) {
        let paths = match luracs_io::match_glob_paths(&self.path_pattern) {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!(pattern = %self.path_pattern, error = %e, "Indexer glob failed");
                return;
            }
        };

        let mut added = 0usize;
        for entry in paths {
            if self.registry.contains_key(&entry) {
                continue;
            }
            match self.load(&entry) {
                Ok(item) => {
                    self.registry.insert(entry.clone(), item);
                    self.events.push_back(FileIndexEvent::ItemAdded {
                        which: self.kind,
                        path: entry,
                    });
                    added += 1;
                }
                Err(e) => {
                    tracing::warn!(path = %entry.display(), error = %e, "Indexer failed to load file");
                }
            }
        }
        if added > 0 {
            tracing::debug!(kind = ?self.kind, added, total = self.registry.len(), "Index updated");
            self.events.push_back(FileIndexEvent::IndexUpdated {
                which: self.kind,
            });
        }
    }
    /// Persist a new or updated item. Updates the registry, then re-runs the
    /// index. Returns the new path.
    pub fn save_file(&mut self, input: SaveInput<'_>) -> Result<PathBuf> {
        let save_fn = self.save_fn.as_ref().ok_or(IoManagerError::NoSaveFn)?;
        let new_path = save_fn(input).map_err(IoManagerError::Save)?;
        // Remove any stale registry entry for the destination so a rewrite
        // is treated as fresh.
        self.registry.remove(&new_path);
        self.run_index();
        Ok(new_path)
    }
    /// Rename on disk. Removes both the old key and, if present, the target
    /// key (matching Python, which overwrites).
    pub fn rename_file(&mut self, old_name: &Path, new_name: &Path) -> Result<()> {
        self.registry.remove(old_name);
        if self.registry.contains_key(new_name) {
            self.registry.remove(new_name);
            if new_name.exists() {
                std::fs::remove_file(new_name)?;
            }
        }
        std::fs::rename(old_name, new_name)?;
        self.run_index();
        Ok(())
    }
    /// Update an existing item: save it, then remove the old on-disk file
    /// if the save wrote somewhere else.
    ///
    /// BUG FIX vs Python: the original deleted the registry key but never
    /// the file, so `run_index` immediately re-added it. We now remove the
    /// stale file when the new path differs.
    pub fn update_file(&mut self, old_key: &Path, input: SaveInput<'_>) -> Result<PathBuf> {
        self.registry.remove(old_key);
        let new_path = self.save_file(input)?;
        if new_path != old_key && old_key.exists() {
            std::fs::remove_file(old_key)?;
        }
        self.events.push_back(FileIndexEvent::IndexUpdated {
            which: self.kind,
        });
        Ok(new_path)
    }
    /// Delete a file by key. Closes any open handle first.
    pub fn delete_file(&mut self, key: &Path) -> Result<()> {
        if let Some(mut item) = self.registry.remove(key) {
            item.close();
        }
        if key.exists() {
            std::fs::remove_file(key)?;
        }
        self.events.push_back(FileIndexEvent::IndexUpdated {
            which: self.kind,
        });
        Ok(())
    }
    /// Return the key of the first file whose `metadata()[attr] == value`.
    /// Skips entries that don't expose metadata (DBs), matching Python's
    /// effective behaviour of only working on XMLs.
    pub fn get_key_from_attr(&self, attr: &str, value: &Value) -> Option<&PathBuf> {
        self.registry
            .iter()
            .find(|(_, item)| {
                item.metadata().and_then(|m| m.get(attr).cloned()).as_ref() == Some(value)
            })
            .map(|(k, _)| k)
    }
    pub fn get_item_from_attr(&self, attr: &str, value: &Value) -> Option<&IndexedFile> {
        self.registry
            .values()
            .find(|item| item.metadata().and_then(|m| m.get(attr).cloned()).as_ref() == Some(value))
    }
    fn load(&self, path: &Path) -> Result<IndexedFile> {
        Ok(match &self.parser_kind {
            ParserKind::Xml { meta_only } => {
                IndexedFile::Xml(Box::new(XmlParser::open(path, *meta_only)?))
            }
            ParserKind::Db => IndexedFile::Db(DbParser::open(path)?),
        })
    }
}

// ---------------------------------------------------------------------------
// FileIndex
// ---------------------------------------------------------------------------

pub struct FileIndex {
    pub spectrum: Indexer,
    pub spectrogram: Indexer,
    pub roi: Indexer,
    pub unique_instrument: Indexer,
    pub generic_instrument: Indexer,
}

impl FileIndex {
    /// Build the five indexes. The three that persist items
    /// (spectrum, roi, unique/generic instrument) require a `SaveFn` each;
    /// the spectrogram index has none.
    pub fn new(
        appdata: &Path,
        spectrum_save: SaveFn,
        roi_save: SaveFn,
        unique_instrument_save: SaveFn,
        generic_instrument_save: SaveFn,
    ) -> Self {
        let pat = |subdir: &str, ext: &str| {
            appdata
                .join(subdir)
                .join(format!("*.{ext}"))
                .to_string_lossy()
                .into_owned()
        };

        Self {
            spectrum: Indexer::new(
                IndexKind::Spectrum,
                ParserKind::Xml { meta_only: true },
                pat("spectrum_library", "xml"),
            )
            .with_save_fn(spectrum_save),
            spectrogram: Indexer::new(
                IndexKind::Spectrogram,
                ParserKind::Db,
                pat("spectrogram_library", "db"),
            ),
            roi: Indexer::new(
                IndexKind::Roi,
                ParserKind::Xml { meta_only: true },
                pat("roi_library", "xml"),
            )
            .with_save_fn(roi_save),
            unique_instrument: Indexer::new(
                IndexKind::UniqueInstrument,
                ParserKind::Xml { meta_only: true },
                pat("unique_instrument_library", "xml"),
            )
            .with_save_fn(unique_instrument_save),
            generic_instrument: Indexer::new(
                IndexKind::GenericInstrument,
                ParserKind::Xml { meta_only: true },
                pat("generic_instrument_library", "xml"),
            )
            .with_save_fn(generic_instrument_save),
        }
    }

    pub const fn indexer(&self, kind: IndexKind) -> &Indexer {
        match kind {
            IndexKind::Spectrum => &self.spectrum,
            IndexKind::Spectrogram => &self.spectrogram,
            IndexKind::Roi => &self.roi,
            IndexKind::UniqueInstrument => &self.unique_instrument,
            IndexKind::GenericInstrument => &self.generic_instrument,
        }
    }

    pub(crate) const fn indexer_mut(&mut self, kind: IndexKind) -> &mut Indexer {
        match kind {
            IndexKind::Spectrum => &mut self.spectrum,
            IndexKind::Spectrogram => &mut self.spectrogram,
            IndexKind::Roi => &mut self.roi,
            IndexKind::UniqueInstrument => &mut self.unique_instrument,
            IndexKind::GenericInstrument => &mut self.generic_instrument,
        }
    }

    pub fn drain_events(&mut self) -> Vec<FileIndexEvent> {
        let mut out = Vec::new();
        for kind in [
            IndexKind::Spectrum,
            IndexKind::Spectrogram,
            IndexKind::Roi,
            IndexKind::UniqueInstrument,
            IndexKind::GenericInstrument,
        ] {
            out.extend(self.indexer_mut(kind).drain_events());
        }
        out
    }

    pub fn run_index_all(&mut self) {
        for kind in [
            IndexKind::Spectrum,
            IndexKind::Spectrogram,
            IndexKind::Roi,
            IndexKind::UniqueInstrument,
            IndexKind::GenericInstrument,
        ] {
            self.indexer_mut(kind).run_index();
        }
    }
}

// ---------------------------------------------------------------------------
// Importer
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportFilter {
    All,
    Spectrum,
    Spectrogram,
    Rois,
    Instrument,
}

impl ImportFilter {
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All supported files",
            Self::Spectrum => "Spectrum files",
            Self::Spectrogram => "LuRaCs spectrogram database",
            Self::Rois => "LuRaCs ROIs file",
            Self::Instrument => "LuRaCs instrument file",
        }
    }
    pub const fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::All => &["xml", "n42", "TKA", "Spe", "spe", "db"],
            Self::Spectrum => &["xml", "n42", "TKA", "Spe", "spe"],
            Self::Spectrogram => &["db"],
            Self::Rois => &["xml"],
            Self::Instrument => &["xml"],
        }
    }
}

/// What the app should do with the picked file(s).
#[derive(Debug)]
pub enum ImportOutcome {
    /// A parsed spectrum bundle, ready for `SpectrumManager::import_spectrum`.
    Spectrum(ParsedData),
    /// A parsed spectrum bundle to attach as background to an existing
    /// spectrum (paired with that spectrum's name by the caller).
    SpectrumAsBackground(ParsedData),
    /// A spectrogram DB has been copied into the library directory.
    Spectrogram(String),
    /// ROIs from a parsed XML file.
    Rois(Vec<Roi>),
    /// An instrument to be stored in its library.
    Instrument(InstrumentData),
}

pub struct Importer {
    /// Last directory the user opened. Persist this back into `Settings`.
    pub last_opened_dir: PathBuf,
    /// When true, imported ROIs get `owner_spectrum` set to the source
    /// file's stem (matches Python's `tabbed_spectrum_view` behaviour).
    pub tabbed_spectrum_view: bool,
}

/// Return `last_opened_dir` when it points to an existing directory, otherwise
/// `tests/data` (if present) and finally `/`.
pub fn initial_dialog_dir(last_opened_dir: &Path) -> &Path {
    if !last_opened_dir.as_os_str().is_empty() && last_opened_dir.is_dir() {
        last_opened_dir
    } else if Path::new("tests/data").is_dir() {
        Path::new("tests/data")
    } else {
        Path::new("/")
    }
}

impl Importer {
    pub const fn new(last_opened_dir: PathBuf, tabbed_spectrum_view: bool) -> Self {
        Self {
            last_opened_dir,
            tabbed_spectrum_view,
        }
    }
    pub fn set_last_opened_dir(&mut self, dir: PathBuf) {
        self.last_opened_dir = dir;
    }
    /// Dispatch a set of already-picked paths into `ImportOutcome`s.
    /// The app drains the returned list and calls `SpectrumManager` etc.
    pub fn import_paths(
        &self,
        paths: &[PathBuf],
        filter: ImportFilter,
        appdata_spectrogram_library: &Path,
    ) -> Vec<ImportOutcome> {
        let mut out = Vec::new();
        for path in paths {
            let ext = path
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase());

            // `.db` files are spectrogram databases, regardless of what filter
            // the caller passed. Route them to the spectrogram importer.
            if ext.as_deref() == Some("db") {
                if let Some(name) = self.import_spectrogram(path, appdata_spectrogram_library) {
                    out.push(ImportOutcome::Spectrogram(name));
                } else {
                    tracing::warn!(path = %path.display(), "failed to import spectrogram db");
                }
                continue;
            }

            match filter {
                ImportFilter::Spectrum | ImportFilter::All => {
                    if let Some(parsed) = self.parse_spectrum(path) {
                        out.push(ImportOutcome::Spectrum(parsed));
                    }
                }
                ImportFilter::Spectrogram => {
                    if let Some(name) = self.import_spectrogram(path, appdata_spectrogram_library) {
                        out.push(ImportOutcome::Spectrogram(name));
                    }
                }
                ImportFilter::Rois => {
                    if let Some(rois) = self.import_rois(path) {
                        out.push(ImportOutcome::Rois(rois));
                    }
                }
                ImportFilter::Instrument => {
                    if let Some(inst) = self.import_instrument(path) {
                        out.push(ImportOutcome::Instrument(inst));
                    }
                }
            }
        }
        out
    }
    pub fn parse_spectrum(&self, path: &Path) -> Option<ParsedData> {
        let ext = path
            .extension()
            .and_then(|s| s.to_str())?
            .to_ascii_lowercase();
        match ext.as_str() {
            "xml" | "n42" => match XmlParser::open(path, false) {
                Ok(p) => Some(p.into_data()),
                Err(e) => {
                    tracing::warn!(path = %path.display(), error = %e, "Failed to parse XML/N42 spectrum");
                    None
                }
            },
            "spe" => match SpeParser::open(path) {
                Ok(p) => Some(p.into_data()),
                Err(e) => {
                    tracing::warn!(path = %path.display(), error = %e, "Failed to parse SPE spectrum");
                    None
                }
            },
            "tka" => match TkaParser::open(path) {
                Ok(p) => Some(p.into_data()),
                Err(e) => {
                    tracing::warn!(path = %path.display(), error = %e, "Failed to parse TKA spectrum");
                    None
                }
            },
            _ => {
                tracing::warn!(path = %path.display(), ext = %ext, "Unsupported spectrum file extension");
                None
            }
        }
    }
    pub fn do_import_library(&self, zip_path: &Path, appdata: &Path) -> Result<()> {
        unzip_library(zip_path, appdata)?;
        Ok(())
    }
    fn import_spectrogram(&self, path: &Path, library_dir: &Path) -> Option<String> {
        if let Err(e) = std::fs::create_dir_all(library_dir) {
            tracing::warn!(dir = %library_dir.display(), error = %e, "Failed to create spectrogram library dir");
            return None;
        }
        let name = path.file_name()?.to_string_lossy().into_owned();
        let dest = library_dir.join(name).with_extension("db");
        if let Err(e) = std::fs::copy(path, &dest) {
            tracing::warn!(src = %path.display(), dst = %dest.display(), error = %e, "Failed to copy spectrogram db");
            return None;
        }
        tracing::info!(src = %path.display(), dst = %dest.display(), "Imported spectrogram db");
        Some(dest.file_stem()?.to_string_lossy().into_owned())
    }
    fn import_rois(&self, path: &Path) -> Option<Vec<Roi>> {
        let parser = match XmlParser::open(path, false) {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!(path = %path.display(), error = %e, "Failed to parse ROIs XML");
                return None;
            }
        };
        let name = parser.get_header().name;
        let mut out = Vec::new();
        for peak in parser.get_rois().iter() {
            let mut roi = peak.clone();
            if self.tabbed_spectrum_view {
                roi.owner_spectrum = Some(name.clone());
            }
            out.push(roi);
        }
        Some(out)
    }
    fn import_instrument(&self, path: &Path) -> Option<InstrumentData> {
        match XmlParser::open(path, true) {
            Ok(p) => p.get_instrument_owned(),
            Err(e) => {
                tracing::warn!(path = %path.display(), error = %e, "Failed to parse instrument XML");
                None
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Exporter
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFilter {
    Spectrum,
    Spectrogram,
    Rois,
    Instrument,
}

impl ExportFilter {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Spectrum => "XML / CSV / Excel",
            Self::Spectrogram => "Spectrogram DB / Excel",
            Self::Rois => "XML / Excel",
            Self::Instrument => "XML",
        }
    }
    pub const fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Spectrum => &["xml", "csv", "xlsx"],
            Self::Spectrogram => &["db", "xlsx"],
            Self::Rois => &["xml", "xlsx"],
            Self::Instrument => &["xml"],
        }
    }
}

/// What the app should do with the export target the user picked.
pub enum ExportOutcome {
    /// Write the named spectrum to `path` using the selected format.
    Spectrum {
        spectrum_name: String,
        path: PathBuf,
        format: ExportFormat,
    },
    /// Create a spectrum from a spectrogram DB and store it in the library.
    SpectrogramToSpectrum {
        db_path: PathBuf,
        spectrum_name: String,
        remark: String,
        start_time: Option<chrono::DateTime<chrono::Utc>>,
        stop_time: Option<chrono::DateTime<chrono::Utc>>,
    },
    /// Export ROIs (already gathered by the caller) to `path`.
    Rois { rois: Vec<Roi>, path: PathBuf },
    /// Zip the entire appdata library to `path`.
    Library(PathBuf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Xml,
    Csv,
    Xlsx,
}

pub struct Exporter {
    pub last_opened_dir: PathBuf,
}

impl Exporter {
    pub const fn new(last_opened_dir: PathBuf) -> Self {
        Self { last_opened_dir }
    }

    pub fn set_last_opened_dir(&mut self, dir: PathBuf) {
        self.last_opened_dir = dir;
    }

    /// Fulfil an `ExportOutcome::Library` by zipping the appdata directory.
    pub fn do_export_library(&self, appdata: &Path, zip_path: &Path) -> Result<()> {
        zip_library(appdata, zip_path)?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// IOManager
// ---------------------------------------------------------------------------

pub struct IoManager {
    pub file_index: FileIndex,
    pub importer: Importer,
    pub exporter: Exporter,
    pub unique_instrument_library: InstrumentLibrary,
    pub generic_instrument_library: InstrumentLibrary,
    unique_instrument_library_dir: PathBuf,
    events: VecDeque<IoManagerEvent>,
}

/// Build the four library save callbacks (spectrum, ROI, unique, generic).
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
    /// Construct an [`IoManager`] from application [`Settings`].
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

    pub fn drain_events(&mut self) -> Vec<IoManagerEvent> {
        self.events.drain(..).collect()
    }

    pub fn emit(&mut self, ev: IoManagerEvent) {
        self.events.push_back(ev);
    }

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

    /// Drain startup file-index events and populate the instrument libraries.
    pub fn load_indexed_instruments(&mut self) {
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

    /// React to file-index and spectrum instrument events.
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

    /// Execute an [`AppCommand`] targeting file indexing, persistence, or instrument libraries.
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
                    drop(lib.set_resolution(key, params, energies, fwhms));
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
                    drop(lib.set_efficiency(key, params, energies, efficiencies));
                });
            }
            AppCommand::RunFileIndex => {
                self.file_index.run_index_all();
            }
            AppCommand::DeleteLibraryFile {
                kind,
                path,
                instrument_key,
            } => match kind {
                IndexKind::Spectrum => {
                    drop(self.file_index.spectrum.delete_file(path));
                }
                IndexKind::Spectrogram => {
                    drop(self.file_index.spectrogram.delete_file(path));
                }
                IndexKind::Roi => {
                    drop(self.file_index.roi.delete_file(path));
                }
                IndexKind::UniqueInstrument => {
                    if let Some(key) = instrument_key {
                        self.unique_instrument_library.remove_instrument(key);
                    }
                    if path.exists() {
                        drop(self.file_index.unique_instrument.delete_file(path));
                    }
                }
                IndexKind::GenericInstrument => {
                    if let Some(key) = instrument_key {
                        self.generic_instrument_library.remove_instrument(key);
                    }
                    if path.exists() {
                        drop(self.file_index.generic_instrument.delete_file(path));
                    }
                }
            },
            AppCommand::UpdateLibrarySpectrum { old_path, spectrum } => {
                drop(self.file_index.spectrum.delete_file(old_path));
                drop(
                    self.file_index
                        .spectrum
                        .save_file(SaveInput::Spectrum(spectrum)),
                );
            }
            AppCommand::RenameLibrarySpectrogram { old_path, new_path } => {
                if let Err(e) = self.file_index.spectrogram.rename_file(old_path, new_path) {
                    tracing::warn!("rename spectrogram failed: {e}");
                }
            }
            AppCommand::UpdateLibraryRois {
                old_path,
                name,
                rois,
            } => {
                drop(self.file_index.roi.delete_file(old_path));
                drop(self.file_index.roi.save_file(SaveInput::Rois { rois, name }));
            }
            AppCommand::SaveLibraryInstrument {
                old_key,
                instrument,
            } => match instrument.as_ref() {
                Instrument::Unique(u) => {
                    if let Some(old) = old_key {
                        drop(
                            self.unique_instrument_library
                                .rename_instrument(old, Instrument::Unique(u.clone())),
                        );
                        drop(
                            self.file_index
                                .unique_instrument
                                .delete_file(Path::new(old)),
                        );
                    } else {
                        drop(
                            self.unique_instrument_library
                                .add_instrument(Instrument::Unique(u.clone())),
                        );
                    }
                    drop(
                        self.file_index
                            .unique_instrument
                            .save_file(SaveInput::UniqueInstrument(u)),
                    );
                }
                Instrument::Generic(g) => {
                    if let Some(old) = old_key {
                        drop(
                            self.generic_instrument_library
                                .rename_instrument(old, Instrument::Generic(g.clone())),
                        );
                        drop(
                            self.file_index
                                .generic_instrument
                                .delete_file(Path::new(old)),
                        );
                    } else {
                        drop(
                            self.generic_instrument_library
                                .add_instrument(Instrument::Generic(g.clone())),
                        );
                    }
                    drop(
                        self.file_index
                            .generic_instrument
                            .save_file(SaveInput::GenericInstrument(g)),
                    );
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

#[cfg(test)]
mod tests {
    use super::*;
    use luracs_domain::SpectrumData;
    use ndarray::Array1;

    #[test]
    fn test_indexer_file_index_and_importer_exporter() {
        let dir = std::env::temp_dir().join("luracs_test_io_mgr");
        drop(std::fs::remove_dir_all(&dir));
        let spec_dir = dir.join("spectrum_library");
        std::fs::create_dir_all(&spec_dir).unwrap();

        let save_spec: SaveFn = Box::new(move |input| match input {
            SaveInput::Spectrum(s) => {
                save_spectrum_to_library(s, &spec_dir).map_err(|e| e.to_string())
            }
            _ => Err("unsupported".into()),
        });
        let noop_save = || -> SaveFn { Box::new(|_| Err("noop".into())) };

        let mut io = IoManager::new(
            &dir,
            dir.clone(),
            false,
            save_spec,
            noop_save(),
            noop_save(),
            noop_save(),
        );

        let mut s = Spectrum::new(4, "TestSpec".to_string());
        s.set_foreground(
            SpectrumData {
                y_axis: Array1::from_vec(vec![1.0, 2.0, 3.0, 4.0]),
                channels: 4,
                total_counts: 10,
                live_time: 5.0,
                real_time: None,
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
            None,
        );

        let saved = io
            .file_index
            .indexer_mut(IndexKind::Spectrum)
            .save_file(SaveInput::Spectrum(&s))
            .unwrap();
        assert!(saved.exists());
        assert_eq!(io.file_index.indexer(IndexKind::Spectrum).len(), 1);
        assert!(
            io.file_index
                .indexer(IndexKind::Spectrum)
                .get(&saved)
                .is_some()
        );
        assert_eq!(
            io.file_index.indexer(IndexKind::Spectrum).paths().count(),
            1
        );

        let renamed = saved.with_file_name("RenamedSpec.xml");
        io.file_index
            .indexer_mut(IndexKind::Spectrum)
            .rename_file(&saved, &renamed)
            .unwrap();
        assert!(renamed.exists());

        let updated = io
            .file_index
            .indexer_mut(IndexKind::Spectrum)
            .update_file(&renamed, SaveInput::Spectrum(&s))
            .unwrap();
        assert!(updated.exists());

        assert!(
            io.file_index
                .indexer(IndexKind::Spectrum)
                .get_key_from_attr("name", &Value::String("TestSpec".into()))
                .is_some()
        );
        assert!(
            io.file_index
                .indexer(IndexKind::Spectrum)
                .get_item_from_attr("name", &Value::String("TestSpec".into()))
                .is_some()
        );

        io.file_index
            .indexer_mut(IndexKind::Spectrum)
            .delete_file(&updated)
            .unwrap();
        assert!(
            io.file_index
                .indexer(IndexKind::Spectrum)
                .get(&updated)
                .is_none()
        );

        io.file_index.run_index_all();
        assert!(!io.file_index.drain_events().is_empty());

        // Importer on real test fixtures across filters
        let outcomes = io.importer.import_paths(
            &[
                PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/data/HPGeEU152.TKA")),
                PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/data/fontan.Spe")),
                PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/data/Raysid-GRF-Eu152.xml")),
                PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/data/Debug_Sg.db")),
            ],
            ImportFilter::All,
            &dir,
        );
        assert_eq!(outcomes.len(), 4);
        assert!(
            io.importer
                .parse_spectrum(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/data/HPGeEU152.TKA")))
                .is_some()
        );

        let roi_outcomes = io.importer.import_paths(
            &[PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/data/Raysid-GRF-Eu152.xml"))],
            ImportFilter::Rois,
            &dir,
        );
        assert_eq!(roi_outcomes.len(), 1);
        let inst_outcomes = io.importer.import_paths(
            &[PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/data/Raysid-GRF-Eu152.xml"))],
            ImportFilter::Instrument,
            &dir,
        );
        assert!(inst_outcomes.is_empty());
        let sg_outcomes = io.importer.import_paths(
            &[PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/data/Debug_Sg.db"))],
            ImportFilter::Spectrogram,
            &dir,
        );
        assert_eq!(sg_outcomes.len(), 1);

        // Exercise Db indexer & IndexedFile accessors
        let sg_dir = dir.join("spectrogram_library");
        std::fs::create_dir_all(&sg_dir).unwrap();
        std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/data/Debug_Sg.db"), sg_dir.join("Debug_Sg.db")).unwrap();
        io.file_index.run_index_all();
        let sg_idx = io.file_index.indexer_mut(IndexKind::Spectrogram);
        assert_eq!(sg_idx.len(), 1);
        let sg_key = sg_idx.paths().next().unwrap().clone();
        assert!(sg_idx.get(&sg_key).unwrap().as_db().is_some());
        assert!(sg_idx.get(&sg_key).unwrap().as_xml().is_none());
        assert!(sg_idx.get_mut(&sg_key).unwrap().as_xml_mut().is_none());
        assert!(sg_idx.get(&sg_key).unwrap().metadata().is_none());
        assert!(matches!(
            sg_idx.save_file(SaveInput::Spectrum(&s)),
            Err(IoManagerError::NoSaveFn)
        ));
        sg_idx.delete_file(&sg_key).unwrap();

        let bad_idx = Indexer::new(IndexKind::Spectrogram, ParserKind::Db, "[invalid-glob");
        let mut bad_idx = bad_idx;
        bad_idx.run_index();
        assert!(
            io.importer
                .parse_spectrum(Path::new("unknown.xyz"))
                .is_none()
        );

        // Zip & unzip library
        let zip_path = dir.join("lib.zip");
        io.exporter.do_export_library(&dir, &zip_path).unwrap();
        assert!(zip_path.exists());
        let restore_dir = dir.join("restored");
        io.importer
            .do_import_library(&zip_path, &restore_dir)
            .unwrap();

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn test_io_manager_filters_builders_rename_overwrite_and_tabbed_rois() {
        for f in [
            ImportFilter::All,
            ImportFilter::Spectrum,
            ImportFilter::Spectrogram,
            ImportFilter::Rois,
            ImportFilter::Instrument,
        ] {
            assert!(!f.label().is_empty());
            assert!(!f.extensions().is_empty());
        }
        for f in [
            ExportFilter::Spectrum,
            ExportFilter::Spectrogram,
            ExportFilter::Rois,
            ExportFilter::Instrument,
        ] {
            assert!(!f.extensions().is_empty());
        }

        let dir = std::env::temp_dir().join("luracs_test_io_mgr_extra");
        drop(std::fs::remove_dir_all(&dir));
        let spec_dir = dir.join("spectrum_library");
        let ui_dir = dir.join("unique_instrument_library");
        std::fs::create_dir_all(&spec_dir).unwrap();
        std::fs::create_dir_all(&ui_dir).unwrap();

        let save_spec: SaveFn = Box::new(move |input| match input {
            SaveInput::Spectrum(s) => {
                save_spectrum_to_library(s, &spec_dir).map_err(|e| e.to_string())
            }
            _ => Err("unsupported".into()),
        });
        let noop = || -> SaveFn { Box::new(|_| Err("noop".into())) };

        // tabbed_spectrum_view = true
        let expected_fallback = if Path::new("tests/data").is_dir() {
            Path::new("tests/data")
        } else {
            Path::new("/")
        };
        assert_eq!(initial_dialog_dir(Path::new("")), expected_fallback);
        assert_eq!(initial_dialog_dir(&dir), dir.as_path());
        let mut io = IoManager::new(&dir, dir.clone(), true, save_spec, noop(), noop(), noop());
        io.importer.set_last_opened_dir(dir.clone());
        io.exporter.set_last_opened_dir(dir.clone());

        assert_eq!(io.file_index.indexer(IndexKind::Roi).len(), 0);
        assert_eq!(io.file_index.indexer(IndexKind::UniqueInstrument).len(), 0);
        assert_eq!(io.file_index.indexer(IndexKind::GenericInstrument).len(), 0);

        // Save two spectra and rename one over the other to exercise overwrite branch
        let mut s1 = Spectrum::new(4, "S1".to_string());
        s1.set_foreground(
            SpectrumData {
                y_axis: Array1::from_vec(vec![1.0, 2.0, 3.0, 4.0]),
                channels: 4,
                total_counts: 10,
                live_time: 1.0,
                real_time: None,
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
            None,
        );
        let mut s2 = Spectrum::new(4, "S2".to_string());
        s2.set_foreground(s1.foreground.clone().unwrap(), None);

        let p1 = io
            .file_index
            .indexer_mut(IndexKind::Spectrum)
            .save_file(SaveInput::Spectrum(&s1))
            .unwrap();
        let p2 = io
            .file_index
            .indexer_mut(IndexKind::Spectrum)
            .save_file(SaveInput::Spectrum(&s2))
            .unwrap();
        io.file_index
            .indexer_mut(IndexKind::Spectrum)
            .rename_file(&p1, &p2)
            .unwrap();
        assert!(!p1.exists());
        assert!(p2.exists());

        // Import XML with ROIs while tabbed_spectrum_view = true -> owner_spectrum populated
        let roi_outcomes = io.importer.import_paths(
            &[PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/data/Raysid-GRF-Eu152.xml"))],
            ImportFilter::Rois,
            &dir,
        );
        assert!(matches!(
            roi_outcomes.first(),
            Some(ImportOutcome::Rois(rois)) if rois.iter().all(|r| r.owner_spectrum.is_some())
        ));

        // Instrument XML import
        let mut inst_spec = Spectrum::new(4, "InstSpec");
        inst_spec.set_foreground(s1.foreground.clone().unwrap(), None);
        let mut u = luracs_domain::UniqueInstrument::from_template(
            "IoDet",
            &luracs_domain::GenericInstrument::default(),
        );
        u.name = "IoDet".to_string();
        inst_spec.set_instrument(u);
        let inst_base = ui_dir.join("IoDet");
        luracs_io::N42Writer::new(
            &inst_spec,
            inst_base.clone(),
            luracs_io::WriteOptions {
                export_spectrum: false,
                export_rois: false,
                export_instrument: true,
                comment: None,
            },
        )
        .unwrap()
        .write_out()
        .unwrap();
        let inst_path = inst_base.with_extension("xml");
        let inst_outcomes = io
            .importer
            .import_paths(&[inst_path], ImportFilter::Instrument, &dir);
        assert!(matches!(
            inst_outcomes.first(),
            Some(ImportOutcome::Instrument(_))
        ));

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn test_library_save_fns_and_load_indexed_instruments() {
        use crate::settings::{PathOverrides, Paths, Settings};

        let dir = std::env::temp_dir().join("luracs_test_io_save_fns");
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::with_overrides(
            PathOverrides::new()
                .base(PathBuf::from(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../.."
                )))
                .config(dir.join("cfg"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.clone()),
        )
        .unwrap();
        let settings = Settings::builder()
            .headless(true)
            .paths(paths)
            .build()
            .unwrap();

        let (spectrum_save, roi_save, unique_save, generic_save) =
            library_save_fns(&settings.paths);

        let generic = GenericInstrument::default();
        let mut unique = UniqueInstrument::from_template("MainDet", &generic);
        unique.name = "MainDet".to_string();
        let spectrum = Spectrum::new(4, "MainSpec");

        let is_wrong_input =
            |r: &std::result::Result<PathBuf, String>| matches!(r, Err(e) if e.starts_with("wrong input"));
        assert!(is_wrong_input(&spectrum_save(
            SaveInput::GenericInstrument(&generic)
        )));
        assert!(is_wrong_input(&roi_save(SaveInput::Spectrum(&spectrum))));
        assert!(is_wrong_input(&unique_save(SaveInput::Spectrum(&spectrum))));
        assert!(is_wrong_input(&generic_save(SaveInput::UniqueInstrument(
            &unique
        ))));

        assert!(!is_wrong_input(&spectrum_save(SaveInput::Spectrum(
            &spectrum
        ))));
        assert!(!is_wrong_input(&roi_save(SaveInput::Rois {
            rois: &[],
            name: "MainRois",
        })));
        assert!(unique_save(SaveInput::UniqueInstrument(&unique)).is_ok());
        assert!(!is_wrong_input(&generic_save(
            SaveInput::GenericInstrument(&generic)
        )));

        let mut io_manager = IoManager::from_settings(&settings);
        let before = io_manager.unique_instrument_library.len();
        io_manager.file_index.run_index_all();
        io_manager.load_indexed_instruments();
        assert!(io_manager.unique_instrument_library.len() > before);

        drop(std::fs::remove_dir_all(&dir));
    }
}
