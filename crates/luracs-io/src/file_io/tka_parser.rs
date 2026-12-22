//! Canberra `.TKA` ASCII spectrum parser.
//!
//! Framing: line 1 is live time in seconds, line 2 is real time in seconds,
//! and every subsequent line is one non-negative integer channel count.

use std::path::Path;

use ndarray::Array1;
use thiserror::Error;

use super::u64_to_f64;
use crate::file_io::{ParsedData, SpectrumParser};
use luracs_domain::{Spectrum, SpectrumData};

/// Errors returned while reading or parsing a Canberra `.TKA` file.
#[derive(Debug, Error)]
pub enum TkaParseError {
    /// Numeric value on a header or channel line failed to parse.
    #[error("invalid number on line {line} of {file}: {value:?}")]
    InvalidNumber {
        /// Source file name for diagnostics.
        file: String,
        /// 1-based line number where parsing failed.
        line: usize,
        /// Raw line text that failed to parse.
        value: String,
    },

    /// Filesystem I/O error while reading the `.TKA` file.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// Required header line (live time or real time) is missing.
    #[error("missing {what} in {file}")]
    MissingLine {
        /// Source file name for diagnostics.
        file: String,
        /// Description of the missing header field.
        what: &'static str,
    },
}

/// Parser for Canberra `.TKA` ASCII spectrum files.
#[derive(Debug)]
pub struct TkaParser {
    spectrum: Spectrum,
}

impl TkaParser {
    /// Consumes the parser and returns the parsed payload as [`ParsedData`].
    #[must_use]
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

    /// Reads and parses a Canberra `.TKA` file from disk.
    ///
    /// # Errors
    ///
    /// Returns [`TkaParseError::Io`] if the file cannot be read, or a parse
    /// error if the header or any channel count line is missing or non-numeric.
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self, TkaParseError> {
        let path = path.as_ref();
        let name = path
            .file_name()
            .and_then(|stem| stem.to_str())
            .unwrap_or("unknown")
            .to_owned();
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
    /// # Examples
    ///
    /// ```
    /// use luracs_io::{SpectrumParser, TkaParser};
    ///
    /// let tka = "10\n12\n5\n15\n25\n";
    /// let parser = TkaParser::parse(tka, "sample.tka".into())?;
    /// let spectrum = parser.get_spectrum()?;
    /// assert_eq!(spectrum.channels, 3);
    /// assert_eq!(spectrum.foreground.as_ref().unwrap().total_counts, 45);
    /// # Ok::<(), luracs_io::TkaParseError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`TkaParseError::MissingLine`] if fewer than two header lines are
    /// present, or [`TkaParseError::InvalidNumber`] if live time, real time, or
    /// any channel count fails to parse.
    pub fn parse(content: &str, name: String) -> Result<Self, TkaParseError> {
        // INVARIANT: Canberra `.TKA` framing is strictly positional:
        // line 1 = live time (s), line 2 = real time (s), lines 3.. = channel counts.
        let mut lines = content.lines();

        let live_raw = lines.next().ok_or_else(|| TkaParseError::MissingLine {
            file: name.clone(),
            what: "live time (line 1)",
        })?;
        let live_time: f64 =
            live_raw
                .trim()
                .parse()
                .map_err(|_parse_err| TkaParseError::InvalidNumber {
                    file: name.clone(),
                    line: 1,
                    value: live_raw.to_owned(),
                })?;

        let real_raw = lines.next().ok_or_else(|| TkaParseError::MissingLine {
            file: name.clone(),
            what: "real time (line 2)",
        })?;
        let real_time: f64 =
            real_raw
                .trim()
                .parse()
                .map_err(|_parse_err| TkaParseError::InvalidNumber {
                    file: name.clone(),
                    line: 2,
                    value: real_raw.to_owned(),
                })?;

        let mut data: Vec<u64> = Vec::new();
        for (idx, line) in lines.enumerate() {
            let count: u64 =
                line.trim()
                    .parse()
                    .map_err(|_parse_err| TkaParseError::InvalidNumber {
                        file: name.clone(),
                        line: idx.saturating_add(3),
                        value: line.to_owned(),
                    })?;
            data.push(count);
        }

        let channels = data.len();
        let total_counts: u64 = data.iter().sum();
        let y_axis: Array1<f64> =
            Array1::from_vec(data.iter().map(|&count| u64_to_f64(count)).collect());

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

    mod prop_tests {
        use std::fmt::Write as _;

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
                for &count in &counts {
                    writeln!(text, "{count}").expect("write count line");
                }
                let parsed = TkaParser::parse(&text, "prop.tka".into()).unwrap();
                let spec = parsed.get_spectrum().unwrap();
                let fg = spec.foreground.unwrap();
                prop_assert_eq!(spec.channels, counts.len());
                prop_assert_eq!(fg.total_counts, counts.iter().sum::<u64>());
                prop_assert!((fg.live_time - f64::from(live_s)).abs() < 1.0e-9_f64);
                prop_assert!((fg.real_time.unwrap() - f64::from(real_s)).abs() < 1.0e-9_f64);
                for (idx, &count) in counts.iter().enumerate() {
                    let actual = fg.y_axis.get(idx).copied().expect("channel exists");
                    prop_assert!((actual - u64_to_f64(count)).abs() < 1.0e-9_f64);
                }
            }

            #[test]
            fn prop_tka_parse_never_panics(content in ".*") {
                drop(TkaParser::parse(&content, "fuzz.tka".into()));
            }
        }
    }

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
        assert!((fg.live_time - 10.0_f64).abs() < 1.0e-12_f64);
        assert_eq!(fg.real_time, Some(12.0_f64));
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
}
