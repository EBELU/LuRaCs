//! Multi-format spectrum, spectrogram, ROI, and instrument file importer.

use std::path::{Path, PathBuf};

use luracs_domain::Roi;
use luracs_io::{InstrumentData, ParsedData, SpeParser, TkaParser, XmlParser, unzip_library};

use super::IoManagerResult;

/// File-dialog filter category for import operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportFilter {
    /// Accepts all supported spectrum and spectrogram formats.
    All,
    /// Instrument XML files (`.xml`).
    Instrument,
    /// ROI XML files (`.xml`).
    Rois,
    /// SQLite spectrogram databases (`.db`).
    Spectrogram,
    /// Spectrum files (`.xml`, `.n42`, `.TKA`, `.Spe`, `.spe`).
    Spectrum,
}

/// Parsed import artifact returned by [`Importer::import_paths`].
#[derive(Debug)]
pub enum ImportOutcome {
    /// Unique or generic instrument parsed from an XML file.
    Instrument(InstrumentData),
    /// ROI definitions parsed from an XML file.
    Rois(Vec<Roi>),
    /// Logical stem name of a spectrogram `.db` copied into the library directory.
    Spectrogram(String),
    /// Parsed spectrum bundle ready for [`crate::SpectrumManager::import_spectrum`].
    Spectrum(ParsedData),
    /// Parsed spectrum bundle to attach as background to an existing spectrum.
    SpectrumAsBackground(ParsedData),
}

/// Dispatches user-selected file paths to format-specific parsers and library zip extraction.
#[derive(Debug)]
pub struct Importer {
    /// Most recently opened directory for seeding file dialogs.
    pub last_opened_dir: PathBuf,
    /// When `true`, imported ROIs have `owner_spectrum` set to the source file stem.
    pub tabbed_spectrum_view: bool,
}

impl ImportFilter {
    /// Returns the allowed file extensions (without leading dots) for this import filter.
    #[must_use]
    pub const fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::All => &["xml", "n42", "TKA", "Spe", "spe", "db"],
            Self::Spectrum => &["xml", "n42", "TKA", "Spe", "spe"],
            Self::Spectrogram => &["db"],
            Self::Rois | Self::Instrument => &["xml"],
        }
    }

    /// Returns the human-readable file-dialog filter label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All supported files",
            Self::Spectrum => "Spectrum files",
            Self::Spectrogram => "LuRaCs spectrogram database",
            Self::Rois => "LuRaCs ROIs file",
            Self::Instrument => "LuRaCs instrument file",
        }
    }
}

impl Importer {
    fn copy_spectrogram_file(path: &Path, dest: &Path) -> bool {
        if let Err(err) = std::fs::copy(path, dest) {
            tracing::warn!(src = %path.display(), dst = %dest.display(), error = %err, "Failed to copy spectrogram db");
            return false;
        }
        tracing::info!(src = %path.display(), dst = %dest.display(), "Imported spectrogram db");
        true
    }

    /// Extracts a library zip archive from `zip_path` into `appdata`.
    ///
    /// # Errors
    ///
    /// Returns [`super::IoManagerError::Zip`] if reading or extracting `zip_path` fails.
    pub fn do_import_library(&self, zip_path: &Path, appdata: &Path) -> IoManagerResult<()> {
        unzip_library(zip_path, appdata)?;
        Ok(())
    }

    fn ensure_spectrogram_dir(library_dir: &Path) -> bool {
        if let Err(err) = std::fs::create_dir_all(library_dir) {
            tracing::warn!(dir = %library_dir.display(), error = %err, "Failed to create spectrogram library dir");
            return false;
        }
        true
    }

    fn import_instrument(path: &Path) -> Option<InstrumentData> {
        match XmlParser::open(path, true) {
            Ok(parser) => parser.get_instrument_owned(),
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "Failed to parse instrument XML");
                None
            }
        }
    }

    /// Parses `paths` according to `filter` (routing `.db` files unconditionally to spectrogram
    /// import) and returns the resulting [`ImportOutcome`]s.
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
                .and_then(|ext_os| ext_os.to_str())
                .map(str::to_ascii_lowercase);

            // `.db` files are spectrogram databases, regardless of what filter
            // the caller passed. Route them to the spectrogram importer.
            if ext.as_deref() == Some("db") {
                if let Some(name) = Self::import_spectrogram(path, appdata_spectrogram_library) {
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
                    if let Some(name) = Self::import_spectrogram(path, appdata_spectrogram_library)
                    {
                        out.push(ImportOutcome::Spectrogram(name));
                    }
                }
                ImportFilter::Rois => {
                    if let Some(rois) = self.import_rois(path) {
                        out.push(ImportOutcome::Rois(rois));
                    }
                }
                ImportFilter::Instrument => {
                    if let Some(inst) = Self::import_instrument(path) {
                        out.push(ImportOutcome::Instrument(inst));
                    }
                }
            }
        }
        out
    }

    fn import_rois(&self, path: &Path) -> Option<Vec<Roi>> {
        let parser = match XmlParser::open(path, false) {
            Ok(parser) => parser,
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "Failed to parse ROIs XML");
                return None;
            }
        };
        let name = parser.get_header().name;
        let mut out = Vec::new();
        for peak in parser.get_rois() {
            let mut roi = peak.clone();
            if self.tabbed_spectrum_view {
                roi.owner_spectrum = Some(name.clone());
            }
            out.push(roi);
        }
        Some(out)
    }

    fn import_spectrogram(path: &Path, library_dir: &Path) -> Option<String> {
        if !Self::ensure_spectrogram_dir(library_dir) {
            return None;
        }
        let name = path.file_name()?.to_string_lossy().into_owned();
        let dest = library_dir.join(name).with_extension("db");
        if !Self::copy_spectrogram_file(path, &dest) {
            return None;
        }
        Some(dest.file_stem()?.to_string_lossy().into_owned())
    }

    /// Creates an [`Importer`] seeded with `last_opened_dir` and `tabbed_spectrum_view`.
    #[must_use]
    pub const fn new(last_opened_dir: PathBuf, tabbed_spectrum_view: bool) -> Self {
        Self {
            last_opened_dir,
            tabbed_spectrum_view,
        }
    }

    fn parse_spe_spectrum(path: &Path) -> Option<ParsedData> {
        match SpeParser::open(path) {
            Ok(parser) => Some(parser.into_data()),
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "Failed to parse SPE spectrum");
                None
            }
        }
    }

    /// Parses a single `.xml`, `.n42`, `.spe`, or `.tka` spectrum file, returning `None` on error.
    pub fn parse_spectrum(&self, path: &Path) -> Option<ParsedData> {
        let ext = path
            .extension()
            .and_then(|ext_os| ext_os.to_str())?
            .to_ascii_lowercase();
        match ext.as_str() {
            "xml" | "n42" => Self::parse_xml_spectrum(path),
            "spe" => Self::parse_spe_spectrum(path),
            "tka" => Self::parse_tka_spectrum(path),
            _ => {
                tracing::warn!(path = %path.display(), ext = %ext, "Unsupported spectrum file extension");
                None
            }
        }
    }

    fn parse_tka_spectrum(path: &Path) -> Option<ParsedData> {
        match TkaParser::open(path) {
            Ok(parser) => Some(parser.into_data()),
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "Failed to parse TKA spectrum");
                None
            }
        }
    }

    fn parse_xml_spectrum(path: &Path) -> Option<ParsedData> {
        match XmlParser::open(path, false) {
            Ok(parser) => Some(parser.into_data()),
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "Failed to parse XML/N42 spectrum");
                None
            }
        }
    }

    /// Updates the cached `last_opened_dir` for subsequent import dialogs.
    pub fn set_last_opened_dir(&mut self, dir: PathBuf) {
        self.last_opened_dir = dir;
    }
}

/// Returns `last_opened_dir` when it points to an existing directory, otherwise
/// `tests/data` (if present) and finally `/`.
#[must_use]
pub fn initial_dialog_dir(last_opened_dir: &Path) -> &Path {
    if !last_opened_dir.as_os_str().is_empty() && last_opened_dir.is_dir() {
        last_opened_dir
    } else if Path::new("tests/data").is_dir() {
        Path::new("tests/data")
    } else {
        Path::new("/")
    }
}
