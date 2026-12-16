//! Detective X JSON DTOs, REST endpoint paths, and ISO-8601 duration parsing.

use serde::Deserialize;

use crate::driver::{DeviceError, scale_dose_rate_to_micro_sv_per_hour};

/// Default HTTP port for the Detective X REST API.
pub const DEFAULT_PORT: u16 = 80;

/// REST API endpoint paths exposed by the Detective X HTTP server.
pub mod endpoints {
    /// Instrument battery, crystal temperature, and GPS coordinates endpoint.
    pub const INSTRUMENT_STATUS: &str = "/remote/v1/instrumentStatus";
    /// Active gamma-ray spectrum endpoint.
    pub const SPECTRUM: &str = "/remote/v1/measurement/spectrum";
    /// Real-time dose-rate and count-rate endpoint.
    pub const DOSE_COUNT_RATE: &str = "/remote/v1/measurement/doseCountRate";
    /// Energy calibration polynomial endpoint.
    pub const CALIBRATION: &str = "/remote/v1/calibration";
    /// PUT endpoint to start acquisition.
    pub const ACQ_START: &str = "/remote/v1/remote/acq/start";
    /// PUT endpoint to stop acquisition.
    pub const ACQ_STOP: &str = "/remote/v1/remote/acq/stop";
    /// PUT endpoint to clear the accumulated spectrum.
    pub const ACQ_CLEAR: &str = "/remote/v1/remote/acq/clear";
}

/// Top-level JSON envelope returned by [`endpoints::INSTRUMENT_STATUS`].
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct InstrumentStatusResponse {
    /// Nested instrument status payload.
    pub instrument_status: InstrumentStatusDto,
}

/// Battery, crystal temperature, and GPS coordinates reported by Detective X.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct InstrumentStatusDto {
    /// Battery state of charge in percent (`0.0..=100.0`).
    pub battery: f64,
    /// `HPGe` crystal temperature in Kelvin (`K`).
    pub crystal_temperature: f64,
    /// Optional `[latitude, longitude]` pair in decimal degrees.
    #[serde(default)]
    pub coordinates: Vec<f64>,
}

/// Top-level JSON envelope returned by [`endpoints::SPECTRUM`].
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct SpectrumResponse {
    /// Nested measurement wrapper.
    pub measurement: SpectrumMeasurementDto,
}

/// Measurement wrapper containing a [`SpectrumDto`].
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct SpectrumMeasurementDto {
    /// Spectrum counts and acquisition timing payload.
    pub spectrum: SpectrumDto,
}

/// Raw channel counts and ISO-8601 live/real times from Detective X.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct SpectrumDto {
    /// Channel count values across all MCA channels.
    pub channel_data: Vec<f64>,
    /// Acquisition live time formatted as an ISO-8601 duration (e.g. `"PT12.34S"`).
    pub live_time: String,
    /// Acquisition real time formatted as an ISO-8601 duration.
    pub real_time: String,
}

/// Top-level JSON envelope returned by [`endpoints::DOSE_COUNT_RATE`].
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct DoseCountRateResponse {
    /// Nested measurement wrapper.
    pub measurement: DoseCountMeasurementDto,
}

/// Measurement wrapper containing count-rate and dose-rate entries.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct DoseCountMeasurementDto {
    /// Per-detector count-rate and dose-rate records.
    pub count_dose_data: Vec<CountDoseItemDto>,
}

/// Single detector channel's count-rate and dose-rate record.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct CountDoseItemDto {
    /// Detector channel kind (e.g. `"Gamma"` or `"Neutron"`).
    pub detector_type: String,
    /// Measurement qualifier (e.g. `"Current"` or `"Average"`).
    pub remark: String,
    /// Dose-rate readings in one or more SI units.
    pub dose_rate: Vec<DoseRateEntryDto>,
    /// Count-rate reading.
    pub count_rate: CountRateEntryDto,
}

/// Single dose-rate reading paired with its unit string (e.g. `"uSv/h"`).
#[derive(Debug, Deserialize)]
pub struct DoseRateEntryDto {
    /// SI dose-rate unit string (e.g. `"nSv/h"`, `"uSv/h"`, `"mSv/h"`).
    pub unit: String,
    /// Numeric dose-rate value in `unit`.
    pub value: f64,
}

/// Single count-rate reading paired with its unit string (e.g. `"cps"`).
#[derive(Debug, Deserialize)]
pub struct CountRateEntryDto {
    /// Count-rate unit string (expected `"cps"`).
    pub unit: String,
    /// Numeric count-rate value in `unit`.
    pub value: f64,
}

/// Top-level JSON envelope returned by [`endpoints::CALIBRATION`].
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct CalibrationResponse {
    /// Nested calibration model descriptor.
    pub calibration_type: CalibrationTypeDto,
}

/// Calibration type wrapper containing an [`EquationModelDto`].
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct CalibrationTypeDto {
    /// Calibration equation model and coefficients.
    pub equation_model: EquationModelDto,
}

/// Energy calibration equation model and ascending polynomial coefficients.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct EquationModelDto {
    /// Model identifier (expected `"Polynomial"`).
    pub model: String,
    /// Polynomial coefficients in ascending degree order `[a0, a1, ...]`.
    pub coefficients: Vec<f64>,
}

/// Parses ISO-8601 duration strings produced by Detective X (such as
/// `"PT12.34s"` or `"P1DT2H3M4.5S"`) into seconds.
///
/// Rejects negative or overflowing durations as well as duplicate or
/// out-of-order designators (`D`, `H`, `M`, `S`).
///
/// # Errors
///
/// Returns [`DeviceError::Protocol`] if `raw` is not a valid non-negative
/// ISO-8601 duration or overflows `f64`.
///
/// # Examples
///
/// ```
/// use luracs_clients::devices::detective_x::protocol::parse_iso_duration;
///
/// assert_eq!(parse_iso_duration("PT1M2.5S").unwrap(), 62.5);
/// ```
pub fn parse_iso_duration(raw: &str) -> Result<f64, DeviceError> {
    let invalid = || DeviceError::Protocol(format!("invalid ISO duration {raw:?}"));
    let s = raw.trim();
    if s.starts_with('-') {
        return Err(invalid());
    }
    let rest = s.strip_prefix('+').unwrap_or(s);
    let rest = rest
        .strip_prefix('P')
        .or_else(|| rest.strip_prefix('p'))
        .ok_or_else(invalid)?;
    if rest.is_empty() {
        return Err(invalid());
    }

    let (date_part, time_part) = rest
        .find(['T', 't'])
        .map_or((rest, None), |t_idx| (&rest[..t_idx], Some(&rest[t_idx + 1..])));

    if let Some(tp) = time_part
        && tp.is_empty()
    {
        return Err(invalid());
    }

    let mut total_secs = 0.0_f64;

    if !date_part.is_empty() {
        let mut num_start = 0usize;
        let mut saw_days = false;
        for (idx, ch) in date_part.char_indices() {
            match ch {
                'D' | 'd' => {
                    if saw_days || num_start == idx {
                        return Err(invalid());
                    }
                    let val: f64 = date_part[num_start..idx].parse().map_err(|_| invalid())?;
                    if !val.is_finite() || val < 0.0 {
                        return Err(invalid());
                    }
                    total_secs = val.mul_add(86_400.0, total_secs);
                    if !total_secs.is_finite() {
                        return Err(invalid());
                    }
                    saw_days = true;
                    num_start = idx + ch.len_utf8();
                }
                '0'..='9' | '.' => {}
                _ => return Err(invalid()),
            }
        }
        if num_start != date_part.len() || !saw_days {
            return Err(invalid());
        }
    }

    if let Some(tp) = time_part {
        let mut num_start = 0usize;
        let mut last_rank: Option<u8> = None;
        for (idx, ch) in tp.char_indices() {
            let (rank, factor) = match ch {
                'H' | 'h' => (0u8, 3600.0),
                'M' | 'm' => (1u8, 60.0),
                'S' | 's' => (2u8, 1.0),
                '0'..='9' | '.' => continue,
                _ => return Err(invalid()),
            };
            if num_start == idx || last_rank.is_some_and(|prev| rank <= prev) {
                return Err(invalid());
            }
            let val: f64 = tp[num_start..idx].parse().map_err(|_| invalid())?;
            if !val.is_finite() || val < 0.0 {
                return Err(invalid());
            }
            total_secs = val.mul_add(factor, total_secs);
            if !total_secs.is_finite() {
                return Err(invalid());
            }
            last_rank = Some(rank);
            num_start = idx + ch.len_utf8();
        }
        if num_start != tp.len() || last_rank.is_none() {
            return Err(invalid());
        }
    }

    if !total_secs.is_finite() {
        return Err(invalid());
    }
    Ok(total_secs)
}

/// Extracts `(cps, dose_rate_usv_h)` in `counts/s` and `uSv/h` from a
/// [`DoseCountRateResponse`].
///
/// # Errors
///
/// Returns [`DeviceError::Protocol`] if no `Gamma`/`Current` entry is present,
/// the count-rate unit is not `"cps"`, the count rate is non-finite, or no
/// recognized SI `Sv/h` dose-rate entry exists.
pub fn extract_gamma_current(resp: &DoseCountRateResponse) -> Result<(f64, f64), DeviceError> {
    let gamma_current = resp
        .measurement
        .count_dose_data
        .iter()
        .find(|item| item.detector_type == "Gamma" && item.remark == "Current")
        .ok_or_else(|| {
            DeviceError::Protocol("missing Gamma/Current entry in doseCountRate response".into())
        })?;

    if !gamma_current
        .count_rate
        .unit
        .trim()
        .eq_ignore_ascii_case("cps")
    {
        return Err(DeviceError::Protocol(format!(
            "unexpected count rate unit: {:?}",
            gamma_current.count_rate.unit
        )));
    }

    let cps = gamma_current.count_rate.value;
    if !cps.is_finite() {
        return Err(DeviceError::Protocol(format!(
            "non-finite count rate value: {cps}"
        )));
    }

    let dose_rate_usv_h = gamma_current
        .dose_rate
        .iter()
        .find_map(|entry| scale_dose_rate_to_micro_sv_per_hour(entry.value, &entry.unit))
        .ok_or_else(|| {
            DeviceError::Protocol(
                "missing supported Sv/h dose rate entry in doseCountRate response".into(),
            )
        })?;

    Ok((cps, dose_rate_usv_h))
}
