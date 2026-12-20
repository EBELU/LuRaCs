//! Detective X JSON DTOs, REST endpoints, and ISO-8601 duration parsing.

use serde::Deserialize;

use crate::driver::{DeviceError, scale_dose_rate_to_micro_sv_per_hour};

/// Default HTTP port for the Detective X REST API.
pub const DEFAULT_PORT: u16 = 80;

/// Top-level JSON response from [`endpoints::CALIBRATION`].
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct CalibrationResponse {
    /// Calibration equation wrapper.
    pub calibration_type: CalibrationTypeDto,
}

/// Calibration type container inside [`CalibrationResponse`].
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct CalibrationTypeDto {
    /// Energy calibration equation model and coefficients.
    pub equation_model: EquationModelDto,
}

/// Single detector channel entry in [`DoseCountMeasurementDto::count_dose_data`].
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct CountDoseItemDto {
    /// Detector channel type (e.g. `"Gamma"`, `"Neutron"`).
    pub detector_type: String,
    /// Measurement window label (e.g. `"Current"`).
    pub remark: String,
    /// One or more dose-rate representations in different units.
    pub dose_rate: Vec<DoseRateEntryDto>,
    /// Count-rate reading and unit.
    pub count_rate: CountRateEntryDto,
}

/// Count-rate value and unit label inside [`CountDoseItemDto`].
#[derive(Debug, Deserialize)]
pub struct CountRateEntryDto {
    /// Unit string (expected `"cps"`).
    pub unit: String,
    /// Measured count rate.
    pub value: f64,
}

/// Measurement payload wrapper inside [`DoseCountRateResponse`].
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct DoseCountMeasurementDto {
    /// List of detector count-rate / dose-rate entries.
    pub count_dose_data: Vec<CountDoseItemDto>,
}

/// Top-level JSON response from [`endpoints::DOSE_COUNT_RATE`].
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct DoseCountRateResponse {
    /// Dose and count-rate measurement container.
    pub measurement: DoseCountMeasurementDto,
}

/// Dose-rate value and unit label inside [`CountDoseItemDto`].
#[derive(Debug, Deserialize)]
pub struct DoseRateEntryDto {
    /// Unit string (e.g. `"µSv/h"`, `"nSv/h"`, `"mSv/h"`).
    pub unit: String,
    /// Measured dose rate in `unit`.
    pub value: f64,
}

/// Calibration equation model descriptor inside [`CalibrationTypeDto`].
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct EquationModelDto {
    /// Equation model name (only `"Polynomial"` is supported).
    pub model: String,
    /// Ascending-degree polynomial coefficients `[a0, a1, ...]` in `keV`.
    pub coefficients: Vec<f64>,
}

/// Instrument health and GPS fields inside [`InstrumentStatusResponse`].
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct InstrumentStatusDto {
    /// Battery charge percentage (`0.0..=100.0`).
    pub battery: f64,
    /// `HPGe` crystal temperature in Kelvin (`K`).
    pub crystal_temperature: f64,
    /// Optional `[latitude, longitude]` pair in decimal degrees.
    #[serde(default)]
    pub coordinates: Vec<f64>,
}

/// Top-level JSON response from [`endpoints::INSTRUMENT_STATUS`].
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct InstrumentStatusResponse {
    /// Instrument status payload.
    pub instrument_status: InstrumentStatusDto,
}

/// Spectrum channel array and ISO-8601 acquisition durations inside [`SpectrumMeasurementDto`].
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct SpectrumDto {
    /// Per-channel gamma counts.
    pub channel_data: Vec<f64>,
    /// Live acquisition time formatted as an ISO-8601 duration (e.g. `"PT12.5S"`).
    pub live_time: String,
    /// Real (wall-clock) acquisition time formatted as an ISO-8601 duration.
    pub real_time: String,
}

/// Measurement payload wrapper inside [`SpectrumResponse`].
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct SpectrumMeasurementDto {
    /// Spectrum data and timing fields.
    pub spectrum: SpectrumDto,
}

/// Top-level JSON response from [`endpoints::SPECTRUM`].
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct SpectrumResponse {
    /// Spectrum measurement container.
    pub measurement: SpectrumMeasurementDto,
}

/// Extracts `(cps, dose_rate_usv_h)` from the `"Gamma"` / `"Current"` entry of a [`DoseCountRateResponse`].
///
/// # Errors
///
/// Returns [`DeviceError::Protocol`] if no `"Gamma"` / `"Current"` entry is present,
/// the count-rate unit is not `"cps"`, the count rate is non-finite, or no supported
/// `Sv/h` dose-rate entry can be scaled.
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
    if !cps.is_finite() || cps < 0.0 {
        return Err(DeviceError::Protocol(format!(
            "invalid count rate value: {cps}"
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

/// Parses an ISO-8601 duration string produced by Detective X (e.g. `"PT12.34S"`, `"P1DT2H3M4.5S"`) into seconds.
///
/// Rejects negative, non-finite, overflowing, duplicate, or out-of-order designators (`D`, `H`, `M`, `S`).
///
/// # Errors
///
/// Returns [`DeviceError::Protocol`] if `raw` is not a valid non-negative ISO-8601 duration.
///
/// # Examples
///
/// ```
/// use luracs_clients::devices::detective_x::protocol::parse_iso_duration;
///
/// assert_eq!(parse_iso_duration("PT1M30.5S").unwrap(), 90.5);
/// assert_eq!(parse_iso_duration("P1DT2H").unwrap(), 93_600.0);
/// assert!(parse_iso_duration("-PT5S").is_err());
/// ```
pub fn parse_iso_duration(raw: &str) -> Result<f64, DeviceError> {
    let invalid = || DeviceError::Protocol(format!("invalid ISO duration {raw:?}"));
    let normalized = raw.trim().replace(',', ".");
    let s = normalized.as_str();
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

    let (date_part, time_part) = rest.find(['T', 't']).map_or((rest, None), |t_idx| {
        (&rest[..t_idx], Some(&rest[t_idx + 1..]))
    });

    if let Some(tp) = time_part
        && tp.is_empty()
    {
        return Err(invalid());
    }

    let mut total_secs = 0.0_f64;

    if !date_part.is_empty() {
        let mut num_start = 0usize;
        let mut last_date_rank: Option<u8> = None;
        for (idx, ch) in date_part.char_indices() {
            let (rank, factor, allow_nonzero) = match ch {
                'Y' | 'y' => (0u8, 0.0, false),
                'M' | 'm' => (1u8, 0.0, false),
                'W' | 'w' => (2u8, 604_800.0, true),
                'D' | 'd' => (3u8, 86_400.0, true),
                '0'..='9' | '.' => continue,
                _ => return Err(invalid()),
            };
            if num_start == idx || last_date_rank.is_some_and(|prev| rank <= prev) {
                return Err(invalid());
            }
            let val: f64 = date_part[num_start..idx].parse().map_err(|_| invalid())?;
            if !val.is_finite() || val < 0.0 || (!allow_nonzero && val != 0.0) {
                return Err(invalid());
            }
            total_secs = val.mul_add(factor, total_secs);
            if !total_secs.is_finite() {
                return Err(invalid());
            }
            last_date_rank = Some(rank);
            num_start = idx + ch.len_utf8();
        }
        if num_start != date_part.len() || last_date_rank.is_none() {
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

/// Detective X REST API endpoint paths.
pub mod endpoints {
    /// Clears the accumulated spectrum (`PUT`).
    pub const ACQ_CLEAR: &str = "/remote/v1/remote/acq/clear";
    /// Starts spectrum acquisition (`PUT`).
    pub const ACQ_START: &str = "/remote/v1/remote/acq/start";
    /// Stops spectrum acquisition (`PUT`).
    pub const ACQ_STOP: &str = "/remote/v1/remote/acq/stop";
    /// Returns the energy calibration equation (`GET`).
    pub const CALIBRATION: &str = "/remote/v1/calibration";
    /// Returns current gamma/neutron count and dose rates (`GET`).
    pub const DOSE_COUNT_RATE: &str = "/remote/v1/measurement/doseCountRate";
    /// Returns battery, crystal temperature, and optional GPS coordinates (`GET`).
    pub const INSTRUMENT_STATUS: &str = "/remote/v1/instrumentStatus";
    /// Returns channel counts, live time, and real time (`GET`).
    pub const SPECTRUM: &str = "/remote/v1/measurement/spectrum";
}
