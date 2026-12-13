//! IdentiFINDER R400 HTTP/SignalR protocol DTOs and stream line parser.
//!
//! Ported from `luracs/clients/identifinder_client/identifinder.py`.

use serde::Deserialize;

pub const DEFAULT_CHANNELS: usize = 1024;

pub mod endpoints {
    pub const API: &str = "/virtualPha/api/";
    pub const SIGNALR: &str = "/virtualPha/signalR";
}

#[derive(Debug, Deserialize)]
pub struct SignalRMessage {
    #[serde(rename = "M")]
    pub messages: Option<Vec<SignalRPayload>>,
}

#[derive(Debug, Deserialize)]
pub struct SignalRPayload {
    #[serde(default)]
    pub success: bool,
    #[serde(default)]
    pub running: bool,
    #[serde(rename = "Misc")]
    pub misc: Option<MiscDto>,
    #[serde(rename = "Spectrum")]
    pub spectrum: Option<Vec<f64>>,
}

#[derive(Debug, Deserialize, Default)]
pub struct MiscDto {
    #[serde(rename = "AcquisitionMode")]
    pub acquisition_mode: Option<String>,
    #[serde(rename = "Location")]
    pub location: Option<String>,
    #[serde(rename = "LiveTime")]
    pub live_time: Option<serde_json::Value>,
    #[serde(rename = "RealTime")]
    pub real_time: Option<serde_json::Value>,
    #[serde(rename = "DoseRate")]
    pub dose_rate: Option<serde_json::Value>,
    #[serde(rename = "GammaRate")]
    pub gamma_rate: Option<serde_json::Value>,
}

/// Parse a single SSE (`data: {...}`) or raw SignalR JSON line into all successful payloads.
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

/// Parse seconds from `"54.0 s"`, `"54.0 S"`, `"1.5 min"`, `"500 ms"`, `"0.5 h"`, or a JSON number.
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

/// Extract a leading floating-point value (including scientific notation) and normalize SI
/// dose-rate units (`nSv/h`, `µSv/h`, `mSv/h`, `Sv/h`) to `µSv/h` and count-rate units
/// (`cps`, `kcps`, `Mcps`, `cpm`) to `cps`.
#[must_use]
pub fn parse_leading_number(val: Option<&serde_json::Value>) -> f64 {
    match val {
        None | Some(serde_json::Value::Null) => 0.0,
        Some(serde_json::Value::Number(n)) => n.as_f64().filter(|v| v.is_finite()).unwrap_or(0.0),
        Some(serde_json::Value::String(s)) => {
            let Some((num, unit)) = extract_float_and_unit(s) else {
                return 0.0;
            };
            let cleaned = unit.replace('Â', "");
            let factor = match cleaned.as_str() {
                "nSv/h" | "nsv/h" => 1e-3,
                "µSv/h" | "μSv/h" | "uSv/h" | "µsv/h" | "μsv/h" | "usv/h" => 1.0,
                "mSv/h" | "msv/h" => 1e3,
                "Sv/h" | "sv/h" => 1e6,
                _ => match cleaned.to_ascii_lowercase().as_str() {
                    "kcps" => 1e3,
                    "mcps" => 1e6,
                    "cpm" => 1.0 / 60.0,
                    _ => 1.0,
                },
            };
            let result = num * factor;
            if result.is_finite() { result } else { 0.0 }
        }
        Some(_) => 0.0,
    }
}
