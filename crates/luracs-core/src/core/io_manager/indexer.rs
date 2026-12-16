//! On-disk data library indexing for spectra, spectrograms, ROIs, and instrument profiles.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::core::events::{FileIndexEvent, IndexKind};
use luracs_domain::{GenericInstrument, Roi, Spectrum, UniqueInstrument};
use luracs_io::{DbParser, XmlParser};

use super::{IoManagerError, Result};

/// Parsed handle stored in an [`Indexer`] for a single library file.
pub enum IndexedFile {
    /// Parsed N42/XML document (spectrum, ROI set, or instrument profile).
    Xml(Box<XmlParser>),
    /// Opened SQLite spectrogram database parser.
    Db(DbParser),
}

impl IndexedFile {
    /// Borrows the underlying [`XmlParser`] if this entry is [`Self::Xml`].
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
    /// Borrows the underlying [`DbParser`] if this entry is [`Self::Db`].
    pub const fn as_db(&self) -> Option<&DbParser> {
        if let Self::Db(p) = self {
            Some(p)
        } else {
            None
        }
    }

    /// Returns a JSON snapshot of XML header metadata for attribute queries, or `None` for [`DbParser`] entries.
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

    /// Explicitly closes any open SQLite database handle before deleting or replacing the file.
    pub fn close(&mut self) {
        if let Self::Db(p) = self {
            p.close();
        }
    }
}

/// Borrowed payload passed to an [`Indexer`]'s [`SaveFn`] callback when persisting library items.
// `Rois` intentionally carries two borrowed dynamically sized values. Keep
// this public shape for callers instead of boxing the input and suppress the
// resulting enum-layout warning.
#[allow(variant_size_differences)]
pub enum SaveInput<'a> {
    /// Spectrum to write into the spectrum library.
    Spectrum(&'a Spectrum),
    /// Collection of ROIs to write into the ROI library under `name`.
    Rois {
        /// ROIs to serialize.
        rois: &'a [Roi],
        /// Output file stem name.
        name: &'a str,
    },
    /// Unique instrument profile to write into the unique instrument library.
    UniqueInstrument(&'a UniqueInstrument),
    /// Generic instrument profile to write into the generic instrument library.
    GenericInstrument(&'a GenericInstrument),
}

/// Boxed persistence callback invoked by [`Indexer::save_file`] to write a [`SaveInput`] to disk.
pub type SaveFn = Box<dyn Fn(SaveInput<'_>) -> std::result::Result<PathBuf, String> + Send + Sync>;

/// Parser strategy used by an [`Indexer`] when loading discovered files.
#[derive(Debug, Clone)]
pub enum ParserKind {
    /// Parse files with [`XmlParser`], optionally skipping count arrays (`meta_only`).
    Xml {
        /// When `true`, parse only header/ROI/instrument metadata without loading channel arrays.
        meta_only: bool,
    },
    /// Open files with [`DbParser`] as SQLite spectrogram databases.
    Db,
}

/// Glob-backed file index for a single [`IndexKind`] library directory.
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
    /// Creates an empty [`Indexer`] scanning `path_pattern` with `parser_kind`.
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

    /// Attaches a [`SaveFn`] persistence callback to this indexer.
    pub fn with_save_fn(mut self, f: SaveFn) -> Self {
        self.save_fn = Some(f);
        self
    }

    /// Drains and returns all pending [`FileIndexEvent`] values in FIFO order.
    pub fn drain_events(&mut self) -> Vec<FileIndexEvent> {
        self.events.drain(..).collect()
    }

    /// Looks up an indexed file by its full filesystem `path`.
    pub fn get(&self, path: &Path) -> Option<&IndexedFile> {
        self.registry.get(path)
    }

    pub(crate) fn get_mut(&mut self, path: &Path) -> Option<&mut IndexedFile> {
        self.registry.get_mut(path)
    }

    /// Iterates over all indexed file paths in arbitrary order.
    pub fn paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.registry.keys()
    }

    /// Returns the number of files currently indexed.
    pub fn len(&self) -> usize {
        self.registry.len()
    }

    /// Scans the glob pattern, loads any newly discovered files, and emits [`FileIndexEvent`]s.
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
            // NOTE: Already-indexed paths are skipped without re-parsing; in-place rewrites
            // must evict their cached entry first (see `save_file`).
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

    /// Persists `input` via the configured [`SaveFn`], re-indexes, and returns the saved path.
    ///
    /// # Errors
    ///
    /// Returns [`IoManagerError::NoSaveFn`] if no save callback was configured, or
    /// [`IoManagerError::Save`] if the callback returns an error.
    pub fn save_file(&mut self, input: SaveInput<'_>) -> Result<PathBuf> {
        let save_fn = self.save_fn.as_ref().ok_or(IoManagerError::NoSaveFn)?;
        let new_path = save_fn(input).map_err(IoManagerError::Save)?;
        // INVARIANT: Evict any cached entry before re-indexing so in-place rewrites reload from disk.
        self.registry.remove(&new_path);
        self.run_index();
        Ok(new_path)
    }

    /// Renames `old_name` to `new_name` on disk (overwriting an existing target) and refreshes the index.
    ///
    /// # Errors
    ///
    /// Returns [`IoManagerError::Io`] if removing the existing target or renaming fails.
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

    /// Saves `input` first and then removes `old_key` (if the destination path changed) so failed saves never lose data.
    ///
    /// # Errors
    ///
    /// Propagates errors from [`Self::save_file`] or [`IoManagerError::Io`] when deleting `old_key`.
    pub fn update_file(&mut self, old_key: &Path, input: SaveInput<'_>) -> Result<PathBuf> {
        // INVARIANT: Persist the new file before deleting `old_key` so a failed save never
        // loses existing library data; close SQLite handles before unlinking.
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

    /// Closes any open file handle, removes `key` from the index, deletes the file on disk, and emits [`FileIndexEvent::IndexUpdated`].
    ///
    /// # Errors
    ///
    /// Returns [`IoManagerError::Io`] if deleting the file fails.
    pub fn delete_file(&mut self, key: &Path) -> Result<()> {
        // INVARIANT: Close any open SQLite handle before removing the file on disk.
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

    /// Returns the path of the first indexed file whose `metadata()[attr]` equals `value`.
    pub fn get_key_from_attr(&self, attr: &str, value: &Value) -> Option<&PathBuf> {
        self.registry
            .iter()
            .find(|(_, item)| {
                item.metadata().and_then(|m| m.get(attr).cloned()).as_ref() == Some(value)
            })
            .map(|(k, _)| k)
    }

    /// Returns the first indexed [`IndexedFile`] whose `metadata()[attr]` equals `value`.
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

/// Container holding all five on-disk data library [`Indexer`] instances.
pub struct FileIndex {
    /// Saved spectrum XML files (`spectrum_library/*.xml`).
    pub spectrum: Indexer,
    /// Saved spectrogram SQLite databases (`spectrogram_library/*.db`).
    pub spectrogram: Indexer,
    /// Saved ROI XML files (`roi_library/*.xml`).
    pub roi: Indexer,
    /// Saved unique instrument XML files (`unique_instrument_library/*.xml`).
    pub unique_instrument: Indexer,
    /// Saved generic instrument XML files (`generic_instrument_library/*.xml`).
    pub generic_instrument: Indexer,
}

impl FileIndex {
    /// Builds all five library indexers rooted under `appdata` with the supplied persistence callbacks.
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

    /// Returns a read-only reference to the [`Indexer`] for `kind`.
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

    /// Drains and collects pending [`FileIndexEvent`]s from all five indexers.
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
