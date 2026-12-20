//! FLIR `identiFINDER` R400 HTTP/SignalR DTOs and SSE stream line parser.

use serde::Deserialize;

/// Default MCA channel count for the `identiFINDER` R400.
pub const DEFAULT_CHANNELS: usize = 1024;

/// Miscellaneous telemetry fields embedded in a [`SignalRPayload`].
#[derive(Debug, Deserialize, Default)]
pub struct MiscDto {
    /// Current acquisition mode string (e.g. `"Finder"`, `"Ident"`).
    #[serde(rename = "AcquisitionMode")]
    pub acquisition_mode: Option<String>,
    /// Optional instrument location label.
    #[serde(rename = "Location")]
    pub location: Option<String>,
    /// Live acquisition time as a JSON number or unit-suffixed string (e.g. `"54.0 s"`).
    #[serde(rename = "LiveTime")]
    pub live_time: Option<serde_json::Value>,
    /// Real acquisition time as a JSON number or unit-suffixed string.
    #[serde(rename = "RealTime")]
    pub real_time: Option<serde_json::Value>,
    /// Dose rate as a JSON number or unit-suffixed string (e.g. `"0.12 µSv/h"`).
    #[serde(rename = "DoseRate")]
    pub dose_rate: Option<serde_json::Value>,
    /// Gamma count rate as a JSON number or unit-suffixed string (e.g. `"1.5 kcps"`).
    #[serde(rename = "GammaRate")]
    pub gamma_rate: Option<serde_json::Value>,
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
    /// Whether the instrument marked this payload as valid.
    #[serde(default)]
    pub success: bool,
    /// Whether spectrum acquisition is currently running.
    #[serde(default)]
    pub running: bool,
    /// Optional real-time and timing metadata.
    #[serde(rename = "Misc")]
    pub misc: Option<MiscDto>,
    /// Optional 1024-channel gamma spectrum counts.
    #[serde(rename = "Spectrum")]
    pub spectrum: Option<Vec<f64>>,
}

/// Extract a leading floating-point value (including scientific notation) and the trimmed unit suffix.
fn extract_float_and_unit(raw: &str) -> Option<(f64, &str)> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }

    let bytes = s.as_bytes();
    let mut i = 0;

    if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
        i += 1;
    }

    let mut saw_digit = false;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        saw_digit = true;
        i += 1;
    }

    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            saw_digit = true;
            i += 1;
        }
    }

    if !saw_digit {
        return None;
    }

    // Optional exponent (`e`/`E` followed by optional sign and at least one digit).
    if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
        let mut exp_i = i + 1;
        if exp_i < bytes.len() && matches!(bytes[exp_i], b'+' | b'-') {
            exp_i += 1;
        }
        let exp_digits_start = exp_i;
        while exp_i < bytes.len() && bytes[exp_i].is_ascii_digit() {
            exp_i += 1;
        }
        if exp_i > exp_digits_start {
            i = exp_i;
        }
    }

    let val: f64 = s[..i].parse().ok()?;
    if !val.is_finite() {
        return None;
    }
    let unit = s[i..].trim();
    Some((val, unit))
}

/// Parses an optional dose-rate field into `µSv/h`, supporting `Sv/h`, `rem/h`, `Gy/h`, and `R/h`.
///
/// Returns `None` when `val` is `None` or `Null`, or `Some(f64::NAN)` if the string cannot be parsed
/// or carries an unrecognized non-empty unit (preventing silent `1.0x` unit misinterpretation).
#[must_use]
pub fn parse_dose_rate_usv_h(val: Option<&serde_json::Value>) -> Option<f64> {
    match val {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::Number(n)) => Some(
            n.as_f64()
                .filter(|v| v.is_finite() && *v >= 0.0)
                .unwrap_or(f64::NAN),
        ),
        Some(serde_json::Value::String(s)) => {
            let Some((num, unit)) = extract_float_and_unit(s) else {
                return Some(f64::NAN);
            };
            if num < 0.0 {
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
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::Number(n)) => {
            n.as_f64().filter(|v| v.is_finite() && *v >= 0.0)
        }
        Some(serde_json::Value::String(s)) => {
            let (num, unit) = extract_float_and_unit(s)?;
            if num < 0.0 {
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
        Some(_) => None,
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
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
}

/// Parses a duration in seconds from `"54.0 s"`, `"1.5 min"`, `"500 ms"`, `"0.5 h"`, or a JSON number.
#[must_use]
pub fn parse_seconds(val: Option<&serde_json::Value>) -> f64 {
    match val {
        None | Some(serde_json::Value::Null) => 0.0,
        Some(serde_json::Value::Number(n)) => n.as_f64().filter(|v| v.is_finite()).unwrap_or(0.0),
        Some(serde_json::Value::String(s)) => {
            let Some((num, unit)) = extract_float_and_unit(s) else {
                return 0.0;
            };
            let factor = match unit.to_ascii_lowercase().as_str() {
                "" | "s" | "sec" | "secs" | "second" | "seconds" => 1.0,
                "ms" | "msec" | "msecs" | "millisecond" | "milliseconds" => 1e-3,
                "min" | "mins" | "minute" | "minutes" | "m" => 60.0,
                "h" | "hr" | "hrs" | "hour" | "hours" => 3600.0,
                _ => 1.0,
            };
            let result = num * factor;
            if result.is_finite() { result } else { 0.0 }
        }
        Some(_) => 0.0,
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
        .filter(|p| p.success)
        .collect()
}

/// HTTP endpoint paths for the `identiFINDER` R400 virtual PHA interface.
pub mod endpoints {
    /// Command endpoint accepting `?action=<Start|Stop|Clear|Identify|Save>`.
    pub const API: &str = "/virtualPha/api/";
    /// Server-Sent Events / `SignalR` telemetry stream endpoint.
    pub const SIGNALR: &str = "/virtualPha/signalR";
}
