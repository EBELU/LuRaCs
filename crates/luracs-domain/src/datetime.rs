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

/// Serde adapters that write RFC 9557 and read any string accepted by [`parse_lenient`].
///
/// Using lenient deserialization ensures libraries written with plain UTC
/// `...Z` timestamps continue to load alongside zone-annotated RFC 9557 values.
pub mod serde_zoned {
    use serde::{Deserializer, Serializer};

    use super::{ZonedDateTime, parse_lenient};

    /// Serde adapter for an `Option<ZonedDateTime>` field.
    pub mod optional {
        use serde::Deserialize as _;

        use super::{Deserializer, Serializer, ZonedDateTime, parse};

        /// Deserializes an optional [`ZonedDateTime`] from a lenient ISO-8601 string or `null`.
        ///
        /// # Errors
        ///
        /// Returns a deserializer error if the input is neither `null` nor a
        /// string accepted by [`parse_lenient`](super::super::parse_lenient).
        pub fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Option<ZonedDateTime>, D::Error> {
            Option::<String>::deserialize(deserializer)?
                .map(|text| parse(&text))
                .transpose()
        }

        /// Serializes an optional [`ZonedDateTime`] as an RFC 9557 string or `null`.
        ///
        /// # Errors
        ///
        /// Propagates any error returned by the underlying [`Serializer`].
        pub fn serialize<S: Serializer>(
            value: &Option<ZonedDateTime>,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            match value {
                Some(dt) => serializer.collect_str(dt),
                None => serializer.serialize_none(),
            }
        }
    }

    /// Serde adapter for a required [`ZonedDateTime`] field.
    pub mod required {
        use serde::Deserialize as _;

        use super::{Deserializer, Serializer, ZonedDateTime, parse};

        /// Deserializes a [`ZonedDateTime`] from any string accepted by [`parse_lenient`](super::super::parse_lenient).
        ///
        /// # Errors
        ///
        /// Returns a deserializer error if the input is not a valid date-time string.
        pub fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<ZonedDateTime, D::Error> {
            parse(&String::deserialize(deserializer)?)
        }

        /// Serializes a [`ZonedDateTime`] as an RFC 9557 string.
        ///
        /// # Errors
        ///
        /// Propagates any error returned by the underlying [`Serializer`].
        pub fn serialize<S: Serializer>(
            value: &ZonedDateTime,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            serializer.collect_str(value)
        }
    }

    /// Serde adapter for a `Vec<ZonedDateTime>` field.
    pub mod vec {
        use serde::Deserialize as _;

        use super::{Deserializer, Serializer, ZonedDateTime, parse};

        /// Deserializes a `Vec<ZonedDateTime>` from a sequence of lenient ISO-8601 strings.
        ///
        /// # Errors
        ///
        /// Returns a deserializer error if the input is not a string sequence
        /// or if any element is not accepted by [`parse_lenient`](super::super::parse_lenient).
        pub fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Vec<ZonedDateTime>, D::Error> {
            Vec::<String>::deserialize(deserializer)?
                .iter()
                .map(|text| parse(text))
                .collect()
        }

        /// Serializes a slice of [`ZonedDateTime`] values as a sequence of RFC 9557 strings.
        ///
        /// # Errors
        ///
        /// Propagates any error returned by the underlying [`Serializer`].
        pub fn serialize<S: Serializer>(
            values: &[ZonedDateTime],
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            serializer.collect_seq(values.iter().map(ToString::to_string))
        }
    }

    fn parse<Err: serde::de::Error>(text: &str) -> Result<ZonedDateTime, Err> {
        parse_lenient(text).ok_or_else(|| Err::custom(format!("invalid date-time `{text}`")))
    }
}

pub use jiff::ZonedDateTime;

use std::str::FromStr as _;

use jiff::Timestamp;
use jiff::fmt::temporal::Pieces;
use jiff::tz::TimeZone;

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
    let nanos = (secs * 1.0e9_f64).round();
    // NOTE: Guard against float-to-integer saturation before converting to `i128`
    // and ensure the nanosecond magnitude stays within `jiff::Timestamp` bounds.
    if nanos.abs() >= 9.0e18_f64 {
        return None;
    }
    let nanos_i128 = f64_to_i128_bounded(nanos)?;
    Timestamp::from_nanosecond(nanos_i128)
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
    dt.checked_sub(jiff::SignedDuration::from_millis(f64_to_i64_saturating(
        (secs * 1000.0_f64).round(),
    )))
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
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    // NOTE: Lenient fallback chain:
    // 1. Full RFC 9557 `ZonedDateTime` (preserves IANA zone annotations).
    // 2. `Pieces::parse` for bare dates, civil datetimes, or fixed offsets
    //    (missing time defaults to midnight; missing offset falls back to `default_tz`).
    if let Ok(zdt) = ZonedDateTime::from_str(trimmed) {
        return Some(zdt);
    }
    let pieces = Pieces::parse(trimmed).ok()?;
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
    f64::from(ts.subsec_nanosecond()).mul_add(1.0e-9_f64, i64_to_f64(ts.as_second()))
}

fn f64_to_i128_bounded(val: f64) -> Option<i128> {
    if !val.is_finite() {
        return None;
    }
    let bits = val.to_bits();
    let is_neg = (bits >> 63_u32) != 0_u64;
    let biased_exp = (bits >> 52_u32) & 0x7FF_u64;
    if biased_exp < 1023_u64 {
        return Some(0_i128);
    }
    let exp = biased_exp.saturating_sub(1023_u64);
    if exp >= 63_u64 {
        return None;
    }
    let mantissa = (bits & 0x000F_FFFF_FFFF_FFFF_u64) | (1_u64 << 52_u32);
    let mag = if exp >= 52_u64 {
        mantissa << u32::try_from(exp.saturating_sub(52_u64)).unwrap_or(0)
    } else {
        mantissa >> u32::try_from(52_u64.saturating_sub(exp)).unwrap_or(0)
    };
    Some(if is_neg {
        i128::from(mag).wrapping_neg()
    } else {
        i128::from(mag)
    })
}

fn f64_to_i64_saturating(val: f64) -> i64 {
    if val.is_nan() {
        return 0_i64;
    }
    let bits = val.to_bits();
    let is_neg = (bits >> 63_u32) != 0_u64;
    let biased_exp = (bits >> 52_u32) & 0x7FF_u64;
    if biased_exp < 1023_u64 {
        return 0_i64;
    }
    let exp = biased_exp.saturating_sub(1023_u64);
    if exp >= 63_u64 {
        return if is_neg { i64::MIN } else { i64::MAX };
    }
    let mantissa = (bits & 0x000F_FFFF_FFFF_FFFF_u64) | (1_u64 << 52_u32);
    let mag = if exp >= 52_u64 {
        mantissa << u32::try_from(exp.saturating_sub(52_u64)).unwrap_or(0)
    } else {
        mantissa >> u32::try_from(52_u64.saturating_sub(exp)).unwrap_or(0)
    };
    let mag_i64 = i64::try_from(mag).unwrap_or(i64::MAX);
    if is_neg {
        mag_i64.saturating_neg()
    } else {
        mag_i64
    }
}

fn i64_to_f64(val: i64) -> f64 {
    let abs_val = val.unsigned_abs();
    let hi = u32::try_from(abs_val >> 32_u32).unwrap_or(0);
    let lo = u32::try_from(abs_val & 0xFFFF_FFFF_u64).unwrap_or(0);
    let mag = f64::from(hi).mul_add(4_294_967_296.0_f64, f64::from(lo));
    if val < 0 { -mag } else { mag }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod prop_tests {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn prop_unix_secs_round_trip(secs in -3_000_000_000_i64..=4_000_000_000_i64) {
                let dt = from_unix_secs(secs).expect("in-range unix seconds must succeed");
                prop_assert_eq!(dt.timestamp().as_second(), secs);
                prop_assert!((to_unix_secs_f64(&dt) - i64_to_f64(secs)).abs() < 1.0e-6_f64);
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
                let tz = TimeZone::fixed(jiff::tz::Offset::from_seconds(offset_hours.saturating_mul(3600)).unwrap());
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
                let shifted = minus_secs(&base, i64_to_f64(delta_ms) / 1000.0_f64);
                prop_assert_eq!(
                    shifted.timestamp().as_millisecond(),
                    base.timestamp().as_millisecond().saturating_sub(delta_ms)
                );
            }

            #[test]
            fn prop_parse_lenient_never_panics(input in ".*") {
                drop(parse_lenient(&input));
                drop(parse_local(&input));
            }
        }
    }

    #[test]
    fn minus_secs_system_tz_and_local_helpers() {
        let current = now();
        assert!(to_unix_secs_f64(&current).is_finite());

        let base = from_unix_secs(1_700_000_000).unwrap();
        assert_eq!(base.timestamp().as_second(), 1_700_000_000);

        let shifted = minus_secs(&base, 2.5_f64);
        assert_eq!(
            shifted.timestamp().as_millisecond(),
            base.timestamp().as_millisecond() - 2_500
        );
        assert_eq!(minus_secs(&base, f64::NAN), base);
        assert_eq!(minus_secs(&base, f64::INFINITY), base);
        assert_eq!(minus_secs(&base, 1.0e15_f64), base);
        assert!(from_unix_secs_f64(1.0e15_f64).is_none());

        let utc = parse_lenient("2026-03-04T10:00:00Z").unwrap();
        let sys = to_system_tz(&utc);
        assert_eq!(sys.timestamp(), utc.timestamp());

        let local_str = to_local_string(&utc);
        let reparsed = parse_local(&local_str).unwrap();
        assert_eq!(reparsed.timestamp(), utc.timestamp());
    }

    #[test]
    fn parse_preserves_offsets_and_defaults_naive_to_utc() {
        let utc_dt = parse_lenient("2026-03-04T10:00:00Z").unwrap();
        assert_eq!(to_rfc3339(&utc_dt), "2026-03-04T10:00:00+00:00");

        let plus1 = parse_lenient("2026-03-04T10:00:00+01:00").unwrap();
        assert_eq!(plus1.offset().seconds(), 3_600_i32);
        assert_eq!(to_rfc3339(&plus1), "2026-03-04T10:00:00+01:00");
        assert_eq!(
            plus1.timestamp(),
            utc_dt.timestamp() - jiff::SignedDuration::from_hours(1)
        );

        let naive = parse_lenient("2026-03-04T10:00:00.250").unwrap();
        assert_eq!(naive.offset().seconds(), 0_i32);
        assert_eq!(naive.subsec_nanosecond(), 250_000_000_i32);

        let annotated = parse_lenient("2026-07-01T12:00:00+02:00[Europe/Stockholm]").unwrap();
        assert_eq!(annotated.time_zone().iana_name(), Some("Europe/Stockholm"));

        assert!(parse_lenient("").is_none());
        assert!(parse_lenient("not a date").is_none());
    }

    #[test]
    fn serde_adapters_accept_legacy_utc_strings() {
        #[derive(serde::Serialize, serde::Deserialize)]
        struct Wrapper {
            #[serde(default, with = "serde_zoned::optional")]
            optional: Option<ZonedDateTime>,
            #[serde(with = "serde_zoned::required")]
            required: ZonedDateTime,
            #[serde(with = "serde_zoned::vec")]
            series: Vec<ZonedDateTime>,
        }
        let legacy = r#"{"required":"2024-01-02T03:04:05Z","optional":null,"series":["2024-01-02T03:04:05.5+00:00"]}"#;
        let decoded: Wrapper = serde_json::from_str(legacy).unwrap();
        assert_eq!(decoded.required.timestamp().as_second(), 1_704_164_645);
        assert!(decoded.optional.is_none());
        let again: Wrapper =
            serde_json::from_str(&serde_json::to_string(&decoded).unwrap()).unwrap();
        assert_eq!(again.required, decoded.required);
        assert_eq!(again.series, decoded.series);

        // Also cover Some(dt) in serde_zoned::optional and invalid string error path.
        let with_opt = r#"{"required":"2024-01-02T03:04:05Z","optional":"2024-01-02T03:04:05+02:00","series":[]}"#;
        let decoded_with_opt: Wrapper = serde_json::from_str(with_opt).unwrap();
        assert!(decoded_with_opt.optional.is_some());
        let again2: Wrapper =
            serde_json::from_str(&serde_json::to_string(&decoded_with_opt).unwrap()).unwrap();
        assert_eq!(again2.optional, decoded_with_opt.optional);

        let bad = r#"{"required":"not-a-date","optional":null,"series":[]}"#;
        assert!(serde_json::from_str::<Wrapper>(bad).is_err());
    }

    #[test]
    fn unix_helpers_round_trip() {
        let dt = from_unix_secs_f64(1_700_000_000.5_f64).unwrap();
        assert!((to_unix_secs_f64(&dt) - 1_700_000_000.5_f64).abs() < 1.0e-6_f64);
        assert_eq!(
            from_unix_millis(1_700_000_000_500).unwrap().timestamp(),
            dt.timestamp()
        );
        assert!(from_unix_secs_f64(f64::NAN).is_none());
    }
}
