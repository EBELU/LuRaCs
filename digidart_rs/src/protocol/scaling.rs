//! Fixed-point scaling, step quantization, `LIST_*`/`VERIFY_*` tables, and `MINMAX` bounds
//! for ORTEC `digiDART` and `digiDART-LF` wire-protocol parameters.

use crate::transport::{DigiDartModel, TransportKind};

/// Default USB minimum fine-gain index (`CONFIG/MinGain`).
pub const DEFAULT_MIN_GAIN: u32 = 88_437;
/// Maximum fine-gain index (`196607 / 196608`).
pub const MAX_FINE_GAIN_INDEX: u32 = 196_607;
/// Fine-gain denominator (`3 * 65536 = 196608`).
pub const FINE_GAIN_DENOMINATOR: f64 = 196_608.0;
/// Fine-gain step size (`1.0 / 196608.0`).
pub const FINE_GAIN_STEP: f64 = 1.0 / FINE_GAIN_DENOMINATOR;
/// Fine-gain rounding tolerance (`0.01 * FINE_GAIN_STEP`).
pub const FINE_GAIN_EPS: f64 = 0.01 * FINE_GAIN_STEP;

/// Allowed coarse gain values (`LIST_GAIN_COARSE`).
pub const COARSE_GAINS: &[u32] = &[1, 2, 4, 8, 16, 32];
/// Allowed conversion gains for `DigiDartLf` (`LIST_GAIN_CONVERSION`).
pub const CONVERSION_GAINS_LF: &[u32] = &[512, 1024, 2048];
/// Allowed conversion gains for `DigiDart` / RS-232 when `SHOW_CGAIN_SPECIAL != 1`.
pub const CONVERSION_GAINS_STD: &[u32] = &[512, 1024, 2048, 4096, 8192, 0x4000];
/// Allowed conversion gains for `DigiDart` / RS-232 when `SHOW_CGAIN_SPECIAL == 1`.
pub const CONVERSION_GAINS_SPECIAL: &[u32] = &[512, 1024, 2048, 4096, 8192, 0x4000, 0x8000];
/// Gate mode names (`LIST_GATE`).
pub const GATE_MODES: &[&str] = &["Off", "Coincidence", "Anticoincidence", "Inhibit"];
/// Sample trigger names (`LIST_TRIGGER_SAMPLE`).
pub const SAMPLE_TRIGGERS: &[&str] = &["LLD", "PKD", "Random", "Gate"];
/// Sample ROI names (`LIST_ROI_SAMPLE`).
pub const SAMPLE_ROIS: &[&str] = &["PUR", "BLN", "BLRG", "BLD", "BUSY", "GATE", "RESV", "PKDET"];

/// 34-entry parameter bounds table shared across USB and RS-232 wire commands.
pub const MINMAX: [(f64, f64); 34] = [
    (0.0, 0.0),                                                // 0
    (1.0, 1.0),                                                // 1
    (1.0, 12.0),                                               // 2
    (0.0, 23.0),                                               // 3
    (1.0, 31.0),                                               // 4
    (0.0, 59.0),                                               // 5
    (0.0, 99.0),                                               // 6
    (0.0, 4_095.0),                                            // 7
    (0.0, 32_767.0),                                           // 8
    (0.0, 32_768.0),                                           // 9
    (0.0, 2_147_483_647.0),                                    // 10 (i32::MAX)
    (0.0, 4_294_967_295.0),                                    // 11 (u32::MAX)
    (0.0, 65_535.0),                                           // 12
    (0.0, 255.0),                                              // 13
    (0.0, 16_777_215.0),                                       // 14 (24-bit max)
    (0.0, 512.0),                                              // 15
    (1.0, 100.0),                                              // 16
    (0.0, 3.0),                                                // 17
    (0.0, 5_000.0),                                            // 18
    (256.0, 4_096.0),                                          // 19
    (-8_388_608.0, 0.0),                                       // 20 (-2^23)
    (-65_535.0, 65_535.0),                                     // 21
    (10.0, 100.0),                                             // 22
    (-3.402_823_466_385_288_6e38, 3.402_823_466_385_288_6e38), // 23 (-f32::MAX..=f32::MAX)
    (-128.0, 127.0),                                           // 24
    (0.0, 1_024.0),                                            // 25
    (0.0, 9.0),                                                // 26
    (0.0, 1.0),                                                // 27
    (0.0, 10.0),                                               // 28
    (0.0, 19.0),                                               // 29
    (0.0, 100.0),                                              // 30
    (-10_000.0, 10_000.0),                                     // 31
    (0.0, 0.0),                                                // 32
    (0.0, 7.0),                                                // 33
];

/// Result of quantizing a caller-supplied scalar to hardware step units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct StepValue<T> {
    /// Raw unsigned integer transmitted on the wire.
    pub raw: u32,
    /// `true` when `|value - requested| > 0.01 * step` or clamping occurred (warning bit `0x40`).
    pub rounded: bool,
    /// Effective quantized value corresponding to `raw`.
    pub value: T,
}

/// Converts a non-negative `f64` to `u64` with saturation (truncating fractional bits).
pub(crate) fn f64_to_u64_saturating(val: f64) -> u64 {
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

/// Converts a non-negative `f64` to `u32` with saturation (truncating fractional bits).
pub(crate) fn f64_to_u32_saturating(val: f64) -> u32 {
    u32::try_from(f64_to_u64_saturating(val)).unwrap_or(u32::MAX)
}

/// Converts a finite `f64` to `i32` with saturation (truncating fractional bits).
pub(crate) fn f64_to_i32_saturating(val: f64) -> i32 {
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

#[cfg(feature = "ascii")]
fn round_subnormal_f32(sign: u32, sig: u64, exp32: i32) -> f32 {
    let shift = u32::try_from(30_i32.saturating_sub(exp32)).unwrap_or(64);
    if shift >= 54 {
        return f32::from_bits(sign);
    }
    let shifted = sig >> shift;
    let round_bit = (sig >> shift.saturating_sub(1)) & 1_u64;
    let sticky_mask = (1_u64 << shift.saturating_sub(1)).saturating_sub(1);
    let sticky = (sig & sticky_mask) != 0;
    let inc = u64::from(round_bit == 1_u64 && (sticky || (shifted & 1_u64) != 0));
    let rounded = shifted.saturating_add(inc);
    let mant = u32::try_from(rounded).unwrap_or(0);
    f32::from_bits(sign | mant)
}

/// Converts an `f64` to the nearest `f32` (matching IEEE-754 round-to-nearest-even).
#[cfg(feature = "ascii")]
pub(crate) fn f64_to_f32(val: f64) -> f32 {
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

/// Rounds `val` into `[min, max]` on discrete increments of `step`.
#[must_use]
pub fn round_to_step(val: f64, min: f64, max: f64, step: f64) -> (u32, f64) {
    let idx = if val.is_nan() || val <= min {
        0
    } else {
        let clamped = val.min(max);
        f64_to_u32_saturating((((clamped - min) / step) + 0.5_f64).abs())
    };
    (idx, f64::from(idx).mul_add(step, min))
}

/// Returns `true` when `effective` differs from `requested` by more than `0.01 * step`.
#[must_use]
pub fn is_rounded(requested: f64, effective: f64, step: f64) -> bool {
    !requested.is_finite() || (effective - requested).abs() > 0.01 * step
}

/// Encodes a fine-gain value (`0.0..=196607/196608`, step `1/196608`).
///
/// On USB, values below `min_gain / 196608.0` clamp to `min_gain` and set `rounded = true`.
/// On RS-232, the minimum raw index clamps to `0`.
#[must_use]
pub fn encode_fine_gain(val: f64, min_gain: u32, transport: TransportKind) -> StepValue<f64> {
    let max_val = f64::from(MAX_FINE_GAIN_INDEX) / FINE_GAIN_DENOMINATOR;
    let (mut idx, mut value) = round_to_step(val, 0.0, max_val, FINE_GAIN_STEP);
    if matches!(transport, TransportKind::Usb) {
        let min_idx = min_gain.min(MAX_FINE_GAIN_INDEX);
        if idx < min_idx {
            idx = min_idx;
            value = f64::from(idx) / FINE_GAIN_DENOMINATOR;
        }
    }
    StepValue {
        raw: idx,
        value,
        rounded: is_rounded(val, value, FINE_GAIN_STEP),
    }
}

/// Decodes a raw fine-gain index to its floating-point multiplier (`raw / 196608.0`).
#[must_use]
pub fn decode_fine_gain(raw: u32) -> f64 {
    f64::from(raw) / FINE_GAIN_DENOMINATOR
}

/// Encodes `BLRESTORE` (`10.0..=100.0`, step `1.0`) via the device exponential transform.
#[must_use]
pub fn encode_blrestore(val: f64) -> StepValue<f64> {
    let (_idx, rounded_val) = round_to_step(val, 10.0, 100.0, 1.0);
    let raw_f = (1.0_f64 - (-0.1_f64 / rounded_val).exp())
        .mul_add(2048.0_f64, 0.5_f64)
        .floor();
    let raw = f64_to_u32_saturating(raw_f);
    StepValue {
        raw,
        value: rounded_val,
        rounded: is_rounded(val, rounded_val, 1.0),
    }
}

/// Decodes a raw `BLRESTORE` register value via `floor(0.1 / -ln(1 - raw / 2048) + 0.5)`.
#[must_use]
pub fn decode_blrestore(raw: u32) -> f64 {
    if raw == 0 || raw >= 2048 {
        return 0.0;
    }
    ((0.1 / -(1.0 - f64::from(raw) / 2048.0).ln()) + 0.5).floor()
}

/// Encodes `CORRECTION_FLATTOP` / `CORRECTION_ALL` (`-1.0..=127/128`, step `1/128`).
///
/// Note: TX sends the unsigned step index `0..=255`, while RX decodes `raw as i32 / 128.0`.
#[must_use]
pub fn encode_correction_flattop(val: f64) -> StepValue<f64> {
    let step = 1.0_f64 / 128.0_f64;
    let (idx, eff) = round_to_step(val, -1.0, 127.0 / 128.0, step);
    StepValue {
        raw: idx,
        value: eff,
        rounded: is_rounded(val, eff, step),
    }
}

/// Decodes a raw `CORRECTION_FLATTOP` word (`raw as i32 / 128.0`).
#[must_use]
pub fn decode_correction_flattop(raw: u32) -> f64 {
    f64::from(raw.cast_signed()) / 128.0
}

/// Encodes `DELAY_COLLECTION` (USB: `0.2..=6.3` step `0.1`, TX `idx + 2`; RS-232: `0.25..=1.6` step `0.05`, TX `idx`).
#[must_use]
pub fn encode_delay_collection(val: f64, transport: TransportKind) -> StepValue<f64> {
    match transport {
        TransportKind::Usb => {
            let (idx, eff) = round_to_step(val, 0.2, 6.3, 0.1);
            StepValue {
                raw: idx.saturating_add(2),
                value: eff,
                rounded: is_rounded(val, eff, 0.1),
            }
        }
        TransportKind::Serial => {
            let (idx, eff) = round_to_step(val, 0.25, 1.6, 0.05);
            StepValue {
                raw: idx,
                value: eff,
                rounded: is_rounded(val, eff, 0.05),
            }
        }
    }
}

/// Decodes a raw `DELAY_COLLECTION` word (`raw * 0.1` on USB, `raw * 0.05` on RS-232).
#[must_use]
pub fn decode_delay_collection(raw: u32, transport: TransportKind) -> f64 {
    match transport {
        TransportKind::Usb => f64::from(raw) * 0.1,
        TransportKind::Serial => f64::from(raw) * 0.05,
    }
}

/// Encodes `SHAPING_FLATTOP` (`0.3..=2.4`, step `0.1`, TX `idx + 3`).
#[must_use]
pub fn encode_shaping_flattop(val: f64) -> StepValue<f64> {
    let (idx, eff) = round_to_step(val, 0.3, 2.4, 0.1);
    StepValue {
        raw: idx.saturating_add(3),
        value: eff,
        rounded: is_rounded(val, eff, 0.1),
    }
}

/// Decodes a raw `SHAPING_FLATTOP` word (`raw * 0.1`).
#[must_use]
pub fn decode_shaping_flattop(raw: u32) -> f64 {
    f64::from(raw) * 0.1
}

/// Encodes `SHAPING_RISETIME` (`0.8..=23.0`, step `0.2`, TX `idx + 4`).
#[must_use]
pub fn encode_shaping_risetime(val: f64) -> StepValue<f64> {
    let (idx, eff) = round_to_step(val, 0.8, 23.0, 0.2);
    StepValue {
        raw: idx.saturating_add(4),
        value: eff,
        rounded: is_rounded(val, eff, 0.2),
    }
}

/// Decodes a raw `SHAPING_RISETIME` word (`raw * 0.2`).
#[must_use]
pub fn decode_shaping_risetime(raw: u32) -> f64 {
    f64::from(raw) * 0.2
}

/// Encodes `THRESHOLD_SAMPLE` using the piecewise fractional/integer wire-protocol rule.
#[must_use]
pub fn encode_threshold_sample(val: f64) -> StepValue<f64> {
    if val > -1.0 && val < 1.0 {
        let step = 1.0 / 8_388_608.0; // 2^-23
        let max = 8_388_607.0 / 8_388_608.0;
        let (idx, eff) = round_to_step(val, -1.0, max, step);
        let raw = idx.abs_diff(0x0080_0000);
        StepValue {
            raw,
            value: eff,
            rounded: is_rounded(val, eff, step),
        }
    } else {
        let (_idx, eff) = round_to_step(val, -8_388_608.0, 8_388_607.0, 1.0);
        let raw = f64_to_i32_saturating(eff).cast_unsigned();
        StepValue {
            raw,
            value: eff,
            rounded: is_rounded(val, eff, 1.0),
        }
    }
}

/// Evaluates `VERIFY_CORRECTION_FLATTOP` (`base + steps / 128.0` quantized to `1/128`).
#[must_use]
pub fn verify_correction_flattop(base: f64, steps: f64) -> f64 {
    let step = 1.0_f64 / 128.0_f64;
    round_to_step(steps.mul_add(step, base), -1.0, 127.0 / 128.0, step).1
}

/// Evaluates `VERIFY_SHAPING_FLATTOP` (`base + steps * 0.1` quantized to `0.1`).
#[must_use]
pub fn verify_shaping_flattop(base: f64, steps: f64) -> f64 {
    round_to_step(steps.mul_add(0.1_f64, base), 0.3, 2.4, 0.1).1
}

/// Evaluates `VERIFY_SHAPING_RISETIME` (`base + steps * 0.1` quantized to `0.1`, NOT `0.2`).
#[must_use]
pub fn verify_shaping_risetime(base: f64, steps: f64) -> f64 {
    round_to_step(steps.mul_add(0.1_f64, base), 0.8, 23.0, 0.1).1
}

/// Returns the supported conversion gains for `model` and `SHOW_CGAIN_SPECIAL`.
#[must_use]
pub const fn conversion_gains(model: DigiDartModel, cgain_special: bool) -> &'static [u32] {
    match (model, cgain_special) {
        (DigiDartModel::DigiDartLf, _) => CONVERSION_GAINS_LF,
        (DigiDartModel::DigiDart, true) => CONVERSION_GAINS_SPECIAL,
        (DigiDartModel::DigiDart, false) => CONVERSION_GAINS_STD,
    }
}

/// Returns the exact `LIST_BLRESTORE` string.
#[cfg(feature = "ascii")]
#[must_use]
pub const fn list_blrestore_string() -> &'static str {
    "BLRE 10.0 100.0 10 100\n"
}

/// Returns the exact `LIST_CORRECTION_FLATTOP` string.
#[cfg(feature = "ascii")]
#[must_use]
pub const fn list_correction_flattop_string() -> &'static str {
    "CORR_FLAT -1.0 0.992 0 255\n"
}

/// Returns the exact `LIST_GAIN_COARSE` string.
#[cfg(feature = "ascii")]
#[must_use]
pub const fn list_gain_coarse_string() -> &'static str {
    "GAIN_COAR 1 2 4 8 16 32\n"
}

/// Returns the exact `LIST_GAIN_CONVERSION` string for `model` and `cgain_special`.
#[cfg(feature = "ascii")]
#[must_use]
pub const fn list_gain_conversion_string(
    model: DigiDartModel,
    cgain_special: bool,
) -> &'static str {
    match (model, cgain_special) {
        (DigiDartModel::DigiDartLf, _) => "GAIN_CONV 512 1024 2048\n",
        (DigiDartModel::DigiDart, true) => "GAIN_CONV 512 1024 2048 4096 8192 16384 32768\n",
        (DigiDartModel::DigiDart, false) => "GAIN_CONV 512 1024 2048 4096 8192 16384\n",
    }
}

/// Formats the exact `LIST_GAIN_FINE` string for `min_gain`.
#[cfg(feature = "ascii")]
#[must_use]
pub fn list_gain_fine_string(min_gain: u32) -> String {
    let min_float = f64::from(min_gain) / FINE_GAIN_DENOMINATOR;
    format!("GAIN_FINE {min_float:.2} 1.0 {min_gain} {MAX_FINE_GAIN_INDEX}\n")
}

/// Returns the exact `LIST_HV` string (`is_nai` selects `0..=1500` vs `0..=5000`).
#[cfg(feature = "ascii")]
#[must_use]
pub const fn list_hv_string(is_nai: bool) -> &'static str {
    if is_nai {
        "HV 0 1500 0 1500\n"
    } else {
        "HV 0 5000 0 5000\n"
    }
}

/// Returns the exact `LIST_GATE` string.
#[cfg(feature = "ascii")]
#[must_use]
pub const fn list_gate_string() -> &'static str {
    "GATE Off Coincidence Anticoincidence Inhibit\n"
}

/// Returns the exact `LIST_ROI_SAMPLE` string.
#[cfg(feature = "ascii")]
#[must_use]
pub const fn list_roi_sample_string() -> &'static str {
    "ROI_SAMP PUR BLN BLRG BLD BUSY GATE RESV PKDET\n"
}

/// Returns the exact `LIST_SHAPING_CUSP` string.
#[cfg(feature = "ascii")]
#[must_use]
pub const fn list_shaping_cusp_string() -> &'static str {
    "SHAP_CUSP 1.0 1.0 10 10\n"
}

/// Returns the exact `LIST_SHAPING_FLATTOP` string.
#[cfg(feature = "ascii")]
#[must_use]
pub const fn list_shaping_flattop_string() -> &'static str {
    "SHAP_FLAT 0.3 2.4 3 24\n"
}

/// Returns the exact `LIST_SHAPING_RISETIME` string.
#[cfg(feature = "ascii")]
#[must_use]
pub const fn list_shaping_risetime_string() -> &'static str {
    "SHAP_RISE 0.8 23.0 4 115\n"
}

/// Returns the exact `LIST_TRIGGER_SAMPLE` string.
#[cfg(feature = "ascii")]
#[must_use]
pub const fn list_trigger_sample_string() -> &'static str {
    "TRIG_SAMP LLD PKD Random Gate\n"
}

/// Checks whether `value` lies inclusively within `MINMAX[mm_idx]`.
#[must_use]
pub fn validate_minmax(mm_idx: usize, value: f64) -> bool {
    if !value.is_finite() {
        return false;
    }
    let Some(&(min, max)) = MINMAX.get(mm_idx) else {
        return false;
    };
    value >= min && value <= max
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fine_gain_fixed_point_clamping_and_rounding() {
        // Below USB min_gain clamps to 88437 and flags rounded = true
        let clamped = encode_fine_gain(0.1, DEFAULT_MIN_GAIN, TransportKind::Usb);
        assert_eq!(clamped.raw, 88_437);
        assert!(clamped.rounded);
        assert!((clamped.value - (88_437.0_f64 / 196_608.0_f64)).abs() < 1e-12_f64);

        // Exact step does NOT flag rounded
        let exact_val = 100_000.0_f64 / 196_608.0_f64;
        let exact = encode_fine_gain(exact_val, DEFAULT_MIN_GAIN, TransportKind::Usb);
        assert_eq!(exact.raw, 100_000);
        assert!(!exact.rounded);
        assert!((decode_fine_gain(exact.raw) - exact_val).abs() < 1e-12_f64);

        // Slightly off step beyond eps sets rounded = true
        let off = encode_fine_gain(
            FINE_GAIN_EPS.mul_add(2.0_f64, exact_val),
            DEFAULT_MIN_GAIN,
            TransportKind::Usb,
        );
        assert!(off.rounded);

        // Above max clamps to 196607 and sets rounded = true
        let high = encode_fine_gain(1.5, DEFAULT_MIN_GAIN, TransportKind::Usb);
        assert_eq!(high.raw, 196_607);
        assert!(high.rounded);
    }

    #[test]
    fn fine_gain_serial_clamps_to_zero_and_round_to_step_handles_non_finite() {
        // RS-232 clamps minimum to 0, NOT min_gain
        let serial_low = encode_fine_gain(0.1, DEFAULT_MIN_GAIN, TransportKind::Serial);
        assert_eq!(serial_low.raw, 19_661);
        assert!(serial_low.raw < DEFAULT_MIN_GAIN);
        let serial_zero = encode_fine_gain(0.0, DEFAULT_MIN_GAIN, TransportKind::Serial);
        assert_eq!(serial_zero.raw, 0);
        assert_eq!(serial_zero.value, 0.0_f64);
        assert!(!serial_zero.rounded);

        // round_to_step non-finite bounds: +inf clamps to max, -inf and NaN clamp to min
        assert_eq!(round_to_step(f64::INFINITY, 0.0, 1.0, 0.1), (10, 1.0_f64));
        assert_eq!(
            round_to_step(f64::NEG_INFINITY, 0.0, 1.0, 0.1),
            (0, 0.0_f64)
        );
        assert_eq!(round_to_step(f64::NAN, 0.0, 1.0, 0.1), (0, 0.0_f64));
        assert!(is_rounded(f64::INFINITY, 1.0, 0.1));
        assert!(is_rounded(f64::NEG_INFINITY, 0.0, 0.1));
        assert!(is_rounded(f64::NAN, 0.0, 0.1));
    }

    #[test]
    fn blrestore_round_trip_matches_wire_vectors() {
        let vectors = [
            (10.0_f64, 20_u32, 10.0_f64),
            (20.0_f64, 10_u32, 20.0_f64),
            (50.0_f64, 4_u32, 51.0_f64),
            (100.0_f64, 2_u32, 102.0_f64),
        ];
        for (req, expected_raw, expected_rx) in vectors {
            let enc = encode_blrestore(req);
            assert_eq!(enc.raw, expected_raw, "req={req}");
            assert!(!enc.rounded, "req={req}");
            assert_eq!(decode_blrestore(enc.raw), expected_rx, "req={req}");
        }

        let below = encode_blrestore(5.0);
        assert_eq!(below.raw, 20);
        assert!(below.rounded);
        let above = encode_blrestore(120.0);
        assert_eq!(above.raw, 2);
        assert!(above.rounded);
    }

    #[test]
    fn delay_collection_usb_vs_serial() {
        let usb = encode_delay_collection(0.5, TransportKind::Usb);
        assert_eq!(usb.raw, 5);
        assert!(!usb.rounded);
        assert!((decode_delay_collection(5, TransportKind::Usb) - 0.5).abs() < 1e-9_f64);

        let serial_min = encode_delay_collection(0.25, TransportKind::Serial);
        assert_eq!(serial_min.raw, 0);
        assert!(!serial_min.rounded);
        let serial_half = encode_delay_collection(0.5, TransportKind::Serial);
        assert_eq!(serial_half.raw, 5);
        assert!((decode_delay_collection(5, TransportKind::Serial) - 0.25).abs() < 1e-9_f64);
    }

    #[test]
    fn shaping_flattop_and_verify_scaling() {
        let rise = encode_shaping_risetime(1.6);
        assert_eq!(rise.raw, 8);
        assert!(!rise.rounded);
        assert!((decode_shaping_risetime(8) - 1.6).abs() < 1e-9_f64);

        let flat = encode_shaping_flattop(0.8);
        assert_eq!(flat.raw, 8);
        assert!(!flat.rounded);
        assert!((decode_shaping_flattop(8) - 0.8).abs() < 1e-9_f64);

        let corr = encode_correction_flattop(-1.0);
        assert_eq!(corr.raw, 0);
        assert!(!corr.rounded);
        assert!((decode_correction_flattop(127) - (127.0 / 128.0)).abs() < 1e-9_f64);

        // VERIFY_SHAPING_RISETIME uses step 0.1, NOT 0.2
        assert!((verify_shaping_risetime(1.0, 1.0) - 1.1).abs() < 1e-9_f64);
        assert!((verify_shaping_flattop(0.5, 2.0) - 0.7).abs() < 1e-9_f64);
        assert!((verify_correction_flattop(0.0, 1.0) - (1.0 / 128.0)).abs() < 1e-9_f64);
    }

    #[test]
    fn threshold_sample_fractional_and_integer_branches() {
        let neg_half = encode_threshold_sample(-0.5);
        assert_eq!(neg_half.raw, 0x40_0000);
        assert!(!neg_half.rounded);

        let zero = encode_threshold_sample(0.0);
        assert_eq!(zero.raw, 0);
        assert!(!zero.rounded);

        let pos_half = encode_threshold_sample(0.5);
        assert_eq!(pos_half.raw, 0x40_0000);
        assert!(!pos_half.rounded);

        let int_pos = encode_threshold_sample(100.0);
        assert_eq!(int_pos.raw, 100);
        assert!(!int_pos.rounded);

        let int_neg = encode_threshold_sample(-100.0);
        assert_eq!(int_neg.raw, (-100_i32).cast_unsigned());
        assert!(!int_neg.rounded);
    }

    #[cfg(feature = "ascii")]
    #[test]
    fn list_gain_and_hv_strings_match_expected_format() {
        assert_eq!(list_blrestore_string(), "BLRE 10.0 100.0 10 100\n");
        assert_eq!(
            list_correction_flattop_string(),
            "CORR_FLAT -1.0 0.992 0 255\n"
        );
        assert_eq!(list_gain_coarse_string(), "GAIN_COAR 1 2 4 8 16 32\n");
        assert_eq!(
            list_gain_conversion_string(DigiDartModel::DigiDartLf, false),
            "GAIN_CONV 512 1024 2048\n"
        );
        assert_eq!(
            list_gain_conversion_string(DigiDartModel::DigiDart, false),
            "GAIN_CONV 512 1024 2048 4096 8192 16384\n"
        );
        assert_eq!(
            list_gain_conversion_string(DigiDartModel::DigiDart, true),
            "GAIN_CONV 512 1024 2048 4096 8192 16384 32768\n"
        );
        assert_eq!(
            list_gain_fine_string(DEFAULT_MIN_GAIN),
            "GAIN_FINE 0.45 1.0 88437 196607\n"
        );
        assert_eq!(list_hv_string(true), "HV 0 1500 0 1500\n");
        assert_eq!(list_hv_string(false), "HV 0 5000 0 5000\n");
    }

    #[test]
    fn conversion_gain_tables_match_model_variants() {
        assert_eq!(
            conversion_gains(DigiDartModel::DigiDartLf, true),
            CONVERSION_GAINS_LF
        );
        assert_eq!(
            conversion_gains(DigiDartModel::DigiDart, false),
            CONVERSION_GAINS_STD
        );
        assert_eq!(
            conversion_gains(DigiDartModel::DigiDart, true),
            CONVERSION_GAINS_SPECIAL
        );
    }

    #[cfg(feature = "ascii")]
    #[test]
    fn list_gate_roi_and_shaping_strings_match_expected_format() {
        assert_eq!(
            list_gate_string(),
            "GATE Off Coincidence Anticoincidence Inhibit\n"
        );
        assert_eq!(
            list_roi_sample_string(),
            "ROI_SAMP PUR BLN BLRG BLD BUSY GATE RESV PKDET\n"
        );
        assert_eq!(list_shaping_cusp_string(), "SHAP_CUSP 1.0 1.0 10 10\n");
        assert_eq!(list_shaping_flattop_string(), "SHAP_FLAT 0.3 2.4 3 24\n");
        assert_eq!(list_shaping_risetime_string(), "SHAP_RISE 0.8 23.0 4 115\n");
        assert_eq!(
            list_trigger_sample_string(),
            "TRIG_SAMP LLD PKD Random Gate\n"
        );
    }

    #[test]
    fn minmax_table_has_34_entries_and_validates_bounds() {
        assert_eq!(MINMAX.len(), 34);
        assert!(validate_minmax(0, 0.0));
        assert!(!validate_minmax(0, 1.0));
        assert!(validate_minmax(1, 1.0));
        assert!(validate_minmax(18, 5000.0));
        assert!(!validate_minmax(18, 5001.0));
        assert!(validate_minmax(22, 10.0));
        assert!(validate_minmax(22, 100.0));
        assert!(!validate_minmax(22, 9.9));
        assert!(validate_minmax(33, 7.0));
        assert!(!validate_minmax(33, 8.0));
        assert!(!validate_minmax(34, 0.0));
    }
}
