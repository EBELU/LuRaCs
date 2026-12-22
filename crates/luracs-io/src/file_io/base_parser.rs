//! Common trait and instrument union for spectrum-file parsers.
//!
//! Concrete format parsers implement [`SpectrumParser`]; only
//! [`SpectrumParser::get_spectrum`] is required, while ROI and instrument
//! extraction default to empty.

use std::sync::Arc;

use luracs_domain::{GenericInstrument, Roi, Spectrum, UniqueInstrument};

/// Instrument metadata optionally extracted by a [`SpectrumParser`].
///
/// [`Spectrum::instrument`] stores `Option<Arc<UniqueInstrument>>`, so callers
/// upgrading a [`Self::Generic`] payload must call
/// [`UniqueInstrument::from_template`].
#[derive(Debug, Clone)]
pub enum ParsedInstrument {
    /// Generic detector model template without unit-specific serial/calibration.
    Generic(Arc<GenericInstrument>),
    /// Unit-specific calibrated detector instance.
    Unique(Arc<UniqueInstrument>),
}

/// Common interface implemented by all spectrum-file parsers.
pub trait SpectrumParser {
    /// Format-specific error type returned by fallible extraction methods.
    type Error;

    /// Returns parsed instrument metadata, or `None` if the format carries none.
    fn get_instrument(&self) -> Option<ParsedInstrument> {
        None
    }

    /// Extracts regions of interest (ROIs) embedded in the file.
    ///
    /// Defaults to an empty `Vec` for formats without ROI metadata.
    ///
    /// # Errors
    ///
    /// Returns [`Self::Error`] if ROI metadata is malformed or cannot be read.
    fn get_rois(&self) -> Result<Vec<Roi>, Self::Error> {
        Ok(Vec::new())
    }

    /// Parses and returns a populated [`Spectrum`].
    ///
    /// # Errors
    ///
    /// Returns [`Self::Error`] if the underlying file is unreadable, truncated,
    /// or fails format validation.
    fn get_spectrum(&self) -> Result<Spectrum, Self::Error>;
}

#[cfg(test)]
mod tests {
    use super::*;

    struct DummyParser;

    impl SpectrumParser for DummyParser {
        type Error = ();

        fn get_spectrum(&self) -> Result<Spectrum, ()> {
            Ok(Spectrum::new(4, "dummy"))
        }
    }

    #[test]
    fn spectrum_parser_defaults() {
        let parser = DummyParser;
        assert_eq!(parser.get_spectrum().unwrap().channels, 4);
        assert!(parser.get_rois().unwrap().is_empty());
        assert!(parser.get_instrument().is_none());
    }
}
