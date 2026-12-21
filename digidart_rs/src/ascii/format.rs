//! ORTEC CONNECTIONS-32 status/response formatters and 8-bit wrapping checksum.
//!
//! Wire record conventions:
//! - Percent status records are `\r`-terminated: `"%aaabbbccc\r"`.
//! - Dollar and labeled ASCII response records are `\n`-terminated.
//! - `$J` always checksums `"$J" + rx` consistently across USB and RS-232.

use crate::protocol::status::DeviceStatus;

const C_FLOAT_WIDTH: usize = 15;

/// Computes the 8-bit wrapping sum of `bytes` modulo 256.
#[must_use]
pub fn checksum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0_u8, |acc, &byte| acc.wrapping_add(byte))
}

fn append_checksum(body: &str) -> String {
    let cs = checksum(body.as_bytes());
    format!("{body}{cs:03}\n")
}

/// Formats a percent status/error record (`"%aaabbbccc\r"`).
#[must_use]
pub fn format_percent(macro_code: u8, micro_code: u8) -> String {
    let body = format!("%{macro_code:03}{micro_code:03}");
    let cs = checksum(body.as_bytes());
    format!("{body}{cs:03}\r")
}

/// Formats an 8-bit unsigned dollar record (`"$Axxxccc\n"`).
#[must_use]
pub fn format_a(value: u8) -> String {
    append_checksum(&format!("$A{value:03}"))
}

/// Formats a 16-bit unsigned dollar record (`"$Cxxxxxccc\n"`).
#[must_use]
pub fn format_c(value: u16) -> String {
    append_checksum(&format!("$C{value:05}"))
}

/// Formats a pair of 16-bit unsigned values (`"$Dxxxxxyyyyyccc\n"`).
#[must_use]
pub fn format_d(first: u16, second: u16) -> String {
    append_checksum(&format!("$D{first:05}{second:05}"))
}

/// Formats an unchecksummed ASCII dollar record (`"$F...\n"`).
#[must_use]
pub fn format_f(text: &str) -> String {
    format!("$F{text}\n")
}

/// Formats a 32-bit unsigned dollar record (`"$Gxxxxxxxxxxccc\n"`).
#[must_use]
pub fn format_g(value: u32) -> String {
    append_checksum(&format!("$G{value:010}"))
}

/// Formats an unchecksummed boolean dollar record (`"$IT\n"` or `"$IF\n"`).
#[must_use]
pub fn format_bool(value: bool) -> String {
    if value {
        "$IT\n".to_owned()
    } else {
        "$IF\n".to_owned()
    }
}

/// Formats a configuration string dollar record (`"$J...ccc\n"`), always checksumming `"$J" + rx`.
#[must_use]
pub fn format_j(rx: &str) -> String {
    append_checksum(&format!("$J{rx}"))
}

/// Formats a `SHOW_STATUS` dollar record (`"$M<10><10><5><5><3>\n"`).
#[must_use]
pub fn format_m(status: &DeviceStatus) -> String {
    append_checksum(&format!(
        "$M{:010}{:010}{:05}{:05}",
        status.live_ticks, status.true_ticks, status.active_mask, status.hw_status
    ))
}

/// Formats a date/time triple dollar record (`"$Nxxxyyyzzzccc\n"`).
#[must_use]
pub fn format_n(first: u8, second: u8, third: u8) -> String {
    append_checksum(&format!("$N{first:03}{second:03}{third:03}"))
}

/// Formats a labeled 32-bit unsigned value (`"<label> %011u\n"`).
#[must_use]
pub fn format_ulong(label: &str, value: u32) -> String {
    format!("{label} {value:011}\n")
}

/// Formats a labeled pair of 32-bit unsigned values (`"<label> %011u %011u\n"`).
#[must_use]
pub fn format_ulong2(label: &str, first: u32, second: u32) -> String {
    format!("{label} {first:011} {second:011}\n")
}

/// Formats a labeled 4-word 32-bit unsigned array (`"<label> %011u %011u %011u %011u\n"`).
#[must_use]
pub fn format_ulong4(label: &str, words: [u32; 4]) -> String {
    format!(
        "{label} {:011} {:011} {:011} {:011}\n",
        words[0], words[1], words[2], words[3]
    )
}

/// Formats a labeled signed 32-bit integer (`"<label> %011d\n"`).
#[must_use]
pub fn format_long(label: &str, value: i32) -> String {
    format!("{label} {value:011}\n")
}

/// Formats a labeled signed 16-bit integer (`"<label> %06d\n"`).
#[must_use]
pub fn format_short(label: &str, value: i16) -> String {
    format!("{label} {value:06}\n")
}

fn zero_pad_signed(neg: bool, core: &str, width: usize) -> String {
    let total_len = core.len().saturating_add(usize::from(neg));
    let pad = width.saturating_sub(total_len);
    let mut out = String::with_capacity(total_len.saturating_add(pad));
    if neg {
        out.push('-');
    }
    for _ in 0..pad {
        out.push('0');
    }
    out.push_str(core);
    out
}

fn format_fixed_nonneg(digits: &str, exp: i32) -> String {
    let int_len = usize::try_from(exp.saturating_add(1_i32)).unwrap_or(0);
    let (int_part, frac_raw) = if int_len >= digits.len() {
        (digits, "")
    } else {
        digits.split_at(int_len)
    };
    let frac = frac_raw.trim_end_matches('0');
    if frac.is_empty() {
        int_part.to_owned()
    } else {
        format!("{int_part}.{frac}")
    }
}

fn format_fixed_neg(digits: &str, exp: i32) -> String {
    let leading_zeros = usize::try_from(exp.saturating_neg().saturating_sub(1_i32)).unwrap_or(0);
    let mut frac = String::with_capacity(leading_zeros.saturating_add(digits.len()));
    for _ in 0..leading_zeros {
        frac.push('0');
    }
    frac.push_str(digits);
    let trimmed = frac.trim_end_matches('0');
    if trimmed.is_empty() {
        "0".to_owned()
    } else {
        format!("0.{trimmed}")
    }
}

fn format_scientific_g(digits: &str, exp: i32) -> String {
    let (first, rest) = digits.split_at(1.min(digits.len()));
    let frac = rest.trim_end_matches('0');
    if frac.is_empty() {
        format!("{first}e{exp:+03}")
    } else {
        format!("{first}.{frac}e{exp:+03}")
    }
}

/// Formats a floating-point value matching C `printf("%015.8g", value)`.
#[must_use]
pub fn format_c_g15_8(value: f64) -> String {
    let neg = value.is_sign_negative();
    let width = C_FLOAT_WIDTH;
    if value.is_nan() {
        return format!("{:>width$}", "nan");
    }
    if value.is_infinite() {
        let label = if neg { "-inf" } else { "inf" };
        return format!("{label:>width$}");
    }
    if value == 0.0_f64 {
        return zero_pad_signed(neg, "0", C_FLOAT_WIDTH);
    }

    let abs = value.abs();
    let sci = format!("{abs:.7e}");
    let (mant, exp_str) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp_str.parse().unwrap_or(0_i32);
    let digits: String = mant.chars().filter(char::is_ascii_digit).collect();

    let core = match exp {
        0_i32..8_i32 => format_fixed_nonneg(&digits, exp),
        -4_i32..0_i32 => format_fixed_neg(&digits, exp),
        _ => format_scientific_g(&digits, exp),
    };

    zero_pad_signed(neg, &core, C_FLOAT_WIDTH)
}

/// Formats a labeled floating-point value (`"<label> %015.8g\n"`).
#[must_use]
pub fn format_float(label: &str, value: f64) -> String {
    format!("{label} {}\n", format_c_g15_8(value))
}

/// Formats a labeled pair of floating-point values (`"<label> %015.8g %015.8g\n"`).
#[must_use]
pub fn format_float2(label: &str, first: f64, second: f64) -> String {
    format!(
        "{label} {} {}\n",
        format_c_g15_8(first),
        format_c_g15_8(second)
    )
}

/// Formats a labeled triple of floating-point values (`"<label> %015.8g %015.8g %015.8g\n"`).
#[must_use]
pub fn format_float3(label: &str, first: f64, second: f64, third: f64) -> String {
    format!(
        "{label} {} {} {}\n",
        format_c_g15_8(first),
        format_c_g15_8(second),
        format_c_g15_8(third)
    )
}
