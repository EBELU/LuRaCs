//! `SHOW_*` dollar-formatted, enum/text, string-table, raw-spectrum, and labeled ASCII query handlers.

use super::exchange::{
    RawOutcome, arg_str, arg_u32, exchange_status, merge_status, query_2u32_fmt, query_3u32_fmt,
    query_f32_fmt, query_str_by_str_fmt, query_str_fmt, query_u32_fmt, read_f32_be,
    resolve_range_or_conv_gain, u32_to_u8_low, u32_to_u16_low,
};
use super::parser::ParsedCommand;
use super::{AsciiResponse, format};
use crate::device::{DigiDart, std_string_len};
use crate::error::{DigiDartError, classify_status};
use crate::protocol::status::DeviceStatus;
use crate::protocol::{opcodes, scaling};
use crate::transport::{RetryPolicy, Transport, TransportKind};

const fn app_str_len(kind: TransportKind) -> usize {
    match kind {
        TransportKind::Usb => opcodes::STRING_LEN_APP_DATA_USB,
        TransportKind::Serial => opcodes::STRING_LEN_APP_DATA_SERIAL,
    }
}

const fn short_str_len(kind: TransportKind) -> usize {
    match kind {
        TransportKind::Usb => opcodes::STRING_LEN_STD_USB,
        TransportKind::Serial => opcodes::STRING_LEN_SHORT_SERIAL,
    }
}

const fn monitor_str_len(kind: TransportKind) -> usize {
    match kind {
        TransportKind::Usb => opcodes::STRING_LEN_STD_USB,
        TransportKind::Serial => opcodes::STRING_LEN_MONITOR_SERIAL,
    }
}

fn format_gate_str(raw: &str) -> String {
    let upper = raw.to_ascii_uppercase();
    let mapped = if upper.starts_with("OFF") {
        "0OFF"
    } else if upper.starts_with("COI") {
        "1COI"
    } else if upper.starts_with("ANT") {
        "2ANT"
    } else if upper.starts_with("INH") {
        "3INH"
    } else {
        raw
    };
    format::format_f(mapped)
}

async fn dispatch_show_spectrum_raw<T: Transport>(
    digi: &DigiDart<T>,
    block_idx: u32,
    byte_offset: u16,
) -> Result<AsciiResponse, DigiDartError> {
    if usize::from(byte_offset) >= opcodes::RAW_SPECTRUM_BLOCK_BYTES {
        return Ok(AsciiResponse::percent_only(131, 129));
    }
    if block_idx
        .checked_mul(opcodes::RAW_SPECTRUM_BLOCK_WORDS)
        .is_none()
    {
        return Ok(AsciiResponse::percent_only(131, 128));
    }
    let slice = match digi
        .amplifier()
        .read_spectrum_raw(block_idx, byte_offset)
        .await
    {
        Ok(bytes) => bytes,
        Err(DigiDartError::Firmware(fw)) => {
            return Ok(AsciiResponse::percent_only(fw.macro_code, fw.micro_code));
        }
        Err(err) => return Err(err),
    };

    let mut hex = String::with_capacity(slice.len().saturating_mul(2));
    for byte in slice {
        use std::fmt::Write as _;
        if write!(&mut hex, "{byte:02X}").is_err() {
            break;
        }
    }
    Ok(AsciiResponse::ok_local(Some(format::format_f(&hex))))
}

pub(super) async fn dispatch_dollar_queries<T: Transport>(
    digi: &DigiDart<T>,
    kind: TransportKind,
    parsed: &ParsedCommand,
) -> Result<Option<AsciiResponse>, DigiDartError> {
    let args = &parsed.args;
    match parsed.cmd_id {
        106 | 126 | 132 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_u32_fmt(&mut proto, parsed.cmd_id, &[], |val| {
                    format::format_a(u32_to_u8_low(val))
                })
                .await?,
            ))
        }
        365 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_u32_fmt(
                    &mut proto,
                    opcodes::SHOW_DOIDENT_COUNT,
                    &arg_u32(args, 0).to_be_bytes(),
                    |val| format::format_a(u32_to_u8_low(val)),
                )
                .await?,
            ))
        }
        93 | 94 | 108 | 110..=112 | 117 | 124 | 129 | 141 | 157 | 161 | 164 | 210 | 289 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_u32_fmt(&mut proto, parsed.cmd_id, &[], |val| {
                    format::format_c(u32_to_u16_low(val))
                })
                .await?,
            ))
        }
        219 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_u32_fmt(
                    &mut proto,
                    opcodes::SHOW_TCCOMP,
                    &arg_u32(args, 0).to_be_bytes(),
                    |val| format::format_c(u32_to_u16_low(val)),
                )
                .await?,
            ))
        }
        _ => dispatch_dollar_d_queries(digi, kind, parsed, args).await,
    }
}

async fn dispatch_dollar_d_queries<T: Transport>(
    digi: &DigiDart<T>,
    kind: TransportKind,
    parsed: &ParsedCommand,
    args: &[f64],
) -> Result<Option<AsciiResponse>, DigiDartError> {
    match parsed.cmd_id {
        118..=120 | opcodes::SHOW_NEXT | opcodes::SHOW_ROI | 237 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_2u32_fmt(&mut proto, parsed.cmd_id, &[], |word0, word1| {
                    format::format_d(u32_to_u16_low(word0), u32_to_u16_low(word1))
                })
                .await?,
            ))
        }
        200 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_2u32_fmt(
                    &mut proto,
                    opcodes::SHOW_ROI_NUCLIDE,
                    &arg_u32(args, 0).to_be_bytes(),
                    |word0, word1| format::format_d(u32_to_u16_low(word0), u32_to_u16_low(word1)),
                )
                .await?,
            ))
        }
        232 => {
            let mut proto = digi.lock_protocol().await;
            let req = if args.is_empty() && kind == TransportKind::Usb {
                Vec::new()
            } else {
                arg_u32(args, 0).to_be_bytes().to_vec()
            };
            Ok(Some(
                query_2u32_fmt(&mut proto, opcodes::SHOW_ROI_MDA, &req, |word0, word1| {
                    format::format_d(u32_to_u16_low(word0), u32_to_u16_low(word1))
                })
                .await?,
            ))
        }
        _ => dispatch_dollar_g_bool_status_queries(digi, parsed, args).await,
    }
}

async fn dispatch_dollar_g_bool_status_queries<T: Transport>(
    digi: &DigiDart<T>,
    parsed: &ParsedCommand,
    args: &[f64],
) -> Result<Option<AsciiResponse>, DigiDartError> {
    match parsed.cmd_id {
        115 | 122 | 123 | 125 | 127 | 128 | 136 | 154..=156 | 162 | 191 | 220 | 266 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_u32_fmt(&mut proto, parsed.cmd_id, &[], format::format_g).await?,
            ))
        }
        95 | 116 | 138 | 139 | 145 | 148 | 163 | 181 | 185 | 192 | 246 | 259 | 262 | 264 | 277
        | 292 | 295 | 297 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_u32_fmt(&mut proto, parsed.cmd_id, &[], |val| {
                    format::format_bool(val != 0)
                })
                .await?,
            ))
        }
        104 | 105 | 152 | 153 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_3u32_fmt(&mut proto, parsed.cmd_id, |word0, word1, word2| {
                    format::format_n(
                        u32_to_u8_low(word0),
                        u32_to_u8_low(word1),
                        u32_to_u8_low(word2),
                    )
                })
                .await?,
            ))
        }
        _ => dispatch_roi_and_status_queries(digi, parsed, args).await,
    }
}

async fn dispatch_roi_and_status_queries<T: Transport>(
    digi: &DigiDart<T>,
    parsed: &ParsedCommand,
    args: &[f64],
) -> Result<Option<AsciiResponse>, DigiDartError> {
    match parsed.cmd_id {
        opcodes::SHOW_INTEGRAL | opcodes::SHOW_PEAK | opcodes::SHOW_PEAK_CHANNEL => {
            let (start, len, pre) = match resolve_range_or_conv_gain(digi, args, false).await? {
                Ok(range) => range,
                Err(resp) => return Ok(Some(resp)),
            };
            let mut req = [0_u8; 8];
            req[0..4].copy_from_slice(&start.to_be_bytes());
            req[4..8].copy_from_slice(&len.to_be_bytes());
            let mut proto = digi.lock_protocol().await;
            let mut resp = if parsed.cmd_id == opcodes::SHOW_PEAK_CHANNEL {
                query_u32_fmt(&mut proto, parsed.cmd_id, &req, |val| {
                    format::format_c(u32_to_u16_low(val))
                })
                .await?
            } else {
                query_u32_fmt(&mut proto, parsed.cmd_id, &req, format::format_g).await?
            };
            drop(proto);
            if let Some(status) = pre
                && classify_status(resp.macro_code, resp.micro_code).is_ok()
            {
                let (macro_code, micro_code) =
                    merge_status(status, (resp.macro_code, resp.micro_code));
                resp = AsciiResponse::from_status(macro_code, micro_code, resp.dollar);
            }
            Ok(Some(resp))
        }
        147 => {
            let mut proto = digi.lock_protocol().await;
            match exchange_status(
                &mut proto,
                opcodes::SHOW_STATUS,
                &[],
                16,
                RetryPolicy::Idempotent,
            )
            .await?
            {
                RawOutcome::Ok(resp) => {
                    let status = DeviceStatus::from_payload(&resp.payload)?;
                    Ok(Some(AsciiResponse::from_status(
                        resp.macro_code,
                        resp.micro_code,
                        Some(format::format_m(&status)),
                    )))
                }
                RawOutcome::ErrStatus(macro_code, micro_code) => {
                    Ok(Some(AsciiResponse::percent_only(macro_code, micro_code)))
                }
            }
        }
        _ => Ok(None),
    }
}

pub(super) async fn dispatch_enum_and_text_queries<T: Transport>(
    digi: &DigiDart<T>,
    kind: TransportKind,
    parsed: &ParsedCommand,
) -> Result<Option<AsciiResponse>, DigiDartError> {
    let args = &parsed.args;
    let strings = &parsed.strings;
    match parsed.cmd_id {
        114 | 209 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_u32_fmt(&mut proto, parsed.cmd_id, &[], |val| {
                    format::format_f(if val == 0 { "NEG" } else { "POS" })
                })
                .await?,
            ))
        }
        131 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_u32_fmt(&mut proto, opcodes::SHOW_MODE, &[], |val| {
                    let text = match (val, kind) {
                        (0, _) => "PHA",
                        (1, _) | (_, TransportKind::Usb) => "SAM",
                        (_, TransportKind::Serial) => "BAD",
                    };
                    format::format_f(text)
                })
                .await?,
            ))
        }
        144 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_u32_fmt(&mut proto, opcodes::SHOW_SHUTDOWN, &[], |val| {
                    let text = match val {
                        0 => "0TTL",
                        1 => "1ORT",
                        2 => "2SMA",
                        _ => "????",
                    };
                    format::format_f(text)
                })
                .await?,
            ))
        }
        186 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_u32_fmt(&mut proto, opcodes::SHOW_TRIGGER_SAMPLE, &[], |val| {
                    let text = match val {
                        0 => "0LLD",
                        1 => "1PKD",
                        2 => "2RANDOM",
                        3 => "3GATE",
                        _ => "????",
                    };
                    format::format_f(text)
                })
                .await?,
            ))
        }
        242 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_str_fmt(
                    &mut proto,
                    opcodes::SHOW_GATE,
                    &[],
                    std_string_len(kind),
                    format_gate_str,
                )
                .await?,
            ))
        }
        _ => dispatch_config_and_version_queries(digi, kind, parsed, args, strings).await,
    }
}

async fn dispatch_config_and_version_queries<T: Transport>(
    digi: &DigiDart<T>,
    kind: TransportKind,
    parsed: &ParsedCommand,
    args: &[f64],
    strings: &[String],
) -> Result<Option<AsciiResponse>, DigiDartError> {
    match parsed.cmd_id {
        146 => match kind {
            TransportKind::Usb => {
                // Returns empty "$F\n" if the USB descriptor is absent, unlike
                // SystemControl::serial_number which falls back to firmware 0x0092.
                let serial = digi
                    .lock_protocol()
                    .await
                    .transport_serial_number()
                    .unwrap_or("")
                    .to_owned();
                Ok(Some(AsciiResponse::ok_local(Some(format::format_f(
                    &serial,
                )))))
            }
            TransportKind::Serial => {
                let mut proto = digi.lock_protocol().await;
                Ok(Some(
                    query_str_fmt(
                        &mut proto,
                        opcodes::SHOW_SNUM_SERIAL,
                        &[],
                        opcodes::STRING_LEN_SNUM_SERIAL,
                        format::format_f,
                    )
                    .await?,
                ))
            }
        },
        97 => {
            let mut proto = digi.lock_protocol().await;
            match kind {
                TransportKind::Usb => Ok(Some(
                    query_str_fmt(
                        &mut proto,
                        opcodes::SHOW_CONFIGURATION,
                        &0_u32.to_be_bytes(),
                        opcodes::STRING_LEN_STD_USB,
                        format::format_j,
                    )
                    .await?,
                )),
                TransportKind::Serial => Ok(Some(
                    query_str_fmt(
                        &mut proto,
                        opcodes::SHOW_CONFIGURATION,
                        &[],
                        opcodes::STRING_LEN_CONFIG_SERIAL,
                        format::format_j,
                    )
                    .await?,
                )),
            }
        }
        265 => {
            let mut proto = digi.lock_protocol().await;
            let max_len = std_string_len(kind);
            Ok(Some(
                query_str_fmt(
                    &mut proto,
                    opcodes::SHOW_DETECTOR_VERSION,
                    &0_u32.to_be_bytes(),
                    max_len,
                    |text| match kind {
                        TransportKind::Usb => format!("{text}\n"),
                        TransportKind::Serial => format::format_f(text),
                    },
                )
                .await?,
            ))
        }
        _ => dispatch_string_table_queries(digi, kind, parsed, args, strings).await,
    }
}

async fn dispatch_string_table_queries<T: Transport>(
    digi: &DigiDart<T>,
    kind: TransportKind,
    parsed: &ParsedCommand,
    args: &[f64],
    strings: &[String],
) -> Result<Option<AsciiResponse>, DigiDartError> {
    match parsed.cmd_id {
        99 | 158 | 196 | 204 | 213 | 215 | 248 | 272 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_str_fmt(
                    &mut proto,
                    parsed.cmd_id,
                    &[],
                    std_string_len(kind),
                    format::format_f,
                )
                .await?,
            ))
        }
        103 | 254 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_str_by_str_fmt(
                    &mut proto,
                    parsed.cmd_id,
                    arg_str(strings, 0),
                    app_str_len(kind),
                )
                .await?,
            ))
        }
        194 | 195 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_str_fmt(
                    &mut proto,
                    parsed.cmd_id,
                    &arg_u32(args, 0).to_be_bytes(),
                    monitor_str_len(kind),
                    format::format_f,
                )
                .await?,
            ))
        }
        206 | 251 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_str_fmt(
                    &mut proto,
                    parsed.cmd_id,
                    &arg_u32(args, 0).to_be_bytes(),
                    short_str_len(kind),
                    format::format_f,
                )
                .await?,
            ))
        }
        _ => dispatch_indexed_string_queries(digi, kind, parsed, args).await,
    }
}

async fn dispatch_indexed_string_queries<T: Transport>(
    digi: &DigiDart<T>,
    kind: TransportKind,
    parsed: &ParsedCommand,
    args: &[f64],
) -> Result<Option<AsciiResponse>, DigiDartError> {
    match parsed.cmd_id {
        269 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_str_fmt(
                    &mut proto,
                    opcodes::SHOW_CONFIGURATION_ID,
                    &arg_u32(args, 0).to_be_bytes(),
                    std_string_len(kind),
                    format::format_f,
                )
                .await?,
            ))
        }
        293 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_str_fmt(
                    &mut proto,
                    opcodes::SHOW_SPECTRUM_DIR,
                    &arg_u32(args, 0).to_be_bytes(),
                    opcodes::STRING_LEN_STD_USB,
                    format::format_f,
                )
                .await?,
            ))
        }
        364 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_str_fmt(
                    &mut proto,
                    opcodes::SHOW_DOIDENT,
                    &arg_u32(args, 0).to_be_bytes(),
                    opcodes::STRING_LEN_DOIDENT_SERIAL,
                    format::format_f,
                )
                .await?,
            ))
        }
        294 => Ok(Some(
            dispatch_show_spectrum_raw(digi, arg_u32(args, 0), u32_to_u16_low(arg_u32(args, 1)))
                .await?,
        )),
        _ => Ok(None),
    }
}

pub(super) async fn dispatch_labeled_queries<T: Transport>(
    digi: &DigiDart<T>,
    kind: TransportKind,
    parsed: &ParsedCommand,
) -> Result<Option<AsciiResponse>, DigiDartError> {
    let args = &parsed.args;
    match parsed.cmd_id {
        102 | 109 | 149 | 150 | 159 | 160 | 193 => {
            let label = match parsed.cmd_id {
                102 => "CRM",
                109 => "GAIN_ADJ",
                149 => "THR_NEG",
                150 => "THR_POS",
                159 => "VERS_LOGI",
                160 => "ZERO_ADJ",
                _ => "MAX",
            };
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_u32_fmt(&mut proto, parsed.cmd_id, &[], |val| {
                    format::format_long(label, val.cast_signed())
                })
                .await?,
            ))
        }
        137 | 151 | 257 => {
            let (off_lbl, on_lbl) = match parsed.cmd_id {
                137 => ("PZ_DISA", "PZ_ENA"),
                151 => ("THR_DIS", "THR_ENA"),
                _ => ("PEAK_ALIGN_AUTO", "PEAK_ALIGN_MAN"),
            };
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_2u32_fmt(&mut proto, parsed.cmd_id, &[], |word0, word1| {
                    format::format_long(
                        if word0 == 0 { off_lbl } else { on_lbl },
                        word1.cast_signed(),
                    )
                })
                .await?,
            ))
        }
        _ => dispatch_labeled_scaled_queries(digi, kind, parsed, args).await,
    }
}

async fn dispatch_labeled_scaled_queries<T: Transport>(
    digi: &DigiDart<T>,
    kind: TransportKind,
    parsed: &ParsedCommand,
    args: &[f64],
) -> Result<Option<AsciiResponse>, DigiDartError> {
    match parsed.cmd_id {
        96 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_u32_fmt(&mut proto, opcodes::SHOW_BLRESTORE, &[], |val| {
                    format::format_float("BLRE", scaling::decode_blrestore(val))
                })
                .await?,
            ))
        }
        100 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_u32_fmt(&mut proto, opcodes::SHOW_CORRECTION_FLATTOP, &[], |val| {
                    format::format_float("CORR_FLAT", scaling::decode_correction_flattop(val))
                })
                .await?,
            ))
        }
        107 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_u32_fmt(&mut proto, opcodes::SHOW_DELAY_COLLECTION, &[], |val| {
                    format::format_float("DEL_COLL", scaling::decode_delay_collection(val, kind))
                })
                .await?,
            ))
        }
        113 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_u32_fmt(&mut proto, opcodes::SHOW_GAIN_FINE, &[], |val| {
                    format::format_float("GAIN_FINE", scaling::decode_fine_gain(val))
                })
                .await?,
            ))
        }
        142 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_u32_fmt(&mut proto, opcodes::SHOW_SHAPING_FLATTOP, &[], |val| {
                    format::format_float("SHAP_FLAT", scaling::decode_shaping_flattop(val))
                })
                .await?,
            ))
        }
        143 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_u32_fmt(&mut proto, opcodes::SHOW_SHAPING_RISETIME, &[], |val| {
                    format::format_float("SHAP_RISE", scaling::decode_shaping_risetime(val))
                })
                .await?,
            ))
        }
        _ => dispatch_labeled_float_queries(digi, parsed, args).await,
    }
}

async fn dispatch_labeled_float_queries<T: Transport>(
    digi: &DigiDart<T>,
    parsed: &ParsedCommand,
    args: &[f64],
) -> Result<Option<AsciiResponse>, DigiDartError> {
    match parsed.cmd_id {
        201 => {
            let mut proto = digi.lock_protocol().await;
            match exchange_status(
                &mut proto,
                opcodes::SHOW_NUCLIDE,
                &arg_u32(args, 0).to_be_bytes(),
                8,
                RetryPolicy::Idempotent,
            )
            .await?
            {
                RawOutcome::Ok(resp) => {
                    let word0 = f64::from(read_f32_be(&resp.payload, 0));
                    let word1 = f64::from(read_f32_be(&resp.payload, 4));
                    Ok(Some(AsciiResponse::from_status(
                        resp.macro_code,
                        resp.micro_code,
                        Some(format::format_float2("NUCLIDE", word0, word1)),
                    )))
                }
                RawOutcome::ErrStatus(macro_code, micro_code) => {
                    Ok(Some(AsciiResponse::percent_only(macro_code, micro_code)))
                }
            }
        }
        207 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_f32_fmt(
                    &mut proto,
                    opcodes::SHOW_NUCLIDE_COEFFICIENT,
                    &arg_u32(args, 0).to_be_bytes(),
                    |val| format::format_float("NUCLIDE_COEF", f64::from(val)),
                )
                .await?,
            ))
        }
        229 | 233 => {
            let label = if parsed.cmd_id == 229 {
                "MDA_PRES"
            } else {
                "MDA"
            };
            let peak = args
                .first()
                .map_or(0, |&val| scaling::f64_to_u32_saturating(val));
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_f32_fmt(&mut proto, parsed.cmd_id, &peak.to_be_bytes(), |val| {
                    format::format_float(label, f64::from(val))
                })
                .await?,
            ))
        }
        230 => {
            let mut proto = digi.lock_protocol().await;
            match exchange_status(
                &mut proto,
                opcodes::SHOW_MDA_COEFFICIENT,
                &[],
                12,
                RetryPolicy::Idempotent,
            )
            .await?
            {
                RawOutcome::Ok(resp) => Ok(Some(AsciiResponse::from_status(
                    resp.macro_code,
                    resp.micro_code,
                    Some(format::format_float3(
                        "MDA_COEF",
                        f64::from(read_f32_be(&resp.payload, 0)),
                        f64::from(read_f32_be(&resp.payload, 4)),
                        f64::from(read_f32_be(&resp.payload, 8)),
                    )),
                ))),
                RawOutcome::ErrStatus(macro_code, micro_code) => {
                    Ok(Some(AsciiResponse::percent_only(macro_code, micro_code)))
                }
            }
        }
        235 | 238 | 250 | 252 => {
            let label = match parsed.cmd_id {
                235 => "UNCE_PRES",
                238 => "UNCE",
                250 => "SHUT_TEMP",
                _ => "DET_TEMP",
            };
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_f32_fmt(&mut proto, parsed.cmd_id, &[], |val| {
                    format::format_float(label, f64::from(val))
                })
                .await?,
            ))
        }
        _ => Ok(None),
    }
}
