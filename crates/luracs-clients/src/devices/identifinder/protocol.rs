//! FLIR `identiFINDER` R400 HTTP/SignalR protocol DTOs and stream line parser.

use serde::Deserialize;

/// Default MCA channel count for the `identiFINDER` R400.
pub const DEFAULT_CHANNELS: usize = 1024;

/// HTTP endpoint paths exposed by the `identiFINDER` virtual PHA web service.
pub mod endpoints {
    /// REST command endpoint (`/virtualPha/api/?action=...`).
    pub const API: &str = "/virtualPha/api/";
    /// Server-Sent Events (`SignalR`) live telemetry stream endpoint.
    pub const SIGNALR: &str = "/virtualPha/signalR";
}

/// Top-level `SignalR` JSON envelope containing a batch of message payloads.
#[derive(Debug, Deserialize)]
pub struct SignalRMessage {
    /// Optional list of [`SignalRPayload`] items under the `"M"` key.
    #[serde(rename = "M")]
    pub messages: Option<Vec<SignalRPayload>>,
}

/// Single telemetry/spectrum payload delivered inside a [`SignalRMessage`].
#[derive(Debug, Deserialize)]
pub struct SignalRPayload {
    /// Whether the instrument marked this payload as valid.
    #[serde(default)]
    pub success: bool,
    /// Whether spectrum acquisition is currently running.
    #[serde(default)]
    pub running: bool,
    /// Optional auxiliary timing, dose-rate, and count-rate metadata.
    #[serde(rename = "Misc")]
    pub misc: Option<MiscDto>,
    /// Optional 1024-channel spectrum counts array.
    #[serde(rename = "Spectrum")]
    pub spectrum: Option<Vec<f64>>,
}

/// Miscellaneous telemetry fields attached to a [`SignalRPayload`].
#[derive(Debug, Deserialize, Default)]
pub struct MiscDto {
    /// Active acquisition mode label reported by firmware.
    #[serde(rename = "AcquisitionMode")]
    pub acquisition_mode: Option<String>,
    /// Optional instrument location string.
    #[serde(rename = "Location")]
    pub location: Option<String>,
    /// Acquisition live time as a JSON number or unit-suffixed string (e.g. `"54.0 s"`).
    #[serde(rename = "LiveTime")]
    pub live_time: Option<serde_json::Value>,
    /// Acquisition real time as a JSON number or unit-suffixed string.
    #[serde(rename = "RealTime")]
    pub real_time: Option<serde_json::Value>,
    /// Dose-rate reading as a JSON number or unit-suffixed string (e.g. `"0.12 uSv/h"`).
    #[serde(rename = "DoseRate")]
    pub dose_rate: Option<serde_json::Value>,
    /// Gamma count-rate reading as a JSON number or unit-suffixed string (e.g. `"120 cps"`).
    #[serde(rename = "GammaRate")]
    pub gamma_rate: Option<serde_json::Value>,
}

/// Parses a single SSE (`data: {...}`) or raw `SignalR` JSON line into all
/// payloads with `success == true`.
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

/// Parses a duration in seconds from strings such as `"54.0 s"`, `"1.5 min"`,
/// `"500 ms"`, `"0.5 h"`, or a JSON number, returning `0.0` on invalid inputs.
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

/// Extracts a leading floating-point value (including scientific notation) and
/// normalizes SI dose-rate units (`nSv/h`, `µSv/h`, `mSv/h`, `Sv/h`) to
/// `uSv/h` and count-rate units (`cps`, `kcps`, `Mcps`, `cpm`) to `counts/s`.
#[must_use]
pub fn parse_leading_number(val: Option<&serde_json::Value>) -> f64 {
    match val {
        None | Some(serde_json::Value::Null) => 0.0,
        Some(serde_json::Value::Number(n)) => n.as_f64().filter(|v| v.is_finite()).unwrap_or(0.0),
        Some(serde_json::Value::String(s)) => {
            let Some((num, unit)) = extract_float_and_unit(s) else {
                return 0.0;
            };
            if let Some(scaled) = crate::driver::scale_dose_rate_to_micro_sv_per_hour(num, unit) {
                return scaled;
            }
            let cleaned = unit.replace('Â', "");
            let factor = match cleaned.to_ascii_lowercase().as_str() {
                "kcps" => 1e3,
                "mcps" => 1e6,
                "cpm" => 1.0 / 60.0,
                _ => 1.0,
            };
            let result = num * factor;
            if result.is_finite() { result } else { 0.0 }
        }
        Some(_) => 0.0,
    }
}
