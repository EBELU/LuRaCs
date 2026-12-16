//! Common [`SpectrumParser`] trait implemented by spectrum-file parsers.
//!
//! Only [`SpectrumParser::get_spectrum`] is required; [`SpectrumParser::get_rois`]
//! and [`SpectrumParser::get_instrument`] default to empty results.

use std::sync::Arc;

use luracs_domain::{GenericInstrument, Roi, Spectrum, UniqueInstrument};

/// Instrument metadata optionally attached to a parsed spectrum.
///
/// [`Spectrum::instrument`] stores `Option<Arc<UniqueInstrument>>`, so callers
/// must upgrade a [`ParsedInstrument::Generic`] value with
/// [`UniqueInstrument::from_template`] before attaching it to a spectrum.
#[derive(Debug, Clone)]
pub enum ParsedInstrument {
    /// Generic detector model template.
    Generic(Arc<GenericInstrument>),
    /// Serial-numbered detector instance.
    Unique(Arc<UniqueInstrument>),
}

/// Common interface for parsers that extract a [`Spectrum`] from a file or buffer.
pub trait SpectrumParser {
    /// Format-specific error type returned by this parser.
    type Error;

    /// Returns a populated [`Spectrum`] parsed from the underlying source.
    ///
    /// # Errors
    ///
    /// Returns [`Self::Error`] if the underlying source cannot be read or
    /// contains malformed spectrum data.
    fn get_spectrum(&self) -> Result<Spectrum, Self::Error>;

    /// Returns any [`Roi`] entries extracted from the source, defaulting to an empty vector.
    ///
    /// # Errors
    ///
    /// Returns [`Self::Error`] if ROI metadata in the source cannot be parsed.
    fn get_rois(&self) -> Result<Vec<Roi>, Self::Error> {
        Ok(Vec::new())
    }

    /// Returns optional instrument metadata extracted from the source.
    fn get_instrument(&self) -> Option<ParsedInstrument> {
        None
    }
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
    fn test_spectrum_parser_defaults() {
        let p = DummyParser;
        assert_eq!(p.get_spectrum().unwrap().channels, 4);
        assert!(p.get_rois().unwrap().is_empty());
        assert!(p.get_instrument().is_none());
    }
}
