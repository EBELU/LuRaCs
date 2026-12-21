//! Shared ORTEC CONNECTIONS-32 tokenizer, abbreviation matcher, and record formatters
//! used by both USB (`crate::usb::ascii`) and Ethernet (`crate::ethernet::ascii`) adapters.

use crate::types::{AsciiResponse, ortec_checksum};

const C_FLOAT_WIDTH: usize = 15;

/// ORTEC CONNECTIONS-32 macro/micro status codes.
pub(crate) const ERR_MACRO_SYNTAX: u8 = 129;
pub(crate) const ERR_MICRO_UNRECOGNIZED: u8 = 1;

pub(crate) const ERR_MACRO_COMM: u8 = 130;
pub(crate) const ERR_MICRO_BAD_CHECKSUM: u8 = 128;
pub(crate) const ERR_MICRO_RECORD_TOO_LONG: u8 = 129;

pub(crate) const ERR_MACRO_EXEC: u8 = 131;
pub(crate) const ERR_MICRO_INVALID_ARG: u8 = 129;
pub(crate) const ERR_MICRO_WRONG_ARGS: u8 = 133;
pub(crate) const ERR_MICRO_BUSY: u8 = 135;
pub(crate) const ERR_MICRO_STAB_ACTIVE: u8 = 136;

/// Maximum accepted CONNECTIONS-32 ASCII record length (excluding trailing `\r`/`\n`).
pub(crate) const MAX_RECORD_LEN: usize = 512;

/// Non-fatal micro warning bit (`0x40`) indicating an input value was quantized to hardware step.
pub(crate) const WARN_MICRO_ROUNDED: u8 = 64;

/// Parsed numeric or string argument token from an ASCII command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RawArg {
    pub(crate) quoted: bool,
    pub(crate) start_byte: usize,
    pub(crate) text: String,
}

/// Tokenized CONNECTIONS-32 ASCII command line prior to command-table lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedLine {
    pub(crate) args: Vec<RawArg>,
    pub(crate) command_upper: String,
    pub(crate) tokens: Vec<String>,
    pub(crate) trimmed_line: String,
}

/// Command specification entry for prefix-abbreviation lookup.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CmdSpec<Id: Copy> {
    pub(crate) id: Id,
    pub(crate) min_lens: &'static [usize],
    pub(crate) parts: &'static [&'static str],
}

/// Tokenizes a raw CONNECTIONS-32 ASCII command string into its command tokens and arguments.
///
/// Returns `Err(AsciiResponse::error(130, 129))` (`%130129085`) for records exceeding
/// [`MAX_RECORD_LEN`] bytes, or `Err(AsciiResponse::error(129, 1))` (`%129001082`) for empty
/// commands or malformed quoted strings.
pub(crate) fn parse_line(input: &str) -> Result<ParsedLine, AsciiResponse> {
    let trimmed = input
        .trim_end_matches(['\r', '\n'])
        .trim_matches([' ', '\t']);
    if trimmed.len() > MAX_RECORD_LEN {
        return Err(AsciiResponse::error(
            ERR_MACRO_COMM,
            ERR_MICRO_RECORD_TOO_LONG,
        ));
    }
    if trimmed.is_empty() {
        return Err(AsciiResponse::error(
            ERR_MACRO_SYNTAX,
            ERR_MICRO_UNRECOGNIZED,
        ));
    }

    let bytes = trimmed.as_bytes();
    let cmd_end = bytes
        .iter()
        .position(|&byte| matches!(byte, b' ' | b'\t' | b','))
        .unwrap_or(bytes.len());
    let cmd_raw = trimmed
        .get(..cmd_end)
        .ok_or_else(|| AsciiResponse::error(ERR_MACRO_SYNTAX, ERR_MICRO_UNRECOGNIZED))?;
    if cmd_raw.is_empty() {
        return Err(AsciiResponse::error(
            ERR_MACRO_SYNTAX,
            ERR_MICRO_UNRECOGNIZED,
        ));
    }

    let command_upper = cmd_raw.to_ascii_uppercase();
    let tokens: Vec<String> = command_upper.split('_').map(ToOwned::to_owned).collect();
    if tokens.iter().any(String::is_empty) {
        return Err(AsciiResponse::error(
            ERR_MACRO_SYNTAX,
            ERR_MICRO_UNRECOGNIZED,
        ));
    }

    let args = parse_args(trimmed, bytes, cmd_end)?;

    Ok(ParsedLine {
        args,
        command_upper,
        tokens,
        trimmed_line: trimmed.to_owned(),
    })
}

fn parse_args(trimmed: &str, bytes: &[u8], cmd_end: usize) -> Result<Vec<RawArg>, AsciiResponse> {
    let mut pos = cmd_end;
    let mut args = Vec::new();
    skip_ws(bytes, &mut pos);
    if bytes.get(pos) == Some(&b',') {
        pos = pos.saturating_add(1);
        skip_ws(bytes, &mut pos);
    }

    loop {
        skip_ws(bytes, &mut pos);
        let Some(&next_byte) = bytes.get(pos) else {
            break;
        };
        let start_byte = pos;
        match next_byte {
            b'"' => {
                let text = parse_quoted(bytes, &mut pos)?;
                args.push(RawArg {
                    quoted: true,
                    start_byte,
                    text,
                });
                skip_ws(bytes, &mut pos);
                if bytes.get(pos) == Some(&b',') {
                    pos = pos.saturating_add(1);
                }
            }
            b',' => {
                // Empty comma slot
                pos = pos.saturating_add(1);
            }
            _ => {
                while bytes
                    .get(pos)
                    .is_some_and(|&byte| !matches!(byte, b' ' | b'\t' | b','))
                {
                    pos = pos.saturating_add(1);
                }
                let text = trimmed
                    .get(start_byte..pos)
                    .ok_or_else(|| AsciiResponse::error(ERR_MACRO_SYNTAX, ERR_MICRO_UNRECOGNIZED))?
                    .to_owned();
                args.push(RawArg {
                    quoted: false,
                    start_byte,
                    text,
                });
                skip_ws(bytes, &mut pos);
                if bytes.get(pos) == Some(&b',') {
                    pos = pos.saturating_add(1);
                }
            }
        }
    }

    Ok(args)
}

fn skip_ws(bytes: &[u8], pos: &mut usize) {
    while bytes
        .get(*pos)
        .is_some_and(|&byte| matches!(byte, b' ' | b'\t'))
    {
        *pos = pos.saturating_add(1);
    }
}

fn parse_quoted(bytes: &[u8], pos: &mut usize) -> Result<String, AsciiResponse> {
    *pos = pos.saturating_add(1); // skip opening '"'
    let mut out = Vec::new();
    while let Some(&byte) = bytes.get(*pos) {
        *pos = pos.saturating_add(1);
        match byte {
            b'"' => {
                return String::from_utf8(out).map_err(|_err| {
                    AsciiResponse::error(ERR_MACRO_SYNTAX, ERR_MICRO_UNRECOGNIZED)
                });
            }
            b'\\' => {
                let Some(&esc) = bytes.get(*pos) else {
                    return Err(AsciiResponse::error(
                        ERR_MACRO_SYNTAX,
                        ERR_MICRO_UNRECOGNIZED,
                    ));
                };
                *pos = pos.saturating_add(1);
                let decoded = match esc {
                    b'"' => b'"',
                    b'$' => 0x1B,
                    b'n' | b'N' => b'\n',
                    b'r' | b'R' => b'\r',
                    b't' | b'T' => b'\t',
                    b'\\' => b'\\',
                    other => other,
                };
                out.push(decoded);
            }
            other => out.push(other),
        }
    }
    Err(AsciiResponse::error(
        ERR_MACRO_SYNTAX,
        ERR_MICRO_UNRECOGNIZED,
    ))
}

/// Resolves `tokens` against a slice of [`CmdSpec`] entries using exact match first, then
/// unambiguous ORTEC per-token prefix matching.
pub(crate) fn match_command<Id: Copy + PartialEq>(
    table: &[CmdSpec<Id>],
    tokens: &[String],
) -> Option<Id> {
    // 1. Exact match takes priority.
    for entry in table {
        if entry.parts.len() == tokens.len()
            && entry
                .parts
                .iter()
                .zip(tokens.iter())
                .all(|(&canon, tok)| canon == tok)
        {
            return Some(entry.id);
        }
    }

    // 2. Unambiguous per-token prefix match.
    let mut matched: Option<Id> = None;
    for entry in table {
        if entry.parts.len() != tokens.len() {
            continue;
        }
        let ok = entry
            .parts
            .iter()
            .zip(entry.min_lens.iter())
            .zip(tokens.iter())
            .all(|((&canon, &min_len), tok)| {
                tok.len() >= min_len && canon.starts_with(tok.as_str())
            });
        if ok {
            match matched {
                None => matched = Some(entry.id),
                Some(prev) if prev == entry.id => {}
                Some(_) => return None, // Ambiguous abbreviation
            }
        }
    }
    matched
}

/// Validates that `line.args.len()` matches one of `allowed` arities, supporting an optional
/// trailing 8-bit ORTEC checksum when `line.args.len() - 1` is a valid arity and the final
/// token is pure ASCII digits.
///
/// Returns `%130128084` (`ERR_MACRO_COMM` / `ERR_MICRO_BAD_CHECKSUM`) when a trailing pure-digit
/// checksum token fails checksum verification, or `%131133081` (`ERR_MACRO_EXEC` /
/// `ERR_MICRO_WRONG_ARGS`) when the argument count is invalid.
pub(crate) fn validate_arities<'line>(
    line: &'line ParsedLine,
    allowed: &[usize],
) -> Result<&'line [RawArg], AsciiResponse> {
    let slice = line.args.as_slice();
    if allowed.contains(&slice.len()) {
        return Ok(slice);
    }

    if let Some((last, rest)) = slice.split_last() {
        if allowed.contains(&rest.len())
            && !last.quoted
            && !last.text.is_empty()
            && last.text.bytes().all(|byte| byte.is_ascii_digit())
        {
            let Some(prefix) = line.trimmed_line.get(..last.start_byte) else {
                return Err(AsciiResponse::error(ERR_MACRO_COMM, ERR_MICRO_BAD_CHECKSUM));
            };
            let expected = u16::from(ortec_checksum(prefix));
            if last.text.parse::<u16>().ok() == Some(expected) {
                return Ok(rest);
            }
            return Err(AsciiResponse::error(ERR_MACRO_COMM, ERR_MICRO_BAD_CHECKSUM));
        }
    }

    Err(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_WRONG_ARGS))
}

/// Validates a contiguous `min_args..=max_args` arity range, delegating to [`validate_arities`].
pub(crate) fn validate_arg_count(
    line: &ParsedLine,
    min_args: usize,
    max_args: usize,
) -> Result<&[RawArg], AsciiResponse> {
    let allowed: Vec<usize> = (min_args..=max_args).collect();
    validate_arities(line, &allowed)
}

/// Parses an argument as finite `f64`, returning `%131129086` on failure.
pub(crate) fn parse_f64_arg(arg: &RawArg) -> Result<f64, AsciiResponse> {
    if arg.quoted {
        return Err(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG));
    }
    match arg.text.parse::<f64>() {
        Ok(val) if val.is_finite() => Ok(val),
        _ => Err(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG)),
    }
}

/// Parses an argument as unsigned integer `u64` (accepting decimal or `0x`/`0X` hex), returning
/// `%131129086` on failure.
pub(crate) fn parse_u64_arg(arg: &RawArg) -> Result<u64, AsciiResponse> {
    if arg.quoted {
        return Err(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG));
    }
    let text = arg.text.as_str();
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16)
            .map_err(|_err| AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG))
    } else {
        text.parse::<u64>()
            .map_err(|_err| AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG))
    }
}

/// Parses an argument as `u32` (decimal or `0x` hex), returning `%131129086` on failure.
pub(crate) fn parse_u32_arg(arg: &RawArg) -> Result<u32, AsciiResponse> {
    let val = parse_u64_arg(arg)?;
    u32::try_from(val).map_err(|_err| AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG))
}

/// Parses an argument as `u16` (decimal or `0x` hex), returning `%131129086` on failure.
pub(crate) fn parse_u16_arg(arg: &RawArg) -> Result<u16, AsciiResponse> {
    let val = parse_u64_arg(arg)?;
    u16::try_from(val).map_err(|_err| AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG))
}

/// Parses an argument as `u8` (decimal or `0x` hex), returning `%131129086` on failure.
pub(crate) fn parse_u8_arg(arg: &RawArg) -> Result<u8, AsciiResponse> {
    let val = parse_u64_arg(arg)?;
    u8::try_from(val).map_err(|_err| AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG))
}

/// Parses an argument as signed `i32`, returning `%131129086` on failure.
pub(crate) fn parse_i32_arg(arg: &RawArg) -> Result<i32, AsciiResponse> {
    if arg.quoted {
        return Err(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG));
    }
    arg.text
        .parse::<i32>()
        .map_err(|_err| AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG))
}

/// Parses an argument as signed `i16`, returning `%131129086` on failure.
pub(crate) fn parse_i16_arg(arg: &RawArg) -> Result<i16, AsciiResponse> {
    if arg.quoted {
        return Err(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG));
    }
    arg.text
        .parse::<i16>()
        .map_err(|_err| AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG))
}

/// Builds an OK [`AsciiResponse`] with `micro_code = 64` (`%000064079`) when `rounded` is `true`,
/// or `micro_code = 0` (`%000000069`) otherwise.
pub(crate) fn ok_maybe_rounded(rounded: bool) -> AsciiResponse {
    if rounded {
        AsciiResponse::with_status(None, 0, WARN_MICRO_ROUNDED)
    } else {
        AsciiResponse::ok(None)
    }
}

// --- ORTEC CONNECTIONS-32 dollar-record formatters ---

fn append_checksum(body: &str) -> String {
    let cs = ortec_checksum(body);
    format!("{body}{cs:03}")
}

/// Formats an 8-bit unsigned dollar record (`"$Axxxccc"`).
pub(crate) fn format_a(value: u8) -> String {
    append_checksum(&format!("$A{value:03}"))
}

/// Formats a 16-bit unsigned dollar record (`"$Cxxxxxccc"`).
pub(crate) fn format_c(value: u16) -> String {
    append_checksum(&format!("$C{value:05}"))
}

/// Formats a pair of 16-bit unsigned values (`"$Dxxxxxyyyyyccc"`).
pub(crate) fn format_d(first: u16, second: u16) -> String {
    append_checksum(&format!("$D{first:05}{second:05}"))
}

/// Formats an unchecksummed ASCII dollar record (`"$F..."`).
pub(crate) fn format_f(text: &str) -> String {
    format!("$F{text}")
}

/// Formats a 32-bit unsigned dollar record (`"$Gxxxxxxxxxxccc"`).
pub(crate) fn format_g(value: u32) -> String {
    append_checksum(&format!("$G{value:010}"))
}

/// Formats an unchecksummed boolean dollar record (`"$IT"` or `"$IF"`).
pub(crate) fn format_bool(value: bool) -> String {
    if value {
        "$IT".to_owned()
    } else {
        "$IF".to_owned()
    }
}

/// Formats a configuration string dollar record (`"$J...ccc"`).
pub(crate) fn format_j(body: &str) -> String {
    append_checksum(&format!("$J{body}"))
}

/// Formats a `SHOW_STATUS` dollar record (`"$M<10><10><5><5><3>"`).
pub(crate) fn format_m(
    live_ticks: u32,
    true_ticks: u32,
    active_mask: u16,
    hw_status: u16,
) -> String {
    append_checksum(&format!(
        "$M{live_ticks:010}{true_ticks:010}{active_mask:05}{hw_status:05}"
    ))
}

/// Formats a labeled pair of 32-bit unsigned values (`"<label> %011u %011u"`).
pub(crate) fn format_ulong2(label: &str, first: u32, second: u32) -> String {
    format!("{label} {first:011} {second:011}")
}

/// Formats a labeled 4-word 32-bit unsigned array (`"<label> %011u %011u %011u %011u"`).
pub(crate) fn format_ulong4(label: &str, words: [u32; 4]) -> String {
    format!(
        "{label} {:011} {:011} {:011} {:011}",
        words[0], words[1], words[2], words[3]
    )
}

/// Formats a labeled signed 32-bit integer (`"<label> %011d"`).
pub(crate) fn format_long(label: &str, value: i32) -> String {
    format!("{label} {value:011}")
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
pub(crate) fn format_c_g15_8(value: f64) -> String {
    let neg = value.is_sign_negative() && value != 0.0_f64;
    if value.is_nan() {
        return format!("{:>width$}", "nan", width = C_FLOAT_WIDTH);
    }
    if value.is_infinite() {
        let sign_label = if value.is_sign_negative() {
            "-inf"
        } else {
            "inf"
        };
        return format!("{sign_label:>C_FLOAT_WIDTH$}");
    }
    if value == 0.0_f64 {
        return zero_pad_signed(false, "0", C_FLOAT_WIDTH);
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

/// Formats a labeled floating-point value (`"<label> %015.8g"`).
pub(crate) fn format_float(label: &str, value: f64) -> String {
    format!("{label} {}", format_c_g15_8(value))
}

/// Scans an ROI boolean slice from `cursor` for the next contiguous marked range, returning
/// `(start, width, next_cursor)`. Returns `(0, 0, channels.len())` when no further ROI exists.
pub(crate) fn scan_next_roi(channels: &[bool], cursor: usize) -> (u16, u16, usize) {
    let mut idx = cursor.min(channels.len());
    while channels.get(idx).is_some_and(|&flag| !flag) {
        idx = idx.saturating_add(1);
    }
    if idx >= channels.len() {
        return (0, 0, channels.len());
    }
    let start = idx;
    while channels.get(idx).is_some_and(|&flag| flag) {
        idx = idx.saturating_add(1);
    }
    (
        u16::try_from(start).unwrap_or(u16::MAX),
        u16::try_from(idx.saturating_sub(start)).unwrap_or(u16::MAX),
        idx,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatters_produce_exact_ortec_checksums() {
        assert_eq!(format_a(1), "$A001246");
        assert_eq!(format_c(1024), "$C01024094");
        assert_eq!(format_d(0, 1024), "$D0000001024079");
        assert_eq!(format_f("POS"), "$FPOS");
        assert_eq!(format_g(0), "$G0000000000075");
        assert_eq!(format_bool(true), "$IT");
        assert_eq!(format_bool(false), "$IF");
        assert_eq!(format_long("GAIN_ADJ", 0), "GAIN_ADJ 00000000000");
        assert_eq!(format_long("ZERO_ADJ", -5), "ZERO_ADJ -0000000005");
        assert_eq!(format_float("GAIN_FINE", 0.5), "GAIN_FINE 0000000000000.5");
        assert_eq!(
            format_ulong2("CONF_MASK", 0x7FFF_FFFF, 0x8000_0000),
            "CONF_MASK 02147483647 02147483648"
        );
    }

    #[test]
    fn parse_line_handles_whitespace_commas_and_quotes() {
        let line = parse_line("  set_roi 10, 20  ").unwrap();
        assert_eq!(line.tokens, vec!["SET", "ROI"]);
        let args = validate_arg_count(&line, 2, 2).unwrap();
        assert_eq!(
            args.first().map(|arg| parse_u16_arg(arg).unwrap()),
            Some(10)
        );
        assert_eq!(args.get(1).map(|arg| parse_u16_arg(arg).unwrap()), Some(20));

        // Quoted strings with escapes
        let quoted = parse_line("SET_DATA_APPLICATION \"KEY_1\", \"hello \\\"world\\\"\"").unwrap();
        let qargs = validate_arg_count(&quoted, 2, 2).unwrap();
        assert_eq!(qargs.first().map(|arg| arg.text.as_str()), Some("KEY_1"));
        assert_eq!(
            qargs.get(1).map(|arg| arg.text.as_str()),
            Some("hello \"world\"")
        );
    }

    #[test]
    fn parse_line_handles_checksum_and_errors() {
        // Valid optional trailing checksum is accepted and stripped (including arity gaps)
        let body = "SET_HV 500 ";
        let cs = ortec_checksum(body);
        let with_cs = format!("{body}{cs:03}");
        let parsed_cs = parse_line(&with_cs).unwrap();
        let cs_args = validate_arg_count(&parsed_cs, 1, 1).unwrap();
        assert_eq!(cs_args.len(), 1);
        assert_eq!(parse_u16_arg(cs_args.first().unwrap()).unwrap(), 500);

        let gap_body = "CLEAR_ROI ";
        let gap_cs = ortec_checksum(gap_body);
        let parsed_gap = parse_line(&format!("{gap_body}{gap_cs:03}")).unwrap();
        assert_eq!(validate_arities(&parsed_gap, &[0, 2]).unwrap().len(), 0);

        let sd_body = "SET_DATA 42 ";
        let sd_cs = ortec_checksum(sd_body);
        let parsed_sd = parse_line(&format!("{sd_body}{sd_cs:03}")).unwrap();
        let sd_args = validate_arities(&parsed_sd, &[1, 3]).unwrap();
        assert_eq!(sd_args.len(), 1);
        assert_eq!(parse_u32_arg(sd_args.first().unwrap()).unwrap(), 42);

        // Mismatched trailing pure-digit checksum returns %130128084
        let bad_cs = parse_line("SET_HV 500 000").unwrap();
        let cs_err = validate_arg_count(&bad_cs, 1, 1).unwrap_err();
        assert_eq!(cs_err.macro_code, 130);
        assert_eq!(cs_err.micro_code, 128);
        assert_eq!(cs_err.status, "%130128084");

        // Oversized record (> 512 bytes) returns %130129085
        let long_cmd = format!("SET_SNUM {}", "A".repeat(MAX_RECORD_LEN));
        let long_err = parse_line(&long_cmd).unwrap_err();
        assert_eq!(long_err.macro_code, 130);
        assert_eq!(long_err.micro_code, 129);
        assert_eq!(long_err.status, "%130129085");

        // Wrong arg count (2 extra args or too few) returns %131133081
        let bad_count = parse_line("SET_HV 500 600 700").unwrap();
        let err = validate_arg_count(&bad_count, 1, 1).unwrap_err();
        assert_eq!(err.macro_code, 131);
        assert_eq!(err.micro_code, 133);
        assert_eq!(err.status, "%131133081");
    }
}
