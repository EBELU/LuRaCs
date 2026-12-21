//! ORTEC CONNECTIONS-32 command parser, prefix matcher, and argument validator.
//!
//! Matches per-word `min_len` (`1..=4`) prefix abbreviations case-insensitively, parses
//! numeric and quoted/unquoted string arguments, verifies optional trailing 8-bit sum
//! checksums, and validates `MINMAX` bounds.

use crate::ascii::format;
use crate::ascii::tables::{CommandEntry, VERBS, WordEntry, lookup_command, mods_for, nouns_for};
use crate::protocol::scaling;
use crate::transport::TransportKind;

/// Maximum accepted ASCII command length (excluding trailing `\r`/`\n`).
/// Large enough for `SET_DATA_APPLICATION` with two 128-byte quoted strings.
pub const MAX_RECORD_LEN: usize = 512;
/// Maximum command header length before arguments.
pub const MAX_CMD_WORD_LEN: usize = 63;
/// Maximum decoded byte length of each quoted string argument.
pub const MAX_STRING_ARG_LEN: usize = 128;
/// Maximum number of string arguments allowed per command.
pub const MAX_STRING_ARGS: usize = 2;

/// Syntax, communication, or validation error encoded as a firmware `%aaabbbccc\r` pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PercentError {
    /// Macro error code (`129`, `130`, or `131`).
    pub macro_code: u8,
    /// Micro error code refining the failure.
    pub micro_code: u8,
}

impl PercentError {
    /// Constructs a new [`PercentError`].
    #[must_use]
    pub const fn new(macro_code: u8, micro_code: u8) -> Self {
        Self {
            macro_code,
            micro_code,
        }
    }

    /// Formats this error as a checksummed `"%aaabbbccc\r"` record.
    #[must_use]
    pub fn to_percent_string(self) -> String {
        format::format_percent(self.macro_code, self.micro_code)
    }
}

/// Validated ASCII command ready for dispatch against [`crate::DigiDart`].
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedCommand {
    /// Validated numeric arguments (up to 4).
    pub args: Vec<f64>,
    /// Numeric `cmd_id` resolved from `NIMCMD`.
    pub cmd_id: u16,
    /// `true` if the corresponding argument contained `'-'`, `'.'`, `'e'`, or `'E'`.
    pub is_float_arg: Vec<bool>,
    /// Canonical uppercase command name (e.g., `"ENABLE_OVERFLOW_PRESET"`).
    pub name: &'static str,
    /// Quoted (or unquoted string-slot) string arguments (up to 2).
    pub strings: Vec<String>,
    /// Transport table (`Usb` or `Serial`) used to resolve the command.
    pub transport: TransportKind,
    /// `true` when this command is an unsupported stub returning `%131133081\r`.
    pub unsupported_stub: bool,
}

struct NumericToken<'raw> {
    is_float: bool,
    is_pure_digits: bool,
    raw: &'raw str,
    start_byte: usize,
    value: f64,
}

const fn accepts_string_args(cmd_id: u16) -> bool {
    matches!(
        cmd_id,
        44 | 79 | 103 | 197 | 203 | 205 | 212 | 243 | 247 | 253 | 254 | 273
    )
}

/// Matches `word` against `table` using per-word `min_len` prefix matching.
///
/// An empty string returns `Some(0)`. Non-empty inputs are compared uppercase against each entry
/// in table order, returning the first entry where `input.len() >= entry.min_len` and
/// `entry.name.starts_with(input)`.
#[must_use]
pub fn lookup_word(table: &[WordEntry], word: &str) -> Option<u8> {
    if word.is_empty() {
        return Some(0);
    }
    let upper = word.to_ascii_uppercase();
    table
        .iter()
        .find(|entry| upper.len() >= usize::from(entry.min_len) && entry.name.starts_with(&upper))
        .map(|entry| entry.id)
}

const fn is_ws(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t')
}

fn skip_ws(bytes: &[u8], pos: &mut usize) {
    while bytes.get(*pos).is_some_and(|&byte| is_ws(byte)) {
        *pos = pos.saturating_add(1);
    }
}

fn parse_quoted_string(bytes: &[u8], pos: &mut usize) -> Result<String, PercentError> {
    // Caller ensures bytes[*pos] == b'"'
    *pos = pos.saturating_add(1);
    let mut out = Vec::new();
    while let Some(&byte) = bytes.get(*pos) {
        *pos = pos.saturating_add(1);
        match byte {
            b'"' => {
                return String::from_utf8(out).map_err(|_err| PercentError::new(129, 132));
            }
            b'\\' => {
                let Some(&esc) = bytes.get(*pos) else {
                    return Err(PercentError::new(129, 132));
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
                if out.len() >= MAX_STRING_ARG_LEN {
                    return Err(PercentError::new(130, 129));
                }
                out.push(decoded);
            }
            other => {
                if out.len() >= MAX_STRING_ARG_LEN {
                    return Err(PercentError::new(130, 129));
                }
                out.push(other);
            }
        }
    }
    // Unterminated quote
    Err(PercentError::new(129, 132))
}

fn resolve_command_entry(
    cmd_word: &str,
    transport: TransportKind,
) -> Result<&'static CommandEntry, PercentError> {
    if cmd_word.is_empty() {
        return Err(PercentError::new(131, 133));
    }
    if cmd_word.len() > MAX_CMD_WORD_LEN {
        return Err(PercentError::new(130, 129));
    }

    let upper_cmd = cmd_word.to_ascii_uppercase();
    let mut parts = upper_cmd.split('_');
    let verb_s = parts.next().unwrap_or("");
    let noun_s = parts.next().unwrap_or("");
    let mod_s = parts.next().unwrap_or("");
    if parts.next().is_some() {
        return Err(PercentError::new(129, 132));
    }

    let verb = lookup_word(VERBS, verb_s);
    let noun = lookup_word(nouns_for(transport), noun_s);
    let modifier = lookup_word(mods_for(transport), mod_s);

    let mut word_err = 0_u8;
    if verb.is_none() {
        word_err |= 1;
    }
    if noun.is_none() {
        word_err |= 2;
    }
    if modifier.is_none() {
        word_err |= 4;
    }
    if word_err != 0 {
        return Err(PercentError::new(129, word_err));
    }

    let verb_id = verb.unwrap_or(0);
    if verb_id == 0 {
        return Err(PercentError::new(131, 133));
    }
    let noun_id = noun.unwrap_or(0);
    let mod_id = modifier.unwrap_or(0);

    lookup_command(transport, verb_id, noun_id, mod_id).ok_or_else(|| PercentError::new(129, 132))
}

fn consume_optional_comma(bytes: &[u8], pos: &mut usize) {
    skip_ws(bytes, pos);
    if bytes.get(*pos) == Some(&b',') {
        *pos = pos.saturating_add(1);
    }
}

fn parse_unquoted_arg<'raw>(
    trimmed: &'raw str,
    bytes: &[u8],
    pos: &mut usize,
    entry: &CommandEntry,
    num_tokens: &mut Vec<NumericToken<'raw>>,
    strings: &mut Vec<String>,
) -> Result<(), PercentError> {
    let start_byte = *pos;
    while let Some(&byte) = bytes.get(*pos)
        && !is_ws(byte)
        && byte != b','
    {
        *pos = pos.saturating_add(1);
    }
    let Some(raw) = trimmed.get(start_byte..*pos) else {
        return Err(PercentError::new(129, 132));
    };
    consume_optional_comma(bytes, pos);
    match raw.parse::<f64>() {
        Ok(val) if val.is_finite() => {
            let is_float = raw
                .bytes()
                .any(|byte| matches!(byte, b'-' | b'.' | b'e' | b'E'));
            let is_pure_digits =
                !raw.is_empty() && raw.bytes().all(|byte| byte.is_ascii_digit());
            num_tokens.push(NumericToken {
                is_float,
                is_pure_digits,
                raw,
                start_byte,
                value: val,
            });
            Ok(())
        }
        _ => {
            if accepts_string_args(entry.cmd_id) && strings.len() < MAX_STRING_ARGS {
                strings.push(raw.to_owned());
                Ok(())
            } else {
                let arg_idx = u8::try_from(num_tokens.len().min(3)).unwrap_or(3);
                Err(PercentError::new(131, 128_u8.saturating_add(arg_idx)))
            }
        }
    }
}

fn parse_arguments<'raw>(
    trimmed: &'raw str,
    bytes: &[u8],
    start_pos: usize,
    entry: &CommandEntry,
) -> Result<(Vec<NumericToken<'raw>>, Vec<String>), PercentError> {
    let mut pos = start_pos;
    consume_optional_comma(bytes, &mut pos);
    skip_ws(bytes, &mut pos);

    let mut num_tokens: Vec<NumericToken<'raw>> = Vec::new();
    let mut strings: Vec<String> = Vec::new();

    while pos < bytes.len() {
        skip_ws(bytes, &mut pos);
        let Some(&next_byte) = bytes.get(pos) else {
            break;
        };
        if next_byte == b'"' {
            if strings.len() >= MAX_STRING_ARGS {
                return Err(PercentError::new(131, 132));
            }
            let quoted = parse_quoted_string(bytes, &mut pos)?;
            strings.push(quoted);
            consume_optional_comma(bytes, &mut pos);
        } else if next_byte == b',' {
            num_tokens.push(NumericToken {
                is_float: false,
                is_pure_digits: false,
                raw: "",
                start_byte: pos,
                value: 0.0,
            });
            pos = pos.saturating_add(1);
        } else {
            parse_unquoted_arg(
                trimmed,
                bytes,
                &mut pos,
                entry,
                &mut num_tokens,
                &mut strings,
            )?;
        }
    }

    Ok((num_tokens, strings))
}

/// Parses a CONNECTIONS-32 command string against the USB `NIMWORD`/`NIMCMD` tables.
///
/// A trailing 8-bit sum checksum is recognized only when exactly one extra pure-digit argument
/// follows the command's `max_args`. Quoted strings are delimited by matching `"` bytes; adjacent
/// quoted strings without a separating comma or space are accepted as consecutive string arguments.
///
/// # Errors
/// Returns [`PercentError`] for syntax (`129`), checksum/length (`130`), or argument count /
/// `MINMAX` validation (`131`) failures.
pub fn parse_command(input: &str) -> Result<ParsedCommand, PercentError> {
    parse_command_for(input, TransportKind::Usb)
}

/// Parses a CONNECTIONS-32 command string against the specified transport's `NIMWORD`/`NIMCMD`
/// tables (`TransportKind::Usb` = 320 entries, `TransportKind::Serial` = 311 entries).
///
/// A trailing 8-bit sum checksum is recognized only when exactly one extra pure-digit argument
/// follows the command's `max_args`. Quoted strings are delimited by matching `"` bytes; adjacent
/// quoted strings without a separating comma or space are accepted as consecutive string arguments.
///
/// # Errors
/// Returns [`PercentError`] for syntax (`129`), checksum/length (`130`), or argument count /
/// `MINMAX` validation (`131`) failures.
pub fn parse_command_for(
    input: &str,
    transport: TransportKind,
) -> Result<ParsedCommand, PercentError> {
    let trimmed = input
        .trim_end_matches(['\r', '\n'])
        .trim_start_matches([' ', '\t']);

    if trimmed.len() > MAX_RECORD_LEN {
        return Err(PercentError::new(130, 129));
    }

    let bytes = trimmed.as_bytes();
    let cmd_end = bytes
        .iter()
        .position(|&byte| is_ws(byte) || byte == b',')
        .unwrap_or(bytes.len());
    let Some(cmd_word) = trimmed.get(..cmd_end) else {
        return Err(PercentError::new(129, 132));
    };

    let entry = resolve_command_entry(cmd_word, transport)?;
    let (mut num_tokens, strings) = parse_arguments(trimmed, bytes, cmd_end, entry)?;

    // Optional trailing 8-bit sum checksum when exactly one extra pure-digit argument is present.
    let max_args = usize::from(entry.max_args);
    let min_args = usize::from(entry.min_args);
    if num_tokens.len() == max_args.saturating_add(1)
        && let Some(last) = num_tokens.last()
        && last.is_pure_digits
        && let Some(prefix) = bytes.get(..last.start_byte)
    {
        let expected = format::checksum(prefix);
        if last.raw.parse::<u16>().ok() == Some(u16::from(expected)) {
            num_tokens.pop();
        } else {
            return Err(PercentError::new(130, 128));
        }
    }

    if num_tokens.len() < min_args || num_tokens.len() > max_args {
        return Err(PercentError::new(131, 132));
    }

    for (idx, tok) in num_tokens.iter().enumerate() {
        let Some(&mm_idx) = entry.mm.get(idx) else {
            return Err(PercentError::new(
                131,
                128_u8.saturating_add(u8::try_from(idx).unwrap_or(u8::MAX)),
            ));
        };
        if !scaling::validate_minmax(usize::from(mm_idx), tok.value) {
            return Err(PercentError::new(
                131,
                128_u8.saturating_add(u8::try_from(idx).unwrap_or(u8::MAX)),
            ));
        }
    }

    let args = num_tokens.iter().map(|tok| tok.value).collect();
    let is_float_arg = num_tokens.iter().map(|tok| tok.is_float).collect();

    Ok(ParsedCommand {
        args,
        cmd_id: entry.cmd_id,
        is_float_arg,
        name: entry.name,
        strings,
        transport,
        unsupported_stub: entry.unsupported_stub,
    })
}
