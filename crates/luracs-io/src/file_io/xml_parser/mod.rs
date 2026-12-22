//! XML spectrum parsers for ANSI N42.42, Raysid, and `RadiaCode` files.
//!
//! Backed by [`craft_xml`]; dispatches automatically based on the XML root element:
//! - `<ResultDataFile>` — `RadiaCode` spectrum XML
//! - `<RadInstrumentData>` with `RadInstrumentInformation[@id="Raysid"]` — Raysid N42
//! - `<RadInstrumentData>` otherwise — standard ANSI N42.42 (with optional `<LRC:LuRaCs>` extensions)

mod helpers;
mod n42;
#[cfg(test)]
mod tests;
mod vendor;

use std::path::{Path, PathBuf};

use craft_xml::{El, Local, Options};
use thiserror::Error;

use luracs_domain::{GenericInstrument, Roi, Spectrum, SpectrumData, UniqueInstrument};
use luracs_numerics::PolyfitError;

pub(super) const LRC: &str = "https://example.com/n42/extensions";

/// Instrument metadata parsed from a `<LRC:LuRaCs><Instrument>` extension.
#[derive(Debug, Clone)]
pub enum InstrumentData {
    /// Generic detector model template (`generic_instrument="true"`).
    Generic(GenericInstrument),
    /// Calibrated, unit-specific detector (`generic_instrument="false"`).
    Unique(UniqueInstrument),
}

/// Complete intermediate payload extracted by [`XmlParser`], [`super::SpeParser`], or [`super::TkaParser`].
#[derive(Debug, Clone)]
pub struct ParsedData {
    /// Background channel counts and timing metadata, if embedded.
    pub background: Option<SpectrumData>,
    /// Energy calibration polynomial coefficients in descending degree order (`[a_n, ..., a0]`, keV).
    pub calibration: Option<Vec<f64>>,
    /// Foreground channel counts and timing metadata.
    pub foreground: Option<SpectrumData>,
    /// Embedded `LuRaCs` instrument definition, if present.
    pub instrument: Option<InstrumentData>,
    /// N42 instrument class code (for example `"Radionuclide Identifier"`).
    pub instrument_class_code: Option<String>,
    /// Detector serial or identifier string, if present.
    pub instrument_id: Option<String>,
    /// Detector model name, if present in the file metadata.
    pub instrument_model: Option<String>,
    /// Spectrum or file display name (typically the file stem).
    pub name: String,
    /// Auxiliary fitted peak summary values parallel to [`Self::peaks`].
    pub peak_data: Vec<Option<PeakExtras>>,
    /// Parsed regions of interest (ROIs).
    pub peaks: Vec<Roi>,
    /// Free-form remark or comment text.
    pub remark: Option<String>,
}

impl ParsedData {
    const fn new(name: String) -> Self {
        Self {
            name,
            instrument_model: None,
            instrument_id: None,
            instrument_class_code: None,
            calibration: None,
            remark: None,
            foreground: None,
            background: None,
            peaks: Vec::new(),
            peak_data: Vec::new(),
            instrument: None,
        }
    }
}

/// Auxiliary scalar peak-fit summaries parsed alongside an N42 `<Roi>` element.
#[derive(Debug, Clone, Copy, Default)]
pub struct PeakExtras {
    /// Fitted peak amplitude in counts.
    pub amplitude: Option<f64>,
    /// 1-sigma uncertainty of [`Self::amplitude`] in counts.
    pub amplitude_err: Option<f64>,
    /// Fitted peak centroid in keV.
    pub centroid: Option<f64>,
    /// 1-sigma uncertainty of [`Self::centroid`] in keV.
    pub centroid_err: Option<f64>,
    /// Integrated peak area in counts.
    pub peak_area: Option<f64>,
    /// Fitted Gaussian standard deviation in keV.
    pub sigma: Option<f64>,
    /// 1-sigma uncertainty of [`Self::sigma`] in keV.
    pub sigma_err: Option<f64>,
}

/// Lightweight metadata header extracted from an XML spectrum file.
#[derive(Debug, Clone)]
pub struct XmlHeader {
    /// Energy calibration polynomial coefficients in descending degree order (`[a_n, ..., a0]`, keV).
    pub calibration: Option<Vec<f64>>,
    /// N42 instrument class code, if present.
    pub instrument_class_code: Option<String>,
    /// Detector serial or identifier string, if present.
    pub instrument_id: Option<String>,
    /// Detector model name, if present.
    pub instrument_model: Option<String>,
    /// Spectrum or file display name.
    pub name: String,
    /// Free-form remark text, if present.
    pub remark: Option<String>,
}

/// Errors returned while opening or parsing an XML spectrum file.
#[derive(Debug, Error)]
pub enum XmlParseError {
    /// Filesystem I/O error while reading the XML file.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// Polynomial fit failed while deriving Raysid energy calibration from boundary values.
    #[error("polyfit failed: {0}")]
    Polyfit(#[from] PolyfitError),
    /// Unrecognized XML root element tag.
    #[error("unknown XML root format: {0}")]
    UnknownFormat(String),
    /// Malformed XML syntax or safety limit violation reported by [`craft_xml`].
    #[error("XML parse error: {0}")]
    Xml(#[from] craft_xml::Error),
}

/// Parser for ANSI N42.42, Raysid, and `RadiaCode` XML spectrum files.
#[derive(Debug)]
pub struct XmlParser {
    data: ParsedData,
    /// File stem derived from [`Self::path`] (or `"unknown"` if absent).
    pub file_name: String,
    /// Whether channel count arrays were skipped during parsing.
    pub meta_only: bool,
    /// Path to the parsed XML file on disk.
    pub path: PathBuf,
}

/// Convenience result alias for [`XmlParser`] operations.
pub type XmlParserResult<T> = Result<T, XmlParseError>;

impl XmlParser {
    fn dispatch(root: &El, name: &str, meta_only: bool) -> XmlParserResult<ParsedData> {
        match root.local().to_ascii_lowercase().as_str() {
            "radinstrumentdata" => {
                let is_raysid = root
                    .find(Local("RadInstrumentInformation"))
                    .and_then(|n| n.attr("id"))
                    .is_some_and(|id| id == "Raysid");
                if is_raysid {
                    Self::parse_raysid(root, name)
                } else {
                    Ok(Self::parse_n42(root, name, meta_only))
                }
            }
            "resultdatafile" => Ok(Self::parse_radiacode(root, name)),
            other => Err(XmlParseError::UnknownFormat(other.to_owned())),
        }
    }

    /// Returns a clone of the parsed background spectrum, if present.
    #[must_use]
    pub fn get_background_spectrum(&self) -> Option<SpectrumData> {
        self.data.background.clone()
    }

    /// Returns a clone of the parsed foreground spectrum, if present.
    #[must_use]
    pub fn get_foreground_spectrum(&self) -> Option<SpectrumData> {
        self.data.foreground.clone()
    }

    /// Returns a cloned [`XmlHeader`] containing instrument identifiers, calibration, and remarks.
    #[must_use]
    pub fn get_header(&self) -> XmlHeader {
        XmlHeader {
            name: self.data.name.clone(),
            instrument_model: self.data.instrument_model.clone(),
            instrument_id: self.data.instrument_id.clone(),
            instrument_class_code: self.data.instrument_class_code.clone(),
            calibration: self.data.calibration.clone(),
            remark: self.data.remark.clone(),
        }
    }

    /// Returns a reference to the embedded `LuRaCs` instrument definition, if present.
    #[must_use]
    pub const fn get_instrument(&self) -> Option<&InstrumentData> {
        self.data.instrument.as_ref()
    }

    /// Returns auxiliary peak-fit summaries parallel to [`Self::get_rois`].
    #[must_use]
    pub fn get_roi_data(&self) -> &[Option<PeakExtras>] {
        &self.data.peak_data
    }

    /// Returns all ROIs parsed from the `<LRC:LuRaCs><Peaks>` section.
    #[must_use]
    pub fn get_rois(&self) -> &[Roi] {
        &self.data.peaks
    }

    /// Assembles a complete [`Spectrum`] from the parsed foreground, background, calibration, instrument, and ROIs.
    ///
    /// Returns `None` if no foreground measurement was present in the file.
    #[must_use]
    pub fn get_spectrum(&self) -> Option<Spectrum> {
        let fg = self.get_foreground_spectrum()?;
        let header = self.get_header();

        let mut spec = Spectrum::new(fg.channels, header.name.clone());
        spec.instrument_id.clone_from(&header.instrument_id);
        spec.instrument_model.clone_from(&header.instrument_model);
        spec.remark = header.remark.clone().unwrap_or_default();

        spec.set_foreground(fg, None);
        if let Some(bg) = self.get_background_spectrum() {
            spec.set_background(bg, None);
        }
        if let Some(InstrumentData::Unique(unique)) = &self.data.instrument {
            spec.set_instrument(unique.clone());
        }
        if let Some(cal) = &header.calibration
            && !cal.is_empty()
        {
            spec.apply_calibration(cal.clone());
        }
        for roi in self.data.peaks.clone() {
            spec.set_roi(roi);
        }
        Some(spec)
    }

    /// Opens and parses an N42, Raysid, or `RadiaCode` XML file from disk.
    ///
    /// When `meta_only` is `true`, N42 `<ChannelData>` payloads are skipped to
    /// speed up directory indexing.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use luracs_io::XmlParser;
    ///
    /// let parser = XmlParser::open("spectrum.n42", false)?;
    /// if let Some(spectrum) = parser.get_spectrum() {
    ///     println!("{} channels", spectrum.channels);
    /// }
    /// # Ok::<(), luracs_io::XmlParseError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`XmlParseError::Io`] if the file cannot be read,
    /// [`XmlParseError::Xml`] if the document is not well-formed XML,
    /// [`XmlParseError::UnknownFormat`] if the root element is unrecognized, or
    /// [`XmlParseError::Polyfit`] if Raysid calibration fitting fails.
    pub fn open<P: AsRef<Path>>(path: P, meta_only: bool) -> XmlParserResult<Self> {
        let path = path.as_ref().to_path_buf();
        let file_name = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("unknown")
            .to_owned();
        let raw_bytes = std::fs::read(&path)?;
        let opts = Options {
            strict_end_tags: true,
            ..Options::default()
        };
        let root = opts.parse(&raw_bytes)?;
        let data = Self::dispatch(&root, &file_name, meta_only)?;
        tracing::debug!(
            path = %path.display(),
            meta_only,
            has_fg = data.foreground.is_some(),
            has_bg = data.background.is_some(),
            peaks = data.peaks.len(),
            "Parsed XML/N42 file"
        );
        Ok(Self {
            data,
            file_name,
            meta_only,
            path,
        })
    }
}

impl XmlParser {
    /// Returns a cloned copy of the embedded instrument definition, if present.
    #[must_use]
    pub fn get_instrument_owned(&self) -> Option<InstrumentData> {
        self.data.instrument.clone()
    }

    /// Consumes the parser and returns the underlying [`ParsedData`].
    #[must_use]
    pub fn into_data(self) -> ParsedData {
        self.data
    }
}
