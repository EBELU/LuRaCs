//! Export filter definitions, outcome payloads, and ZIP library exporter.

use std::path::{Path, PathBuf};

use luracs_domain::Roi;
use luracs_io::zip_library;

use super::Result;

/// File-dialog filter categories for exporting spectra, spectrograms, ROIs, and instruments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFilter {
    /// Spectrum exports (`.xml`, `.csv`, `.xlsx`).
    Spectrum,
    /// Spectrogram exports (`.db`, `.xlsx`).
    Spectrogram,
    /// ROI table exports (`.xml`, `.xlsx`).
    Rois,
    /// Instrument profile exports (`.xml`).
    Instrument,
}

impl ExportFilter {
    /// Returns the human-readable file-dialog label for this filter.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Spectrum => "XML / CSV / Excel",
            Self::Spectrogram => "Spectrogram DB / Excel",
            Self::Rois => "XML / Excel",
            Self::Instrument => "XML",
        }
    }

    /// Returns the allowed file extensions (without leading dots) for this filter.
    pub const fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Spectrum => &["xml", "csv", "xlsx"],
            Self::Spectrogram => &["db", "xlsx"],
            Self::Rois => &["xml", "xlsx"],
            Self::Instrument => &["xml"],
        }
    }
}

/// Resolved export action chosen by a user in a save dialog.
pub enum ExportOutcome {
    /// Write the named spectrum to `path` in `format`.
    Spectrum {
        /// Loaded spectrum name.
        spectrum_name: String,
        /// Destination file path.
        path: PathBuf,
        /// Target file format.
        format: ExportFormat,
    },
    /// Integrate rows from a spectrogram database into a new spectrum in the library.
    SpectrogramToSpectrum {
        /// Source spectrogram SQLite `.db` path.
        db_path: PathBuf,
        /// Name for the generated spectrum.
        spectrum_name: String,
        /// Free-text remark attached to the generated spectrum.
        remark: String,
        /// Optional inclusive start timestamp filter.
        start_time: Option<jiff::ZonedDateTime>,
        /// Optional inclusive stop timestamp filter.
        stop_time: Option<jiff::ZonedDateTime>,
    },
    /// Export the supplied ROIs to `path`.
    Rois {
        /// ROIs to serialize.
        rois: Vec<Roi>,
        /// Destination file path.
        path: PathBuf,
    },
    /// Archive the entire application data library directory into a ZIP file at the given path.
    Library(PathBuf),
}

/// Output file format for spectrum exports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    /// ANSI N42.42 XML.
    Xml,
    /// Comma-separated values.
    Csv,
    /// Microsoft Excel workbook.
    Xlsx,
}

/// Stateful exporter tracking the last-used directory and performing library ZIP exports.
pub struct Exporter {
    /// Last directory chosen in an export dialog.
    pub last_opened_dir: PathBuf,
}

impl Exporter {
    /// Creates an [`Exporter`] initialized with `last_opened_dir`.
    pub const fn new(last_opened_dir: PathBuf) -> Self {
        Self { last_opened_dir }
    }

    /// Updates [`Self::last_opened_dir`] after a successful export dialog selection.
    pub fn set_last_opened_dir(&mut self, dir: PathBuf) {
        self.last_opened_dir = dir;
    }

    /// Zips `appdata` into `zip_path` to fulfill [`ExportOutcome::Library`].
    ///
    /// # Errors
    ///
    /// Returns [`super::IoManagerError::Zip`] if creating or writing the ZIP archive fails.
    pub fn do_export_library(&self, appdata: &Path, zip_path: &Path) -> Result<()> {
        zip_library(appdata, zip_path)?;
        Ok(())
    }
}
