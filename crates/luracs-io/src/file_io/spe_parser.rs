//! ORTEC `.Spe` ASCII spectrum parser.
//!
//! Parses `$DATE_MEA`, `$MEAS_TIM`, `$DATA`, `$ENER_FIT`, and `$ROI` sections;
//! unrecognized sections are skipped line by line.
//!
//! - `$ROI` bounds are channel-index pairs exposed via [`SpeParser::roi_bounds`].
//! - Missing `$ENER_FIT` yields an uncalibrated [`Spectrum`].
//! - Truncated `$DATA` sections (fewer values than `end - start + 1`) are
//!   accepted with the actual count determining [`Spectrum::channels`].

use std::path::Path;

use jiff::ZonedDateTime;
use jiff::tz::TimeZone;
use ndarray::Array1;
use thiserror::Error;

use super::u64_to_f64;
use crate::file_io::{ParsedData, SpectrumParser};
use luracs_domain::{Spectrum, SpectrumData};

/// Errors returned while reading or parsing an ORTEC `.Spe` file.
#[derive(Debug, Error)]
pub enum SpeParseError {
    /// Measurement date failed `MM/DD/YYYY HH:MM:SS` parsing.
    #[error("invalid date {value:?} in {file} (expected MM/DD/YYYY HH:MM:SS)")]
    InvalidDate {
        /// Source file name for diagnostics.
        file: String,
        /// Raw date string from `$DATE_MEA`.
        value: String,
    },

    /// Malformed header or numeric token inside a section.
    #[error("invalid {section} header in {file}: {reason}")]
    InvalidHeader {
        /// Source file name for diagnostics.
        file: String,
        /// Description of the malformed token or field count.
        reason: String,
        /// Section tag where parsing failed.
        section: &'static str,
    },

    /// Filesystem I/O error while reading the `.Spe` file.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// Expected payload line missing immediately after a section header.
    #[error("missing line after {section} in {file}")]
    MissingLine {
        /// Source file name for diagnostics.
        file: String,
        /// Section tag (for example `"$DATA"`).
        section: &'static str,
    },
}

/// Parser for ORTEC `.Spe` ASCII spectrum files.
#[derive(Debug)]
pub struct SpeParser {
    roi_bounds: Vec<(u32, u32)>,
    spectrum: Spectrum,
}

impl SpeParser {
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

    /// Reads and parses an ORTEC `.Spe` file from disk.
    ///
    /// Non-UTF-8 bytes in vendor headers are decoded lossily.
    ///
    /// # Errors
    ///
    /// Returns [`SpeParseError::Io`] if the file cannot be read, or a parse
    /// error variant if any recognized section header or value is malformed.
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self, SpeParseError> {
        let path = path.as_ref();
        let name = path
            .file_name()
            .and_then(|stem| stem.to_str())
            .unwrap_or("unknown")
            .to_owned();

        // NOTE: Legacy ORTEC files may contain Latin-1/OEM bytes in `$SPEC_ID`;
        // lossy UTF-8 decoding avoids failing on non-UTF-8 comments.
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

    /// Parses an ORTEC `.Spe` document from an in-memory string.
    ///
    /// # Examples
    ///
    /// ```
    /// use luracs_io::{SpeParser, SpectrumParser};
    ///
    /// let spe = "$MEAS_TIM:\n10 12\n$DATA:\n0 2\n5\n15\n25\n$ENER_FIT:\n0.0 2.5\n";
    /// let parser = SpeParser::parse(spe, "sample.spe".into())?;
    /// let spectrum = parser.get_spectrum()?;
    /// assert_eq!(spectrum.channels, 3);
    /// assert!(spectrum.calibrated);
    /// # Ok::<(), luracs_io::SpeParseError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`SpeParseError::MissingLine`], [`SpeParseError::InvalidHeader`],
    /// or [`SpeParseError::InvalidDate`] if a recognized `$`-section is
    /// truncated or malformed.
    pub fn parse(content: &str, name: String) -> Result<Self, SpeParseError> {
        let lines: Vec<&str> = content.lines().collect();

        let mut meas_date: Option<ZonedDateTime> = None;
        let mut live_time: Option<f64> = None;
        let mut real_time: Option<f64> = None;
        let mut calib: Option<Vec<f64>> = None;
        let mut data: Vec<u64> = Vec::new();
        let mut roi_bounds: Vec<(u32, u32)> = Vec::new();

        let mut line_idx = 0_usize;
        while let Some(raw_line) = lines.get(line_idx) {
            let line = raw_line.trim();

            if line.starts_with("$DATE_MEA") {
                let raw = lines
                    .get(line_idx.saturating_add(1))
                    .copied()
                    .ok_or_else(|| SpeParseError::MissingLine {
                        section: "$DATE_MEA",
                        file: name.clone(),
                    })?;
                meas_date = Some(parse_spe_date(raw.trim(), &name)?);
                line_idx = line_idx.saturating_add(2);
            } else if line.starts_with("$MEAS_TIM") {
                (live_time, real_time) = parse_spe_meas_time(&lines, line_idx, &name)?;
                line_idx = line_idx.saturating_add(2);
            } else if line.starts_with("$DATA") {
                data = parse_spe_data_section(&lines, &mut line_idx, &name)?;
            } else if line.starts_with("$ENER_FIT") {
                calib = Some(parse_spe_ener_fit(&lines, line_idx, &name)?);
                line_idx = line_idx.saturating_add(2);
            } else if line.starts_with("$ROI") {
                roi_bounds = parse_spe_roi_section(&lines, &mut line_idx, &name)?;
            } else {
                line_idx = line_idx.saturating_add(1);
            }
        }

        let spectrum = build_spe_spectrum(name, &data, live_time, real_time, meas_date, calib);

        Ok(Self {
            roi_bounds,
            spectrum,
        })
    }

    /// Returns raw `(start_channel, end_channel)` bounds from `$ROI`, or an empty slice if absent.
    #[must_use]
    pub fn roi_bounds(&self) -> &[(u32, u32)] {
        &self.roi_bounds
    }
}

impl SpectrumParser for SpeParser {
    type Error = SpeParseError;

    fn get_spectrum(&self) -> Result<Spectrum, Self::Error> {
        Ok(self.spectrum.clone())
    }
    // NOTE: `.Spe` `$ROI` entries carry only channel-index pairs rather than
    // full `Roi` records, so they are exposed via `roi_bounds()` instead of
    // overriding `SpectrumParser::get_rois`.
}

fn build_spe_spectrum(
    name: String,
    data: &[u64],
    live_time: Option<f64>,
    real_time: Option<f64>,
    meas_date: Option<ZonedDateTime>,
    calib: Option<Vec<f64>>,
) -> Spectrum {
    let channels = data.len();
    let total_counts: u64 = data.iter().sum();
    let y_axis: Array1<f64> =
        Array1::from_vec(data.iter().map(|&count| u64_to_f64(count)).collect());

    let foreground = SpectrumData {
        y_axis,
        channels,
        total_counts,
        // NOTE: Missing `$MEAS_TIM` defaults to `0.0` s, which `Spectrum`
        // treats as unavailable when computing count rates.
        live_time: live_time.unwrap_or(0.0_f64),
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

fn parse_spe_data_section(
    lines: &[&str],
    line_idx: &mut usize,
    name: &str,
) -> Result<Vec<u64>, SpeParseError> {
    let range = lines
        .get(line_idx.saturating_add(1))
        .copied()
        .ok_or_else(|| SpeParseError::MissingLine {
            section: "$DATA",
            file: name.to_owned(),
        })?;
    let parts: Vec<&str> = range.split_whitespace().collect();
    let [start_raw, end_raw] = parts.as_slice() else {
        return Err(SpeParseError::InvalidHeader {
            section: "$DATA",
            file: name.to_owned(),
            reason: format!("expected 2 integers, got {range:?}"),
        });
    };
    let start: i64 = start_raw
        .parse()
        .map_err(|_parse_err| SpeParseError::InvalidHeader {
            section: "$DATA",
            file: name.to_owned(),
            reason: format!("bad start: {start_raw:?}"),
        })?;
    let end: i64 = end_raw
        .parse()
        .map_err(|_parse_err| SpeParseError::InvalidHeader {
            section: "$DATA",
            file: name.to_owned(),
            reason: format!("bad end: {end_raw:?}"),
        })?;
    // INVARIANT: `$DATA` declares inclusive `[start, end]` channel indices,
    // followed by whitespace-separated counts spanning one or more lines.
    let count_i64 = end.saturating_sub(start).saturating_add(1).max(0);
    let count = usize::try_from(count_i64).unwrap_or(usize::MAX);

    let mut data = Vec::new();
    *line_idx = line_idx.saturating_add(2);
    while data.len() < count
        && let Some(line) = lines.get(*line_idx)
    {
        for token in line.split_whitespace() {
            if let Ok(val) = token.parse::<u64>() {
                data.push(val);
            }
        }
        *line_idx = line_idx.saturating_add(1);
    }
    Ok(data)
}

// NOTE: `$DATE_MEA` has no timezone offset; interpret wall-clock time in the system timezone.
fn parse_spe_date(raw: &str, file: &str) -> Result<ZonedDateTime, SpeParseError> {
    let invalid = || SpeParseError::InvalidDate {
        file: file.to_owned(),
        value: raw.to_owned(),
    };
    let civil = jiff::fmt::strtime::parse("%m/%d/%Y %H:%M:%S", raw.trim())
        .and_then(|parsed| parsed.to_datetime())
        .map_err(|_parse_err| invalid())?;
    TimeZone::system()
        .to_ambiguous_zoned_datetime(civil)
        .compatible()
        .map_err(|_tz_err| invalid())
}

fn parse_spe_ener_fit(
    lines: &[&str],
    line_idx: usize,
    name: &str,
) -> Result<Vec<f64>, SpeParseError> {
    let raw = lines
        .get(line_idx.saturating_add(1))
        .copied()
        .ok_or_else(|| SpeParseError::MissingLine {
            section: "$ENER_FIT",
            file: name.to_owned(),
        })?;
    let mut coeffs: Vec<f64> = Vec::new();
    for token in raw.split_whitespace() {
        let coeff: f64 = token
            .parse()
            .map_err(|_parse_err| SpeParseError::InvalidHeader {
                section: "$ENER_FIT",
                file: name.to_owned(),
                reason: format!("bad coefficient: {token:?}"),
            })?;
        coeffs.push(coeff);
    }
    // INVARIANT: ORTEC `$ENER_FIT` lists polynomial coefficients ascending
    // `[a0, a1, ...]` (constant term first); reverse to descending `[a_n, ..., a0]`
    // for `Spectrum::apply_calibration` (Horner/polyval order).
    coeffs.reverse();
    Ok(coeffs)
}

fn parse_spe_meas_time(
    lines: &[&str],
    line_idx: usize,
    name: &str,
) -> Result<(Option<f64>, Option<f64>), SpeParseError> {
    let raw = lines
        .get(line_idx.saturating_add(1))
        .copied()
        .ok_or_else(|| SpeParseError::MissingLine {
            section: "$MEAS_TIM",
            file: name.to_owned(),
        })?;
    let parts: Vec<&str> = raw.split_whitespace().collect();
    if let [live_raw, real_raw] = parts.as_slice()
        && let (Ok(live), Ok(real)) = (live_raw.parse::<f64>(), real_raw.parse::<f64>())
    {
        return Ok((Some(live), Some(real)));
    }
    Ok((None, None))
}

fn parse_spe_roi_section(
    lines: &[&str],
    line_idx: &mut usize,
    name: &str,
) -> Result<Vec<(u32, u32)>, SpeParseError> {
    let count_raw = lines
        .get(line_idx.saturating_add(1))
        .copied()
        .ok_or_else(|| SpeParseError::MissingLine {
            section: "$ROI",
            file: name.to_owned(),
        })?;
    let count: usize =
        count_raw
            .trim()
            .parse()
            .map_err(|_parse_err| SpeParseError::InvalidHeader {
                section: "$ROI",
                file: name.to_owned(),
                reason: format!("bad ROI count: {count_raw:?}"),
            })?;

    let mut roi_bounds = Vec::with_capacity(count);
    for roi_idx in 0..count {
        let roi_line = lines
            .get(line_idx.saturating_add(2).saturating_add(roi_idx))
            .copied()
            .ok_or_else(|| SpeParseError::MissingLine {
                section: "$ROI",
                file: name.to_owned(),
            })?;
        let parts: Vec<&str> = roi_line.split_whitespace().collect();
        let [lo_raw, hi_raw, ..] = parts.as_slice() else {
            return Err(SpeParseError::InvalidHeader {
                section: "$ROI",
                file: name.to_owned(),
                reason: format!("expected 2 ints, got {roi_line:?}"),
            });
        };
        let lo: u32 = lo_raw
            .parse()
            .map_err(|_parse_err| SpeParseError::InvalidHeader {
                section: "$ROI",
                file: name.to_owned(),
                reason: format!("bad lower bound: {lo_raw:?}"),
            })?;
        let hi: u32 = hi_raw
            .parse()
            .map_err(|_parse_err| SpeParseError::InvalidHeader {
                section: "$ROI",
                file: name.to_owned(),
                reason: format!("bad upper bound: {hi_raw:?}"),
            })?;
        roi_bounds.push((lo, hi));
    }
    *line_idx = line_idx.saturating_add(2).saturating_add(count);
    Ok(roi_bounds)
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
            fn prop_spe_round_trip_counts_and_times(
                counts in prop::collection::vec(0_u64..100_000_u64, 1..64),
                live_s in 1_u32..10_000_u32,
                extra_real_s in 0_u32..5_000_u32,
            ) {
                let real_s = live_s.saturating_add(extra_real_s);
                let last = counts.len().saturating_sub(1);
                let mut text = format!("$MEAS_TIM:\n{live_s} {real_s}\n$DATA:\n0 {last}\n");
                for &count in &counts {
                    writeln!(text, "{count}").expect("write count line");
                }
                let parsed = SpeParser::parse(&text, "prop.spe".into()).unwrap();
                let spec = parsed.get_spectrum().unwrap();
                let fg = spec.foreground.unwrap();
                prop_assert_eq!(spec.channels, counts.len());
                prop_assert!((fg.live_time - f64::from(live_s)).abs() < 1.0e-9_f64);
                prop_assert!((fg.real_time.unwrap() - f64::from(real_s)).abs() < 1.0e-9_f64);
                for (idx, &count) in counts.iter().enumerate() {
                    let actual = fg.y_axis.get(idx).copied().expect("channel exists");
                    prop_assert!((actual - u64_to_f64(count)).abs() < 1.0e-9_f64);
                }
            }

            #[test]
            fn prop_spe_parse_never_panics(content in ".*") {
                drop(SpeParser::parse(&content, "fuzz.spe".into()));
            }
        }
    }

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
        assert!((fg.live_time - 10.0_f64).abs() < 1.0e-12_f64);
        assert_eq!(fg.real_time, Some(12.0_f64));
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
        assert_eq!(parser.roi_bounds(), []);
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
            SpeParser::parse(content, format!("{case}.spe")).unwrap_err();
        }

        // Malformed $MEAS_TIM falls back to (None, None) rather than erroring.
        let parsed = SpeParser::parse(
            "$MEAS_TIM:\nnot_a_number\n$DATA:\n0 1\n1\n2\n",
            "m.spe".into(),
        )
        .unwrap();
        assert_eq!(
            parsed.get_spectrum().unwrap().foreground.unwrap().live_time,
            0.0_f64
        );
    }
}
