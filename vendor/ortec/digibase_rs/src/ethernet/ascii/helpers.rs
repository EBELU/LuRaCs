use crate::ascii_common::{
    ERR_MACRO_EXEC, ERR_MACRO_SYNTAX, ERR_MICRO_BUSY, ERR_MICRO_INVALID_ARG,
    ERR_MICRO_UNRECOGNIZED, ERR_MICRO_WRONG_ARGS, ParsedLine, RawArg, parse_f64_arg, parse_i16_arg,
    parse_i32_arg, parse_u8_arg, parse_u16_arg, parse_u32_arg, parse_u64_arg, validate_arg_count,
};
use crate::error::{DigiBaseError, Result};
use crate::types::AsciiResponse;

pub(super) fn expect_0_args(line: &ParsedLine) -> std::result::Result<(), AsciiResponse> {
    validate_arg_count(line, 0, 0).map(|_| ())
}

pub(super) fn expect_0_or_1_args(line: &ParsedLine) -> std::result::Result<(), AsciiResponse> {
    validate_arg_count(line, 0, 1).map(|_| ())
}

pub(super) fn expect_1_arg(line: &ParsedLine) -> std::result::Result<&RawArg, AsciiResponse> {
    let args = validate_arg_count(line, 1, 1)?;
    args.first()
        .ok_or_else(|| AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_WRONG_ARGS))
}

pub(super) fn expect_1_or_2_args(
    line: &ParsedLine,
) -> std::result::Result<(&RawArg, Option<&RawArg>), AsciiResponse> {
    let args = validate_arg_count(line, 1, 2)?;
    let mut iter = args.iter();
    let first = iter
        .next()
        .ok_or_else(|| AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_WRONG_ARGS))?;
    Ok((first, iter.next()))
}

pub(super) fn expect_2_args(
    line: &ParsedLine,
) -> std::result::Result<(&RawArg, &RawArg), AsciiResponse> {
    let args = validate_arg_count(line, 2, 2)?;
    let [arg0, arg1] = args else {
        return Err(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_WRONG_ARGS));
    };
    Ok((arg0, arg1))
}

pub(super) fn f64_to_i32_saturating(val: f64) -> i32 {
    if val.is_nan() {
        return 0_i32;
    }
    if val >= 0.0_f64 {
        return i32::try_from(f64_to_u64_saturating(val)).unwrap_or(i32::MAX);
    }
    let mag = f64_to_u64_saturating(-val);
    if mag >= 0x8000_0000_u64 {
        i32::MIN
    } else {
        i32::try_from(mag).unwrap_or(0_i32).saturating_neg()
    }
}

pub(super) fn f64_to_u16_saturating(val: f64) -> u16 {
    u16::try_from(f64_to_u64_saturating(val)).unwrap_or(u16::MAX)
}

fn f64_to_u64_saturating(val: f64) -> u64 {
    if val.is_nan() || val <= 0.0_f64 {
        return 0_u64;
    }
    let bits = val.to_bits();
    let biased_exp = (bits >> 52_u32) & 0x7FF_u64;
    if biased_exp < 1023_u64 {
        return 0_u64;
    }
    let exp = biased_exp.saturating_sub(1023_u64);
    if exp >= 64_u64 {
        return u64::MAX;
    }
    let mantissa = (bits & 0x000F_FFFF_FFFF_FFFF_u64) | (1_u64 << 52_u32);
    if exp >= 52_u64 {
        mantissa << u32::try_from(exp.saturating_sub(52_u64)).unwrap_or(0)
    } else {
        mantissa >> u32::try_from(52_u64.saturating_sub(exp)).unwrap_or(0)
    }
}

pub(super) fn map_client_err(err: DigiBaseError) -> Result<AsciiResponse> {
    match err {
        DigiBaseError::InvalidParameter { .. } => {
            Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_INVALID_ARG))
        }
        DigiBaseError::DeviceBusy => Ok(AsciiResponse::error(ERR_MACRO_EXEC, ERR_MICRO_BUSY)),
        DigiBaseError::CommandRejected {
            macro_code,
            micro_code,
        } => Ok(AsciiResponse::with_status(None, macro_code, micro_code)),
        DigiBaseError::UnsupportedFeature { .. } => Ok(AsciiResponse::error(
            ERR_MACRO_SYNTAX,
            ERR_MICRO_UNRECOGNIZED,
        )),
        other @ (DigiBaseError::Io(_)
        | DigiBaseError::Usb(_)
        | DigiBaseError::Timeout(_)
        | DigiBaseError::DeviceNotFound(_)
        | DigiBaseError::FpgaNotConfigured
        | DigiBaseError::FpgaLoadFailed(_)
        | DigiBaseError::Protocol(_)) => Err(other),
    }
}

pub(super) fn parse_1_f64(line: &ParsedLine) -> std::result::Result<f64, AsciiResponse> {
    expect_1_arg(line).and_then(parse_f64_arg)
}

pub(super) fn parse_1_i16(line: &ParsedLine) -> std::result::Result<i16, AsciiResponse> {
    expect_1_arg(line).and_then(parse_i16_arg)
}

pub(super) fn parse_1_or_2_f64_i32(
    line: &ParsedLine,
) -> std::result::Result<(f64, i32), AsciiResponse> {
    let (arg0, arg1) = expect_1_or_2_args(line)?;
    let val = parse_f64_arg(arg0)?;
    let delta = match arg1 {
        Some(arg) => parse_i32_arg(arg)?,
        None => 0_i32,
    };
    Ok((val, delta))
}

pub(super) fn parse_1_u8(line: &ParsedLine) -> std::result::Result<u8, AsciiResponse> {
    expect_1_arg(line).and_then(parse_u8_arg)
}

pub(super) fn parse_1_u16(line: &ParsedLine) -> std::result::Result<u16, AsciiResponse> {
    expect_1_arg(line).and_then(parse_u16_arg)
}

pub(super) fn parse_1_u32(line: &ParsedLine) -> std::result::Result<u32, AsciiResponse> {
    expect_1_arg(line).and_then(parse_u32_arg)
}

pub(super) fn parse_1_u64(line: &ParsedLine) -> std::result::Result<u64, AsciiResponse> {
    expect_1_arg(line).and_then(parse_u64_arg)
}

pub(super) fn parse_2_u16(line: &ParsedLine) -> std::result::Result<(u16, u16), AsciiResponse> {
    let (arg0, arg1) = expect_2_args(line)?;
    Ok((parse_u16_arg(arg0)?, parse_u16_arg(arg1)?))
}
