//! Deterministic numeric conversion helpers for `RadiaCode` calibration and `VSFR` encoding.

use crate::driver::DeviceError;

pub(super) fn encode_scaled_u32(val: f64, scale: f64, label: &str) -> Result<u32, DeviceError> {
    if !val.is_finite() || val < 0.0_f64 || (val * scale) > f64::from(u32::MAX) {
        return Err(DeviceError::Protocol(format!(
            "RadiaCode {label} {val} out of valid range"
        )));
    }
    Ok(f64_to_u32_saturating((val * scale).round()))
}

pub(in crate::devices::radiacode) fn f64_to_f32(val: f64) -> f32 {
    if val == 0.0_f64 {
        return if val.is_sign_negative() {
            -0.0_f32
        } else {
            0.0_f32
        };
    }
    if val.is_nan() {
        return f32::NAN;
    }
    if val.is_infinite() {
        return if val.is_sign_negative() {
            f32::NEG_INFINITY
        } else {
            f32::INFINITY
        };
    }
    let bits = val.to_bits();
    let sign = u32::try_from((bits >> 63_u32) & 1_u64).unwrap_or(0) << 31_u32;
    let exp64 = i32::try_from((bits >> 52_u32) & 0x7FF_u64).unwrap_or(0_i32);
    if exp64 == 0_i32 {
        return f32::from_bits(sign);
    }
    let sig = (bits & 0x000F_FFFF_FFFF_FFFF_u64) | (1_u64 << 52_u32);
    let exp32 = exp64.saturating_sub(1023).saturating_add(127);
    if exp32 >= 255_i32 {
        return f32::from_bits(sign | 0x7F80_0000_u32);
    }
    if exp32 <= 0_i32 {
        return round_subnormal_f32(sign, sig, exp32);
    }
    let truncated = sig >> 29_u32;
    let round_bit = (sig >> 28_u32) & 1_u64;
    let sticky = (sig & 0x0FFF_FFFF_u64) != 0;
    let inc = u64::from(round_bit == 1_u64 && (sticky || (truncated & 1_u64) != 0));
    let rounded = truncated.saturating_add(inc);
    let (final_exp, mant) = if rounded >= (1_u64 << 24_u32) {
        (exp32.saturating_add(1), 0_u32)
    } else {
        (exp32, u32::try_from(rounded & 0x007F_FFFF_u64).unwrap_or(0))
    };
    if final_exp >= 255_i32 {
        return f32::from_bits(sign | 0x7F80_0000_u32);
    }
    let exp_bits = u32::try_from(final_exp).unwrap_or(0) << 23_u32;
    f32::from_bits(sign | exp_bits | mant)
}

fn f64_to_u32_saturating(val: f64) -> u32 {
    if val.is_nan() || val <= 0.0_f64 {
        return 0_u32;
    }
    let bits = val.to_bits();
    let biased_exp = (bits >> 52_u32) & 0x7FF_u64;
    if biased_exp < 1023_u64 {
        return 0_u32;
    }
    let exp = biased_exp.saturating_sub(1023_u64);
    if exp >= 32_u64 {
        return u32::MAX;
    }
    let mantissa = (bits & 0x000F_FFFF_FFFF_FFFF_u64) | (1_u64 << 52_u32);
    let mag = if exp >= 52_u64 {
        mantissa << u32::try_from(exp.saturating_sub(52_u64)).unwrap_or(0)
    } else {
        mantissa >> u32::try_from(52_u64.saturating_sub(exp)).unwrap_or(0)
    };
    u32::try_from(mag).unwrap_or(u32::MAX)
}

fn round_subnormal_f32(sign: u32, sig: u64, exp32: i32) -> f32 {
    let shift = u32::try_from(30_i32.saturating_sub(exp32)).unwrap_or(64);
    if shift >= 54 {
        return f32::from_bits(sign);
    }
    let truncated = sig >> shift;
    let half_bit = 1_u64 << shift.saturating_sub(1);
    let low_mask = half_bit.saturating_sub(1);
    let round_bit = (sig & half_bit) != 0;
    let sticky = (sig & low_mask) != 0;
    let inc = u64::from(round_bit && (sticky || (truncated & 1_u64) != 0));
    let rounded = truncated.saturating_add(inc);
    f32::from_bits(sign | u32::try_from(rounded).unwrap_or(0))
}
