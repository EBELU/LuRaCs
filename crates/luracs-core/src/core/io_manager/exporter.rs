use std::path::{Path, PathBuf};

use luracs_domain::Roi;
use luracs_io::zip_library;

use super::Result;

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

