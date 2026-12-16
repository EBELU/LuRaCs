//! N42, Raysid, and `RadiaCode` XML spectrum parsers.
//!
//! Dispatches by root element:
//! - `<ResultDataFile>` -> `RadiaCode`
//! - `<RadInstrumentData>` with `RadInstrumentInformation[@id="Raysid"]` -> Raysid
//! - `<RadInstrumentData>` otherwise -> N42 (with `LuRaCs` extensions)

mod helpers;
mod n42;
#[cfg(test)]
mod tests;
mod vendor;

use std::path::{Path, PathBuf};

use roxmltree::{Document, Node};
use thiserror::Error;

use luracs_domain::{GenericInstrument, Roi, Spectrum, SpectrumData, UniqueInstrument};
use luracs_numerics::PolyfitError;

use helpers::{descendant, sanitize_xml_namespaces};

pub(super) const N42: &str = "http://physics.nist.gov/N42/2011/N42";
pub(super) const LRC: &str = "https://example.com/n42/extensions";
pub(super) const DHS: &str = "http://www.dhs.gov/n42";

/// Error returned when reading or parsing an N42, Raysid, or `RadiaCode` XML file.
#[derive(Debug, Error)]
pub enum XmlParseError {
    /// Filesystem I/O failure while reading the XML file.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// Malformed XML syntax error from `roxmltree`.
    #[error("XML parse error: {0}")]
    Xml(#[from] roxmltree::Error),
    /// Root XML element did not match any supported spectrum format.
    #[error("unknown XML root format: {0}")]
    UnknownFormat(String),
    /// Polynomial fit failure while deriving calibration coefficients from energy boundaries.
    #[error("polyfit failed: {0}")]
    Polyfit(#[from] PolyfitError),
}

/// Convenience result alias for XML spectrum parsing operations.
pub type XmlParserResult<T> = std::result::Result<T, XmlParseError>;

/// Unified intermediate representation extracted from a parsed spectrum file.
#[derive(Debug, Clone)]
pub struct ParsedData {
    /// Logical spectrum name (typically derived from the file stem).
    pub name: String,
    /// Detector model name, if present.
    pub instrument_model: Option<String>,
    /// Detector serial number or identifier, if present.
    pub instrument_id: Option<String>,
    /// N42 instrument class code, if present.
    pub instrument_class_code: Option<String>,
    /// Energy calibration polynomial coefficients (highest-degree first).
    pub calibration: Option<Vec<f64>>,
    /// Free-text remark or description from the file.
    pub remark: Option<String>,
    /// Foreground measurement spectrum data, if present.
    pub foreground: Option<SpectrumData>,
    /// Background measurement spectrum data, if present.
    pub background: Option<SpectrumData>,
    /// Parsed [`Roi`] definitions from extension sections.
    pub peaks: Vec<Roi>,
    /// Optional per-peak fit summary values aligned with [`Self::peaks`].
    pub peak_data: Vec<Option<PeakExtras>>,
    /// Embedded instrument definition from extension sections, if present.
    pub instrument: Option<InstrumentData>,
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

/// Owned instrument definition parsed from an XML extension section.
#[derive(Debug, Clone)]
pub enum InstrumentData {
    /// Reusable detector model template.
    Generic(GenericInstrument),
    /// Serial-numbered detector instance with calibration metadata.
    Unique(UniqueInstrument),
}

/// Optional fitted peak parameters extracted alongside an [`Roi`].
#[derive(Debug, Clone, Default)]
pub struct PeakExtras {
    /// Peak centroid energy in keV.
    pub centroid: Option<f64>,
    /// 1-sigma uncertainty on [`Self::centroid`] in keV.
    pub centroid_err: Option<f64>,
    /// Gaussian peak width (`sigma`) in keV.
    pub sigma: Option<f64>,
    /// 1-sigma uncertainty on [`Self::sigma`] in keV.
    pub sigma_err: Option<f64>,
    /// Peak amplitude in counts (or CPS).
    pub amplitude: Option<f64>,
    /// 1-sigma uncertainty on [`Self::amplitude`].
    pub amplitude_err: Option<f64>,
    /// Integrated net peak area in counts.
    pub peak_area: Option<f64>,
}

/// Header-level metadata extracted from an XML spectrum file.
pub struct XmlHeader {
    /// Logical spectrum name.
    pub name: String,
    /// Detector model name, if present.
    pub instrument_model: Option<String>,
    /// Detector serial number or identifier, if present.
    pub instrument_id: Option<String>,
    /// N42 instrument class code, if present.
    pub instrument_class_code: Option<String>,
    /// Energy calibration polynomial coefficients (highest-degree first).
    pub calibration: Option<Vec<f64>>,
    /// Free-text remark, if present.
    pub remark: Option<String>,
}

/// Parser for N42-2011 (including `LuRaCs` extensions), Raysid, and `RadiaCode` XML files.
pub struct XmlParser {
    /// Source file path opened by [`Self::open`].
    pub path: PathBuf,
    /// File stem used as the default spectrum name.
    pub file_name: String,
    /// Whether channel data parsing was skipped to load metadata only.
    pub meta_only: bool,
    data: ParsedData,
}

impl XmlParser {
    /// Opens and parses an N42, Raysid, or `RadiaCode` XML file at `path`.
    ///
    /// When `meta_only` is `true`, N42 `<ChannelData>` arrays are skipped so
    /// directory indexing can inspect headers, ROIs, and instruments quickly.
    ///
    /// # Errors
    ///
    /// Returns [`XmlParseError::Io`] if `path` cannot be read,
    /// [`XmlParseError::Xml`] if the XML is malformed,
    /// [`XmlParseError::UnknownFormat`] if the root element is unrecognized, or
    /// [`XmlParseError::Polyfit`] if Raysid energy-boundary fitting fails.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use luracs_io::XmlParser;
    ///
    /// let parser = XmlParser::open("measurement.n42", false)?;
    /// if let Some(spectrum) = parser.get_spectrum() {
    ///     println!("Loaded {} channels", spectrum.channels);
    /// }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn open(path: impl AsRef<Path>, meta_only: bool) -> XmlParserResult<Self> {
        let path = path.as_ref().to_path_buf();
        let file_name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown")
            .to_string();
        let raw_content = std::fs::read_to_string(&path)?;
        let content = sanitize_xml_namespaces(&raw_content);
        let doc = Document::parse(&content)?;
        let root = doc.root_element();
        let data = Self::dispatch(root, &file_name, meta_only)?;
        tracing::debug!(
            path = %path.display(),
            meta_only,
            has_fg = data.foreground.is_some(),
            has_bg = data.background.is_some(),
            peaks = data.peaks.len(),
            "Parsed XML/N42 file"
        );
        Ok(Self {
            path,
            file_name,
            meta_only,
            data,
        })
    }

    /// Assembles a full [`Spectrum`] from the parsed foreground, background, calibration, instrument, and ROIs.
    ///
    /// Returns `None` if no foreground spectrum was present (for example, in
    /// instrument-only or ROI-only library files).
    pub fn get_spectrum(&self) -> Option<Spectrum> {
        let fg = self.get_foreground_spectrum()?;
        let header = self.get_header();

        let mut spec = Spectrum::new(fg.channels, header.name.clone());
        spec.instrument_id = header.instrument_id.clone();
        spec.instrument_model = header.instrument_model.clone();
        spec.remark = header.remark.clone().unwrap_or_default();

        spec.set_foreground(fg, None);
        if let Some(bg) = self.get_background_spectrum() {
            spec.set_background(bg, None);
        }
        if let Some(InstrumentData::Unique(u)) = &self.data.instrument {
            spec.set_instrument((*u).clone());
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

    /// Returns a cloned copy of the parsed foreground [`SpectrumData`], if present.
    pub fn get_foreground_spectrum(&self) -> Option<SpectrumData> {
        self.data.foreground.clone()
    }

    /// Returns a cloned copy of the parsed background [`SpectrumData`], if present.
    pub fn get_background_spectrum(&self) -> Option<SpectrumData> {
        self.data.background.clone()
    }

    /// Returns a slice of parsed [`Roi`] entries.
    pub fn get_rois(&self) -> &[Roi] {
        &self.data.peaks
    }

    /// Returns per-ROI fitted peak extras aligned with [`Self::get_rois`].
    pub fn get_roi_data(&self) -> &[Option<PeakExtras>] {
        &self.data.peak_data
    }

    /// Returns a borrowed reference to the parsed [`InstrumentData`], if present.
    pub const fn get_instrument(&self) -> Option<&InstrumentData> {
        self.data.instrument.as_ref()
    }

    /// Returns a cloned [`XmlHeader`] containing top-level spectrum and instrument metadata.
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

    fn dispatch(root: Node<'_, '_>, name: &str, meta_only: bool) -> XmlParserResult<ParsedData> {
        match root.tag_name().name().to_lowercase().as_str() {
            "radinstrumentdata" => {
                let n42_ns = root.tag_name().namespace();
                let is_raysid = descendant(root, n42_ns, "RadInstrumentInformation")
                    .and_then(|n| n.attribute("id"))
                    .is_some_and(|id| id == "Raysid");
                if is_raysid {
                    Self::parse_raysid(root, name)
                } else {
                    Self::parse_n42(root, name, meta_only)
                }
            }
            "resultdatafile" => Self::parse_radiacode(root, name),
            other => Err(XmlParseError::UnknownFormat(other.to_string())),
        }
    }
}

impl XmlParser {
    /// Consumes the parser and returns the underlying [`ParsedData`].
    pub fn into_data(self) -> ParsedData {
        self.data
    }

    /// Returns a cloned copy of the parsed [`InstrumentData`], if present.
    pub fn get_instrument_owned(&self) -> Option<InstrumentData> {
        self.data.instrument.clone()
    }
}
