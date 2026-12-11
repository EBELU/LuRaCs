//! Detective X JSON DTOs, endpoints, and ISO-8601 duration parsing.
//!
//! Ported from `luracs/clients/detective_x_client/detective_x.py`.

use serde::Deserialize;

use crate::driver::DeviceError;

/// Default HTTP port for Detective X REST API.
pub const DEFAULT_PORT: u16 = 80;

/// REST API endpoint paths.
pub mod endpoints {
    pub const INSTRUMENT_STATUS: &str = "/remote/v1/instrumentStatus";
    pub const SPECTRUM: &str = "/remote/v1/measurement/spectrum";
    pub const DOSE_COUNT_RATE: &str = "/remote/v1/measurement/doseCountRate";
    pub const CALIBRATION: &str = "/remote/v1/calibration";
    pub const ACQ_START: &str = "/remote/v1/remote/acq/start";
    pub const ACQ_STOP: &str = "/remote/v1/remote/acq/stop";
    pub const ACQ_CLEAR: &str = "/remote/v1/remote/acq/clear";
}

// ---------------------------------------------------------------------------
// JSON DTOs
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct InstrumentStatusResponse {
    pub instrument_status: InstrumentStatusDto,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct InstrumentStatusDto {
    pub battery: f64,
    pub crystal_temperature: f64,
    #[serde(default)]
    pub coordinates: Vec<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct SpectrumResponse {
    pub measurement: SpectrumMeasurementDto,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct SpectrumMeasurementDto {
    pub spectrum: SpectrumDto,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct SpectrumDto {
    pub channel_data: Vec<f64>,
    pub live_time: String,
    pub real_time: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct DoseCountRateResponse {
    pub measurement: DoseCountMeasurementDto,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct DoseCountMeasurementDto {
    pub count_dose_data: Vec<CountDoseItemDto>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct CountDoseItemDto {
    pub detector_type: String,
    pub remark: String,
    pub dose_rate: Vec<DoseRateEntryDto>,
    pub count_rate: CountRateEntryDto,
}

#[derive(Debug, Deserialize)]
pub struct DoseRateEntryDto {
    pub unit: String,
    pub value: f64,
}

#[derive(Debug, Deserialize)]
pub struct CountRateEntryDto {
    pub unit: String,
    pub value: f64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct CalibrationResponse {
    pub calibration_type: CalibrationTypeDto,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct CalibrationTypeDto {
    pub equation_model: EquationModelDto,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct EquationModelDto {
    pub model: String,
    pub coefficients: Vec<f64>,
}

// ---------------------------------------------------------------------------
// Parsing helpers
// ---------------------------------------------------------------------------

/// Parse ISO 8601 duration strings produced by Detective X (e.g. `"PT12.34s"`, `"PT1M30.5S"`).
pub fn parse_iso_duration(raw: &str) -> Result<f64, DeviceError> {
    let s = raw.trim();
    let (sign, rest) = match s.as_bytes().first() {
        Some(b'-') => (-1.0, &s[1..]),
        Some(b'+') => (1.0, &s[1..]),
        _ => (1.0, s),
    };
    let rest = rest
        .strip_prefix('P')
        .or_else(|| rest.strip_prefix('p'))
        .and_then(|r| r.strip_prefix('T').or_else(|| r.strip_prefix('t')))
        .ok_or_else(|| DeviceError::Protocol(format!("invalid ISO duration {raw:?}")))?;
    if rest.is_empty() {
        return Err(DeviceError::Protocol(format!(
            "invalid ISO duration {raw:?}"
        )));
    }

    let mut total_secs = 0.0_f64;
    let mut num_start = 0usize;
    for (idx, ch) in rest.char_indices() {
        let factor = match ch {
            'H' | 'h' => 3600.0,
            'M' | 'm' => 60.0,
            'S' | 's' => 1.0,
            '0'..='9' | '.' => continue,
            _ => {
                return Err(DeviceError::Protocol(format!(
                    "invalid ISO duration {raw:?}"
                )));
            }
        };
        let val: f64 = rest[num_start..idx]
            .parse()
            .map_err(|_| DeviceError::Protocol(format!("invalid ISO duration {raw:?}")))?;
        total_secs = val.mul_add(factor, total_secs);
        num_start = idx + ch.len_utf8();
    }
    if num_start != rest.len() {
        return Err(DeviceError::Protocol(format!(
            "invalid ISO duration {raw:?}"
        )));
    }
    Ok(sign * total_secs)
}

/// Extract `(cps, dose_rate_uSv_h)` from a `DoseCountRateResponse`.
pub fn extract_gamma_current(resp: &DoseCountRateResponse) -> Result<(f64, f64), DeviceError> {
    let gamma_current = resp
        .measurement
        .count_dose_data
        .iter()
        .find(|item| item.detector_type == "Gamma" && item.remark == "Current")
        .ok_or_else(|| {
            DeviceError::Protocol("missing Gamma/Current entry in doseCountRate response".into())
        })?;

    if gamma_current.count_rate.unit != "cps" {
        return Err(DeviceError::Protocol(format!(
            "unexpected count rate unit: {:?}",
            gamma_current.count_rate.unit
        )));
    }

    let dose_rate = gamma_current
        .dose_rate
        .iter()
        .find(|entry| is_micro_sv_per_hour(&entry.unit))
        .ok_or_else(|| {
            DeviceError::Protocol("missing µSv/h dose rate entry in doseCountRate response".into())
        })?;

    Ok((gamma_current.count_rate.value, dose_rate.value))
}

fn is_micro_sv_per_hour(unit: &str) -> bool {
    let cleaned = unit.replace('Â', "");
    matches!(cleaned.as_str(), "µSv/h" | "μSv/h" | "uSv/h")
}
