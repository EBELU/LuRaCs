//! Glob-driven directory indexers for spectra, spectrograms, ROIs, and instruments.
//!
//! [`FileIndex`] groups five [`Indexer`] instances (one per [`IndexKind`]) and emits
//! [`FileIndexEvent`]s whenever library files are discovered, saved, updated, or deleted.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};

use rayon::prelude::*;
use serde_json::Value;

use crate::core::events::{FileIndexEvent, IndexKind};
use luracs_domain::{GenericInstrument, Roi, Spectrum, UniqueInstrument};
use luracs_io::{DbParser, XmlParser};

use super::{IoManagerError, IoManagerResult};

/// Collection of the five per-library [`Indexer`] instances under `appdata`.
#[derive(Debug)]
pub struct FileIndex {
    /// Index of saved generic instrument template XML files.
    pub generic_instrument: Indexer,
    /// Index of saved ROI XML files.
    pub roi: Indexer,
    /// Index of saved SQLite spectrogram `.db` files.
    pub spectrogram: Indexer,
    /// Index of saved spectrum XML files.
    pub spectrum: Indexer,
    /// Index of saved per-serial unique instrument XML files.
    pub unique_instrument: Indexer,
}

/// Parsed file handle cached inside an [`Indexer`].
#[derive(Debug)]
pub enum IndexedFile {
    /// Opened SQLite spectrogram database parser.
    Db(DbParser),
    /// Parsed N42/XML file (spectrum, ROIs, or instrument).
    Xml(Box<XmlParser>),
}

/// Directory-scoped file cache supporting glob discovery, save/update/delete, and event emission.
pub struct Indexer {
    events: VecDeque<FileIndexEvent>,
    kind: IndexKind,
    parser_kind: ParserKind,
    path_pattern: String,
    registry: HashMap<PathBuf, IndexedFile>,
    save_fn: Option<SaveFn>,
}

/// Parser strategy used by an [`Indexer`] when loading discovered files.
#[derive(Debug, Clone, Copy)]
pub enum ParserKind {
    /// Open as a SQLite spectrogram database.
    Db,
    /// Parse as N42/XML, optionally reading only header/metadata (`meta_only: true`).
    Xml {
        /// Whether to skip parsing full channel count arrays.
        meta_only: bool,
    },
}

/// Borrowed ROI slice and set name passed inside [`SaveInput::Rois`].
#[derive(Debug)]
pub struct RoisSaveInput<'input> {
    /// Logical file stem name.
    pub name: &'input str,
    /// ROIs to serialize.
    pub rois: &'input [Roi],
}

/// Type-erased persistence callback injected into an [`Indexer`] to write [`SaveInput`] to disk.
pub type SaveFn = Box<dyn Fn(SaveInput<'_>) -> Result<PathBuf, String> + Send + Sync>;

/// Borrowed payload passed to an [`Indexer`]'s [`SaveFn`] callback.
#[derive(Debug)]
pub enum SaveInput<'input> {
    /// Generic instrument template to persist to `generic_instrument_library`.
    GenericInstrument(&'input GenericInstrument),
    /// ROI slice and set name to persist to `roi_library`.
    Rois(Box<RoisSaveInput<'input>>),
    /// Spectrum to persist to `spectrum_library`.
    Spectrum(&'input Spectrum),
    /// Unique instrument to persist to `unique_instrument_library`.
    UniqueInstrument(&'input UniqueInstrument),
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
    #[must_use]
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
    #[must_use]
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
    #[must_use]
    pub const fn as_db(&self) -> Option<&DbParser> {
        if let Self::Db(parser) = self {
            Some(parser)
        } else {
            None
        }
    }

    /// Returns the inner [`XmlParser`] if this entry is [`Self::Xml`].
    #[must_use]
    pub fn as_xml(&self) -> Option<&XmlParser> {
        if let Self::Xml(parser) = self {
            Some(parser)
        } else {
            None
        }
    }

    #[cfg(test)]
    pub(crate) fn as_xml_mut(&mut self) -> Option<&mut XmlParser> {
        if let Self::Xml(parser) = self {
            Some(parser)
        } else {
            None
        }
    }

    /// Closes any underlying SQLite connection held by [`Self::Db`].
    pub fn close(&mut self) {
        if let Self::Db(parser) = self {
            parser.close();
        }
    }

    /// Returns a JSON snapshot of XML header metadata (`None` for [`Self::Db`] entries).
    #[must_use]
    pub fn metadata(&self) -> Option<Value> {
        match self {
            Self::Xml(parser) => {
                let header = parser.get_header();
                Some(serde_json::json!({
                    "name": header.name,
                    "instrument_model": header.instrument_model,
                    "instrument_id": header.instrument_id,
                    "instrument_class_code": header.instrument_class_code,
                    "remark": header.remark,
                }))
            }
            Self::Db(_) => None,
        }
    }
}

impl std::fmt::Debug for Indexer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Indexer")
            .field("kind", &self.kind)
            .field("parser_kind", &self.parser_kind)
            .field("path_pattern", &self.path_pattern)
            .field("has_save_fn", &self.save_fn.is_some())
            .field("registry_len", &self.registry.len())
            .field("events_len", &self.events.len())
            .finish()
    }
}

impl Indexer {
    /// Removes `key` from the index, closes any open handle, deletes the file on disk,
    /// and emits [`FileIndexEvent::IndexUpdated`].
    ///
    /// # Errors
    ///
    /// Returns [`IoManagerError::Io`] if removing the file on disk fails.
    pub fn delete_file(&mut self, key: &Path) -> IoManagerResult<()> {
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
    #[must_use]
    pub fn get(&self, path: &Path) -> Option<&IndexedFile> {
        self.registry.get(path)
    }

    /// Returns the first indexed XML file whose metadata field `attr` equals `value`.
    #[must_use]
    pub fn get_item_from_attr(&self, attr: &str, value: &Value) -> Option<&IndexedFile> {
        self.registry.values().find(|item| {
            item.metadata()
                .and_then(|meta| meta.get(attr).cloned())
                .as_ref()
                == Some(value)
        })
    }

    /// Returns the path of the first indexed XML file whose metadata field `attr` equals `value`.
    #[must_use]
    pub fn get_key_from_attr(&self, attr: &str, value: &Value) -> Option<&PathBuf> {
        self.registry
            .iter()
            .find(|(_, item)| {
                item.metadata()
                    .and_then(|meta| meta.get(attr).cloned())
                    .as_ref()
                    == Some(value)
            })
            .map(|(path, _)| path)
    }

    #[cfg(test)]
    pub(crate) fn get_mut(&mut self, path: &Path) -> Option<&mut IndexedFile> {
        self.registry.get_mut(path)
    }

    /// Returns `true` when no files are currently indexed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.registry.is_empty()
    }

    /// Returns the number of files currently indexed.
    #[must_use]
    pub fn len(&self) -> usize {
        self.registry.len()
    }

    fn load(&self, path: &Path) -> IoManagerResult<IndexedFile> {
        load_indexed_file(self.parser_kind, path)
    }

    /// Creates an empty [`Indexer`] for `kind` scanning files matching `path_pattern`.
    #[must_use]
    pub fn new<Pattern: Into<String>>(
        kind: IndexKind,
        parser_kind: ParserKind,
        path_pattern: Pattern,
    ) -> Self {
        Self {
            events: VecDeque::new(),
            kind,
            parser_kind,
            path_pattern: path_pattern.into(),
            registry: HashMap::new(),
            save_fn: None,
        }
    }

    /// Iterates over all indexed file paths.
    pub fn paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.registry.keys()
    }

    fn record_loaded_entry(
        &mut self,
        entry: PathBuf,
        result: IoManagerResult<IndexedFile>,
    ) -> bool {
        match result {
            Ok(item) => {
                self.registry.insert(entry.clone(), item);
                self.events.push_back(FileIndexEvent::ItemAdded {
                    which: self.kind,
                    path: entry,
                });
                true
            }
            Err(err) => {
                tracing::warn!(path = %entry.display(), error = %err, "Indexer failed to load file");
                false
            }
        }
    }

    /// Renames `old_name` to `new_name` on disk (overwriting an existing target) and reindexes.
    ///
    /// # Errors
    ///
    /// Returns [`IoManagerError::Io`] if removing an existing destination or renaming fails.
    pub fn rename_file(&mut self, old_name: &Path, new_name: &Path) -> IoManagerResult<()> {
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

    /// Scans `path_pattern`, loads any newly discovered files (in parallel for
    /// multi-file cold/bulk batches), and emits [`FileIndexEvent::ItemAdded`]
    /// followed by [`FileIndexEvent::IndexUpdated`] if at least one file was added.
    pub fn run_index(&mut self) {
        /// Minimum batch size before fanning out across `rayon` worker threads.
        const PARALLEL_THRESHOLD: usize = 4;

        let paths = match luracs_io::match_glob_paths(&self.path_pattern) {
            Ok(paths) => paths,
            Err(err) => {
                tracing::warn!(pattern = %self.path_pattern, error = %err, "Indexer glob failed");
                return;
            }
        };

        let new_paths: Vec<PathBuf> = paths
            .into_iter()
            .filter(|entry| !self.registry.contains_key(entry))
            .collect();
        if new_paths.is_empty() {
            return;
        }

        let mut added = 0_usize;
        if new_paths.len() >= PARALLEL_THRESHOLD {
            let parser_kind = self.parser_kind;
            // `into_par_iter().collect()` preserves deterministic glob order.
            let loaded: Vec<(PathBuf, IoManagerResult<IndexedFile>)> = new_paths
                .into_par_iter()
                .map(|entry| {
                    let result = load_indexed_file(parser_kind, &entry);
                    (entry, result)
                })
                .collect();
            for (entry, result) in loaded {
                if self.record_loaded_entry(entry, result) {
                    added = added.saturating_add(1);
                }
            }
        } else {
            for entry in new_paths {
                let result = self.load(&entry);
                if self.record_loaded_entry(entry, result) {
                    added = added.saturating_add(1);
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
    pub fn save_file(&mut self, input: SaveInput<'_>) -> IoManagerResult<PathBuf> {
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
    pub fn update_file(
        &mut self,
        old_key: &Path,
        input: SaveInput<'_>,
    ) -> IoManagerResult<PathBuf> {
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
    #[must_use]
    pub fn with_save_fn(mut self, save_fn: SaveFn) -> Self {
        self.save_fn = Some(save_fn);
        self
    }
}

fn load_indexed_file(parser_kind: ParserKind, path: &Path) -> IoManagerResult<IndexedFile> {
    Ok(match parser_kind {
        ParserKind::Xml { meta_only } => {
            IndexedFile::Xml(Box::new(XmlParser::open(path, meta_only)?))
        }
        ParserKind::Db => IndexedFile::Db(DbParser::open(path)?),
    })
}
