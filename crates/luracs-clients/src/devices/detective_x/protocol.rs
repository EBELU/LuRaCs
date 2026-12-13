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

/// Parse ISO 8601 duration strings produced by Detective X (e.g. `"PT12.34s"`, `"P1DT2H3M4.5S"`).
///
/// Rejects negative or non-finite/overflowing durations as well as duplicate or out-of-order
/// designators (`D`, `H`, `M`, `S`).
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
        .find_map(|entry| {
            let factor = dose_rate_unit_to_usv_h_factor(&entry.unit)?;
            let scaled = entry.value * factor;
            scaled.is_finite().then_some(scaled)
        })
        .ok_or_else(|| {
            DeviceError::Protocol(
                "missing supported Sv/h dose rate entry in doseCountRate response".into(),
            )
        })?;

    Ok((cps, dose_rate_usv_h))
}

fn dose_rate_unit_to_usv_h_factor(unit: &str) -> Option<f64> {
    let cleaned = unit.trim().replace('Â', "");
    match cleaned.as_str() {
        "nSv/h" | "nsv/h" => Some(1e-3),
        "µSv/h" | "μSv/h" | "uSv/h" | "µsv/h" | "μsv/h" | "usv/h" => Some(1.0),
        "mSv/h" | "msv/h" => Some(1e3),
        "Sv/h" | "sv/h" => Some(1e6),
        _ => None,
    }
}
