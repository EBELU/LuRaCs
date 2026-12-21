//! Transport-colliding, local/remote `LIST_*`, `VERIFY_*`, and window ASCII command handlers.

use super::exchange::{
    arg_f64, arg_u32, cmd_0_ascii, query_str_fmt, query_u32_fmt, query_window_or_conv_gain,
    u32_to_u16_low, validate_ascii_span,
};
use super::parser::ParsedCommand;
use super::{AsciiResponse, format};
use crate::device::{ChannelWindow, DigiDart};
use crate::error::DigiDartError;
use crate::protocol::status::{CONF_MASK, FeatureMask};
use crate::protocol::{opcodes, scaling};
use crate::transport::{DigiDartModel, RetryPolicy, Transport, TransportKind};

fn ensure_newline(mut text: String) -> String {
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text
}

pub(super) async fn dispatch_transport_collisions<T: Transport>(
    digi: &DigiDart<T>,
    kind: TransportKind,
    parsed: &ParsedCommand,
) -> Result<Option<AsciiResponse>, DigiDartError> {
    // Handle transport-colliding cmd_ids (278, 290, 938, 939) explicitly before the shared match.
    match (kind, parsed.cmd_id) {
        (TransportKind::Usb, 278) => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                cmd_0_ascii(
                    &mut proto,
                    opcodes::SET_GATE_INHIBIT_USB,
                    RetryPolicy::WriteOnly,
                )
                .await?,
            ))
        }
        (TransportKind::Serial, 290) => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                cmd_0_ascii(
                    &mut proto,
                    opcodes::SET_GATE_INHIBIT_SERIAL,
                    RetryPolicy::WriteOnly,
                )
                .await?,
            ))
        }
        (TransportKind::Usb, 290) => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_u32_fmt(&mut proto, opcodes::SHOW_WAIT, &[], |val| {
                    format::format_c(u32_to_u16_low(val))
                })
                .await?,
            ))
        }
        (TransportKind::Usb, 939) | (TransportKind::Serial, 938) => {
            let opcode = match (arg_u32(&parsed.args, 0), kind) {
                (1, _) => opcodes::SET_GATE_COINCIDENT,
                (2, _) => opcodes::SET_GATE_ANTICOINCIDENT,
                (3, TransportKind::Usb) => opcodes::SET_GATE_INHIBIT_USB,
                (3, TransportKind::Serial) => opcodes::SET_GATE_INHIBIT_SERIAL,
                _ => opcodes::SET_GATE_OFF,
            };
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                cmd_0_ascii(&mut proto, opcode, RetryPolicy::WriteOnly).await?,
            ))
        }
        (TransportKind::Usb, 938) | (TransportKind::Serial, 939) => Ok(Some(
            AsciiResponse::ok_local(Some(scaling::list_gate_string().to_owned())),
        )),
        _ => Ok(None),
    }
}

pub(super) async fn dispatch_local_lists<T: Transport>(
    digi: &DigiDart<T>,
    kind: TransportKind,
    model: DigiDartModel,
    parsed: &ParsedCommand,
) -> Result<Option<AsciiResponse>, DigiDartError> {
    let resp = match parsed.cmd_id {
        901..=905 | 918 | 920 | 921 | 923 | 934 => AsciiResponse::ok_local(None),
        925 | 929 => AsciiResponse::ok_local(Some(format::format_a(1))),
        931 | 189 => AsciiResponse::ok_local(Some(format::format_a(0))),
        927 => AsciiResponse::ok_local(Some("$FBIN\n".to_owned())),
        928 => AsciiResponse::ok_local(Some(format::format_bool(false))),
        930 => AsciiResponse::ok_local(Some("SHAP_CUSP 0000000000001.0\n".to_owned())),
        98 => AsciiResponse::ok_local(Some(format::format_ulong2(
            "CONF_MASK",
            CONF_MASK[0],
            CONF_MASK[1],
        ))),
        926 => AsciiResponse::ok_local(Some(format::format_ulong4(
            "FEATURES",
            FeatureMask::for_target(kind, model).words(),
        ))),
        _ => return dispatch_local_list_tables_and_verifies(digi, parsed).await,
    };
    Ok(Some(resp))
}

async fn dispatch_local_list_tables_and_verifies<T: Transport>(
    digi: &DigiDart<T>,
    parsed: &ParsedCommand,
) -> Result<Option<AsciiResponse>, DigiDartError> {
    let args = &parsed.args;
    let resp = match parsed.cmd_id {
        906 => AsciiResponse::ok_local(Some(scaling::list_blrestore_string().to_owned())),
        907 => AsciiResponse::ok_local(Some(scaling::list_correction_flattop_string().to_owned())),
        908 => AsciiResponse::ok_local(Some(scaling::list_gain_coarse_string().to_owned())),
        910 => {
            let min_gain = digi.lock_protocol().await.min_gain();
            AsciiResponse::ok_local(Some(scaling::list_gain_fine_string(min_gain)))
        }
        912 => AsciiResponse::ok_local(Some(scaling::list_roi_sample_string().to_owned())),
        913 => AsciiResponse::ok_local(Some(scaling::list_shaping_cusp_string().to_owned())),
        914 => AsciiResponse::ok_local(Some(scaling::list_shaping_flattop_string().to_owned())),
        915 => AsciiResponse::ok_local(Some(scaling::list_shaping_risetime_string().to_owned())),
        917 => AsciiResponse::ok_local(Some(scaling::list_trigger_sample_string().to_owned())),
        935 => {
            let val = scaling::verify_correction_flattop(arg_f64(args, 0), arg_f64(args, 1));
            AsciiResponse::ok_local(Some(format::format_float("CORR_FLAT", val)))
        }
        936 => {
            let val = scaling::verify_shaping_flattop(arg_f64(args, 0), arg_f64(args, 1));
            AsciiResponse::ok_local(Some(format::format_float("SHAP_FLAT", val)))
        }
        937 => {
            let val = scaling::verify_shaping_risetime(arg_f64(args, 0), arg_f64(args, 1));
            AsciiResponse::ok_local(Some(format::format_float("SHAP_RISE", val)))
        }
        _ => return Ok(None),
    };
    Ok(Some(resp))
}

pub(super) async fn dispatch_remote_lists_and_window<T: Transport>(
    digi: &DigiDart<T>,
    kind: TransportKind,
    model: DigiDartModel,
    parsed: &ParsedCommand,
) -> Result<Option<AsciiResponse>, DigiDartError> {
    match parsed.cmd_id {
        909 => {
            if kind == TransportKind::Usb && model == DigiDartModel::DigiDartLf {
                return Ok(Some(AsciiResponse::ok_local(Some(
                    scaling::list_gain_conversion_string(DigiDartModel::DigiDartLf, false)
                        .to_owned(),
                ))));
            }
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_u32_fmt(&mut proto, opcodes::SHOW_CGAIN_SPECIAL, &[], |val| {
                    scaling::list_gain_conversion_string(DigiDartModel::DigiDart, val != 0)
                        .to_owned()
                })
                .await?,
            ))
        }
        911 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_u32_fmt(&mut proto, opcodes::SHOW_NAI, &[], |val| {
                    scaling::list_hv_string(val != 0).to_owned()
                })
                .await?,
            ))
        }
        916 => {
            let mut proto = digi.lock_protocol().await;
            Ok(Some(
                query_str_fmt(
                    &mut proto,
                    opcodes::LIST_SHUTDOWN,
                    &[],
                    opcodes::STRING_LEN_LIST_SHUTDOWN,
                    |text| ensure_newline(text.to_owned()),
                )
                .await?,
            ))
        }
        _ => dispatch_window_commands(digi, parsed).await,
    }
}

async fn dispatch_window_commands<T: Transport>(
    digi: &DigiDart<T>,
    parsed: &ParsedCommand,
) -> Result<Option<AsciiResponse>, DigiDartError> {
    let args = &parsed.args;
    match parsed.cmd_id {
        919 | 922 => match query_window_or_conv_gain(digi, false).await? {
            Ok((win, (macro_code, micro_code))) => {
                digi.set_cached_window(win).await;
                Ok(Some(AsciiResponse::percent_only(macro_code, micro_code)))
            }
            Err(resp) => Ok(Some(resp)),
        },
        924 => match args.len() {
            0 => match query_window_or_conv_gain(digi, false).await? {
                Ok((win, (macro_code, micro_code))) => {
                    digi.set_cached_window(win).await;
                    Ok(Some(AsciiResponse::percent_only(macro_code, micro_code)))
                }
                Err(resp) => Ok(Some(resp)),
            },
            2 => {
                let start = arg_u32(args, 0);
                let len = arg_u32(args, 1);
                if let Err(resp) = validate_ascii_span(start, len) {
                    return Ok(Some(resp));
                }
                digi.set_cached_window(ChannelWindow { start, length: len })
                    .await;
                Ok(Some(AsciiResponse::ok_local(None)))
            }
            _ => Ok(Some(AsciiResponse::percent_only(131, 132))),
        },
        932 => match query_window_or_conv_gain(digi, true).await? {
            Ok((win, (macro_code, micro_code))) => Ok(Some(AsciiResponse::from_status(
                macro_code,
                micro_code,
                Some(format::format_d(
                    u32_to_u16_low(win.start),
                    u32_to_u16_low(win.length),
                )),
            ))),
            Err(resp) => Ok(Some(resp)),
        },
        _ => Ok(None),
    }
}
