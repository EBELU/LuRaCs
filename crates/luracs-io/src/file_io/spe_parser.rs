//! Ortec `.Spe` text-format parser.
//!
//! Sections handled: `$DATE_MEA`, `$MEAS_TIM`, `$DATA`, `$ENER_FIT`, `$ROI`.
//! Unknown sections are skipped line by line.
//!
//! Notes on fidelity:
//! - `$ROI` bounds are channel indices (u32 pairs), not keV. Python parsed
//!   them into a local list and then silently dropped them; here they are
//!   stored and reachable via `roi_bounds()`.
//! - If `$ENER_FIT` is absent, `get_spectrum()` returns an uncalibrated
//!   Spectrum (channel axis). Python would have raised TypeError on
//!   `None[::-1]`; we prefer a usable result.
//! - Truncated `$DATA` sections (fewer values than `end - start + 1`) are
//!   accepted with the actual length used as `channels`, matching Python.

use std::path::Path;

use chrono::{DateTime, Local, NaiveDateTime, TimeZone, Utc};
use ndarray::Array1;
use thiserror::Error;

use crate::file_io::{ParsedData, SpectrumParser};
use luracs_domain::{Spectrum, SpectrumData};

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug, Error)]
pub enum SpeParseError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("missing line after {section} in {file}")]
    MissingLine { section: &'static str, file: String },

    #[error("invalid {section} header in {file}: {reason}")]
    InvalidHeader {
        section: &'static str,
        file: String,
        reason: String,
    },

    #[error("invalid date {value:?} in {file} (expected MM/DD/YYYY HH:MM:SS)")]
    InvalidDate { file: String, value: String },
}

// ---------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------

pub struct SpeParser {
    spectrum: Spectrum,
    roi_bounds: Vec<(u32, u32)>,
}

impl SpeParser {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, SpeParseError> {
        let path = path.as_ref();
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown")
            .to_string();

        // Python opens with errors="ignore"; lossy decode is the closest match.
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

    pub fn parse(content: &str, name: String) -> Result<Self, SpeParseError> {
        let lines: Vec<&str> = content.lines().collect();

        let mut meas_date: Option<DateTime<Local>> = None;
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

        let spectrum =
            build_spe_spectrum(name, data, live_time, real_time, meas_date, calib);

        Ok(Self {
            spectrum,
            roi_bounds,
        })
    }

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

    /// Raw channel-index bounds from `$ROI`. Empty if the section is absent.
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

fn parse_spe_date(s: &str, file: &str) -> Result<DateTime<Local>, SpeParseError> {
    let naive = NaiveDateTime::parse_from_str(s, "%m/%d/%Y %H:%M:%S").map_err(|_| {
        SpeParseError::InvalidDate {
            file: file.to_string(),
            value: s.to_string(),
        }
    })?;
    Local
        .from_local_datetime(&naive)
        .earliest()
        .ok_or_else(|| SpeParseError::InvalidDate {
            file: file.to_string(),
            value: s.to_string(),
        })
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
    // Ortec writes [a0, a1, …] (constant first); reverse for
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
    meas_date: Option<DateTime<Local>>,
    calib: Option<Vec<f64>>,
) -> Spectrum {
    let channels = data.len();
    let total_counts: u64 = data.iter().sum();
    let y_axis: Array1<f64> = Array1::from_vec(data.iter().map(|&v| v as f64).collect());

    let foreground = SpectrumData {
        y_axis,
        channels,
        total_counts,
        // Python would store None here; we use 0.0, which the cps path
        // in Spectrum treats identically ("unavailable").
        live_time: live_time.unwrap_or(0.0),
        real_time,
        avg_dose_rate: None,
        avg_cps: None,
        // SpectrumData currently stores UTC timestamps.
        start_date: meas_date.map(|dt| dt.with_timezone(&Utc)),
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
    fn test_spe_parser_full_file_and_errors() {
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
        let dir = std::env::temp_dir().join("luracs_test_spe");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sample.spe");
        std::fs::write(&path, spe).unwrap();

        let parser = SpeParser::open(&path).unwrap();
        assert_eq!(parser.roi_bounds(), &[(1, 2)]);
        let spec = parser.get_spectrum().unwrap();
        assert_eq!(spec.channels, 4);
        assert!(spec.calibrated);
        let fg = spec.foreground.as_ref().unwrap();
        assert_eq!(fg.total_counts, 80);
        assert!((fg.live_time - 10.0).abs() < 1e-12);
        assert_eq!(fg.real_time, Some(12.0));

        let data = parser.into_data();
        assert_eq!(data.name, "sample.spe");

        // Error cases
        assert!(SpeParser::parse("$DATE_MEA:\n", "d.spe".into()).is_err());
        assert!(SpeParser::parse("$DATE_MEA:\nbad-date\n", "d.spe".into()).is_err());
        assert!(SpeParser::parse("$MEAS_TIM:\n", "d.spe".into()).is_err());
        assert!(SpeParser::parse("$DATA:\n", "d.spe".into()).is_err());
        assert!(SpeParser::parse("$DATA:\n0\n", "d.spe".into()).is_err());
        assert!(SpeParser::parse("$DATA:\nbad 3\n", "d.spe".into()).is_err());
        assert!(SpeParser::parse("$DATA:\n0 bad\n", "d.spe".into()).is_err());
        assert!(SpeParser::parse("$ENER_FIT:\n", "d.spe".into()).is_err());
        assert!(SpeParser::parse("$ENER_FIT:\n0.0 bad\n", "d.spe".into()).is_err());
        assert!(SpeParser::parse("$ROI:\n", "d.spe".into()).is_err());
        assert!(SpeParser::parse("$ROI:\nbad\n", "d.spe".into()).is_err());
        assert!(SpeParser::parse("$ROI:\n1\n", "d.spe".into()).is_err());
        assert!(SpeParser::parse("$ROI:\n1\n5\n", "d.spe".into()).is_err());
        assert!(SpeParser::parse("$ROI:\n1\nbad 5\n", "d.spe".into()).is_err());
        assert!(SpeParser::parse("$ROI:\n1\n5 bad\n", "d.spe".into()).is_err());

        drop(std::fs::remove_dir_all(&dir));
    }
}
