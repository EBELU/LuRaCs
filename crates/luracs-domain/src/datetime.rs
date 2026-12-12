//! Time-zone aware date/time helpers shared by every LuRaCs crate.
//!
//! All persisted and in-memory instants are [`ZonedDateTime`]s so that the UTC
//! offset (or IANA zone) they were recorded in survives round-trips through
//! files and the GUI. Rules:
//!
//! - **Parsing** preserves an explicit offset (`+01:00`, `Z`) or IANA annotation.
//!   Strings without any zone information are interpreted as **UTC** (the
//!   convention of every file format LuRaCs reads).
//! - **Wall-clock "now" and device/Unix timestamps** are expressed in the
//!   **system time zone**.
//! - **Writing** RFC 3339 always includes the numeric offset.

use std::str::FromStr;

use jiff::Timestamp;
use jiff::fmt::temporal::Pieces;
use jiff::tz::TimeZone;

pub use jiff::ZonedDateTime;

/// Current instant in the system time zone.
#[must_use]
pub fn now() -> ZonedDateTime {
    ZonedDateTime::now()
}

/// `dt` shifted back by `secs` seconds (saturates to `dt` if out of range).
#[must_use]
pub fn minus_secs(dt: &ZonedDateTime, secs: f64) -> ZonedDateTime {
    if !secs.is_finite() {
        return dt.clone();
    }
    dt.checked_sub(jiff::SignedDuration::from_millis(
        (secs * 1000.0).round() as i64
    ))
    .unwrap_or_else(|_| dt.clone())
}

/// Build a [`ZonedDateTime`] in the system time zone from Unix seconds.
#[must_use]
pub fn from_unix_secs(secs: i64) -> Option<ZonedDateTime> {
    Timestamp::from_second(secs)
        .ok()
        .map(|ts| ts.to_zoned_datetime(TimeZone::system()))
}

/// Build a [`ZonedDateTime`] in the system time zone from fractional Unix seconds.
#[must_use]
pub fn from_unix_secs_f64(secs: f64) -> Option<ZonedDateTime> {
    if !secs.is_finite() {
        return None;
    }
    let nanos = (secs * 1e9).round();
    if nanos.abs() >= 9.0e18 {
        return None;
    }
    Timestamp::from_nanosecond(nanos as i128)
        .ok()
        .map(|ts| ts.to_zoned_datetime(TimeZone::system()))
}

/// Build a [`ZonedDateTime`] in the system time zone from Unix milliseconds.
#[must_use]
pub fn from_unix_millis(ms: i64) -> Option<ZonedDateTime> {
    Timestamp::from_millisecond(ms)
        .ok()
        .map(|ts| ts.to_zoned_datetime(TimeZone::system()))
}

/// Unix seconds (with sub-second fraction) of `dt`.
#[must_use]
pub fn to_unix_secs_f64(dt: &ZonedDateTime) -> f64 {
    let ts = dt.timestamp();
    f64::from(ts.subsec_nanosecond()).mul_add(1e-9, ts.as_second() as f64)
}

/// Re-express `dt` in the system time zone (same instant).
#[must_use]
pub fn to_system_tz(dt: &ZonedDateTime) -> ZonedDateTime {
    dt.with_time_zone(TimeZone::system())
}

/// Format as RFC 3339 with an explicit numeric offset (`2026-01-02T03:04:05+01:00`).
#[must_use]
pub fn to_rfc3339(dt: &ZonedDateTime) -> String {
    dt.timestamp().display_with_offset(dt.offset()).to_string()
}

/// Format `dt` in the **system time zone** as `YYYY-MM-DD HH:MM:SS` (for display / editing).
#[must_use]
pub fn to_local_string(dt: &ZonedDateTime) -> String {
    to_system_tz(dt).strftime("%Y-%m-%d %H:%M:%S").to_string()
}

/// Parse an ISO-8601 / RFC 3339 / RFC 9557 date-time, preserving its zone.
///
/// Accepts `2026-01-02T03:04:05Z`, `...+01:00`, `...+01:00[Europe/Stockholm]`
/// and zone-less `2026-01-02T03:04:05[.fff]` (interpreted as UTC).
#[must_use]
pub fn parse_lenient(text: &str) -> Option<ZonedDateTime> {
    parse_lenient_in(text, &TimeZone::UTC)
}

/// Like [`parse_lenient`] but zone-less inputs (e.g. user-typed `2026-01-02 03:04:05`)
/// are interpreted in the **system time zone**.
#[must_use]
pub fn parse_local(text: &str) -> Option<ZonedDateTime> {
    parse_lenient_in(text, &TimeZone::system())
}

/// Parse a date-time, using `default_tz` when the text carries no offset or zone.
#[must_use]
pub fn parse_lenient_in(text: &str, default_tz: &TimeZone) -> Option<ZonedDateTime> {
    let s = text.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(zdt) = ZonedDateTime::from_str(s) {
        return Some(zdt);
    }
    let pieces = Pieces::parse(s).ok()?;
    let time = pieces.time().unwrap_or(jiff::civil::Time::midnight());
    let civil = pieces.date().to_datetime(time);
    let tz = pieces.offset().map_or_else(
        || default_tz.clone(),
        |off| TimeZone::fixed(off.to_numeric_offset()),
    );
    tz.to_zoned_datetime(civil).ok()
}

/// `serde` adapters that write RFC 9557 and read any string accepted by [`parse_lenient`]
/// (so libraries written before the zone-aware migration, which stored `...Z`, still load).
pub mod serde_zoned {
    use serde::{Deserialize, Deserializer, Serializer};

    use super::{ZonedDateTime, parse_lenient};

    fn parse<E: serde::de::Error>(s: &str) -> Result<ZonedDateTime, E> {
        parse_lenient(s).ok_or_else(|| E::custom(format!("invalid date-time `{s}`")))
    }

    /// Adapter for a plain `ZonedDateTime` field.
    pub mod required {
        use super::*;

        /// Serialize as an RFC 9557 string.
        pub fn serialize<S: Serializer>(v: &ZonedDateTime, s: S) -> Result<S::Ok, S::Error> {
            s.collect_str(v)
        }

        /// Deserialize from any lenient ISO-8601 string.
        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<ZonedDateTime, D::Error> {
            parse(&String::deserialize(d)?)
        }
    }

    /// Adapter for an `Option<ZonedDateTime>` field.
    pub mod optional {
        use super::*;

        /// Serialize as an RFC 9557 string or `null`.
        pub fn serialize<S: Serializer>(
            v: &Option<ZonedDateTime>,
            s: S,
        ) -> Result<S::Ok, S::Error> {
            match v {
                Some(dt) => s.collect_str(dt),
                None => s.serialize_none(),
            }
        }

        /// Deserialize from a lenient ISO-8601 string or `null`.
        pub fn deserialize<'de, D: Deserializer<'de>>(
            d: D,
        ) -> Result<Option<ZonedDateTime>, D::Error> {
            Option::<String>::deserialize(d)?
                .map(|s| parse(&s))
                .transpose()
        }
    }

    /// Adapter for a `Vec<ZonedDateTime>` field.
    pub mod vec {
        use super::*;

        /// Serialize as an array of RFC 9557 strings.
        pub fn serialize<S: Serializer>(v: &[ZonedDateTime], s: S) -> Result<S::Ok, S::Error> {
            s.collect_seq(v.iter().map(ToString::to_string))
        }

        /// Deserialize from an array of lenient ISO-8601 strings.
        pub fn deserialize<'de, D: Deserializer<'de>>(
            d: D,
        ) -> Result<Vec<ZonedDateTime>, D::Error> {
            Vec::<String>::deserialize(d)?
                .iter()
                .map(|s| parse(s))
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_preserves_offsets_and_defaults_naive_to_utc() {
        let z = parse_lenient("2026-03-04T10:00:00Z").unwrap();
        assert_eq!(to_rfc3339(&z), "2026-03-04T10:00:00+00:00");

        let plus1 = parse_lenient("2026-03-04T10:00:00+01:00").unwrap();
        assert_eq!(plus1.offset().seconds(), 3600);
        assert_eq!(to_rfc3339(&plus1), "2026-03-04T10:00:00+01:00");
        assert_eq!(
            plus1.timestamp(),
            z.timestamp() - jiff::SignedDuration::from_hours(1)
        );

        let naive = parse_lenient("2026-03-04T10:00:00.250").unwrap();
        assert_eq!(naive.offset().seconds(), 0);
        assert_eq!(naive.subsec_nanosecond(), 250_000_000);

        let annotated = parse_lenient("2026-07-01T12:00:00+02:00[Europe/Stockholm]").unwrap();
        assert_eq!(annotated.time_zone().iana_name(), Some("Europe/Stockholm"));

        assert!(parse_lenient("").is_none());
        assert!(parse_lenient("not a date").is_none());
    }

    #[test]
    fn unix_helpers_round_trip() {
        let dt = from_unix_secs_f64(1_700_000_000.5).unwrap();
        assert!((to_unix_secs_f64(&dt) - 1_700_000_000.5).abs() < 1e-6);
        assert_eq!(
            from_unix_millis(1_700_000_000_500).unwrap().timestamp(),
            dt.timestamp()
        );
        assert!(from_unix_secs_f64(f64::NAN).is_none());
    }

    #[test]
    fn serde_adapters_accept_legacy_utc_strings() {
        #[derive(serde::Serialize, serde::Deserialize)]
        struct W {
            #[serde(with = "serde_zoned::required")]
            a: ZonedDateTime,
            #[serde(default, with = "serde_zoned::optional")]
            b: Option<ZonedDateTime>,
            #[serde(with = "serde_zoned::vec")]
            c: Vec<ZonedDateTime>,
        }
        let legacy = r#"{"a":"2024-01-02T03:04:05Z","b":null,"c":["2024-01-02T03:04:05.5+00:00"]}"#;
        let w: W = serde_json::from_str(legacy).unwrap();
        assert_eq!(w.a.timestamp().as_second(), 1_704_164_645);
        assert!(w.b.is_none());
        let again: W = serde_json::from_str(&serde_json::to_string(&w).unwrap()).unwrap();
        assert_eq!(again.a, w.a);
        assert_eq!(again.c, w.c);
    }
}
