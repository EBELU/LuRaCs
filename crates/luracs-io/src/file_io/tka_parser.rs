//! Canberra `.TKA` text-format parser.
//!
//! Layout: line 1 is live time in seconds, line 2 is real time in seconds, and
//! each subsequent line holds a single integer channel count.

use std::path::Path;

use ndarray::Array1;
use thiserror::Error;

use crate::file_io::{ParsedData, SpectrumParser};
use luracs_domain::{Spectrum, SpectrumData};

/// Error returned when reading or parsing a Canberra `.TKA` file.
#[derive(Debug, Error)]
pub enum TkaParseError {
    /// Filesystem I/O failure while reading the `.TKA` file.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// Required header line (live time or real time) was missing.
    #[error("missing {what} in {file}")]
    MissingLine {
        /// Source file or logical spectrum name.
        file: String,
        /// Description of the missing header line.
        what: &'static str,
    },

    /// Header or channel-count line could not be parsed as a number.
    #[error("invalid number on line {line} of {file}: {value:?}")]
    InvalidNumber {
        /// Source file or logical spectrum name.
        file: String,
        /// 1-based line number where the parse failure occurred.
        line: usize,
        /// Raw line text that failed to parse.
        value: String,
    },
}

/// Parser for Canberra `.TKA` ASCII gamma-ray spectrum files.
pub struct TkaParser {
    spectrum: Spectrum,
}

impl TkaParser {
    /// Reads and parses a Canberra `.TKA` file from `path`.
    ///
    /// # Errors
    ///
    /// Returns [`TkaParseError::Io`] if `path` cannot be read,
    /// [`TkaParseError::MissingLine`] if the live/real time header lines are
    /// absent, or [`TkaParseError::InvalidNumber`] if any line fails numeric parsing.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use luracs_io::{SpectrumParser, TkaParser};
    ///
    /// let parser = TkaParser::open("sample.tka")?;
    /// let spectrum = parser.get_spectrum()?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn open(path: impl AsRef<Path>) -> Result<Self, TkaParseError> {
        let path = path.as_ref();
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown")
            .to_string();
        let bytes = std::fs::read(path)?;
        let content = String::from_utf8_lossy(&bytes);
        let parsed = Self::parse(&content, name)?;
        tracing::debug!(
            path = %path.display(),
            channels = parsed.spectrum.channels,
            "Parsed TKA spectrum"
        );
        Ok(parsed)
    }

    /// Parses a Canberra `.TKA` document from an in-memory string.
    ///
    /// # Errors
    ///
    /// Returns [`TkaParseError::MissingLine`] if fewer than two lines are
    /// present, or [`TkaParseError::InvalidNumber`] if live time, real time, or
    /// any channel count fails to parse.
    ///
    /// # Examples
    ///
    /// ```
    /// use luracs_io::{SpectrumParser, TkaParser};
    ///
    /// let parser = TkaParser::parse("10\n12\n5\n15\n25\n", "sample.tka".into())?;
    /// let spectrum = parser.get_spectrum()?;
    /// assert_eq!(spectrum.channels, 3);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn parse(content: &str, name: String) -> Result<Self, TkaParseError> {
        let mut lines = content.lines();

        // NOTE: Canberra TKA reserves lines 1–2 for live/real time in seconds;
        // channel 0 begins on line 3.
        let live_raw = lines.next().ok_or_else(|| TkaParseError::MissingLine {
            file: name.clone(),
            what: "live time (line 1)",
        })?;
        let live_time: f64 = live_raw
            .trim()
            .parse()
            .map_err(|_| TkaParseError::InvalidNumber {
                file: name.clone(),
                line: 1,
                value: live_raw.to_string(),
            })?;

        let real_raw = lines.next().ok_or_else(|| TkaParseError::MissingLine {
            file: name.clone(),
            what: "real time (line 2)",
        })?;
        let real_time: f64 = real_raw
            .trim()
            .parse()
            .map_err(|_| TkaParseError::InvalidNumber {
                file: name.clone(),
                line: 2,
                value: real_raw.to_string(),
            })?;

        let mut data: Vec<u64> = Vec::new();
        for (idx, line) in lines.enumerate() {
            let v: u64 = line
                .trim()
                .parse()
                .map_err(|_| TkaParseError::InvalidNumber {
                    file: name.clone(),
                    line: idx + 3,
                    value: line.to_string(),
                })?;
            data.push(v);
        }

        let channels = data.len();
        let total_counts: u64 = data.iter().sum();
        let y_axis: Array1<f64> = Array1::from_vec(data.iter().map(|&v| v as f64).collect());

        let foreground = SpectrumData {
            y_axis,
            channels,
            total_counts,
            live_time,
            real_time: Some(real_time),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: Some(name.clone()),
            instrument: None,
        };

        let mut spectrum = Spectrum::new(channels, name);
        spectrum.set_foreground(foreground, None);

        Ok(Self { spectrum })
    }

    /// Consumes the parser and converts the parsed spectrum into [`ParsedData`].
    pub fn into_data(self) -> ParsedData {
        let spec = self.spectrum;
        ParsedData {
            name: spec.name.clone(),
            foreground: spec.foreground.clone(),
            background: spec.background.clone(),
            calibration: spec.calibration_coefficients.clone(),
            peaks: spec.rois.values().cloned().collect(),
            instrument: None,
            remark: Some(spec.remark.clone()),
            instrument_model: spec.instrument_model.clone(),
            instrument_id: spec.instrument_id,
            peak_data: Vec::new(),
            instrument_class_code: None,
        }
    }
}

impl SpectrumParser for TkaParser {
    type Error = TkaParseError;

    fn get_spectrum(&self) -> Result<Spectrum, Self::Error> {
        Ok(self.spectrum.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tka_open_parses_live_real_time_and_channel_counts() {
        let dir = std::env::temp_dir().join(format!("luracs_test_tka_open_{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sample.tka");
        std::fs::write(&path, "10\n12\n5\n15\n25\n").unwrap();

        let parser = TkaParser::open(&path).unwrap();
        let spec = parser.get_spectrum().unwrap();
        let fg = spec.foreground.as_ref().unwrap();

        assert_eq!(spec.channels, 3);
        assert_eq!(fg.total_counts, 45);
        assert!((fg.live_time - 10.0).abs() < 1e-12);
        assert_eq!(fg.real_time, Some(12.0));
        assert_eq!(parser.into_data().name, "sample.tka");

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn tka_parse_accepts_zero_channel_body() {
        let parser = TkaParser::parse("5\n6\n", "empty_body.tka".into()).unwrap();
        let spec = parser.get_spectrum().unwrap();

        assert_eq!(spec.channels, 0);
        assert_eq!(spec.foreground.as_ref().unwrap().total_counts, 0);
    }

    #[test]
    fn tka_parse_rejects_missing_lines_and_invalid_numbers() {
        assert!(matches!(
            TkaParser::parse("", "empty.tka".into()),
            Err(TkaParseError::MissingLine { .. })
        ));
        assert!(matches!(
            TkaParser::parse("10\n", "no_real.tka".into()),
            Err(TkaParseError::MissingLine { .. })
        ));
        for (case, input, expected_line) in [
            ("bad_live_time", "abc\n10\n", 1),
            ("bad_real_time", "10\nxyz\n", 2),
            ("bad_channel_count", "10\n12\nfoo\n", 3),
        ] {
            let err = TkaParser::parse(input, format!("{case}.tka"))
                .err()
                .unwrap();
            assert!(
                matches!(err, TkaParseError::InvalidNumber { line, .. } if line == expected_line),
                "case {case}: unexpected error {err:?}"
            );
        }
    }

    mod prop_tests {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn prop_tka_round_trip(
                counts in prop::collection::vec(0_u64..1_000_000_u64, 0..128),
                live_s in 0_u32..100_000_u32,
                real_s in 0_u32..100_000_u32,
            ) {
                let mut text = format!("{live_s}\n{real_s}\n");
                for &c in &counts {
                    text.push_str(&format!("{c}\n"));
                }
                let parsed = TkaParser::parse(&text, "prop.tka".into()).unwrap();
                let spec = parsed.get_spectrum().unwrap();
                let fg = spec.foreground.unwrap();
                prop_assert_eq!(spec.channels, counts.len());
                prop_assert_eq!(fg.total_counts, counts.iter().sum::<u64>());
                prop_assert!((fg.live_time - f64::from(live_s)).abs() < 1e-9);
                prop_assert!((fg.real_time.unwrap() - f64::from(real_s)).abs() < 1e-9);
                for (i, &c) in counts.iter().enumerate() {
                    prop_assert_eq!(fg.y_axis[i] as u64, c);
                }
            }

            #[test]
            fn prop_tka_parse_never_panics(content in ".*") {
                drop(TkaParser::parse(&content, "fuzz.tka".into()));
            }
        }
    }
}
