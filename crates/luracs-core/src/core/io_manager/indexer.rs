use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::core::events::{FileIndexEvent, IndexKind};
use luracs_domain::{GenericInstrument, Roi, Spectrum, UniqueInstrument};
use luracs_io::{DbParser, XmlParser};

use super::{IoManagerError, Result};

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
    /// Update an existing item: save it first, then remove the old registry
    /// entry and on-disk file if the save wrote somewhere else.
    ///
    /// Saving before removing ensures a failed save never deletes or de-indexes
    /// the existing library entry.
    pub fn update_file(&mut self, old_key: &Path, input: SaveInput<'_>) -> Result<PathBuf> {
        let new_path = self.save_file(input)?;
        if new_path != old_key {
            if let Some(mut item) = self.registry.remove(old_key) {
                item.close();
            }
            if old_key.exists() {
                std::fs::remove_file(old_key)?;
            }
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

