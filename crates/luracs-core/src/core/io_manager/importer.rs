//! User-facing file import routing for spectra, spectrograms, ROIs, instruments, and ZIP archives.

use std::path::{Path, PathBuf};

use luracs_domain::Roi;
use luracs_io::{InstrumentData, ParsedData, SpeParser, TkaParser, XmlParser, unzip_library};

use super::Result;

/// File-dialog filter categories for importing user files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportFilter {
    /// Any supported spectrum or spectrogram file format.
    All,
    /// Spectrum formats (`.xml`, `.n42`, `.TKA`, `.Spe`, `.spe`).
    Spectrum,
    /// `LuRaCs` SQLite spectrogram database (`.db`).
    Spectrogram,
    /// `LuRaCs` ROI XML file (`.xml`).
    Rois,
    /// `LuRaCs` instrument profile XML file (`.xml`).
    Instrument,
}

impl ImportFilter {
    /// Returns the human-readable file-dialog label for this filter.
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All supported files",
            Self::Spectrum => "Spectrum files",
            Self::Spectrogram => "LuRaCs spectrogram database",
            Self::Rois => "LuRaCs ROIs file",
            Self::Instrument => "LuRaCs instrument file",
        }
    }

    /// Returns the allowed file extensions (without leading dots) for this filter.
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

/// Parsed payload produced by [`Importer::import_paths`] for downstream manager ingestion.
#[derive(Debug)]
pub enum ImportOutcome {
    /// Parsed spectrum bundle ready for [`crate::SpectrumManager::import_spectrum`].
    Spectrum(ParsedData),
    /// Parsed spectrum bundle to attach as background to an existing spectrum.
    SpectrumAsBackground(ParsedData),
    /// Spectrogram database copied into the library directory (carries the DB stem name).
    Spectrogram(String),
    /// ROIs extracted from a parsed XML file.
    Rois(Vec<Roi>),
    /// Instrument profile parsed from an XML file.
    Instrument(InstrumentData),
}

/// Stateful file importer supporting XML/N42, SPE, TKA, SQLite `.db`, ROI, instrument, and ZIP archives.
pub struct Importer {
    /// Last directory opened by the user (persisted back into [`crate::Settings`]).
    pub last_opened_dir: PathBuf,
    /// When `true`, imported ROIs have `owner_spectrum` set to the source file's header name.
    pub tabbed_spectrum_view: bool,
}

/// Returns `last_opened_dir` if it exists, otherwise `tests/data` if present, and finally `/`.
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
    /// Creates an [`Importer`] with the given initial directory and tabbed-view ROI ownership mode.
    pub const fn new(last_opened_dir: PathBuf, tabbed_spectrum_view: bool) -> Self {
        Self {
            last_opened_dir,
            tabbed_spectrum_view,
        }
    }

    /// Updates [`Self::last_opened_dir`] after a file-dialog selection.
    pub fn set_last_opened_dir(&mut self, dir: PathBuf) {
        self.last_opened_dir = dir;
    }

    /// Parses and routes `paths` under `filter`, copying `.db` files into `appdata_spectrogram_library`.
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
    /// Parses a single spectrum file (`.xml`, `.n42`, `.spe`, or `.tka`), logging and returning `None` on failure.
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
    /// Extracts a library ZIP archive at `zip_path` into `appdata`.
    ///
    /// # Errors
    ///
    /// Returns [`super::IoManagerError::Zip`] if reading or extracting the ZIP archive fails.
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
