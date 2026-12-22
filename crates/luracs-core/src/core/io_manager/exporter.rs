//! Export filter descriptors, output formats, and library archive exporter.

use std::path::{Path, PathBuf};

use luracs_domain::Roi;
use luracs_io::zip_library;

use super::IoManagerResult;

/// File-dialog filter category for export operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFilter {
    /// Instrument definition exports (`.xml`).
    Instrument,
    /// ROI set exports (`.xml`, `.xlsx`).
    Rois,
    /// Spectrogram exports (`.db`, `.xlsx`).
    Spectrogram,
    /// Spectrum exports (`.xml`, `.csv`, `.xlsx`).
    Spectrum,
}

/// Target serialization format for a spectrum export.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    /// Comma-separated values format.
    Csv,
    /// Microsoft Excel `.xlsx` workbook format.
    Xlsx,
    /// ANSI N42 XML format.
    Xml,
}

/// Resolved export action chosen by a frontend file dialog.
#[derive(Debug)]
pub enum ExportOutcome {
    /// Archives the entire `appdata` library directory to a zip file.
    Library(PathBuf),
    /// Exports a list of ROIs to `path`.
    Rois {
        /// Destination file path.
        path: PathBuf,
        /// ROI definitions to write.
        rois: Vec<Roi>,
    },
    /// Sums a time window from a spectrogram database into a library spectrum.
    SpectrogramToSpectrum {
        /// Path to the source SQLite spectrogram database.
        db_path: PathBuf,
        /// Remark text attached to the exported spectrum.
        remark: String,
        /// Name of the resulting spectrum.
        spectrum_name: String,
        /// Optional inclusive lower time bound.
        start_time: Option<jiff::ZonedDateTime>,
        /// Optional inclusive upper time bound.
        stop_time: Option<jiff::ZonedDateTime>,
    },
    /// Writes the named spectrum to `path` using the selected `format`.
    Spectrum {
        /// Output serialization format.
        format: ExportFormat,
        /// Destination file path.
        path: PathBuf,
        /// Loaded spectrum name to export.
        spectrum_name: String,
    },
}

/// Manages library zip exports and tracks the most recently used export directory.
#[derive(Debug)]
pub struct Exporter {
    /// Most recently used export directory for seeding file dialogs.
    pub last_opened_dir: PathBuf,
}

impl ExportFilter {
    /// Returns the allowed file extensions (without leading dots) for this export filter.
    #[must_use]
    pub const fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Spectrum => &["xml", "csv", "xlsx"],
            Self::Spectrogram => &["db", "xlsx"],
            Self::Rois => &["xml", "xlsx"],
            Self::Instrument => &["xml"],
        }
    }

    /// Returns the human-readable file-dialog filter label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Spectrum => "XML / CSV / Excel",
            Self::Spectrogram => "Spectrogram DB / Excel",
            Self::Rois => "XML / Excel",
            Self::Instrument => "XML",
        }
    }
}

impl Exporter {
    /// Zips the `appdata` library tree into `zip_path`.
    ///
    /// # Errors
    ///
    /// Returns [`super::IoManagerError::Zip`] if reading `appdata` or writing `zip_path` fails.
    pub fn do_export_library(&self, appdata: &Path, zip_path: &Path) -> IoManagerResult<()> {
        zip_library(appdata, zip_path)?;
        Ok(())
    }

    /// Creates an [`Exporter`] seeded with `last_opened_dir`.
    #[must_use]
    pub const fn new(last_opened_dir: PathBuf) -> Self {
        Self { last_opened_dir }
    }

    /// Updates the cached `last_opened_dir` for subsequent export dialogs.
    pub fn set_last_opened_dir(&mut self, dir: PathBuf) {
        self.last_opened_dir = dir;
    }
}
