//! Time-zone aware date/time helpers shared by every `LuRaCs` crate.
//!
//! All persisted and in-memory instants are [`ZonedDateTime`]s so that the UTC
//! offset (or IANA zone) they were recorded in survives round-trips through
//! files and the GUI. Rules:
//!
//! - **Parsing** preserves an explicit offset (`+01:00`, `Z`) or IANA annotation.
//!   Strings without any zone information are interpreted as **UTC** (the
//!   convention of every file format `LuRaCs` reads).
//! - **Wall-clock "now" and device/Unix timestamps** are expressed in the
//!   **system time zone**.
//! - **Writing** RFC 3339 always includes the numeric offset.

use std::str::FromStr;

use jiff::Timestamp;
use jiff::fmt::temporal::Pieces;
use jiff::tz::TimeZone;

pub use jiff::ZonedDateTime;

/// Builds a [`ZonedDateTime`] in the system time zone from Unix milliseconds.
///
/// Returns `None` if `ms` falls outside `jiff::Timestamp`'s representable range.
#[must_use]
pub fn from_unix_millis(ms: i64) -> Option<ZonedDateTime> {
    Timestamp::from_millisecond(ms)
        .ok()
        .map(|ts| ts.to_zoned_datetime(TimeZone::system()))
}

/// Builds a [`ZonedDateTime`] in the system time zone from Unix seconds.
///
/// Returns `None` if `secs` falls outside `jiff::Timestamp`'s representable range.
#[must_use]
pub fn from_unix_secs(secs: i64) -> Option<ZonedDateTime> {
    Timestamp::from_second(secs)
        .ok()
        .map(|ts| ts.to_zoned_datetime(TimeZone::system()))
}

/// Builds a [`ZonedDateTime`] in the system time zone from fractional Unix seconds.
///
/// Returns `None` if `secs` is non-finite or outside `jiff::Timestamp`'s representable range.
#[must_use]
pub fn from_unix_secs_f64(secs: f64) -> Option<ZonedDateTime> {
    if !secs.is_finite() {
        return None;
    }
    let nanos = (secs * 1e9).round();
    // NOTE: Guard against float-to-integer saturation before casting to `i128`
    // and ensure the nanosecond magnitude stays within `jiff::Timestamp` bounds.
    if nanos.abs() >= 9.0e18 {
        return None;
    }
    Timestamp::from_nanosecond(nanos as i128)
        .ok()
        .map(|ts| ts.to_zoned_datetime(TimeZone::system()))
}

/// Shifts `dt` backward by `secs` seconds, returning `dt` unchanged if `secs`
/// is non-finite or overflows the representable range.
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

/// Returns the current instant in the system time zone.
#[must_use]
pub fn now() -> ZonedDateTime {
    ZonedDateTime::now()
}

/// Parses an ISO-8601, RFC 3339, or RFC 9557 date-time string, preserving its time zone.
///
/// Accepts `2026-01-02T03:04:05Z`, `...+01:00`, `...+01:00[Europe/Stockholm]`,
/// and zone-less `2026-01-02T03:04:05[.fff]` (interpreted as UTC). Returns
/// `None` if `text` is empty or cannot be parsed.
///
/// # Examples
///
/// ```
/// use luracs_domain::datetime::{parse_lenient, to_rfc3339};
///
/// let dt = parse_lenient("2026-03-04T10:00:00+01:00").unwrap();
/// assert_eq!(to_rfc3339(&dt), "2026-03-04T10:00:00+01:00");
///
/// // Zone-less inputs default to UTC.
/// let naive = parse_lenient("2026-03-04T10:00:00").unwrap();
/// assert_eq!(naive.offset().seconds(), 0);
/// ```
#[must_use]
pub fn parse_lenient(text: &str) -> Option<ZonedDateTime> {
    parse_lenient_in(text, &TimeZone::UTC)
}

/// Parses a date-time string, using `default_tz` when `text` carries no offset or zone.
///
/// Returns `None` if `text` is empty, malformed, or ambiguous in `default_tz`.
#[must_use]
pub fn parse_lenient_in(text: &str, default_tz: &TimeZone) -> Option<ZonedDateTime> {
    let s = text.trim();
    if s.is_empty() {
        return None;
    }
    // NOTE: Lenient fallback chain:
    // 1. Full RFC 9557 `ZonedDateTime` (preserves IANA zone annotations).
    // 2. `Pieces::parse` for bare dates, civil datetimes, or fixed offsets
    //    (missing time defaults to midnight; missing offset falls back to `default_tz`).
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

/// Parses a date-time string like [`parse_lenient`], interpreting zone-less
/// inputs (for example user-typed `2026-01-02 03:04:05`) in the system time zone.
#[must_use]
pub fn parse_local(text: &str) -> Option<ZonedDateTime> {
    parse_lenient_in(text, &TimeZone::system())
}

/// Formats `dt` in the system time zone as `YYYY-MM-DD HH:MM:SS` for display or editing.
#[must_use]
pub fn to_local_string(dt: &ZonedDateTime) -> String {
    to_system_tz(dt).strftime("%Y-%m-%d %H:%M:%S").to_string()
}

/// Formats `dt` as RFC 3339 with an explicit numeric offset (e.g. `2026-01-02T03:04:05+01:00`).
#[must_use]
pub fn to_rfc3339(dt: &ZonedDateTime) -> String {
    dt.timestamp().display_with_offset(dt.offset()).to_string()
}

/// Re-expresses `dt` in the system time zone while preserving the same instant.
#[must_use]
pub fn to_system_tz(dt: &ZonedDateTime) -> ZonedDateTime {
    dt.with_time_zone(TimeZone::system())
}

/// Returns the Unix timestamp of `dt` in seconds, including sub-second precision.
#[must_use]
pub fn to_unix_secs_f64(dt: &ZonedDateTime) -> f64 {
    let ts = dt.timestamp();
    f64::from(ts.subsec_nanosecond()).mul_add(1e-9, ts.as_second() as f64)
}

/// Serde adapters that write RFC 9557 and read any string accepted by [`parse_lenient`].
///
/// Using lenient deserialization ensures libraries written with plain UTC
/// `...Z` timestamps continue to load alongside zone-annotated RFC 9557 values.
pub mod serde_zoned {
    use serde::{Deserialize, Deserializer, Serializer};

    use super::{ZonedDateTime, parse_lenient};

    fn parse<E: serde::de::Error>(s: &str) -> Result<ZonedDateTime, E> {
        parse_lenient(s).ok_or_else(|| E::custom(format!("invalid date-time `{s}`")))
    }

    /// Serde adapter for an `Option<ZonedDateTime>` field.
    pub mod optional {
        use super::*;

        /// Deserializes an optional [`ZonedDateTime`] from a lenient ISO-8601 string or `null`.
        ///
        /// # Errors
        ///
        /// Returns a deserializer error if the input is neither `null` nor a
        /// string accepted by [`parse_lenient`].
        pub fn deserialize<'de, D: Deserializer<'de>>(
            d: D,
        ) -> Result<Option<ZonedDateTime>, D::Error> {
            Option::<String>::deserialize(d)?
                .map(|s| parse(&s))
                .transpose()
        }

        /// Serializes an optional [`ZonedDateTime`] as an RFC 9557 string or `null`.
        ///
        /// # Errors
        ///
        /// Propagates any error returned by the underlying [`Serializer`].
        pub fn serialize<S: Serializer>(
            v: &Option<ZonedDateTime>,
            s: S,
        ) -> Result<S::Ok, S::Error> {
            match v {
                Some(dt) => s.collect_str(dt),
                None => s.serialize_none(),
            }
        }
    }

    /// Serde adapter for a required [`ZonedDateTime`] field.
    pub mod required {
        use super::*;

        /// Deserializes a [`ZonedDateTime`] from any string accepted by [`parse_lenient`].
        ///
        /// # Errors
        ///
        /// Returns a deserializer error if the input is not a valid date-time string.
        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<ZonedDateTime, D::Error> {
            parse(&String::deserialize(d)?)
        }

        /// Serializes a [`ZonedDateTime`] as an RFC 9557 string.
        ///
        /// # Errors
        ///
        /// Propagates any error returned by the underlying [`Serializer`].
        pub fn serialize<S: Serializer>(v: &ZonedDateTime, s: S) -> Result<S::Ok, S::Error> {
            s.collect_str(v)
        }
    }

    /// Serde adapter for a `Vec<ZonedDateTime>` field.
    pub mod vec {
        use super::*;

        /// Deserializes a `Vec<ZonedDateTime>` from a sequence of lenient ISO-8601 strings.
        ///
        /// # Errors
        ///
        /// Returns a deserializer error if the input is not a string sequence
        /// or if any element is not accepted by [`parse_lenient`].
        pub fn deserialize<'de, D: Deserializer<'de>>(
            d: D,
        ) -> Result<Vec<ZonedDateTime>, D::Error> {
            Vec::<String>::deserialize(d)?
                .iter()
                .map(|s| parse(s))
                .collect()
        }

        /// Serializes a slice of [`ZonedDateTime`] values as a sequence of RFC 9557 strings.
        ///
        /// # Errors
        ///
        /// Propagates any error returned by the underlying [`Serializer`].
        pub fn serialize<S: Serializer>(v: &[ZonedDateTime], s: S) -> Result<S::Ok, S::Error> {
            s.collect_seq(v.iter().map(ToString::to_string))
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

        // Also cover Some(dt) in serde_zoned::optional and invalid string error path.
        let with_opt = r#"{"a":"2024-01-02T03:04:05Z","b":"2024-01-02T03:04:05+02:00","c":[]}"#;
        let w2: W = serde_json::from_str(with_opt).unwrap();
        assert!(w2.b.is_some());
        let again2: W = serde_json::from_str(&serde_json::to_string(&w2).unwrap()).unwrap();
        assert_eq!(again2.b, w2.b);

        let bad = r#"{"a":"not-a-date","b":null,"c":[]}"#;
        assert!(serde_json::from_str::<W>(bad).is_err());
    }

    #[test]
    fn minus_secs_system_tz_and_local_helpers() {
        let current = now();
        assert!(to_unix_secs_f64(&current).is_finite());

        let base = from_unix_secs(1_700_000_000).unwrap();
        assert_eq!(base.timestamp().as_second(), 1_700_000_000);

        let shifted = minus_secs(&base, 2.5);
        assert_eq!(
            shifted.timestamp().as_millisecond(),
            base.timestamp().as_millisecond() - 2_500
        );
        assert_eq!(minus_secs(&base, f64::NAN), base);
        assert_eq!(minus_secs(&base, f64::INFINITY), base);
        assert_eq!(minus_secs(&base, 1.0e15), base);
        assert!(from_unix_secs_f64(1.0e15).is_none());

        let utc = parse_lenient("2026-03-04T10:00:00Z").unwrap();
        let sys = to_system_tz(&utc);
        assert_eq!(sys.timestamp(), utc.timestamp());

        let local_str = to_local_string(&utc);
        let reparsed = parse_local(&local_str).unwrap();
        assert_eq!(reparsed.timestamp(), utc.timestamp());
    }

    mod prop_tests {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn prop_unix_secs_round_trip(secs in -3_000_000_000_i64..=4_000_000_000_i64) {
                let dt = from_unix_secs(secs).expect("in-range unix seconds must succeed");
                prop_assert_eq!(dt.timestamp().as_second(), secs);
                prop_assert!((to_unix_secs_f64(&dt) - secs as f64).abs() < 1e-6);
            }

            #[test]
            fn prop_unix_millis_round_trip(ms in -3_000_000_000_000_i64..=4_000_000_000_000_i64) {
                let dt = from_unix_millis(ms).expect("in-range unix millis must succeed");
                prop_assert_eq!(dt.timestamp().as_millisecond(), ms);
            }

            #[test]
            fn prop_rfc3339_round_trip_preserves_instant_and_offset(
                secs in -1_000_000_000_i64..=2_500_000_000_i64,
                offset_hours in -12_i32..=14_i32,
            ) {
                let ts = Timestamp::from_second(secs).unwrap();
                let tz = TimeZone::fixed(jiff::tz::Offset::from_seconds(offset_hours * 3600).unwrap());
                let dt = ts.to_zoned_datetime(tz);
                let formatted = to_rfc3339(&dt);
                let parsed = parse_lenient(&formatted).expect("to_rfc3339 output must parse");
                prop_assert_eq!(parsed.timestamp(), dt.timestamp());
                prop_assert_eq!(parsed.offset(), dt.offset());
            }

            #[test]
            fn prop_minus_secs_shifts_exact_milliseconds(
                base_secs in 0_i64..=2_000_000_000_i64,
                delta_ms in -1_000_000_i64..=1_000_000_i64,
            ) {
                let base = from_unix_secs(base_secs).unwrap();
                let shifted = minus_secs(&base, delta_ms as f64 / 1000.0);
                prop_assert_eq!(
                    shifted.timestamp().as_millisecond(),
                    base.timestamp().as_millisecond() - delta_ms
                );
            }

            #[test]
            fn prop_parse_lenient_never_panics(s in ".*") {
                drop(parse_lenient(&s));
                drop(parse_local(&s));
            }
        }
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
}
