//! FLIR `identiFINDER` R400 HTTP/SignalR DTOs and SSE stream line parser.

/// HTTP endpoint paths for the `identiFINDER` R400 virtual PHA interface.
pub mod endpoints {
    /// Command endpoint accepting `?action=<Start|Stop|Clear|Identify|Save>`.
    pub const API: &str = "/virtualPha/api/";
    /// Server-Sent Events / `SignalR` telemetry stream endpoint.
    pub const SIGNALR: &str = "/virtualPha/signalR";
}

use serde::Deserialize;

/// Default MCA channel count for the `identiFINDER` R400.
pub const DEFAULT_CHANNELS: usize = 1024;

/// Miscellaneous telemetry fields embedded in a [`SignalRPayload`].
#[derive(Debug, Deserialize, Default)]
pub struct MiscDto {
    /// Current acquisition mode string (e.g. `"Finder"`, `"Ident"`).
    #[serde(rename = "AcquisitionMode")]
    pub acquisition_mode: Option<String>,
    /// Dose rate as a JSON number or unit-suffixed string (e.g. `"0.12 µSv/h"`).
    #[serde(rename = "DoseRate")]
    pub dose_rate: Option<serde_json::Value>,
    /// Gamma count rate as a JSON number or unit-suffixed string (e.g. `"1.5 kcps"`).
    #[serde(rename = "GammaRate")]
    pub gamma_rate: Option<serde_json::Value>,
    /// Live acquisition time as a JSON number or unit-suffixed string (e.g. `"54.0 s"`).
    #[serde(rename = "LiveTime")]
    pub live_time: Option<serde_json::Value>,
    /// Optional instrument location label.
    #[serde(rename = "Location")]
    pub location: Option<String>,
    /// Real acquisition time as a JSON number or unit-suffixed string.
    #[serde(rename = "RealTime")]
    pub real_time: Option<serde_json::Value>,
}

/// `SignalR` message envelope containing zero or more [`SignalRPayload`] entries.
#[derive(Debug, Deserialize)]
pub struct SignalRMessage {
    /// Array of hub message payloads (`"M"`).
    #[serde(rename = "M")]
    pub messages: Option<Vec<SignalRPayload>>,
}

/// Single telemetry/spectrum payload inside a [`SignalRMessage`].
#[derive(Debug, Deserialize)]
pub struct SignalRPayload {
    /// Optional real-time and timing metadata.
    #[serde(rename = "Misc")]
    pub misc: Option<MiscDto>,
    /// Whether spectrum acquisition is currently running.
    #[serde(default)]
    pub running: bool,
    /// Optional 1024-channel gamma spectrum counts.
    #[serde(rename = "Spectrum")]
    pub spectrum: Option<Vec<f64>>,
    /// Whether the instrument marked this payload as valid.
    #[serde(default)]
    pub success: bool,
}

/// Extract a leading floating-point value (including scientific notation) and the trimmed unit suffix.
fn extract_float_and_unit(raw: &str) -> Option<(f64, &str)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let bytes = trimmed.as_bytes();
    let mut idx = 0_usize;

    if bytes
        .get(idx)
        .is_some_and(|byte| matches!(byte, b'+' | b'-'))
    {
        idx = idx.saturating_add(1);
    }

    let mut saw_digit = false;
    while bytes.get(idx).is_some_and(u8::is_ascii_digit) {
        saw_digit = true;
        idx = idx.saturating_add(1);
    }

    if bytes.get(idx).copied() == Some(b'.') {
        idx = idx.saturating_add(1);
        while bytes.get(idx).is_some_and(u8::is_ascii_digit) {
            saw_digit = true;
            idx = idx.saturating_add(1);
        }
    }

    if !saw_digit {
        return None;
    }

    // Optional exponent (`e`/`E` followed by optional sign and at least one digit).
    if bytes
        .get(idx)
        .is_some_and(|byte| matches!(byte, b'e' | b'E'))
    {
        let mut exp_idx = idx.saturating_add(1);
        if bytes
            .get(exp_idx)
            .is_some_and(|byte| matches!(byte, b'+' | b'-'))
        {
            exp_idx = exp_idx.saturating_add(1);
        }
        let exp_digits_start = exp_idx;
        while bytes.get(exp_idx).is_some_and(u8::is_ascii_digit) {
            exp_idx = exp_idx.saturating_add(1);
        }
        if exp_idx > exp_digits_start {
            idx = exp_idx;
        }
    }

    let (num_str, unit_raw) = trimmed.split_at_checked(idx)?;
    let val: f64 = num_str.parse().ok()?;
    if !val.is_finite() {
        return None;
    }
    Some((val, unit_raw.trim()))
}

/// Parses an optional dose-rate field into `µSv/h`, supporting `Sv/h`, `rem/h`, `Gy/h`, and `R/h`.
///
/// Returns `None` when `val` is `None` or `Null`, or `Some(f64::NAN)` if the string cannot be parsed
/// or carries an unrecognized non-empty unit (preventing silent `1.0x` unit misinterpretation).
#[must_use]
pub fn parse_dose_rate_usv_h(val: Option<&serde_json::Value>) -> Option<f64> {
    match val {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::Number(num)) => Some(
            num.as_f64()
                .filter(|rate| rate.is_finite() && *rate >= 0.0_f64)
                .unwrap_or(f64::NAN),
        ),
        Some(serde_json::Value::String(text)) => {
            let Some((num, unit)) = extract_float_and_unit(text) else {
                return Some(f64::NAN);
            };
            if num < 0.0_f64 {
                return Some(f64::NAN);
            }
            if unit.is_empty() {
                return Some(num);
            }
            if let Some(scaled) = crate::driver::scale_dose_rate_to_micro_sv_per_hour(num, unit) {
                return Some(scaled);
            }
            let normalized = unit
                .trim()
                .replace('Â', "")
                .replace(['\u{00B5}', '\u{03BC}'], "u")
                .to_ascii_lowercase()
                .replace(' ', "");
            let factor = match normalized.as_str() {
                "ngy/h" | "ngy/hr" => 1e-3,
                "ugy/h" | "ugy/hr" => 1.0,
                "mgy/h" | "mgy/hr" => 1e3,
                "gy/h" | "gy/hr" => 1e6,
                "ur/h" | "ur/hr" => 0.01,
                "mr/h" | "mr/hr" => 10.0,
                "r/h" | "r/hr" => 10_000.0,
                _ => return Some(f64::NAN),
            };
            let result = num * factor;
            Some(if result.is_finite() { result } else { f64::NAN })
        }
        Some(_) => Some(f64::NAN),
    }
}

/// Parses an optional gamma count-rate field into `cps`, distinguishing `Mcps` (`10^6`) from `mcps` (`10^-3`).
///
/// Returns `None` when `val` is `None` or `Null`, or `Some(0.0)` / `None` on malformed values.
#[must_use]
pub fn parse_count_rate_cps(val: Option<&serde_json::Value>) -> Option<f64> {
    match val {
        Some(serde_json::Value::Number(num)) => num
            .as_f64()
            .filter(|rate| rate.is_finite() && *rate >= 0.0_f64),
        Some(serde_json::Value::String(text)) => {
            let (num, unit) = extract_float_and_unit(text)?;
            if num < 0.0_f64 {
                return None;
            }
            let cleaned = unit.trim().replace(['Â', ' '], "");
            let factor = if cleaned.is_empty() || cleaned.eq_ignore_ascii_case("cps") {
                1.0
            } else if cleaned == "Mcps" || cleaned == "MCPS" {
                1e6
            } else if cleaned == "mcps" {
                1e-3
            } else if cleaned.eq_ignore_ascii_case("kcps") {
                1e3
            } else if cleaned.eq_ignore_ascii_case("cpm") {
                1.0 / 60.0
            } else if cleaned.eq_ignore_ascii_case("kcpm") {
                1000.0 / 60.0
            } else {
                return None;
            };
            let result = num * factor;
            result.is_finite().then_some(result)
        }
        None | Some(_) => None,
    }
}

/// Extracts a leading floating-point value and normalizes SI dose-rate units (`nSv/h`,
/// `µSv/h`, `mSv/h`, `Sv/h`) to `µSv/h` and count-rate units (`cps`, `kcps`, `Mcps`, `cpm`) to `cps`.
#[must_use]
pub fn parse_leading_number(val: Option<&serde_json::Value>) -> f64 {
    if let Some(cps) = parse_count_rate_cps(val) {
        return cps;
    }
    parse_dose_rate_usv_h(val)
        .filter(|rate| rate.is_finite())
        .unwrap_or(0.0)
}

/// Parses a duration in seconds from `"54.0 s"`, `"1.5 min"`, `"500 ms"`, `"0.5 h"`, or a JSON number.
#[must_use]
pub fn parse_seconds(val: Option<&serde_json::Value>) -> f64 {
    match val {
        Some(serde_json::Value::Number(num)) => {
            num.as_f64().filter(|secs| secs.is_finite()).unwrap_or(0.0)
        }
        Some(serde_json::Value::String(text)) => {
            let Some((num, unit)) = extract_float_and_unit(text) else {
                return 0.0;
            };
            let factor = match unit.to_ascii_lowercase().as_str() {
                "ms" | "msec" | "msecs" | "millisecond" | "milliseconds" => 1e-3,
                "min" | "mins" | "minute" | "minutes" | "m" => 60.0,
                "h" | "hr" | "hrs" | "hour" | "hours" => 3600.0,
                _ => 1.0,
            };
            let result = num * factor;
            if result.is_finite() { result } else { 0.0 }
        }
        None | Some(_) => 0.0,
    }
}

/// Parses a single SSE (`data: {...}`) or raw `SignalR` JSON line into all successful [`SignalRPayload`]s.
#[must_use]
pub fn parse_stream_line(line: &str) -> Vec<SignalRPayload> {
    let text = line.trim();
    let json_str = if let Some(rest) = text.strip_prefix("data:") {
        rest.trim()
    } else if text.starts_with('{') {
        text
    } else {
        return Vec::new();
    };

    if json_str.is_empty() {
        return Vec::new();
    }

    let Ok(msg) = serde_json::from_str::<SignalRMessage>(json_str) else {
        return Vec::new();
    };

    msg.messages
        .unwrap_or_default()
        .into_iter()
        .filter(|payload| payload.success)
        .collect()
}
