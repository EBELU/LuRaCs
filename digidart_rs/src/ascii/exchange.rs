//! Shared wire-exchange, payload encoding, and range-resolution helpers for ASCII dispatch.

use super::{AsciiResponse, format};
use crate::device::{ChannelWindow, DigiDart};
use crate::error::{DigiDartError, classify_status};
use crate::protocol::{ProtocolClient, opcodes, scaling};
use crate::transport::{RawResponse, RetryPolicy, Transport};

pub(super) enum RawOutcome {
    ErrStatus(u8, u8),
    Ok(RawResponse),
}

pub(super) const fn merge_status(first: (u8, u8), second: (u8, u8)) -> (u8, u8) {
    let sub = if (second.1 & 0x07) != 0 {
        second.1 & 0x07
    } else {
        first.1 & 0x07
    };
    let flags = (first.1 | second.1) & !0x07;
    let macro_code = match (first.0, second.0) {
        (3, _) | (_, 3) => 3,
        (1, _) | (_, 1) => 1,
        (_, code) => code,
    };
    (macro_code, flags | sub)
}

pub(super) fn read_u32_be(payload: &[u8], offset: usize) -> u32 {
    let Some(slice) = offset
        .checked_add(4)
        .and_then(|end| payload.get(offset..end))
    else {
        return 0;
    };
    let Ok(arr) = <[u8; 4]>::try_from(slice) else {
        return 0;
    };
    u32::from_be_bytes(arr)
}

pub(super) fn read_f32_be(payload: &[u8], offset: usize) -> f32 {
    f32::from_bits(read_u32_be(payload, offset))
}

fn decode_cstr(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(bytes.len());
    let slice = bytes.get(..end).unwrap_or(bytes);
    String::from_utf8_lossy(slice).into_owned()
}

fn push_cstr(buf: &mut Vec<u8>, text: &str) -> Result<(), ()> {
    if text.as_bytes().contains(&0) {
        return Err(());
    }
    buf.extend_from_slice(text.as_bytes());
    buf.push(0);
    Ok(())
}

pub(super) const fn u32_to_u8_low(val: u32) -> u8 {
    let [_, _, _, low] = val.to_be_bytes();
    low
}

pub(super) const fn u32_to_u16_low(val: u32) -> u16 {
    let [_, _, hi, lo] = val.to_be_bytes();
    u16::from_be_bytes([hi, lo])
}

pub(super) fn arg_u32(args: &[f64], idx: usize) -> u32 {
    scaling::f64_to_u32_saturating(args.get(idx).copied().unwrap_or(0.0_f64))
}

pub(super) fn arg_f64(args: &[f64], idx: usize) -> f64 {
    args.get(idx).copied().unwrap_or(0.0_f64)
}

pub(super) fn arg_str(strings: &[String], idx: usize) -> &str {
    strings.get(idx).map_or("", String::as_str)
}

pub(super) async fn exchange_status<T: Transport>(
    proto: &mut ProtocolClient<T>,
    opcode: u16,
    payload: &[u8],
    expected_len: usize,
    retry: RetryPolicy,
) -> Result<RawOutcome, DigiDartError> {
    let resp = proto
        .raw_exchange(opcode, payload, expected_len, retry)
        .await?;
    if classify_status(resp.macro_code, resp.micro_code).is_err() {
        return Ok(RawOutcome::ErrStatus(resp.macro_code, resp.micro_code));
    }
    if resp.payload.len() < expected_len {
        return Err(DigiDartError::Protocol(format!(
            "short response payload for opcode 0x{opcode:04X}: expected at least {expected_len} bytes, got {}",
            resp.payload.len()
        )));
    }
    Ok(RawOutcome::Ok(resp))
}

pub(super) async fn cmd_0_ascii<T: Transport>(
    proto: &mut ProtocolClient<T>,
    opcode: u16,
    retry: RetryPolicy,
) -> Result<AsciiResponse, DigiDartError> {
    match exchange_status(proto, opcode, &[], 0, retry).await? {
        RawOutcome::Ok(resp) => Ok(AsciiResponse::percent_only(
            resp.macro_code,
            resp.micro_code,
        )),
        RawOutcome::ErrStatus(macro_code, micro_code) => {
            Ok(AsciiResponse::percent_only(macro_code, micro_code))
        }
    }
}

pub(super) async fn cmd_u32_ascii<T: Transport>(
    proto: &mut ProtocolClient<T>,
    opcode: u16,
    val: u32,
    retry: RetryPolicy,
) -> Result<AsciiResponse, DigiDartError> {
    match exchange_status(proto, opcode, &val.to_be_bytes(), 0, retry).await? {
        RawOutcome::Ok(resp) => Ok(AsciiResponse::percent_only(
            resp.macro_code,
            resp.micro_code,
        )),
        RawOutcome::ErrStatus(macro_code, micro_code) => {
            Ok(AsciiResponse::percent_only(macro_code, micro_code))
        }
    }
}

pub(super) async fn cmd_2u32_ascii<T: Transport>(
    proto: &mut ProtocolClient<T>,
    opcode: u16,
    first: u32,
    second: u32,
    retry: RetryPolicy,
) -> Result<AsciiResponse, DigiDartError> {
    let mut payload = [0_u8; 8];
    payload[0..4].copy_from_slice(&first.to_be_bytes());
    payload[4..8].copy_from_slice(&second.to_be_bytes());
    match exchange_status(proto, opcode, &payload, 0, retry).await? {
        RawOutcome::Ok(resp) => Ok(AsciiResponse::percent_only(
            resp.macro_code,
            resp.micro_code,
        )),
        RawOutcome::ErrStatus(macro_code, micro_code) => {
            Ok(AsciiResponse::percent_only(macro_code, micro_code))
        }
    }
}

pub(super) async fn cmd_3u32_ascii<T: Transport>(
    proto: &mut ProtocolClient<T>,
    opcode: u16,
    first: u32,
    second: u32,
    third: u32,
    retry: RetryPolicy,
) -> Result<AsciiResponse, DigiDartError> {
    let mut payload = [0_u8; 12];
    payload[0..4].copy_from_slice(&first.to_be_bytes());
    payload[4..8].copy_from_slice(&second.to_be_bytes());
    payload[8..12].copy_from_slice(&third.to_be_bytes());
    match exchange_status(proto, opcode, &payload, 0, retry).await? {
        RawOutcome::Ok(resp) => Ok(AsciiResponse::percent_only(
            resp.macro_code,
            resp.micro_code,
        )),
        RawOutcome::ErrStatus(macro_code, micro_code) => {
            Ok(AsciiResponse::percent_only(macro_code, micro_code))
        }
    }
}

pub(super) async fn cmd_f32_ascii<T: Transport>(
    proto: &mut ProtocolClient<T>,
    opcode: u16,
    val: f32,
    retry: RetryPolicy,
) -> Result<AsciiResponse, DigiDartError> {
    match exchange_status(proto, opcode, &val.to_be_bytes(), 0, retry).await? {
        RawOutcome::Ok(resp) => Ok(AsciiResponse::percent_only(
            resp.macro_code,
            resp.micro_code,
        )),
        RawOutcome::ErrStatus(macro_code, micro_code) => {
            Ok(AsciiResponse::percent_only(macro_code, micro_code))
        }
    }
}

pub(super) async fn cmd_f32_u32_ascii<T: Transport>(
    proto: &mut ProtocolClient<T>,
    opcode: u16,
    first: f32,
    second: u32,
    retry: RetryPolicy,
) -> Result<AsciiResponse, DigiDartError> {
    let mut payload = [0_u8; 8];
    payload[0..4].copy_from_slice(&first.to_be_bytes());
    payload[4..8].copy_from_slice(&second.to_be_bytes());
    match exchange_status(proto, opcode, &payload, 0, retry).await? {
        RawOutcome::Ok(resp) => Ok(AsciiResponse::percent_only(
            resp.macro_code,
            resp.micro_code,
        )),
        RawOutcome::ErrStatus(macro_code, micro_code) => {
            Ok(AsciiResponse::percent_only(macro_code, micro_code))
        }
    }
}

pub(super) async fn cmd_3f32_ascii<T: Transport>(
    proto: &mut ProtocolClient<T>,
    opcode: u16,
    first: f32,
    second: f32,
    third: f32,
    retry: RetryPolicy,
) -> Result<AsciiResponse, DigiDartError> {
    let mut payload = [0_u8; 12];
    payload[0..4].copy_from_slice(&first.to_be_bytes());
    payload[4..8].copy_from_slice(&second.to_be_bytes());
    payload[8..12].copy_from_slice(&third.to_be_bytes());
    match exchange_status(proto, opcode, &payload, 0, retry).await? {
        RawOutcome::Ok(resp) => Ok(AsciiResponse::percent_only(
            resp.macro_code,
            resp.micro_code,
        )),
        RawOutcome::ErrStatus(macro_code, micro_code) => {
            Ok(AsciiResponse::percent_only(macro_code, micro_code))
        }
    }
}

pub(super) async fn cmd_str_ascii<T: Transport>(
    proto: &mut ProtocolClient<T>,
    opcode: u16,
    text: &str,
    retry: RetryPolicy,
) -> Result<AsciiResponse, DigiDartError> {
    let mut payload = Vec::with_capacity(text.len().saturating_add(1));
    if push_cstr(&mut payload, text).is_err() {
        return Ok(AsciiResponse::percent_only(131, 128));
    }
    match exchange_status(proto, opcode, &payload, 0, retry).await? {
        RawOutcome::Ok(resp) => Ok(AsciiResponse::percent_only(
            resp.macro_code,
            resp.micro_code,
        )),
        RawOutcome::ErrStatus(macro_code, micro_code) => {
            Ok(AsciiResponse::percent_only(macro_code, micro_code))
        }
    }
}

pub(super) async fn cmd_2str_ascii<T: Transport>(
    proto: &mut ProtocolClient<T>,
    opcode: u16,
    first: &str,
    second: &str,
    retry: RetryPolicy,
) -> Result<AsciiResponse, DigiDartError> {
    let mut payload =
        Vec::with_capacity(first.len().saturating_add(second.len()).saturating_add(2));
    if push_cstr(&mut payload, first).is_err() {
        return Ok(AsciiResponse::percent_only(131, 128));
    }
    if push_cstr(&mut payload, second).is_err() {
        return Ok(AsciiResponse::percent_only(131, 129));
    }
    match exchange_status(proto, opcode, &payload, 0, retry).await? {
        RawOutcome::Ok(resp) => Ok(AsciiResponse::percent_only(
            resp.macro_code,
            resp.micro_code,
        )),
        RawOutcome::ErrStatus(macro_code, micro_code) => {
            Ok(AsciiResponse::percent_only(macro_code, micro_code))
        }
    }
}

pub(super) async fn cmd_u32_str_ascii<T: Transport>(
    proto: &mut ProtocolClient<T>,
    opcode: u16,
    word: u32,
    text: &str,
    retry: RetryPolicy,
) -> Result<AsciiResponse, DigiDartError> {
    let mut payload = Vec::with_capacity(4_usize.saturating_add(text.len()).saturating_add(1));
    payload.extend_from_slice(&word.to_be_bytes());
    if push_cstr(&mut payload, text).is_err() {
        return Ok(AsciiResponse::percent_only(131, 129));
    }
    match exchange_status(proto, opcode, &payload, 0, retry).await? {
        RawOutcome::Ok(resp) => Ok(AsciiResponse::percent_only(
            resp.macro_code,
            resp.micro_code,
        )),
        RawOutcome::ErrStatus(macro_code, micro_code) => {
            Ok(AsciiResponse::percent_only(macro_code, micro_code))
        }
    }
}

pub(super) async fn query_u32_fmt<T: Transport>(
    proto: &mut ProtocolClient<T>,
    opcode: u16,
    payload: &[u8],
    fmt_fn: impl FnOnce(u32) -> String,
) -> Result<AsciiResponse, DigiDartError> {
    match exchange_status(proto, opcode, payload, 4, RetryPolicy::Idempotent).await? {
        RawOutcome::Ok(resp) => Ok(AsciiResponse::from_status(
            resp.macro_code,
            resp.micro_code,
            Some(fmt_fn(read_u32_be(&resp.payload, 0))),
        )),
        RawOutcome::ErrStatus(macro_code, micro_code) => {
            Ok(AsciiResponse::percent_only(macro_code, micro_code))
        }
    }
}

pub(super) async fn query_2u32_fmt<T: Transport>(
    proto: &mut ProtocolClient<T>,
    opcode: u16,
    payload: &[u8],
    fmt_fn: impl FnOnce(u32, u32) -> String,
) -> Result<AsciiResponse, DigiDartError> {
    match exchange_status(proto, opcode, payload, 8, RetryPolicy::Idempotent).await? {
        RawOutcome::Ok(resp) => Ok(AsciiResponse::from_status(
            resp.macro_code,
            resp.micro_code,
            Some(fmt_fn(
                read_u32_be(&resp.payload, 0),
                read_u32_be(&resp.payload, 4),
            )),
        )),
        RawOutcome::ErrStatus(macro_code, micro_code) => {
            Ok(AsciiResponse::percent_only(macro_code, micro_code))
        }
    }
}

pub(super) async fn query_3u32_fmt<T: Transport>(
    proto: &mut ProtocolClient<T>,
    opcode: u16,
    fmt_fn: impl FnOnce(u32, u32, u32) -> String,
) -> Result<AsciiResponse, DigiDartError> {
    match exchange_status(proto, opcode, &[], 12, RetryPolicy::Idempotent).await? {
        RawOutcome::Ok(resp) => Ok(AsciiResponse::from_status(
            resp.macro_code,
            resp.micro_code,
            Some(fmt_fn(
                read_u32_be(&resp.payload, 0),
                read_u32_be(&resp.payload, 4),
                read_u32_be(&resp.payload, 8),
            )),
        )),
        RawOutcome::ErrStatus(macro_code, micro_code) => {
            Ok(AsciiResponse::percent_only(macro_code, micro_code))
        }
    }
}

pub(super) async fn query_f32_fmt<T: Transport>(
    proto: &mut ProtocolClient<T>,
    opcode: u16,
    payload: &[u8],
    fmt_fn: impl FnOnce(f32) -> String,
) -> Result<AsciiResponse, DigiDartError> {
    match exchange_status(proto, opcode, payload, 4, RetryPolicy::Idempotent).await? {
        RawOutcome::Ok(resp) => Ok(AsciiResponse::from_status(
            resp.macro_code,
            resp.micro_code,
            Some(fmt_fn(read_f32_be(&resp.payload, 0))),
        )),
        RawOutcome::ErrStatus(macro_code, micro_code) => {
            Ok(AsciiResponse::percent_only(macro_code, micro_code))
        }
    }
}

pub(super) async fn query_str_fmt<T: Transport>(
    proto: &mut ProtocolClient<T>,
    opcode: u16,
    req: &[u8],
    max_len: usize,
    fmt_fn: impl FnOnce(&str) -> String,
) -> Result<AsciiResponse, DigiDartError> {
    match exchange_status(proto, opcode, req, max_len, RetryPolicy::Idempotent).await? {
        RawOutcome::Ok(resp) => {
            let slice = resp.payload.get(..max_len).unwrap_or(&resp.payload);
            let text = decode_cstr(slice);
            Ok(AsciiResponse::from_status(
                resp.macro_code,
                resp.micro_code,
                Some(fmt_fn(&text)),
            ))
        }
        RawOutcome::ErrStatus(macro_code, micro_code) => {
            Ok(AsciiResponse::percent_only(macro_code, micro_code))
        }
    }
}

pub(super) async fn query_str_by_str_fmt<T: Transport>(
    proto: &mut ProtocolClient<T>,
    opcode: u16,
    key: &str,
    max_len: usize,
) -> Result<AsciiResponse, DigiDartError> {
    let mut req = Vec::with_capacity(key.len().saturating_add(1));
    if push_cstr(&mut req, key).is_err() {
        return Ok(AsciiResponse::percent_only(131, 128));
    }
    query_str_fmt(proto, opcode, &req, max_len, format::format_f).await
}

pub(super) async fn query_window_or_conv_gain<T: Transport>(
    digi: &DigiDart<T>,
    use_cached_window: bool,
) -> Result<Result<(ChannelWindow, (u8, u8)), AsciiResponse>, DigiDartError> {
    if use_cached_window && let Some(win) = digi.cached_window().await {
        return Ok(Ok((win, (0, 0))));
    }
    let mut proto = digi.lock_protocol().await;
    match exchange_status(
        &mut proto,
        opcodes::SHOW_GAIN_CONVERSION,
        &[],
        4,
        RetryPolicy::Idempotent,
    )
    .await?
    {
        RawOutcome::Ok(resp) => {
            let len = read_u32_be(&resp.payload, 0);
            Ok(Ok((
                ChannelWindow {
                    start: 0,
                    length: len,
                },
                (resp.macro_code, resp.micro_code),
            )))
        }
        RawOutcome::ErrStatus(macro_code, micro_code) => {
            Ok(Err(AsciiResponse::percent_only(macro_code, micro_code)))
        }
    }
}

pub(super) fn validate_ascii_span(start: u32, len: u32) -> Result<(), AsciiResponse> {
    if start >= opcodes::SPECTRUM_FULL_RANGE {
        return Err(AsciiResponse::percent_only(131, 128));
    }
    if len == 0 || start.saturating_add(len) > opcodes::SPECTRUM_FULL_RANGE {
        return Err(AsciiResponse::percent_only(131, 129));
    }
    Ok(())
}

pub(super) async fn resolve_range_or_conv_gain<T: Transport>(
    digi: &DigiDart<T>,
    args: &[f64],
    use_cached_window: bool,
) -> Result<Result<(u32, u32, Option<(u8, u8)>), AsciiResponse>, DigiDartError> {
    match args.len() {
        0 => match query_window_or_conv_gain(digi, use_cached_window).await? {
            Ok((win, status)) => Ok(Ok((win.start, win.length, Some(status)))),
            Err(resp) => Ok(Err(resp)),
        },
        2 => {
            let start = arg_u32(args, 0);
            let len = arg_u32(args, 1);
            if let Err(resp) = validate_ascii_span(start, len) {
                return Ok(Err(resp));
            }
            Ok(Ok((start, len, None)))
        }
        _ => Ok(Err(AsciiResponse::percent_only(131, 132))),
    }
}
