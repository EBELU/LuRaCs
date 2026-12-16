//! Ortec `.Spe` text-format parser.
//!
//! Handles `$DATE_MEA`, `$MEAS_TIM`, `$DATA`, `$ENER_FIT`, and `$ROI` sections
//! while skipping unknown sections line by line.
//!
//! Format notes:
//! - `$ROI` bounds are channel-index `(u32, u32)` pairs (not keV), exposed via
//!   [`SpeParser::roi_bounds`].
//! - If `$ENER_FIT` is absent, [`SpeParser`] produces an uncalibrated
//!   [`Spectrum`] on the raw channel axis.
//! - Truncated `$DATA` sections (fewer values than `end - start + 1`) are
//!   accepted with the actual count of parsed values used as `channels`.

use std::path::Path;

use jiff::ZonedDateTime;
use jiff::tz::TimeZone;
use ndarray::Array1;
use thiserror::Error;

use crate::file_io::{ParsedData, SpectrumParser};
use luracs_domain::{Spectrum, SpectrumData};

/// Error returned when reading or parsing an Ortec `.Spe` file.
#[derive(Debug, Error)]
pub enum SpeParseError {
    /// Filesystem I/O failure while reading the `.Spe` file.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// Required data line after a section header was missing.
    #[error("missing line after {section} in {file}")]
    MissingLine {
        /// Section header tag (e.g. `"$DATA"`).
        section: &'static str,
        /// Source file or logical spectrum name.
        file: String,
    },

    /// Section header or body contained malformed values.
    #[error("invalid {section} header in {file}: {reason}")]
    InvalidHeader {
        /// Section header tag (e.g. `"$ENER_FIT"`).
        section: &'static str,
        /// Source file or logical spectrum name.
        file: String,
        /// Description of the parse failure.
        reason: String,
    },

    /// `$DATE_MEA` timestamp did not match `MM/DD/YYYY HH:MM:SS`.
    #[error("invalid date {value:?} in {file} (expected MM/DD/YYYY HH:MM:SS)")]
    InvalidDate {
        /// Source file or logical spectrum name.
        file: String,
        /// Raw timestamp string that failed to parse.
        value: String,
    },
}

/// Parser for Ortec `.Spe` ASCII gamma-ray spectrum files.
pub struct SpeParser {
    spectrum: Spectrum,
    roi_bounds: Vec<(u32, u32)>,
}

impl SpeParser {
    /// Reads and parses an Ortec `.Spe` file from `path`.
    ///
    /// Non-UTF-8 bytes in legacy headers are decoded lossily.
    ///
    /// # Errors
    ///
    /// Returns [`SpeParseError::Io`] if `path` cannot be read, or a format error
    /// variant if any recognized section is truncated or malformed.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use luracs_io::{SpeParser, SpectrumParser};
    ///
    /// let parser = SpeParser::open("sample.spe")?;
    /// let spectrum = parser.get_spectrum()?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn open(path: impl AsRef<Path>) -> Result<Self, SpeParseError> {
        let path = path.as_ref();
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown")
            .to_string();

        // NOTE: Decode lossily to tolerate non-UTF-8 bytes in legacy Ortec headers.
        let bytes = std::fs::read(path)?;
        let content = String::from_utf8_lossy(&bytes);
        let parsed = Self::parse(&content, name)?;
        tracing::debug!(
            path = %path.display(),
            channels = parsed.spectrum.channels,
            rois = parsed.roi_bounds.len(),
            "Parsed SPE spectrum"
        );
        Ok(parsed)
    }

    /// Parses an Ortec `.Spe` document from an in-memory string.
    ///
    /// # Errors
    ///
    /// Returns [`SpeParseError::MissingLine`], [`SpeParseError::InvalidHeader`],
    /// or [`SpeParseError::InvalidDate`] if a recognized section is incomplete
    /// or contains unparseable values.
    ///
    /// # Examples
    ///
    /// ```
    /// use luracs_io::{SpeParser, SpectrumParser};
    ///
    /// let spe = "$MEAS_TIM:\n10 12\n$DATA:\n0 2\n5\n15\n25\n";
    /// let parser = SpeParser::parse(spe, "sample.spe".into())?;
    /// let spectrum = parser.get_spectrum()?;
    /// assert_eq!(spectrum.channels, 3);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn parse(content: &str, name: String) -> Result<Self, SpeParseError> {
        let lines: Vec<&str> = content.lines().collect();

        let mut meas_date: Option<ZonedDateTime> = None;
        let mut live_time: Option<f64> = None;
        let mut real_time: Option<f64> = None;
        let mut calib: Option<Vec<f64>> = None;
        let mut data: Vec<u64> = Vec::new();
        let mut roi_bounds: Vec<(u32, u32)> = Vec::new();

        let mut i = 0usize;
        while i < lines.len() {
            let line = lines[i].trim();

            if line.starts_with("$DATE_MEA") {
                let raw = lines
                    .get(i + 1)
                    .copied()
                    .ok_or_else(|| SpeParseError::MissingLine {
                        section: "$DATE_MEA",
                        file: name.clone(),
                    })?;
                meas_date = Some(parse_spe_date(raw.trim(), &name)?);
                i += 2;
            } else if line.starts_with("$MEAS_TIM") {
                (live_time, real_time) = parse_spe_meas_time(&lines, i, &name)?;
                i += 2;
            } else if line.starts_with("$DATA") {
                data = parse_spe_data_section(&lines, &mut i, &name)?;
            } else if line.starts_with("$ENER_FIT") {
                calib = Some(parse_spe_ener_fit(&lines, i, &name)?);
                i += 2;
            } else if line.starts_with("$ROI") {
                roi_bounds = parse_spe_roi_section(&lines, &mut i, &name)?;
            } else {
                i += 1;
            }
        }

        let spectrum = build_spe_spectrum(name, data, live_time, real_time, meas_date, calib);

        Ok(Self {
            spectrum,
            roi_bounds,
        })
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

    /// Returns raw channel-index bounds from `$ROI`, or an empty slice if absent.
    pub fn roi_bounds(&self) -> &[(u32, u32)] {
        &self.roi_bounds
    }
}

impl SpectrumParser for SpeParser {
    type Error = SpeParseError;

    fn get_spectrum(&self) -> Result<Spectrum, Self::Error> {
        Ok(self.spectrum.clone())
    }

    // Spe ROIs are bare channel bounds, not full `Roi` objects — expose
    // them via `roi_bounds()` and keep the trait default (empty) here.
}

/// `$DATE_MEA` is a zone-less wall-clock time; interpret it in the system time zone.
fn parse_spe_date(s: &str, file: &str) -> Result<ZonedDateTime, SpeParseError> {
    let invalid = || SpeParseError::InvalidDate {
        file: file.to_string(),
        value: s.to_string(),
    };
    let civil = jiff::fmt::strtime::parse("%m/%d/%Y %H:%M:%S", s.trim())
        .and_then(|b| b.to_datetime())
        .map_err(|_| invalid())?;
    TimeZone::system()
        .to_ambiguous_zoned_datetime(civil)
        .compatible()
        .map_err(|_| invalid())
}

fn parse_spe_meas_time(
    lines: &[&str],
    i: usize,
    name: &str,
) -> Result<(Option<f64>, Option<f64>), SpeParseError> {
    let raw = lines
        .get(i + 1)
        .copied()
        .ok_or_else(|| SpeParseError::MissingLine {
            section: "$MEAS_TIM",
            file: name.to_string(),
        })?;
    let parts: Vec<&str> = raw.split_whitespace().collect();
    if parts.len() == 2
        && let (Ok(l), Ok(r)) = (parts[0].parse::<f64>(), parts[1].parse::<f64>())
    {
        return Ok((Some(l), Some(r)));
    }
    Ok((None, None))
}

fn parse_spe_data_section(
    lines: &[&str],
    i: &mut usize,
    name: &str,
) -> Result<Vec<u64>, SpeParseError> {
    let range = lines
        .get(*i + 1)
        .copied()
        .ok_or_else(|| SpeParseError::MissingLine {
            section: "$DATA",
            file: name.to_string(),
        })?;
    let parts: Vec<&str> = range.split_whitespace().collect();
    if parts.len() != 2 {
        return Err(SpeParseError::InvalidHeader {
            section: "$DATA",
            file: name.to_string(),
            reason: format!("expected 2 integers, got {:?}", range),
        });
    }
    let start: i64 = parts[0].parse().map_err(|_| SpeParseError::InvalidHeader {
        section: "$DATA",
        file: name.to_string(),
        reason: format!("bad start: {:?}", parts[0]),
    })?;
    let end: i64 = parts[1].parse().map_err(|_| SpeParseError::InvalidHeader {
        section: "$DATA",
        file: name.to_string(),
        reason: format!("bad end: {:?}", parts[1]),
    })?;
    // NOTE: `$DATA` ranges are inclusive (`start..=end`), and counts may span
    // multiple whitespace-separated tokens per line.
    let count = (end - start + 1).max(0) as usize;

    let mut data = Vec::new();
    *i += 2;
    while data.len() < count && *i < lines.len() {
        for token in lines[*i].split_whitespace() {
            if let Ok(v) = token.parse::<u64>() {
                data.push(v);
            }
        }
        *i += 1;
    }
    Ok(data)
}

fn parse_spe_ener_fit(lines: &[&str], i: usize, name: &str) -> Result<Vec<f64>, SpeParseError> {
    let raw = lines
        .get(i + 1)
        .copied()
        .ok_or_else(|| SpeParseError::MissingLine {
            section: "$ENER_FIT",
            file: name.to_string(),
        })?;
    let mut coeffs: Vec<f64> = Vec::new();
    for token in raw.split_whitespace() {
        let v: f64 = token.parse().map_err(|_| SpeParseError::InvalidHeader {
            section: "$ENER_FIT",
            file: name.to_string(),
            reason: format!("bad coefficient: {:?}", token),
        })?;
        coeffs.push(v);
    }
    // NOTE: Ortec writes [a0, a1, …] (constant first); reverse for
    // the polyval convention [a_n, …, a0] used by Spectrum.
    coeffs.reverse();
    Ok(coeffs)
}

fn parse_spe_roi_section(
    lines: &[&str],
    i: &mut usize,
    name: &str,
) -> Result<Vec<(u32, u32)>, SpeParseError> {
    let count_raw = lines
        .get(*i + 1)
        .copied()
        .ok_or_else(|| SpeParseError::MissingLine {
            section: "$ROI",
            file: name.to_string(),
        })?;
    let n: usize = count_raw
        .trim()
        .parse()
        .map_err(|_| SpeParseError::InvalidHeader {
            section: "$ROI",
            file: name.to_string(),
            reason: format!("bad ROI count: {:?}", count_raw),
        })?;

    let mut roi_bounds = Vec::with_capacity(n);
    for j in 0..n {
        let roi_line =
            lines
                .get(*i + 2 + j)
                .copied()
                .ok_or_else(|| SpeParseError::MissingLine {
                    section: "$ROI",
                    file: name.to_string(),
                })?;
        let parts: Vec<&str> = roi_line.split_whitespace().collect();
        if parts.len() < 2 {
            return Err(SpeParseError::InvalidHeader {
                section: "$ROI",
                file: name.to_string(),
                reason: format!("expected 2 ints, got {:?}", roi_line),
            });
        }
        let lo: u32 = parts[0].parse().map_err(|_| SpeParseError::InvalidHeader {
            section: "$ROI",
            file: name.to_string(),
            reason: format!("bad lower bound: {:?}", parts[0]),
        })?;
        let hi: u32 = parts[1].parse().map_err(|_| SpeParseError::InvalidHeader {
            section: "$ROI",
            file: name.to_string(),
            reason: format!("bad upper bound: {:?}", parts[1]),
        })?;
        roi_bounds.push((lo, hi));
    }
    *i += 2 + n;
    Ok(roi_bounds)
}

fn build_spe_spectrum(
    name: String,
    data: Vec<u64>,
    live_time: Option<f64>,
    real_time: Option<f64>,
    meas_date: Option<ZonedDateTime>,
    calib: Option<Vec<f64>>,
) -> Spectrum {
    let channels = data.len();
    let total_counts: u64 = data.iter().sum();
    let y_axis: Array1<f64> = Array1::from_vec(data.iter().map(|&v| v as f64).collect());

    let foreground = SpectrumData {
        y_axis,
        channels,
        total_counts,
        // NOTE: Use 0.0 when live time is absent; Spectrum treats 0.0 as unavailable for CPS.
        live_time: live_time.unwrap_or(0.0),
        real_time,
        avg_dose_rate: None,
        avg_cps: None,
        start_date: meas_date,
        end_date: None,
        spectrum_name: Some(name.clone()),
        instrument: None,
    };

    let mut spectrum = Spectrum::new(channels, name);
    spectrum.set_foreground(foreground, None);
    if let Some(cal) = calib {
        spectrum.apply_calibration(cal);
    }
    spectrum
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spe_open_parses_calibrated_spectrum_and_rois() {
        let spe = "\
$SPEC_ID:
Test sample
$DATE_MEA:
01/15/2024 12:30:00
$MEAS_TIM:
10 12
$DATA:
0 3
5
15
25
35
$ENER_FIT:
0.0 2.5
$ROI:
1
1 2
";
        let dir = std::env::temp_dir().join(format!("luracs_test_spe_open_{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sample.spe");
        std::fs::write(&path, spe).unwrap();

        let parser = SpeParser::open(&path).unwrap();
        let spec = parser.get_spectrum().unwrap();
        let fg = spec.foreground.as_ref().unwrap();

        assert_eq!(parser.roi_bounds(), &[(1, 2)]);
        assert_eq!(spec.channels, 4);
        assert!(spec.calibrated);
        assert_eq!(fg.total_counts, 80);
        assert!((fg.live_time - 10.0).abs() < 1e-12);
        assert_eq!(fg.real_time, Some(12.0));
        assert_eq!(parser.into_data().name, "sample.spe");

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn spe_parse_handles_uncalibrated_and_truncated_data() {
        let spe = "$DATA:\n0 5\n10\n20\n";

        let parser = SpeParser::parse(spe, "trunc.spe".into()).unwrap();
        let spec = parser.get_spectrum().unwrap();

        assert!(!spec.calibrated);
        assert_eq!(spec.channels, 2);
        assert_eq!(spec.foreground.as_ref().unwrap().total_counts, 30);
        assert!(parser.roi_bounds().is_empty());
    }

    #[test]
    fn spe_parse_rejects_malformed_sections() {
        let cases = [
            ("missing_date", "$DATE_MEA:\n"),
            ("bad_date", "$DATE_MEA:\nbad-date\n"),
            ("missing_meas_tim", "$MEAS_TIM:\n"),
            ("missing_data_hdr", "$DATA:\n"),
            ("incomplete_data_hdr", "$DATA:\n0\n"),
            ("bad_data_start", "$DATA:\nbad 3\n"),
            ("bad_data_end", "$DATA:\n0 bad\n"),
            ("missing_ener_fit", "$ENER_FIT:\n"),
            ("bad_ener_fit", "$ENER_FIT:\n0.0 bad\n"),
            ("missing_roi_count", "$ROI:\n"),
            ("bad_roi_count", "$ROI:\nbad\n"),
            ("missing_roi_line", "$ROI:\n1\n"),
            ("incomplete_roi_line", "$ROI:\n1\n5\n"),
            ("bad_roi_lo", "$ROI:\n1\nbad 5\n"),
            ("bad_roi_hi", "$ROI:\n1\n5 bad\n"),
        ];

        for (case, content) in cases {
            assert!(
                SpeParser::parse(content, format!("{case}.spe")).is_err(),
                "case {case} should fail"
            );
        }

        // Malformed $MEAS_TIM falls back to (None, None) rather than erroring.
        let parsed = SpeParser::parse("$MEAS_TIM:\nnot_a_number\n$DATA:\n0 1\n1\n2\n", "m.spe".into()).unwrap();
        assert_eq!(parsed.get_spectrum().unwrap().foreground.unwrap().live_time, 0.0);
    }

    mod prop_tests {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn prop_spe_round_trip_counts_and_times(
                counts in prop::collection::vec(0_u64..100_000_u64, 1..64),
                live_s in 1_u32..10_000_u32,
                extra_real_s in 0_u32..5_000_u32,
            ) {
                let real_s = live_s + extra_real_s;
                let last = counts.len() - 1;
                let mut text = format!("$MEAS_TIM:\n{live_s} {real_s}\n$DATA:\n0 {last}\n");
                for &c in &counts {
                    text.push_str(&format!("{c}\n"));
                }
                let parsed = SpeParser::parse(&text, "prop.spe".into()).unwrap();
                let spec = parsed.get_spectrum().unwrap();
                let fg = spec.foreground.unwrap();
                prop_assert_eq!(spec.channels, counts.len());
                prop_assert!((fg.live_time - f64::from(live_s)).abs() < 1e-9);
                prop_assert!((fg.real_time.unwrap() - f64::from(real_s)).abs() < 1e-9);
                for (i, &c) in counts.iter().enumerate() {
                    prop_assert_eq!(fg.y_axis[i] as u64, c);
                }
            }

            #[test]
            fn prop_spe_parse_never_panics(content in ".*") {
                drop(SpeParser::parse(&content, "fuzz.spe".into()));
            }
        }
    }
}
