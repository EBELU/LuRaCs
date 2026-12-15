//! N42 / Raysid / RadiaCode XML parsers.
//!
//! Detects the format from the root element:
//!   * `<ResultDataFile>` → RadiaCode
//!   * `<RadInstrumentData>` with `RadInstrumentInformation[@id="Raysid"]` → Raysid
//!   * `<RadInstrumentData>` otherwise → N42 (with LuRaCs extensions)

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

pub(super) const DHS: &str = "http://www.dhs.gov/n42";
pub(super) const LRC: &str = "https://example.com/n42/extensions";

pub(super) const N42: &str = "http://physics.nist.gov/N42/2011/N42";

#[derive(Debug, Clone)]
pub enum InstrumentData {
    Generic(GenericInstrument),
    Unique(UniqueInstrument),
}

// ---------------------------------------------------------------------------
// Parsed data types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ParsedData {
    pub name: String,
    pub instrument_model: Option<String>,
    pub instrument_id: Option<String>,
    pub instrument_class_code: Option<String>,
    pub calibration: Option<Vec<f64>>,
    pub remark: Option<String>,
    pub foreground: Option<SpectrumData>,
    pub background: Option<SpectrumData>,
    pub peaks: Vec<Roi>,
    pub peak_data: Vec<Option<PeakExtras>>,
    pub instrument: Option<InstrumentData>,
}

#[derive(Debug, Clone, Default)]
pub struct PeakExtras {
    pub centroid: Option<f64>,
    pub centroid_err: Option<f64>,
    pub sigma: Option<f64>,
    pub sigma_err: Option<f64>,
    pub amplitude: Option<f64>,
    pub amplitude_err: Option<f64>,
    pub peak_area: Option<f64>,
}

// ---------------------------------------------------------------------------
// Header
// ---------------------------------------------------------------------------

pub struct XmlHeader {
    pub name: String,
    pub instrument_model: Option<String>,
    pub instrument_id: Option<String>,
    pub instrument_class_code: Option<String>,
    pub calibration: Option<Vec<f64>>,
    pub remark: Option<String>,
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug, Error)]
pub enum XmlParseError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("XML parse error: {0}")]
    Xml(#[from] roxmltree::Error),
    #[error("unknown XML root format: {0}")]
    UnknownFormat(String),
    #[error("polyfit failed: {0}")]
    Polyfit(#[from] PolyfitError),
}

// ---------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------

pub struct XmlParser {
    pub path: PathBuf,
    pub file_name: String,
    pub meta_only: bool,
    data: ParsedData,
}

pub type XmlParserResult<T> = std::result::Result<T, XmlParseError>;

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

impl XmlParser {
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

    pub fn get_background_spectrum(&self) -> Option<SpectrumData> {
        self.data.background.clone()
    }

    pub fn get_foreground_spectrum(&self) -> Option<SpectrumData> {
        self.data.foreground.clone()
    }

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

    pub const fn get_instrument(&self) -> Option<&InstrumentData> {
        self.data.instrument.as_ref()
    }

    pub fn get_roi_data(&self) -> &[Option<PeakExtras>] {
        &self.data.peak_data
    }

    pub fn get_rois(&self) -> &[Roi] {
        &self.data.peaks
    }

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
}

impl XmlParser {
    pub fn get_instrument_owned(&self) -> Option<InstrumentData> {
        self.data.instrument.clone()
    }

    pub fn into_data(self) -> ParsedData {
        self.data
    }
}
