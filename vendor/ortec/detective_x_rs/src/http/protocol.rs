//! Wire protocol constants, `PascalCase` JSON DTOs, strict parsers, and HTTP status
//! mapping for the network ORTEC `Detective-X` `/remote/v1/...` REST API.
//!
//! All endpoint paths, JSON schemas, ISO-8601 duration rules, 8-unit dose-rate scaling
//! factors (including UTF-8-as-Latin-1 mojibake `'Â'` and `'µ'`/`'μ'` normalization),
//! GPS validation rules, and HTTP status error semantics follow
//! `docs/architecture/detective-x-protocol.md` Part II (§3.1–§3.5).

/// Relative URL paths for all ORTEC `Detective-X` `/remote/v1/...` REST endpoints.
pub mod endpoints {
    /// `GET`: Battery %, HPGe crystal temperature (K), and optional GPS coordinates.
    pub const INSTRUMENT_STATUS: &str = "/remote/v1/instrumentStatus";

    /// `GET`: Energy calibration polynomial equation (ascending coefficients in keV).
    pub const CALIBRATION: &str = "/remote/v1/calibration";

    /// `GET`: Accumulated PHA spectrum channel counts and ISO-8601 `LiveTime`/`RealTime`.
    pub const SPECTRUM: &str = "/remote/v1/measurement/spectrum";

    /// `GET`: Instantaneous Gamma (required) and Neutron (optional) count and dose rates.
    pub const DOSE_COUNT_RATE: &str = "/remote/v1/measurement/doseCountRate";

    /// `PUT`: Start spectrum acquisition (`409`/`423` if already acquiring).
    pub const ACQ_START: &str = "/remote/v1/remote/acq/start";

    /// `PUT`: Stop spectrum acquisition.
    pub const ACQ_STOP: &str = "/remote/v1/remote/acq/stop";

    /// `PUT`: Clear accumulated spectrum counts and timers.
    pub const ACQ_CLEAR: &str = "/remote/v1/remote/acq/clear";
}

use std::time::Duration;

use crate::error::{DetectiveXError, Result};
use crate::transport::HttpResponse;
use crate::types::{Calibration, ChannelRate, CrystalTelemetry, DoseCountRate, GpsFix, Spectrum};

pub use crate::transport::{DEFAULT_HTTP_PORT, normalize_base_url};

/// Kelvin-to-Celsius offset (`0 °C = 273.15 K`).
const KELVIN_TO_CELSIUS_OFFSET: f64 = 273.15;

/// Maximum UTF-8 characters retained from an HTTP error body snippet.
const MAX_ERROR_BODY_CHARS: usize = 256;

/// Fractional digit scaling width used for non-second ISO-8601 duration components.
const ISO_FRACTION_SCALE_DIGITS: usize = 18;

// ============================================================================
// Public HTTP Domain Structs & Wire JSON DTOs
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IsoSection {
    Date,
    Time,
}

/// Validated telemetry snapshot decoded from `GET /remote/v1/instrumentStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct HttpInstrumentStatus {
    /// Battery charge percentage rounded and clamped to `0..=100`, or `None` if invalid/absent.
    pub battery_pct: Option<u8>,
    /// HPGe crystal temperature in degrees Celsius (`K - 273.15`), or `None` if invalid/absent.
    pub crystal_temp_c: Option<f64>,
    /// Raw validated HPGe crystal temperature in Kelvin (`> 0.0`), or `None` if invalid/absent.
    pub crystal_temp_k: Option<f64>,
    /// Validated WGS-84 GPS fix, or `None` if absent, out of range, or Null Island `(0, 0)`.
    pub gps: Option<GpsFix>,
}

impl HttpInstrumentStatus {
    /// Converts this HTTP status snapshot into the shared [`CrystalTelemetry`] domain type.
    #[must_use]
    pub const fn to_crystal_telemetry(self) -> CrystalTelemetry {
        CrystalTelemetry {
            crystal_temp_c: self.crystal_temp_c,
            battery_pct: self.battery_pct,
            gps: self.gps,
        }
    }
}

/// Decoded spectrum snapshot returned by `GET /remote/v1/measurement/spectrum`.
///
/// Embeds the shared [`Spectrum`] (with rounded `u32` counts and `Duration` live/real times)
/// while preserving the verbatim `f64` [`Self::raw_channel_data`], computed dead-time
/// percentage, and optional cached [`Calibration`].
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct HttpSpectrum {
    /// Cached energy calibration attached by the HTTP client, if available.
    pub calibration: Option<Calibration>,
    /// Computed dead-time percentage in `0.0..=100.0`, or `None` when `real_time` is zero.
    pub dead_time_pct: Option<f64>,
    /// Elapsed live time parsed from ISO-8601 `LiveTime`.
    pub live_time: Duration,
    /// Verbatim non-negative floating-point channel data returned by the REST endpoint.
    pub raw_channel_data: Vec<f64>,
    /// Elapsed real (true) time parsed from ISO-8601 `RealTime`.
    pub real_time: Duration,
    /// Unified spectrum representation with rounded 32-bit counts and elapsed times.
    pub spectrum: Spectrum,
}

impl HttpSpectrum {
    /// Consumes this HTTP spectrum and returns the embedded shared [`Spectrum`].
    #[must_use]
    pub fn into_spectrum(self) -> Spectrum {
        self.spectrum
    }

    /// Returns `true` if this spectrum contains zero channels.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.raw_channel_data.is_empty()
    }

    /// Returns the number of channels in this spectrum.
    #[must_use]
    pub fn len(&self) -> usize {
        self.raw_channel_data.len()
    }
}

/// Wire response envelope for `GET /remote/v1/instrumentStatus`.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct InstrumentStatusResponse {
    /// Inner `InstrumentStatus` object.
    pub instrument_status: InstrumentStatusDto,
}

/// Wire payload inside `InstrumentStatus`.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct InstrumentStatusDto {
    /// Battery charge percentage (`0.0..=100.0`).
    #[serde(default)]
    pub battery: Option<f64>,
    /// Optional `[latitude, longitude]` coordinates array.
    #[serde(default)]
    pub coordinates: Option<Vec<f64>>,
    /// Bare HPGe crystal temperature in Kelvin.
    #[serde(default)]
    pub crystal_temperature: Option<f64>,
}

/// Wire response envelope for `GET /remote/v1/calibration`.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct CalibrationResponse {
    /// Inner `CalibrationType` object.
    pub calibration_type: CalibrationTypeDto,
}

/// Wire payload inside `CalibrationType`.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct CalibrationTypeDto {
    /// Inner `EquationModel` object.
    pub equation_model: EquationModelDto,
}

/// Wire payload inside `EquationModel`.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct EquationModelDto {
    /// Native ascending polynomial coefficients `[a0, a1, ...]` in keV.
    pub coefficients: Vec<f64>,
    /// Calibration model name (must equal `"Polynomial"` case-insensitively).
    pub model: String,
}

/// Wire response envelope for `GET /remote/v1/measurement/spectrum`.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct SpectrumResponse {
    /// Inner `Measurement` object.
    pub measurement: SpectrumMeasurementDto,
}

/// Wire payload inside `Measurement` for spectrum queries.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct SpectrumMeasurementDto {
    /// Inner `Spectrum` object.
    pub spectrum: SpectrumDto,
}

/// Wire payload inside `Spectrum`.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct SpectrumDto {
    /// Non-empty channel count array.
    pub channel_data: Vec<f64>,
    /// ISO-8601 live time string (for example, `"PT42.5S"`).
    pub live_time: String,
    /// ISO-8601 real time string (for example, `"PT43.0S"`).
    pub real_time: String,
}

/// Wire response envelope for `GET /remote/v1/measurement/doseCountRate`.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct DoseCountRateResponse {
    /// Inner `Measurement` object.
    pub measurement: DoseCountRateMeasurementDto,
}

/// Wire payload inside `Measurement` for dose/count-rate queries.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct DoseCountRateMeasurementDto {
    /// Array of per-detector count/dose rate entries (null elements are skipped gracefully).
    #[serde(default)]
    pub count_dose_data: Vec<Option<CountDoseEntryDto>>,
}

/// Single detector channel entry inside `CountDoseData`.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct CountDoseEntryDto {
    /// Instantaneous count-rate reading in a lowercase `{ "unit", "value" }` object.
    #[serde(default)]
    pub count_rate: Option<UnitValueDto>,
    /// Detector channel identifier (for example, `"Gamma"` or `"Neutron"`).
    #[serde(default)]
    pub detector_type: String,
    /// Candidate dose-rate readings in lowercase `{ "unit", "value" }` objects.
    #[serde(default)]
    pub dose_rate: Option<Vec<UnitValueDto>>,
    /// Measurement remark (for example, `"Current"`).
    #[serde(default)]
    pub remark: String,
}

/// Lowercase `{ "unit": "...", "value": ... }` measurement object inside `DoseRate` and `CountRate`.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct UnitValueDto {
    /// Measurement unit string (for example, `"µSv/h"` or `"cps"`).
    pub unit: String,
    /// Measurement numeric value.
    pub value: f64,
}

// ============================================================================
// HTTP Status Mapping
// ============================================================================

/// Maps an [`HttpResponse`] status code to `Ok(())` or a typed [`DetectiveXError`].
///
/// - `200..=299` -> `Ok(())`
/// - `409 | 423` -> `Err(DetectiveXError::AlreadyAcquiring)`
/// - `429 | 502..=504` -> `Err(DetectiveXError::Http { status, message, retryable: true })`
/// - Other non-2xx -> `Err(DetectiveXError::Http { status, message, retryable: false })`
///
/// # Errors
/// Returns [`DetectiveXError::AlreadyAcquiring`] or [`DetectiveXError::Http`] for non-2xx responses.
pub fn map_http_status(response: &HttpResponse) -> Result<()> {
    if response.is_success() {
        return Ok(());
    }
    match response.status {
        409 | 423 => Err(DetectiveXError::AlreadyAcquiring),
        status @ (429 | 502..=504) => Err(DetectiveXError::Http {
            status: Some(status),
            message: extract_error_message(status, &response.body),
            retryable: true,
        }),
        status => Err(DetectiveXError::Http {
            status: Some(status),
            message: extract_error_message(status, &response.body),
            retryable: false,
        }),
    }
}

fn extract_error_message(status: u16, body: &[u8]) -> String {
    let raw = String::from_utf8_lossy(body);
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return format!("HTTP status {status}");
    }
    let snippet: String = trimmed.chars().take(MAX_ERROR_BODY_CHARS).collect();
    if trimmed.chars().count() > MAX_ERROR_BODY_CHARS {
        format!("{snippet}...")
    } else {
        snippet
    }
}

// ============================================================================
// Strict Parsers & Validators
// ============================================================================

/// Strictly parses a non-negative ISO-8601 duration string into a [`Duration`] with exact
/// nanosecond precision and full overflow detection.
///
/// Supported grammar: `[+]P[nY][nM][nW][nD][T[nH][nM][n[.frac|,frac]S]]` (case-insensitive
/// designators, dot `.` or comma `,` decimal separator).
///
/// # Rules
/// - Allows zero years (`0Y`) and zero months (`0M`), but rejects non-zero `Y` or `M`
///   because calendar year/month lengths are ambiguous.
/// - Rejects empty bodies (`"P"`, `"PT"`), negative signs (`"-PT1S"`, `"PT-1S"`), duplicate
///   or out-of-order designators (`"PT1S2S"`, `"PT1S2M"`), trailing junk, fractional values
///   on non-final components, and any `u64` / [`Duration`] overflow.
///
/// # Errors
/// Returns [`DetectiveXError::Protocol`] if `input` violates the ISO-8601 duration grammar or overflows.
pub fn parse_iso_duration(input: &str) -> Result<Duration> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(DetectiveXError::Protocol(
            "empty ISO-8601 duration".to_owned(),
        ));
    }
    if trimmed.starts_with('-') {
        return Err(DetectiveXError::Protocol(format!(
            "negative ISO-8601 duration is not allowed: `{input}`"
        )));
    }
    let without_sign = trimmed.strip_prefix('+').unwrap_or(trimmed);
    let Some(body) = without_sign
        .strip_prefix(['P', 'p'])
        .filter(|rest| !rest.is_empty())
    else {
        return Err(DetectiveXError::Protocol(format!(
            "invalid ISO-8601 duration `{input}`: must start with `P` followed by components"
        )));
    };

    let (date_part, time_part) = match body.split_once(['T', 't']) {
        Some((date, time)) => {
            if time.is_empty() {
                return Err(DetectiveXError::Protocol(format!(
                    "invalid ISO-8601 duration `{input}`: empty time section after `T`"
                )));
            }
            if time.contains(['T', 't']) {
                return Err(DetectiveXError::Protocol(format!(
                    "invalid ISO-8601 duration `{input}`: duplicate `T` designator"
                )));
            }
            (date, Some(time))
        }
        None => (body, None),
    };

    let mut total_secs: u128 = 0;
    let mut total_nanos: u128 = 0;
    let mut saw_any_component = false;
    let mut saw_fraction = false;

    if !date_part.is_empty() {
        parse_iso_section(
            input,
            date_part,
            IsoSection::Date,
            &mut total_secs,
            &mut total_nanos,
            &mut saw_any_component,
            &mut saw_fraction,
        )?;
    }

    if let Some(time) = time_part {
        parse_iso_section(
            input,
            time,
            IsoSection::Time,
            &mut total_secs,
            &mut total_nanos,
            &mut saw_any_component,
            &mut saw_fraction,
        )?;
    }

    if !saw_any_component {
        return Err(DetectiveXError::Protocol(format!(
            "invalid ISO-8601 duration `{input}`: contains no duration components"
        )));
    }

    let carry_secs = total_nanos / 1_000_000_000;
    let rem_nanos = u32::try_from(total_nanos % 1_000_000_000).map_err(|_err| {
        DetectiveXError::Protocol(format!("ISO-8601 duration `{input}` overflows Duration"))
    })?;
    let final_secs_u128 = total_secs.checked_add(carry_secs).ok_or_else(|| {
        DetectiveXError::Protocol(format!("ISO-8601 duration `{input}` overflows Duration"))
    })?;
    let final_secs = u64::try_from(final_secs_u128).map_err(|_err| {
        DetectiveXError::Protocol(format!("ISO-8601 duration `{input}` overflows Duration"))
    })?;

    Ok(Duration::new(final_secs, rem_nanos))
}

fn split_ascii_digits(input: &str) -> (&str, &str) {
    let digit_len = input.bytes().take_while(u8::is_ascii_digit).count();
    input.split_at_checked(digit_len).unwrap_or(("", input))
}

fn iso_component_spec(
    original: &str,
    kind: IsoSection,
    designator: char,
) -> Result<(u8, u64, bool)> {
    match (kind, designator.to_ascii_uppercase()) {
        (IsoSection::Date, 'Y') => Ok((0_u8, 0_u64, true)),
        (IsoSection::Date, 'M') => Ok((1_u8, 0_u64, true)),
        (IsoSection::Date, 'W') => Ok((2_u8, 604_800_u64, false)),
        (IsoSection::Date, 'D') => Ok((3_u8, 86_400_u64, false)),
        (IsoSection::Time, 'H') => Ok((0_u8, 3_600_u64, false)),
        (IsoSection::Time, 'M') => Ok((1_u8, 60_u64, false)),
        (IsoSection::Time, 'S') => Ok((2_u8, 1_u64, false)),
        _ => Err(DetectiveXError::Protocol(format!(
            "invalid ISO-8601 duration `{original}`: unexpected designator `{designator}`"
        ))),
    }
}

fn parse_iso_section(
    original: &str,
    section: &str,
    kind: IsoSection,
    total_secs: &mut u128,
    total_nanos: &mut u128,
    saw_any_component: &mut bool,
    saw_fraction: &mut bool,
) -> Result<()> {
    let mut remaining = section;
    let mut last_rank: Option<u8> = None;

    while !remaining.is_empty() {
        if *saw_fraction {
            return Err(DetectiveXError::Protocol(format!(
                "invalid ISO-8601 duration `{original}`: fractional value only allowed on smallest component"
            )));
        }

        let (int_str, after_int) = split_ascii_digits(remaining);
        if int_str.is_empty() {
            return Err(DetectiveXError::Protocol(format!(
                "invalid ISO-8601 duration `{original}`: expected digits before designator"
            )));
        }

        let (frac_str, after_frac) = if let Some(after_sep) = after_int.strip_prefix(['.', ',']) {
            let (frac, rest) = split_ascii_digits(after_sep);
            if frac.is_empty() {
                return Err(DetectiveXError::Protocol(format!(
                    "invalid ISO-8601 duration `{original}`: empty fractional part"
                )));
            }
            *saw_fraction = true;
            (Some(frac), rest)
        } else {
            (None, after_int)
        };

        let mut chars = after_frac.chars();
        let Some(designator) = chars.next() else {
            return Err(DetectiveXError::Protocol(format!(
                "invalid ISO-8601 duration `{original}`: missing trailing unit designator"
            )));
        };
        remaining = chars.as_str();

        let (rank, multiplier_secs, zero_only) = iso_component_spec(original, kind, designator)?;
        if last_rank.is_some_and(|prev| rank <= prev) {
            return Err(DetectiveXError::Protocol(format!(
                "invalid ISO-8601 duration `{original}`: duplicate or out-of-order designator"
            )));
        }
        last_rank = Some(rank);
        *saw_any_component = true;

        apply_iso_component(
            original,
            int_str,
            frac_str,
            multiplier_secs,
            zero_only,
            total_secs,
            total_nanos,
        )?;
    }

    Ok(())
}

fn apply_iso_component(
    original: &str,
    int_str: &str,
    frac_str: Option<&str>,
    multiplier_secs: u64,
    zero_only: bool,
    total_secs: &mut u128,
    total_nanos: &mut u128,
) -> Result<()> {
    let overflow_err =
        || DetectiveXError::Protocol(format!("ISO-8601 duration `{original}` overflows Duration"));

    let int_val = parse_decimal_u128(int_str).ok_or_else(overflow_err)?;
    if zero_only {
        let frac_is_zero = frac_str.is_none_or(|frac| frac.bytes().all(|byte| byte == b'0'));
        if int_val != 0 || !frac_is_zero {
            return Err(DetectiveXError::Protocol(format!(
                "unsupported non-zero calendar year/month in ISO-8601 duration `{original}`"
            )));
        }
        return Ok(());
    }

    let add_secs = int_val
        .checked_mul(u128::from(multiplier_secs))
        .ok_or_else(overflow_err)?;
    *total_secs = total_secs.checked_add(add_secs).ok_or_else(overflow_err)?;

    if let Some(frac) = frac_str {
        let (frac_secs, frac_nanos) = parse_fractional_to_secs_nanos(frac, multiplier_secs);
        *total_secs = total_secs.checked_add(frac_secs).ok_or_else(overflow_err)?;
        *total_nanos = total_nanos
            .checked_add(frac_nanos)
            .ok_or_else(overflow_err)?;
    }

    Ok(())
}

fn parse_decimal_u128(digits: &str) -> Option<u128> {
    let mut acc: u128 = 0;
    for byte in digits.bytes() {
        let digit = u128::from(char::from(byte).to_digit(10)?);
        acc = acc.checked_mul(10)?.checked_add(digit)?;
    }
    Some(acc)
}

fn scale_fraction_digits(frac: &str, target_digits: usize) -> u128 {
    let mut bytes = frac.bytes();
    let mut acc: u128 = 0;
    for _ in 0..target_digits {
        let digit = bytes
            .next()
            .and_then(|byte| char::from(byte).to_digit(10))
            .map_or(0_u128, u128::from);
        acc = acc.saturating_mul(10).saturating_add(digit);
    }
    if bytes.next().is_some_and(|byte| byte >= b'5') {
        acc = acc.saturating_add(1);
    }
    acc
}

/// Converts a fractional decimal digit string `0.<frac>` multiplied by `multiplier_secs`
/// into exact `(secs, nanos)` using integer arithmetic without `f64` precision loss.
fn parse_fractional_to_secs_nanos(frac: &str, multiplier_secs: u64) -> (u128, u128) {
    if multiplier_secs == 1 {
        // Exact 9-digit nanosecond extraction with half-up rounding on the 10th digit.
        let nanos = scale_fraction_digits(frac, 9);
        return (nanos / 1_000_000_000, nanos % 1_000_000_000);
    }

    // For larger units (M/H/D/W), scale to 18 fractional decimal digits so nanoseconds are exact
    // (10^-18 * 604_800 s = 0.6048 ps << 1 ns) without overflowing u128 (max ~6.05e23 << u128::MAX).
    let scaled = scale_fraction_digits(frac, ISO_FRACTION_SCALE_DIGITS);

    // total_nanos = round(scaled * multiplier_secs * 1e9 / 1e18) = round(scaled * multiplier_secs / 1e9)
    let numerator = scaled.saturating_mul(u128::from(multiplier_secs));
    let rounded_nanos = numerator.saturating_add(500_000_000) / 1_000_000_000;
    let secs = rounded_nanos / 1_000_000_000;
    let nanos = rounded_nanos % 1_000_000_000;
    (secs, nanos)
}

/// Scales a non-negative finite dose-rate measurement into microsieverts per hour (`µSv/h`).
///
/// Normalizes UTF-8-as-Latin-1 mojibake `'Â'` (`"ÂµSv/h"`), micro sign `'µ'` (`U+00B5`),
/// and Greek mu `'μ'` (`U+03BC`) to ASCII `'u'`, strips whitespace, and matches all 8
/// supported units case-insensitively:
/// - `nSv/h` (`* 0.001`)
/// - `uSv/h` (`* 1.0`)
/// - `mSv/h` (`* 1_000.0`)
/// - `cSv/h` (`* 10_000.0`)
/// - `Sv/h` (`* 1_000_000.0`)
/// - `uRem/h` (`* 0.01`)
/// - `mRem/h` (`* 10.0`)
/// - `rem/h` (`* 10_000.0`)
///
/// # Errors
/// Returns [`DetectiveXError::Protocol`] if `value` is negative or non-finite, `unit` is unrecognized,
/// or the scaled result overflows to non-finite.
pub fn scale_dose_rate_to_micro_sv_per_hour(value: f64, unit: &str) -> Result<f64> {
    if !value.is_finite() || value < 0.0_f64 {
        return Err(DetectiveXError::Protocol(format!(
            "invalid dose rate value `{value}`: must be finite and non-negative"
        )));
    }

    let normalized: String = unit
        .chars()
        .filter(|ch| !ch.is_whitespace() && *ch != 'Â')
        .map(|ch| match ch {
            'µ' | 'μ' => 'u',
            other => other.to_ascii_lowercase(),
        })
        .collect();

    let factor = match normalized.as_str() {
        "nsv/h" => 0.001_f64,
        "usv/h" => 1.0_f64,
        "msv/h" => 1_000.0_f64,
        "csv/h" | "rem/h" => 10_000.0_f64,
        "sv/h" => 1_000_000.0_f64,
        "urem/h" => 0.01_f64,
        "mrem/h" => 10.0_f64,
        _ => {
            return Err(DetectiveXError::Protocol(format!(
                "unsupported dose rate unit `{unit}`"
            )));
        }
    };

    let scaled = value * factor;
    if !scaled.is_finite() {
        return Err(DetectiveXError::Protocol(format!(
            "dose rate scaling overflowed for value `{value}` and unit `{unit}`"
        )));
    }
    Ok(scaled)
}

/// Validates WGS-84 geographic coordinates into a [`GpsFix`].
///
/// Returns `None` if either coordinate is absent, non-finite, outside
/// `lat ∈ [-90.0, 90.0]` / `lon ∈ [-180.0, 180.0]`, or equal to the uninitialized Null
/// Island sentinel `(0.0, 0.0)`. Valid points on the equator `(0.0, lon != 0.0)` and prime
/// meridian `(lat != 0.0, 0.0)` are accepted.
#[must_use]
pub fn parse_gps(lat: Option<f64>, lon: Option<f64>) -> Option<GpsFix> {
    let (Some(latitude), Some(longitude)) = (lat, lon) else {
        return None;
    };
    if !latitude.is_finite() || !longitude.is_finite() {
        return None;
    }
    if !(-90.0_f64..=90.0_f64).contains(&latitude) || !(-180.0_f64..=180.0_f64).contains(&longitude)
    {
        return None;
    }
    if latitude == 0.0_f64 && longitude == 0.0_f64 {
        return None;
    }
    Some(GpsFix {
        latitude,
        longitude,
    })
}

/// Validates an optional `[lat, lon]` slice into a [`GpsFix`] using [`parse_gps`].
#[must_use]
pub fn parse_gps_coords(coords: Option<&[f64]>) -> Option<GpsFix> {
    let [lat, lon, ..] = coords? else {
        return None;
    };
    parse_gps(Some(*lat), Some(*lon))
}

/// Computes dead-time percentage `((real - live) / real * 100.0).clamp(0.0, 100.0)`.
///
/// Returns `None` when `real` is zero.
#[must_use]
pub fn compute_dead_time_pct(live: Duration, real: Duration) -> Option<f64> {
    if real.is_zero() {
        return None;
    }
    let real_secs = real.as_secs_f64();
    let live_secs = live.as_secs_f64();
    if !real_secs.is_finite() || !live_secs.is_finite() || real_secs <= 0.0_f64 {
        return None;
    }
    Some(((real_secs - live_secs) / real_secs * 100.0_f64).clamp(0.0_f64, 100.0_f64))
}

// ============================================================================
// Endpoint Payload Decoders
// ============================================================================

/// Converts a finite non-negative `f64` rounded to the nearest integer in `0..=u32::MAX`.
fn rounded_f64_to_u32(val: f64) -> Option<u32> {
    if !val.is_finite() || val < 0.0_f64 {
        return None;
    }
    let rounded = val.round();
    if rounded > f64::from(u32::MAX) {
        return None;
    }
    if rounded == 0.0_f64 {
        return Some(0);
    }
    let bits = rounded.to_bits();
    let biased_exp = u32::try_from((bits >> 52_u32) & 0x7FF).ok()?;
    let exp = biased_exp.checked_sub(1023)?;
    let mantissa = (bits & ((1_u64 << 52_u32) - 1)) | (1_u64 << 52_u32);
    let shift = 52_u32.checked_sub(exp)?;
    u32::try_from(mantissa >> shift).ok()
}

/// Decodes and validates a `GET /remote/v1/instrumentStatus` JSON body.
///
/// # Errors
/// Returns [`DetectiveXError::Protocol`] if the JSON envelope is malformed or missing `InstrumentStatus`.
pub fn parse_instrument_status(body: &[u8]) -> Result<HttpInstrumentStatus> {
    let envelope: InstrumentStatusResponse = serde_json::from_slice(body).map_err(|err| {
        DetectiveXError::Protocol(format!("invalid instrumentStatus JSON payload: {err}"))
    })?;
    let dto = envelope.instrument_status;

    let battery_pct = dto
        .battery
        .filter(|val| val.is_finite() && *val >= 0.0_f64)
        .and_then(|val| rounded_f64_to_u32(val.clamp(0.0_f64, 100.0_f64)))
        .and_then(|pct| u8::try_from(pct).ok());

    let (crystal_temp_k, crystal_temp_c) = match dto.crystal_temperature {
        Some(kelvin) if kelvin.is_finite() && kelvin > 0.0_f64 => {
            (Some(kelvin), Some(kelvin - KELVIN_TO_CELSIUS_OFFSET))
        }
        _ => (None, None),
    };

    let gps = parse_gps_coords(dto.coordinates.as_deref());

    Ok(HttpInstrumentStatus {
        battery_pct,
        crystal_temp_c,
        crystal_temp_k,
        gps,
    })
}

/// Decodes and validates a `GET /remote/v1/calibration` JSON body.
///
/// Verifies that `Model` is `"Polynomial"` (ASCII case-insensitive) and `Coefficients` is a
/// non-empty list of finite ascending polynomial coefficients `[a0, a1, ...]` in keV.
///
/// # Errors
/// Returns [`DetectiveXError::Protocol`] if the JSON is malformed, the model is not `"Polynomial"`,
/// or coefficients are empty or non-finite.
pub fn parse_calibration(body: &[u8]) -> Result<Calibration> {
    let envelope: CalibrationResponse = serde_json::from_slice(body).map_err(|err| {
        DetectiveXError::Protocol(format!("invalid calibration JSON payload: {err}"))
    })?;
    let eq = envelope.calibration_type.equation_model;
    let model = eq.model.trim();
    if !model.eq_ignore_ascii_case("polynomial") {
        return Err(DetectiveXError::Protocol(format!(
            "unsupported calibration model `{model}` (expected `Polynomial`)"
        )));
    }
    if eq.coefficients.is_empty() {
        return Err(DetectiveXError::Protocol(
            "calibration polynomial coefficients must not be empty".to_owned(),
        ));
    }
    if eq.coefficients.iter().any(|coeff| !coeff.is_finite()) {
        return Err(DetectiveXError::Protocol(
            "calibration polynomial contains non-finite coefficient".to_owned(),
        ));
    }
    Ok(Calibration {
        model: model.to_owned(),
        coefficients: eq.coefficients,
    })
}

/// Decodes and validates a `GET /remote/v1/measurement/spectrum` JSON body.
///
/// Validates non-empty finite channel counts in `0.0..=u32::MAX`, parses ISO-8601
/// `LiveTime` and `RealTime`, computes dead-time percentage, and populates both the
/// unified [`Spectrum`] and verbatim `f64` [`HttpSpectrum::raw_channel_data`].
///
/// # Errors
/// Returns [`DetectiveXError::Protocol`] if the JSON is malformed, `ChannelData` is empty or contains
/// negative/non-finite/out-of-range counts, or `LiveTime`/`RealTime` is invalid ISO-8601.
pub fn parse_spectrum(body: &[u8], calibration: Option<Calibration>) -> Result<HttpSpectrum> {
    let envelope: SpectrumResponse = serde_json::from_slice(body).map_err(|err| {
        DetectiveXError::Protocol(format!("invalid spectrum JSON payload: {err}"))
    })?;
    let dto = envelope.measurement.spectrum;
    if dto.channel_data.is_empty() {
        return Err(DetectiveXError::Protocol(
            "spectrum ChannelData must not be empty".to_owned(),
        ));
    }

    let mut counts = Vec::with_capacity(dto.channel_data.len());
    for (idx, &val) in dto.channel_data.iter().enumerate() {
        let count = rounded_f64_to_u32(val).ok_or_else(|| {
            DetectiveXError::Protocol(format!("invalid spectrum count `{val}` at channel {idx}"))
        })?;
        counts.push(count);
    }

    let live_time = parse_iso_duration(&dto.live_time)?;
    let real_time = parse_iso_duration(&dto.real_time)?;
    let dead_time_pct = compute_dead_time_pct(live_time, real_time);
    let roi_flags = vec![false; counts.len()];

    let spectrum = Spectrum {
        start_channel: 0,
        counts,
        roi_flags,
        live_time: Some(live_time),
        real_time: Some(real_time),
    };

    Ok(HttpSpectrum {
        spectrum,
        raw_channel_data: dto.channel_data,
        live_time,
        real_time,
        dead_time_pct,
        calibration,
    })
}

/// Extracts required Gamma and optional Neutron [`DoseCountRate`] telemetry from a
/// decoded [`DoseCountRateResponse`].
///
/// - Requires a `"Gamma"` / `"Current"` entry with valid `"cps"` `CountRate` and at least one
///   scalable `DoseRate` entry.
/// - Optionally extracts a `"Neutron"` / `"Current"` entry when present; handles absent or
///   `null` Neutron entries gracefully, and defaults Neutron dose rate to `0.0 µSv/h` if its
///   `DoseRate` array is omitted or empty while validating any supplied dose-rate entries.
///
/// # Errors
/// Returns [`DetectiveXError::Protocol`] if the required Gamma entry is missing or any matched entry
/// has invalid units or negative/non-finite readings.
pub fn extract_dose_count_rate(response: &DoseCountRateResponse) -> Result<DoseCountRate> {
    let entries = &response.measurement.count_dose_data;

    let gamma_entry = entries
        .iter()
        .flatten()
        .find(|entry| {
            entry.detector_type.trim().eq_ignore_ascii_case("gamma")
                && entry.remark.trim().eq_ignore_ascii_case("current")
        })
        .ok_or_else(|| {
            DetectiveXError::Protocol(
                "doseCountRate payload missing required Gamma/Current entry".to_owned(),
            )
        })?;

    let gamma = extract_channel_rate(gamma_entry, true)?;

    let neutron_entry = entries.iter().flatten().find(|entry| {
        entry.detector_type.trim().eq_ignore_ascii_case("neutron")
            && entry.remark.trim().eq_ignore_ascii_case("current")
    });

    let neutron = match neutron_entry {
        Some(entry) => Some(extract_channel_rate(entry, false)?),
        None => None,
    };

    Ok(DoseCountRate { gamma, neutron })
}

/// Decodes and validates a `GET /remote/v1/measurement/doseCountRate` JSON body.
///
/// # Errors
/// Returns [`DetectiveXError::Protocol`] if the JSON envelope is malformed or fails
/// [`extract_dose_count_rate`] validation.
pub fn parse_dose_count_rate(body: &[u8]) -> Result<DoseCountRate> {
    let envelope: DoseCountRateResponse = serde_json::from_slice(body).map_err(|err| {
        DetectiveXError::Protocol(format!("invalid doseCountRate JSON payload: {err}"))
    })?;
    extract_dose_count_rate(&envelope)
}

fn extract_channel_rate(entry: &CountDoseEntryDto, require_dose_rate: bool) -> Result<ChannelRate> {
    let count_rate = entry.count_rate.as_ref().ok_or_else(|| {
        DetectiveXError::Protocol(format!(
            "doseCountRate {} entry missing CountRate",
            entry.detector_type
        ))
    })?;

    if !count_rate.unit.trim().eq_ignore_ascii_case("cps") {
        return Err(DetectiveXError::Protocol(format!(
            "unsupported {} CountRate unit `{}` (expected `cps`)",
            entry.detector_type, count_rate.unit
        )));
    }
    if !count_rate.value.is_finite() || count_rate.value < 0.0_f64 {
        return Err(DetectiveXError::Protocol(format!(
            "invalid {} CountRate value `{}`",
            entry.detector_type, count_rate.value
        )));
    }

    let dose_entries = entry.dose_rate.as_deref().unwrap_or(&[]);
    let dose_rate_usv_h = if dose_entries.is_empty() {
        if require_dose_rate {
            return Err(DetectiveXError::Protocol(format!(
                "doseCountRate {} entry missing DoseRate entries",
                entry.detector_type
            )));
        }
        0.0_f64
    } else {
        let mut first_valid = None;
        let mut last_err = None;
        for item in dose_entries {
            match scale_dose_rate_to_micro_sv_per_hour(item.value, &item.unit) {
                Ok(scaled) => {
                    first_valid = Some(scaled);
                    break;
                }
                Err(err) => {
                    last_err = Some(err);
                }
            }
        }
        match first_valid {
            Some(scaled) => scaled,
            None => {
                return Err(last_err.unwrap_or_else(|| {
                    DetectiveXError::Protocol(format!(
                        "doseCountRate {} entry had no scalable DoseRate",
                        entry.detector_type
                    ))
                }));
            }
        }
    };

    Ok(ChannelRate {
        count_rate_cps: count_rate.value,
        dose_rate_usv_h,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_and_port_match_protocol_spec() {
        assert_eq!(DEFAULT_HTTP_PORT, 80);
        assert_eq!(endpoints::INSTRUMENT_STATUS, "/remote/v1/instrumentStatus");
        assert_eq!(endpoints::CALIBRATION, "/remote/v1/calibration");
        assert_eq!(endpoints::SPECTRUM, "/remote/v1/measurement/spectrum");
        assert_eq!(
            endpoints::DOSE_COUNT_RATE,
            "/remote/v1/measurement/doseCountRate"
        );
        assert_eq!(endpoints::ACQ_START, "/remote/v1/remote/acq/start");
        assert_eq!(endpoints::ACQ_STOP, "/remote/v1/remote/acq/stop");
        assert_eq!(endpoints::ACQ_CLEAR, "/remote/v1/remote/acq/clear");
        assert_eq!(normalize_base_url("192.168.1.50/"), "http://192.168.1.50");
    }

    #[test]
    fn parse_iso_duration_accepts_valid_inputs_with_exact_nanoseconds() {
        assert_eq!(parse_iso_duration("PT0S").unwrap(), Duration::ZERO);
        assert_eq!(parse_iso_duration("P0Y").unwrap(), Duration::ZERO);
        assert_eq!(parse_iso_duration("P0M").unwrap(), Duration::ZERO);
        assert_eq!(
            parse_iso_duration("P0Y0MT10S").unwrap(),
            Duration::from_secs(10)
        );
        assert_eq!(
            parse_iso_duration("P0Y0M1D").unwrap(),
            Duration::from_secs(86_400)
        );
        assert_eq!(
            parse_iso_duration("PT12.5S").unwrap(),
            Duration::new(12, 500_000_000)
        );
        assert_eq!(
            parse_iso_duration("PT12,5S").unwrap(),
            Duration::new(12, 500_000_000)
        );
        assert_eq!(
            parse_iso_duration("  +pt42.25s  ").unwrap(),
            Duration::new(42, 250_000_000)
        );
        assert_eq!(
            parse_iso_duration("P1W2DT3H4M5.123456789S").unwrap(),
            Duration::new(604_800 + 2 * 86_400 + 3 * 3_600 + 4 * 60 + 5, 123_456_789)
        );
        // Sub-nanosecond half-up rounding carries cleanly into seconds.
        assert_eq!(
            parse_iso_duration("PT0.9999999996S").unwrap(),
            Duration::from_secs(1)
        );
        // Fractional minutes/hours on smallest specified component.
        assert_eq!(
            parse_iso_duration("PT1.5M").unwrap(),
            Duration::from_secs(90)
        );
        assert_eq!(
            parse_iso_duration("PT1,5H").unwrap(),
            Duration::from_secs(5_400)
        );
    }

    #[test]
    fn parse_iso_duration_rejects_invalid_ambiguous_and_overflowing_inputs() {
        let invalid_cases = [
            "",
            "   ",
            "P",
            "PT",
            "+P",
            "-PT1S",
            "PT-1S",
            "P-1D",
            "P1Y",
            "P1M",
            "P0.5Y",
            "P0Y2MT1S",
            "PT1S2S",
            "PT1M2M",
            "PT1S2M",
            "PT1M2H",
            "P1D2W",
            "P1DT2HT3S",
            "PT1Sextra",
            "PT10",
            "P5",
            "PT.5S",
            "PT1.S",
            "PT1,S",
            "PT1.2.3S",
            "PT1.5H30M",
            "PT1X",
            "P1X",
            "10S",
            "PT99999999999999999999999999S",
            "P999999999999999999W",
            "PT18446744073709551615.9999999996S",
        ];
        // Boundary: exact Duration::MAX and sub-microsecond fractional weeks.
        assert_eq!(
            parse_iso_duration("PT18446744073709551615.999999999S").unwrap(),
            Duration::MAX
        );
        assert_eq!(
            parse_iso_duration("P0.0000000000005W").unwrap(),
            Duration::from_nanos(302)
        );
        for case in invalid_cases {
            let res = parse_iso_duration(case);
            assert!(
                matches!(res, Err(DetectiveXError::Protocol(_))),
                "expected DetectiveXError::Protocol for `{case}`, got {res:?}"
            );
        }
    }

    #[test]
    fn scale_dose_rate_handles_all_8_units_mojibake_and_invalid_inputs() {
        let cases = [
            (1000.0_f64, "nSv/h", 1.0_f64),
            (500.0_f64, "NSV/H", 0.5_f64),
            (0.15_f64, "uSv/h", 0.15_f64),
            (0.15_f64, "µSv/h", 0.15_f64),  // U+00B5 micro sign
            (0.15_f64, "μSv/h", 0.15_f64),  // U+03BC Greek small mu
            (0.15_f64, "ÂµSv/h", 0.15_f64), // UTF-8-as-Latin-1 mojibake
            (0.15_f64, "  ÂμSv/h  ", 0.15_f64),
            (2.5_f64, "mSv/h", 2_500.0_f64),
            (1.2_f64, "cSv/h", 12_000.0_f64),
            (0.003_f64, "Sv/h", 3_000.0_f64),
            (100.0_f64, "uRem/h", 1.0_f64),
            (100.0_f64, "µRem/h", 1.0_f64),
            (100.0_f64, "Âµrem/h", 1.0_f64),
            (2.0_f64, "mRem/h", 20.0_f64),
            (0.5_f64, "rem/h", 5_000.0_f64),
            (0.0_f64, "uSv/h", 0.0_f64),
        ];
        for (val, unit, expected) in cases {
            let got = scale_dose_rate_to_micro_sv_per_hour(val, unit).unwrap();
            assert!(
                (got - expected).abs() < 1e-9_f64,
                "unit `{unit}`: expected {expected}, got {got}"
            );
        }

        // Invalid values and unknown units rejected.
        assert!(matches!(
            scale_dose_rate_to_micro_sv_per_hour(f64::NAN, "uSv/h"),
            Err(DetectiveXError::Protocol(_))
        ));
        assert!(matches!(
            scale_dose_rate_to_micro_sv_per_hour(f64::INFINITY, "uSv/h"),
            Err(DetectiveXError::Protocol(_))
        ));
        assert!(matches!(
            scale_dose_rate_to_micro_sv_per_hour(-0.1, "uSv/h"),
            Err(DetectiveXError::Protocol(_))
        ));
        assert!(matches!(
            scale_dose_rate_to_micro_sv_per_hour(1.0, "R/h"),
            Err(DetectiveXError::Protocol(_))
        ));
        assert!(matches!(
            scale_dose_rate_to_micro_sv_per_hour(1.0, "cps"),
            Err(DetectiveXError::Protocol(_))
        ));
        assert!(matches!(
            scale_dose_rate_to_micro_sv_per_hour(f64::MAX, "Sv/h"),
            Err(DetectiveXError::Protocol(_))
        ));
    }

    #[test]
    fn parse_gps_accepts_equator_and_prime_meridian_and_rejects_null_island_and_invalid() {
        assert_eq!(
            parse_gps(Some(0.0_f64), Some(-0.1_f64)),
            Some(GpsFix {
                latitude: 0.0,
                longitude: -0.1,
            })
        );
        assert_eq!(
            parse_gps(Some(51.5_f64), Some(0.0_f64)),
            Some(GpsFix {
                latitude: 51.5,
                longitude: 0.0,
            })
        );
        assert_eq!(
            parse_gps(Some(-90.0_f64), Some(180.0_f64)),
            Some(GpsFix {
                latitude: -90.0,
                longitude: 180.0,
            })
        );

        assert_eq!(parse_gps(Some(0.0_f64), Some(0.0_f64)), None);
        assert_eq!(parse_gps(Some(-0.0_f64), Some(0.0_f64)), None);
        assert_eq!(parse_gps(None, Some(10.0_f64)), None);
        assert_eq!(parse_gps(Some(10.0_f64), None), None);
        assert_eq!(parse_gps(Some(90.001_f64), Some(0.0_f64)), None);
        assert_eq!(parse_gps(Some(-90.001_f64), Some(0.0_f64)), None);
        assert_eq!(parse_gps(Some(0.0_f64), Some(180.001_f64)), None);
        assert_eq!(parse_gps(Some(0.0_f64), Some(-180.001_f64)), None);
        assert_eq!(parse_gps(Some(f64::NAN), Some(1.0_f64)), None);
        assert_eq!(parse_gps(Some(1.0_f64), Some(f64::INFINITY)), None);
        assert_eq!(parse_gps_coords(Some(&[52.52_f64])), None);
    }

    #[test]
    fn compute_dead_time_pct_clamps_and_handles_zero_real_time() {
        assert_eq!(compute_dead_time_pct(Duration::ZERO, Duration::ZERO), None);
        assert_eq!(
            compute_dead_time_pct(Duration::from_secs(5), Duration::ZERO),
            None
        );
        let dt = compute_dead_time_pct(Duration::from_secs(9), Duration::from_secs(10)).unwrap();
        assert!((dt - 10.0).abs() < 1e-12_f64);
        // Live > Real clamps to 0.0
        assert_eq!(
            compute_dead_time_pct(Duration::from_secs(11), Duration::from_secs(10)),
            Some(0.0_f64)
        );
        // Zero live time gives 100.0
        assert_eq!(
            compute_dead_time_pct(Duration::ZERO, Duration::from_secs(10)),
            Some(100.0_f64)
        );
    }

    #[test]
    fn parse_instrument_status_fixture_and_edge_cases() {
        let json = br#"{
            "InstrumentStatus": {
                "Battery": 87.6,
                "CrystalTemperature": 298.15,
                "Coordinates": [52.52, 13.405]
            }
        }"#;
        let st = parse_instrument_status(json).unwrap();
        assert_eq!(st.battery_pct, Some(88));
        assert!((st.crystal_temp_k.unwrap() - 298.15).abs() < 1e-12_f64);
        assert!((st.crystal_temp_c.unwrap() - 25.0).abs() < 1e-9_f64);
        assert_eq!(
            st.gps,
            Some(GpsFix {
                latitude: 52.52,
                longitude: 13.405
            })
        );
        let tel = st.to_crystal_telemetry();
        assert_eq!(tel.battery_pct, Some(88));
        assert_eq!(tel.gps, st.gps);

        // Negative battery, zero Kelvin, and Null Island become None.
        let edge = br#"{
            "InstrumentStatus": {
                "Battery": -5.0,
                "CrystalTemperature": 0.0,
                "Coordinates": [0.0, 0.0]
            }
        }"#;
        let st_edge = parse_instrument_status(edge).unwrap();
        assert_eq!(st_edge.battery_pct, None);
        assert_eq!(st_edge.crystal_temp_k, None);
        assert_eq!(st_edge.crystal_temp_c, None);
        assert_eq!(st_edge.gps, None);

        // Battery > 100 clamps to 100; omitted fields yield None.
        let clamped = br#"{ "InstrumentStatus": { "Battery": 105.4 } }"#;
        let st_clamped = parse_instrument_status(clamped).unwrap();
        assert_eq!(st_clamped.battery_pct, Some(100));
        assert_eq!(st_clamped.crystal_temp_k, None);
        assert_eq!(st_clamped.crystal_temp_c, None);
        assert_eq!(st_clamped.gps, None);

        // Missing InstrumentStatus key rejected.
        assert!(matches!(
            parse_instrument_status(b"{}"),
            Err(DetectiveXError::Protocol(_))
        ));
    }

    #[test]
    fn parse_calibration_validates_polynomial_ascending_order_and_rejects_invalid() {
        let json = br#"{
            "CalibrationType": {
                "EquationModel": {
                    "Model": "Polynomial",
                    "Coefficients": [0.12, 0.1831, 1.2e-7]
                }
            }
        }"#;
        let cal = parse_calibration(json).unwrap();
        assert_eq!(cal.model, "Polynomial");
        assert_eq!(cal.coefficients, vec![0.12_f64, 0.183_1_f64, 1.2e-7_f64]);
        assert_eq!(
            cal.coefficients_descending(),
            vec![1.2e-7_f64, 0.183_1_f64, 0.12_f64]
        );
        let expected_kev =
            1.2e-7_f64.mul_add(10_000.0_f64, 0.183_1_f64.mul_add(100.0_f64, 0.12_f64));
        assert!((cal.eval_kev(100.0) - expected_kev).abs() < 1e-12_f64);

        // Case-insensitive model check
        let lower = br#"{
            "CalibrationType": {
                "EquationModel": {
                    "Model": "  polynomial ",
                    "Coefficients": [0.0, 0.5]
                }
            }
        }"#;
        assert_eq!(
            parse_calibration(lower).unwrap().coefficients,
            vec![0.0_f64, 0.5_f64]
        );

        // Unsupported model rejected
        let bad_model = br#"{
            "CalibrationType": {
                "EquationModel": {
                    "Model": "Spline",
                    "Coefficients": [0.0, 0.5]
                }
            }
        }"#;
        assert!(matches!(
            parse_calibration(bad_model),
            Err(DetectiveXError::Protocol(_))
        ));

        // Empty coefficients rejected
        let empty = br#"{
            "CalibrationType": {
                "EquationModel": {
                    "Model": "Polynomial",
                    "Coefficients": []
                }
            }
        }"#;
        assert!(matches!(
            parse_calibration(empty),
            Err(DetectiveXError::Protocol(_))
        ));
    }

    #[test]
    fn parse_spectrum_decodes_counts_durations_and_dead_time() {
        let json = br#"{
            "Measurement": {
                "Spectrum": {
                    "ChannelData": [0.0, 4.0, 12.6, 100.0],
                    "LiveTime": "PT42,5S",
                    "RealTime": "PT50.0S"
                }
            }
        }"#;
        let spec = parse_spectrum(json, None).unwrap();
        assert_eq!(spec.len(), 4);
        assert!(!spec.is_empty());
        assert_eq!(
            spec.raw_channel_data,
            vec![0.0_f64, 4.0_f64, 12.6_f64, 100.0_f64]
        );
        assert_eq!(spec.spectrum.counts, vec![0, 4, 13, 100]);
        assert_eq!(spec.spectrum.roi_flags, vec![false; 4]);
        assert_eq!(spec.live_time, Duration::new(42, 500_000_000));
        assert_eq!(spec.real_time, Duration::from_secs(50));
        assert_eq!(spec.spectrum.live_time, Some(spec.live_time));
        assert_eq!(spec.spectrum.real_time, Some(spec.real_time));
        assert!((spec.dead_time_pct.unwrap() - 15.0).abs() < 1e-9_f64);

        // Empty ChannelData rejected
        let empty = br#"{
            "Measurement": {
                "Spectrum": {
                    "ChannelData": [],
                    "LiveTime": "PT1S",
                    "RealTime": "PT1S"
                }
            }
        }"#;
        assert!(matches!(
            parse_spectrum(empty, None),
            Err(DetectiveXError::Protocol(_))
        ));

        // Negative channel count rejected
        let neg = br#"{
            "Measurement": {
                "Spectrum": {
                    "ChannelData": [1.0, -2.0],
                    "LiveTime": "PT1S",
                    "RealTime": "PT1S"
                }
            }
        }"#;
        assert!(matches!(
            parse_spectrum(neg, None),
            Err(DetectiveXError::Protocol(_))
        ));

        // Channel count exceeding u32::MAX rejected
        let overflow = br#"{
            "Measurement": {
                "Spectrum": {
                    "ChannelData": [1.0, 5000000000.0],
                    "LiveTime": "PT1S",
                    "RealTime": "PT1S"
                }
            }
        }"#;
        assert!(matches!(
            parse_spectrum(overflow, None),
            Err(DetectiveXError::Protocol(_))
        ));
    }

    #[test]
    fn parse_dose_count_rate_handles_gamma_only_neutron_present_null_and_unit_fallback() {
        // Gamma + Neutron (with mojibake unit and fallback over unrecognized first dose entry)
        let both = br#"{
            "Measurement": {
                "CountDoseData": [
                    {
                        "DetectorType": "Gamma",
                        "Remark": "Current",
                        "DoseRate": [
                            { "unit": "R/h", "value": 1.0 },
                            { "unit": "\u00c2\u00b5Sv/h", "value": 0.25 }
                        ],
                        "CountRate": { "unit": "CPS", "value": 88.5 }
                    },
                    {
                        "DetectorType": "Neutron",
                        "Remark": "Current",
                        "DoseRate": [
                            { "unit": "mRem/h", "value": 0.05 }
                        ],
                        "CountRate": { "unit": "cps", "value": 2.0 }
                    }
                ]
            }
        }"#;
        let parsed = parse_dose_count_rate(both).unwrap();
        assert!((parsed.gamma.count_rate_cps - 88.5).abs() < 1e-12_f64);
        assert!((parsed.gamma.dose_rate_usv_h - 0.25).abs() < 1e-12_f64);
        let neutron = parsed.neutron.unwrap();
        assert!((neutron.count_rate_cps - 2.0).abs() < 1e-12_f64);
        assert!((neutron.dose_rate_usv_h - 0.5).abs() < 1e-12_f64);

        // Gamma-only with null Neutron slot in array
        let gamma_only = br#"{
            "Measurement": {
                "CountDoseData": [
                    {
                        "DetectorType": "Gamma",
                        "Remark": "Current",
                        "DoseRate": [{ "unit": "nSv/h", "value": 150.0 }],
                        "CountRate": { "unit": "cps", "value": 42.0 }
                    },
                    null
                ]
            }
        }"#;
        let parsed_g = parse_dose_count_rate(gamma_only).unwrap();
        assert!((parsed_g.gamma.dose_rate_usv_h - 0.15).abs() < 1e-12_f64);
        assert_eq!(parsed_g.neutron, None);

        // Neutron present with absent DoseRate defaults dose rate to 0.0
        let neutron_no_dose = br#"{
            "Measurement": {
                "CountDoseData": [
                    {
                        "DetectorType": "Gamma",
                        "Remark": "Current",
                        "DoseRate": [{ "unit": "uSv/h", "value": 0.1 }],
                        "CountRate": { "unit": "cps", "value": 10.0 }
                    },
                    {
                        "DetectorType": "Neutron",
                        "Remark": "Current",
                        "CountRate": { "unit": "cps", "value": 1.25 }
                    }
                ]
            }
        }"#;
        let parsed_nd = parse_dose_count_rate(neutron_no_dose).unwrap();
        assert_eq!(parsed_nd.neutron.unwrap().count_rate_cps, 1.25_f64);
        assert_eq!(parsed_nd.neutron.unwrap().dose_rate_usv_h, 0.0_f64);

        // Missing Gamma entry rejected
        let missing_gamma = br#"{ "Measurement": { "CountDoseData": [] } }"#;
        assert!(matches!(
            parse_dose_count_rate(missing_gamma),
            Err(DetectiveXError::Protocol(_))
        ));

        // Bad CountRate unit rejected
        let bad_cps = br#"{
            "Measurement": {
                "CountDoseData": [
                    {
                        "DetectorType": "Gamma",
                        "Remark": "Current",
                        "DoseRate": [{ "unit": "uSv/h", "value": 0.1 }],
                        "CountRate": { "unit": "cpm", "value": 600.0 }
                    }
                ]
            }
        }"#;
        assert!(matches!(
            parse_dose_count_rate(bad_cps),
            Err(DetectiveXError::Protocol(_))
        ));
    }

    #[test]
    fn map_http_status_maps_success_already_acquiring_transient_and_fatal_codes() {
        assert_eq!(
            map_http_status(&HttpResponse {
                status: 200,
                body: Vec::new(),
            })
            .ok(),
            Some(())
        );
        assert_eq!(
            map_http_status(&HttpResponse {
                status: 204,
                body: Vec::new(),
            })
            .ok(),
            Some(())
        );

        assert!(matches!(
            map_http_status(&HttpResponse {
                status: 409,
                body: b"already running".to_vec(),
            }),
            Err(DetectiveXError::AlreadyAcquiring)
        ));
        assert!(matches!(
            map_http_status(&HttpResponse {
                status: 423,
                body: b"locked".to_vec(),
            }),
            Err(DetectiveXError::AlreadyAcquiring)
        ));

        for status in [429, 502, 503, 504] {
            let err = map_http_status(&HttpResponse {
                status,
                body: b"temporary failure".to_vec(),
            })
            .unwrap_err();
            assert!(matches!(
                err,
                DetectiveXError::Http {
                    status: Some(code),
                    retryable: true,
                    ..
                } if code == status
            ));
        }

        for status in [400, 401, 403, 404, 500] {
            let err = map_http_status(&HttpResponse {
                status,
                body: Vec::new(),
            })
            .unwrap_err();
            assert!(matches!(
                err,
                DetectiveXError::Http {
                    status: Some(code),
                    retryable: false,
                    ..
                } if code == status
            ));
        }
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serde_round_trip_covers_http_domain_types() {
        let status = HttpInstrumentStatus {
            battery_pct: Some(88),
            crystal_temp_c: Some(-188.0_f64),
            crystal_temp_k: Some(85.15_f64),
            gps: Some(GpsFix {
                latitude: 52.52_f64,
                longitude: 13.405_f64,
            }),
        };
        assert_eq!(
            serde_json::from_str::<HttpInstrumentStatus>(&serde_json::to_string(&status).unwrap())
                .unwrap(),
            status
        );

        let spec = HttpSpectrum {
            spectrum: Spectrum {
                start_channel: 0,
                counts: vec![1, 2, 3],
                roi_flags: vec![false, false, false],
                live_time: Some(Duration::from_secs(9)),
                real_time: Some(Duration::from_secs(10)),
            },
            raw_channel_data: vec![1.0_f64, 2.0_f64, 3.0_f64],
            live_time: Duration::from_secs(9),
            real_time: Duration::from_secs(10),
            dead_time_pct: Some(10.0_f64),
            calibration: Some(Calibration {
                model: "Polynomial".to_owned(),
                coefficients: vec![0.1_f64, 0.2_f64],
            }),
        };
        assert_eq!(
            serde_json::from_str::<HttpSpectrum>(&serde_json::to_string(&spec).unwrap()).unwrap(),
            spec
        );
    }
}
