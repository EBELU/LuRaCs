//! Mutating, scaled-setter, clear, backdoor, and simple ASCII command handlers.

use super::exchange::{
    RawOutcome, arg_f64, arg_str, arg_u32, cmd_0_ascii, cmd_2str_ascii, cmd_2u32_ascii,
    cmd_3f32_ascii, cmd_3u32_ascii, cmd_f32_ascii, cmd_f32_u32_ascii, cmd_str_ascii,
    cmd_u32_ascii, cmd_u32_str_ascii, exchange_status, merge_status, query_window_or_conv_gain,
    read_u32_be, resolve_range_or_conv_gain,
};
use super::parser::ParsedCommand;
use super::{AsciiResponse, format};
use crate::device::DigiDart;
use crate::error::{DigiDartError, classify_status};
use crate::protocol::{opcodes, scaling};
use crate::transport::{RetryPolicy, Transport, TransportKind};

pub(super) async fn dispatch_scaled_setters<T: Transport>(
    digi: &DigiDart<T>,
    kind: TransportKind,
    parsed: &ParsedCommand,
) -> Result<Option<AsciiResponse>, DigiDartError> {
    let val = arg_f64(&parsed.args, 0);
    match parsed.cmd_id {
        39 | 40 | 41 | 48 | 74 | 75 | 82 => {
            let (opcode, step) = match parsed.cmd_id {
                39 => (opcodes::SET_BLRESTORE, scaling::encode_blrestore(val)),
                40 => (
                    opcodes::SET_CORRECTION_ALL,
                    scaling::encode_correction_flattop(val),
                ),
                41 => (
                    opcodes::SET_CORRECTION_FLATTOP,
                    scaling::encode_correction_flattop(val),
                ),
                48 => (
                    opcodes::SET_DELAY_COLLECTION,
                    scaling::encode_delay_collection(val, kind),
                ),
                74 => (
                    opcodes::SET_SHAPING_FLATTOP,
                    scaling::encode_shaping_flattop(val),
                ),
                75 => (
                    opcodes::SET_SHAPING_RISETIME,
                    scaling::encode_shaping_risetime(val),
                ),
                _ => (
                    opcodes::SET_THRESHOLD_SAMPLE,
                    scaling::encode_threshold_sample(val),
                ),
            };
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                cmd_u32_ascii(&mut proto, opcode, step.raw, RetryPolicy::WriteOnly)
                    .await?
                    .apply_rounded(&mut proto, step.rounded),
            ))
        }
        54 => {
            let mut proto = digi.lock_protocol().await;
            let step = scaling::encode_fine_gain(val, proto.min_gain(), kind);
            let resp = cmd_u32_ascii(
                &mut proto,
                opcodes::SET_GAIN_FINE,
                step.raw,
                RetryPolicy::WriteOnly,
            )
            .await?
            .apply_rounded(&mut proto, step.rounded);
            drop(proto);
            Ok(Some(resp))
        }
        50 | 80 | 89 => {
            let raw_i32 = scaling::f64_to_i32_saturating(val);
            let word = match kind {
                TransportKind::Usb => raw_i32.wrapping_neg().cast_unsigned(),
                TransportKind::Serial => raw_i32.cast_unsigned(),
            };
            let opcode = match parsed.cmd_id {
                50 => opcodes::SET_GAIN_ADJUSTMENT,
                80 => opcodes::SET_THRESHOLD_NEGATIVE,
                _ => opcodes::SET_ZERO_ADJUSTMENT,
            };
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                cmd_u32_ascii(&mut proto, opcode, word, RetryPolicy::WriteOnly).await?,
            ))
        }
        _ => Ok(None),
    }
}

async fn dispatch_set_data<T: Transport>(
    digi: &DigiDart<T>,
    args: &[f64],
) -> Result<AsciiResponse, DigiDartError> {
    match args.len() {
        1 => {
            let (win, pre) = match query_window_or_conv_gain(digi, true).await? {
                Ok(found) => found,
                Err(resp) => return Ok(resp),
            };
            let mut proto = digi.lock_protocol().await;
            let res = cmd_3u32_ascii(
                &mut proto,
                opcodes::SET_DATA,
                win.start,
                win.length,
                arg_u32(args, 0),
                RetryPolicy::WriteOnly,
            )
            .await;
            proto.clear_sample_block_cache();
            drop(proto);
            let resp = res?;
            if classify_status(resp.macro_code, resp.micro_code).is_ok() {
                let (macro_code, micro_code) =
                    merge_status(pre, (resp.macro_code, resp.micro_code));
                return Ok(AsciiResponse::percent_only(macro_code, micro_code));
            }
            Ok(resp)
        }
        3 => {
            let start = arg_u32(args, 0);
            let len = arg_u32(args, 1);
            if start >= opcodes::SPECTRUM_FULL_RANGE {
                return Ok(AsciiResponse::percent_only(131, 128));
            }
            if start.saturating_add(len) > opcodes::SPECTRUM_FULL_RANGE {
                return Ok(AsciiResponse::percent_only(131, 129));
            }
            let mut proto = digi.lock_protocol().await;
            let res = cmd_3u32_ascii(
                &mut proto,
                opcodes::SET_DATA,
                start,
                len,
                arg_u32(args, 2),
                RetryPolicy::WriteOnly,
            )
            .await;
            proto.clear_sample_block_cache();
            res
        }
        _ => Ok(AsciiResponse::percent_only(131, 132)),
    }
}

async fn dispatch_backdoor<T: Transport>(
    digi: &DigiDart<T>,
    kind: TransportKind,
    args: &[f64],
) -> Result<AsciiResponse, DigiDartError> {
    let mut proto = digi.lock_protocol().await;
    let resp = match kind {
        TransportKind::Usb => {
            let mut req = [0_u8; 8];
            req[0..4].copy_from_slice(&arg_u32(args, 0).to_be_bytes());
            req[4..8].copy_from_slice(&arg_u32(args, 1).to_be_bytes());
            match exchange_status(&mut proto, opcodes::BACKDOOR, &req, 4, RetryPolicy::Never).await
            {
                Ok(RawOutcome::Ok(raw)) => Ok(AsciiResponse::from_status(
                    raw.macro_code,
                    raw.micro_code,
                    Some(format::format_g(read_u32_be(&raw.payload, 0))),
                )),
                Ok(RawOutcome::ErrStatus(macro_code, micro_code)) => {
                    Ok(AsciiResponse::percent_only(macro_code, micro_code))
                }
                Err(err) => Err(err),
            }
        }
        TransportKind::Serial => {
            cmd_3u32_ascii(
                &mut proto,
                opcodes::BACKDOOR,
                arg_u32(args, 0),
                arg_u32(args, 1),
                arg_u32(args, 2),
                RetryPolicy::Never,
            )
            .await
        }
    };
    proto.clear_sample_block_cache();
    resp
}

pub(super) async fn dispatch_multi_and_special_cmds<T: Transport>(
    digi: &DigiDart<T>,
    kind: TransportKind,
    parsed: &ParsedCommand,
) -> Result<Option<AsciiResponse>, DigiDartError> {
    let args = &parsed.args;
    match parsed.cmd_id {
        170 => {
            let mut proto = digi.lock_protocol().await;
            let first =
                cmd_0_ascii(&mut proto, opcodes::STOP_OPTIMIZE, RetryPolicy::WriteOnly).await?;
            if kind == TransportKind::Usb
                && classify_status(first.macro_code, first.micro_code).is_ok()
            {
                let second = cmd_0_ascii(
                    &mut proto,
                    opcodes::STOP_PZADJUST_AUTOMATIC,
                    RetryPolicy::WriteOnly,
                )
                .await?;
                drop(proto);
                if classify_status(second.macro_code, second.micro_code).is_err() {
                    return Ok(Some(second));
                }
                let (macro_code, micro_code) = merge_status(
                    (first.macro_code, first.micro_code),
                    (second.macro_code, second.micro_code),
                );
                return Ok(Some(AsciiResponse::percent_only(macro_code, micro_code)));
            }
            drop(proto);
            Ok(Some(first))
        }
        66 | 68 => {
            let target = if parsed.cmd_id == 66 {
                opcodes::SET_MODE_PHA
            } else {
                opcodes::SET_MODE_SAMPLE
            };
            let mut proto = digi.lock_protocol().await;
            let first_res =
                cmd_0_ascii(&mut proto, opcodes::CLEAR_ALL, RetryPolicy::WriteOnly).await;
            proto.clear_sample_block_cache();
            let first = match first_res {
                Ok(resp) => resp,
                Err(err) => {
                    drop(proto);
                    return Err(err);
                }
            };
            if classify_status(first.macro_code, first.micro_code).is_err() {
                drop(proto);
                return Ok(Some(first));
            }
            let second = cmd_0_ascii(&mut proto, target, RetryPolicy::WriteOnly).await?;
            drop(proto);
            if classify_status(second.macro_code, second.micro_code).is_err() {
                return Ok(Some(second));
            }
            let (macro_code, micro_code) = merge_status(
                (first.macro_code, first.micro_code),
                (second.macro_code, second.micro_code),
            );
            Ok(Some(AsciiResponse::percent_only(macro_code, micro_code)))
        }
        2 | 3 | 5 | 7 => dispatch_clear_cmds(digi, parsed.cmd_id, args).await,
        43 => Ok(Some(dispatch_set_data(digi, args).await?)),
        1 => Ok(Some(dispatch_backdoor(digi, kind, args).await?)),
        _ => Ok(None),
    }
}

async fn dispatch_clear_cmds<T: Transport>(
    digi: &DigiDart<T>,
    cmd_id: u16,
    args: &[f64],
) -> Result<Option<AsciiResponse>, DigiDartError> {
    match cmd_id {
        2 | 3 | 5 => {
            let opcode = match cmd_id {
                2 => opcodes::CLEAR,
                3 => opcodes::CLEAR_ALL,
                _ => opcodes::CLEAR_DATA,
            };
            let mut proto = digi.lock_protocol().await;
            let res = cmd_2u32_ascii(
                &mut proto,
                opcode,
                0,
                opcodes::SPECTRUM_FULL_RANGE,
                RetryPolicy::WriteOnly,
            )
            .await;
            proto.clear_sample_block_cache();
            drop(proto);
            Ok(Some(res?))
        }
        7 => {
            let (start, len, pre) = match resolve_range_or_conv_gain(digi, args, true).await? {
                Ok(range) => range,
                Err(resp) => return Ok(Some(resp)),
            };
            let mut proto = digi.lock_protocol().await;
            let resp = cmd_2u32_ascii(
                &mut proto,
                opcodes::CLEAR_ROI,
                start,
                len,
                RetryPolicy::WriteOnly,
            )
            .await?;
            drop(proto);
            if let Some(status) = pre
                && classify_status(resp.macro_code, resp.micro_code).is_ok()
            {
                let (macro_code, micro_code) =
                    merge_status(status, (resp.macro_code, resp.micro_code));
                return Ok(Some(AsciiResponse::percent_only(macro_code, micro_code)));
            }
            Ok(Some(resp))
        }
        _ => Ok(None),
    }
}

pub(super) async fn dispatch_simple_commands<T: Transport>(
    digi: &DigiDart<T>,
    parsed: &ParsedCommand,
) -> Result<Option<AsciiResponse>, DigiDartError> {
    let args = &parsed.args;
    let strings = &parsed.strings;
    match parsed.cmd_id {
        4
        | 6
        | 10..=28
        | 30
        | 31
        | 38
        | 55
        | 56
        | 77
        | 78
        | 101
        | 165..=169
        | 171
        | 180
        | 183
        | 184
        | 208
        | 211
        | 214
        | 216
        | 217
        | 221
        | 223
        | 239..=241
        | 260
        | 261
        | 275
        | 276
        | 298
        | 299
        | 363 => {
            let mut proto = digi.lock_protocol().await;
            let res = cmd_0_ascii(&mut proto, parsed.cmd_id, RetryPolicy::WriteOnly).await;
            if matches!(parsed.cmd_id, 38 | 221 | 223) {
                proto.clear_sample_block_cache();
            }
            drop(proto);
            Ok(Some(res?))
        }
        29 | 34 | 37 | 182 | 268 | 271 | 274 => {
            let mut proto = digi.lock_protocol().await;
            let res = cmd_0_ascii(&mut proto, parsed.cmd_id, RetryPolicy::Never).await;
            if matches!(parsed.cmd_id, 29 | 37 | 182 | 274) {
                proto.clear_sample_block_cache();
            }
            drop(proto);
            Ok(Some(res?))
        }
        _ => dispatch_simple_u32_commands(digi, parsed, args, strings).await,
    }
}

async fn dispatch_simple_u32_commands<T: Transport>(
    digi: &DigiDart<T>,
    parsed: &ParsedCommand,
    args: &[f64],
    strings: &[String],
) -> Result<Option<AsciiResponse>, DigiDartError> {
    match parsed.cmd_id {
        32
        | 47
        | 49
        | 51..=53
        | 57..=65
        | 67
        | 69..=71
        | 73
        | 76
        | 81
        | 85..=88
        | 90..=92
        | 188
        | 202
        | 244
        | opcodes::SET_CGAIN_SPECIAL
        | 256
        | 258
        | 263
        | 288
        | 291
        | 296 => {
            let mut proto = digi.lock_protocol().await;
            let res = cmd_u32_ascii(
                &mut proto,
                parsed.cmd_id,
                arg_u32(args, 0),
                RetryPolicy::WriteOnly,
            )
            .await;
            if parsed.cmd_id == 32 {
                proto.clear_sample_block_cache();
            }
            drop(proto);
            Ok(Some(res?))
        }
        9 | 172 | 267 | 270 => {
            let mut proto = digi.lock_protocol().await;
            let res = cmd_u32_ascii(
                &mut proto,
                parsed.cmd_id,
                arg_u32(args, 0),
                RetryPolicy::Never,
            )
            .await;
            if matches!(parsed.cmd_id, 9 | 172 | 267) {
                proto.clear_sample_block_cache();
            }
            drop(proto);
            Ok(Some(res?))
        }
        227 => {
            let peak = args
                .first()
                .map_or(20, |&val| scaling::f64_to_u32_saturating(val));
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                cmd_u32_ascii(
                    &mut proto,
                    opcodes::CLEAR_MDA_PRESET,
                    peak,
                    RetryPolicy::WriteOnly,
                )
                .await?,
            ))
        }
        _ => dispatch_multi_arg_commands(digi, parsed, args, strings).await,
    }
}

async fn dispatch_multi_arg_commands<T: Transport>(
    digi: &DigiDart<T>,
    parsed: &ParsedCommand,
    args: &[f64],
    strings: &[String],
) -> Result<Option<AsciiResponse>, DigiDartError> {
    match parsed.cmd_id {
        45 | 46 | 83 | 84 | 199 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                cmd_3u32_ascii(
                    &mut proto,
                    parsed.cmd_id,
                    arg_u32(args, 0),
                    arg_u32(args, 1),
                    arg_u32(args, 2),
                    RetryPolicy::WriteOnly,
                )
                .await?,
            ))
        }
        72 | 218 | 236 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                cmd_2u32_ascii(
                    &mut proto,
                    parsed.cmd_id,
                    arg_u32(args, 0),
                    arg_u32(args, 1),
                    RetryPolicy::WriteOnly,
                )
                .await?,
            ))
        }
        231 => {
            let peak = args
                .get(2)
                .map_or(0, |&val| scaling::f64_to_u32_saturating(val));
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                cmd_3u32_ascii(
                    &mut proto,
                    opcodes::SET_ROI_MDA,
                    arg_u32(args, 0),
                    arg_u32(args, 1),
                    peak,
                    RetryPolicy::WriteOnly,
                )
                .await?,
            ))
        }
        198 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                cmd_f32_u32_ascii(
                    &mut proto,
                    opcodes::SET_NUCLIDE_COEFFICIENT,
                    scaling::f64_to_f32(arg_f64(args, 0)),
                    arg_u32(args, 1),
                    RetryPolicy::WriteOnly,
                )
                .await?,
            ))
        }
        226 => {
            let peak = args
                .get(1)
                .map_or(20, |&val| scaling::f64_to_u32_saturating(val));
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                cmd_f32_u32_ascii(
                    &mut proto,
                    opcodes::SET_MDA_PRESET,
                    scaling::f64_to_f32(arg_f64(args, 0)),
                    peak,
                    RetryPolicy::WriteOnly,
                )
                .await?,
            ))
        }
        228 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                cmd_3f32_ascii(
                    &mut proto,
                    opcodes::SET_MDA_COEFFICIENT,
                    scaling::f64_to_f32(arg_f64(args, 0)),
                    scaling::f64_to_f32(arg_f64(args, 1)),
                    scaling::f64_to_f32(arg_f64(args, 2)),
                    RetryPolicy::WriteOnly,
                )
                .await?,
            ))
        }
        _ => dispatch_float_and_string_commands(digi, parsed, args, strings).await,
    }
}

async fn dispatch_float_and_string_commands<T: Transport>(
    digi: &DigiDart<T>,
    parsed: &ParsedCommand,
    args: &[f64],
    strings: &[String],
) -> Result<Option<AsciiResponse>, DigiDartError> {
    match parsed.cmd_id {
        234 | 249 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                cmd_f32_ascii(
                    &mut proto,
                    parsed.cmd_id,
                    scaling::f64_to_f32(arg_f64(args, 0)),
                    RetryPolicy::WriteOnly,
                )
                .await?,
            ))
        }
        44 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                cmd_2str_ascii(
                    &mut proto,
                    opcodes::SET_DATA_APPLICATION,
                    arg_str(strings, 0),
                    arg_str(strings, 1),
                    RetryPolicy::WriteOnly,
                )
                .await?,
            ))
        }
        205 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                cmd_u32_str_ascii(
                    &mut proto,
                    opcodes::SET_NUCLIDE_DESCRIPTION,
                    arg_u32(args, 0),
                    arg_str(strings, 0),
                    RetryPolicy::WriteOnly,
                )
                .await?,
            ))
        }
        79 | 253 => {
            // SET_SNUM writes permanent identity metadata and SET_DETECTOR_CMD forwards
            // non-idempotent detector passthrough commands; neither may be auto-retried.
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                cmd_str_ascii(
                    &mut proto,
                    parsed.cmd_id,
                    arg_str(strings, 0),
                    RetryPolicy::Never,
                )
                .await?,
            ))
        }
        197 | 203 | 212 | 243 | 247 | 273 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                cmd_str_ascii(
                    &mut proto,
                    parsed.cmd_id,
                    arg_str(strings, 0),
                    RetryPolicy::WriteOnly,
                )
                .await?,
            ))
        }
        _ => Ok(None),
    }
}
