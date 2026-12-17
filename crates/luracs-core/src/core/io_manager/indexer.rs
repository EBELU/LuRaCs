//! Glob-driven directory indexers for spectra, spectrograms, ROIs, and instruments.
//!
//! [`FileIndex`] groups five [`Indexer`] instances (one per [`IndexKind`]) and emits
//! [`FileIndexEvent`]s whenever library files are discovered, saved, updated, or deleted.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::core::events::{FileIndexEvent, IndexKind};
use luracs_domain::{GenericInstrument, Roi, Spectrum, UniqueInstrument};
use luracs_io::{DbParser, XmlParser};

use super::{IoManagerError, Result};

/// Collection of the five per-library [`Indexer`] instances under `appdata`.
pub struct FileIndex {
    /// Index of saved spectrum XML files.
    pub spectrum: Indexer,
    /// Index of saved SQLite spectrogram `.db` files.
    pub spectrogram: Indexer,
    /// Index of saved ROI XML files.
    pub roi: Indexer,
    /// Index of saved per-serial unique instrument XML files.
    pub unique_instrument: Indexer,
    /// Index of saved generic instrument template XML files.
    pub generic_instrument: Indexer,
}

/// Parsed file handle cached inside an [`Indexer`].
pub enum IndexedFile {
    /// Parsed N42/XML file (spectrum, ROIs, or instrument).
    Xml(Box<XmlParser>),
    /// Opened SQLite spectrogram database parser.
    Db(DbParser),
}

/// Directory-scoped file cache supporting glob discovery, save/update/delete, and event emission.
pub struct Indexer {
    kind: IndexKind,
    parser_kind: ParserKind,
    path_pattern: String,
    save_fn: Option<SaveFn>,
    registry: HashMap<PathBuf, IndexedFile>,
    events: VecDeque<FileIndexEvent>,
}

/// Parser strategy used by an [`Indexer`] when loading discovered files.
#[derive(Debug, Clone)]
pub enum ParserKind {
    /// Parse as N42/XML, optionally reading only header/metadata (`meta_only: true`).
    Xml {
        /// Whether to skip parsing full channel count arrays.
        meta_only: bool,
    },
    /// Open as a SQLite spectrogram database.
    Db,
}

/// Type-erased persistence callback injected into an [`Indexer`] to write [`SaveInput`] to disk.
pub type SaveFn = Box<dyn Fn(SaveInput<'_>) -> std::result::Result<PathBuf, String> + Send + Sync>;

/// Borrowed payload passed to an [`Indexer`]'s [`SaveFn`] callback.
// `Rois` intentionally carries two borrowed dynamically sized values. Keep
// this public shape for callers instead of boxing the input and suppress the
// resulting enum-layout warning.
#[allow(variant_size_differences)]
pub enum SaveInput<'a> {
    /// Spectrum to persist to `spectrum_library`.
    Spectrum(&'a Spectrum),
    /// ROI slice and set name to persist to `roi_library`.
    Rois {
        /// ROIs to serialize.
        rois: &'a [Roi],
        /// Logical file stem name.
        name: &'a str,
    },
    /// Unique instrument to persist to `unique_instrument_library`.
    UniqueInstrument(&'a UniqueInstrument),
    /// Generic instrument template to persist to `generic_instrument_library`.
    GenericInstrument(&'a GenericInstrument),
}

impl FileIndex {
    /// Drains and returns all pending [`FileIndexEvent`]s across all five indexers.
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

    /// Returns a read-only reference to the [`Indexer`] corresponding to `kind`.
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

    /// Constructs all five library indexers rooted under `appdata`.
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

    /// Runs [`Indexer::run_index`] across all five library indexers.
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

impl IndexedFile {
    /// Returns the inner [`DbParser`] if this entry is [`Self::Db`].
    pub const fn as_db(&self) -> Option<&DbParser> {
        if let Self::Db(p) = self {
            Some(p)
        } else {
            None
        }
    }

    /// Returns the inner [`XmlParser`] if this entry is [`Self::Xml`].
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

    /// Closes any underlying SQLite connection held by [`Self::Db`].
    pub fn close(&mut self) {
        if let Self::Db(p) = self {
            p.close();
        }
    }

    /// Returns a JSON snapshot of XML header metadata (`None` for [`Self::Db`] entries).
    pub fn metadata(&self) -> Option<Value> {
        match self {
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
}

impl Indexer {
    /// Removes `key` from the index, closes any open handle, deletes the file on disk,
    /// and emits [`FileIndexEvent::IndexUpdated`].
    ///
    /// # Errors
    ///
    /// Returns [`IoManagerError::Io`] if removing the file on disk fails.
    pub fn delete_file(&mut self, key: &Path) -> Result<()> {
        if let Some(mut item) = self.registry.remove(key) {
            item.close();
        }
        if key.exists() {
            std::fs::remove_file(key)?;
        }
        self.events
            .push_back(FileIndexEvent::IndexUpdated { which: self.kind });
        Ok(())
    }
    /// Drains and returns all pending [`FileIndexEvent`]s in FIFO order.
    pub fn drain_events(&mut self) -> Vec<FileIndexEvent> {
        self.events.drain(..).collect()
    }
    /// Returns the cached [`IndexedFile`] at `path`, if indexed.
    pub fn get(&self, path: &Path) -> Option<&IndexedFile> {
        self.registry.get(path)
    }
    /// Returns the first indexed XML file whose metadata field `attr` equals `value`.
    pub fn get_item_from_attr(&self, attr: &str, value: &Value) -> Option<&IndexedFile> {
        self.registry
            .values()
            .find(|item| item.metadata().and_then(|m| m.get(attr).cloned()).as_ref() == Some(value))
    }
    /// Returns the path of the first indexed XML file whose metadata field `attr` equals `value`.
    pub fn get_key_from_attr(&self, attr: &str, value: &Value) -> Option<&PathBuf> {
        self.registry
            .iter()
            .find(|(_, item)| {
                item.metadata().and_then(|m| m.get(attr).cloned()).as_ref() == Some(value)
            })
            .map(|(k, _)| k)
    }
    pub(crate) fn get_mut(&mut self, path: &Path) -> Option<&mut IndexedFile> {
        self.registry.get_mut(path)
    }
    /// Returns the number of files currently indexed.
    pub fn len(&self) -> usize {
        self.registry.len()
    }
    fn load(&self, path: &Path) -> Result<IndexedFile> {
        Ok(match &self.parser_kind {
            ParserKind::Xml { meta_only } => {
                IndexedFile::Xml(Box::new(XmlParser::open(path, *meta_only)?))
            }
            ParserKind::Db => IndexedFile::Db(DbParser::open(path)?),
        })
    }

    /// Creates an empty [`Indexer`] for `kind` scanning files matching `path_pattern`.
    pub fn new(kind: IndexKind, parser_kind: ParserKind, path_pattern: impl Into<String>) -> Self {
        Self {
            kind,
            parser_kind,
            path_pattern: path_pattern.into(),
            save_fn: None,
            registry: HashMap::new(),
            events: VecDeque::new(),
        }
    }
    /// Iterates over all indexed file paths.
    pub fn paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.registry.keys()
    }
    /// Renames `old_name` to `new_name` on disk (overwriting an existing target) and reindexes.
    ///
    /// # Errors
    ///
    /// Returns [`IoManagerError::Io`] if removing an existing destination or renaming fails.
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
    /// Scans `path_pattern`, loads any newly discovered files, and emits [`FileIndexEvent::ItemAdded`]
    /// followed by [`FileIndexEvent::IndexUpdated`] if at least one file was added.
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
            self.events
                .push_back(FileIndexEvent::IndexUpdated { which: self.kind });
        }
    }
    /// Persists `input` via the configured [`SaveFn`], reindexes, and returns the saved path.
    ///
    /// # Errors
    ///
    /// Returns [`IoManagerError::NoSaveFn`] if no save callback is configured, or
    /// [`IoManagerError::Save`] if the callback returns an error.
    pub fn save_file(&mut self, input: SaveInput<'_>) -> Result<PathBuf> {
        let save_fn = self.save_fn.as_ref().ok_or(IoManagerError::NoSaveFn)?;
        let new_path = save_fn(input).map_err(IoManagerError::Save)?;
        // NOTE: Evict any stale entry for `new_path` so `run_index` reloads the rewritten file.
        self.registry.remove(&new_path);
        self.run_index();
        Ok(new_path)
    }
    /// Updates an existing indexed item by saving the replacement before removing `old_key`.
    ///
    /// # Errors
    ///
    /// Returns [`IoManagerError::NoSaveFn`] or [`IoManagerError::Save`] if persisting fails,
    /// or [`IoManagerError::Io`] if deleting `old_key` after a path change fails.
    pub fn update_file(&mut self, old_key: &Path, input: SaveInput<'_>) -> Result<PathBuf> {
        // INVARIANT: Persist the new file before deleting `old_key` so a failed save never
        // deletes or de-indexes the existing library entry.
        let new_path = self.save_file(input)?;
        if new_path != old_key {
            if let Some(mut item) = self.registry.remove(old_key) {
                item.close();
            }
            if old_key.exists() {
                std::fs::remove_file(old_key)?;
            }
        }
        self.events
            .push_back(FileIndexEvent::IndexUpdated { which: self.kind });
        Ok(new_path)
    }
    /// Attaches a [`SaveFn`] persistence callback to this [`Indexer`].
    pub fn with_save_fn(mut self, f: SaveFn) -> Self {
        self.save_fn = Some(f);
        self
    }
}
