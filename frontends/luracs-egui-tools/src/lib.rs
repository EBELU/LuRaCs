//! Promoted analytical and library workbench panels (calibration, resolution,
//! efficiency, deconvolution, peak features, and data library).

mod calibration;
mod data_library;
pub mod deconvolution;
mod efficiency;
mod peak_features;
mod resolution;
mod snip;
mod spectrum_edit;

pub use calibration::CalibrationWindow;
pub use data_library::{DataLibraryWindow, QuickLoad, VIEWPORT_ID};
pub use deconvolution::DeconvolutionWindow;
pub use efficiency::EfficiencyWindow;
pub use peak_features::{PeakFeatureRow, PeakFeaturesWindow};
pub use resolution::ResolutionWindow;
pub use snip::SnipWindow;
pub use spectrum_edit::SpectrumEditWindow;

use eframe::egui::Color32;
use luracs_core::theme::{ResolvedPlotColors, ThemeManager};
use luracs_egui_kit::theme_egui::ToEguiColor;

/// Categorical plot colors sourced directly from the active theme's `data.series` palette.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ToolPlotPalette {
    pub data_point: Color32,
    pub fit_curve: Color32,
    pub prediction_band: Color32,
}

impl ToolPlotPalette {
    /// Extracts plot series colors from a resolved theme palette.
    #[must_use]
    pub(crate) fn from_resolved(colors: &ResolvedPlotColors) -> Self {
        let pick = |idx: usize| -> Color32 {
            colors
                .series
                .get(idx)
                .or_else(|| colors.series.first())
                .copied()
                .map_or_else(|| colors.axis.to_egui(), ToEguiColor::to_egui)
        };
        Self {
            data_point: pick(0),
            fit_curve: pick(1),
            prediction_band: pick(5),
        }
    }

    /// Returns `color` with an explicit unmultiplied alpha channel for translucent bands.
    #[must_use]
    pub(crate) fn with_alpha(color: Color32, alpha: u8) -> Color32 {
        let [red, green, blue, _] = color.to_srgba_unmultiplied();
        Color32::from_rgba_unmultiplied(red, green, blue, alpha)
    }
}

impl Default for ToolPlotPalette {
    fn default() -> Self {
        Self::from_resolved(&ThemeManager::in_memory(None).resolved_plot_colors())
    }
}

/// Converts an `f32` pixel spacing to a clamped `i8` (`-128..=127`) for [`eframe::egui::Margin`].
pub(crate) fn f32_to_i8_clamped(val: f32) -> i8 {
    if val.is_nan() {
        return 0_i8;
    }
    let clamped = val.round().clamp(-128.0_f32, 127.0_f32);
    if clamped <= -128.0_f32 {
        return i8::MIN;
    }
    let negative = clamped < 0.0_f32;
    let mag = clamped.abs();
    let mut out = 0_i8;
    for bit in (0_u8..7_u8).rev() {
        let candidate = out | (1_i8 << bit);
        if f32::from(candidate) <= mag {
            out = candidate;
        }
    }
    if negative { out.saturating_neg() } else { out }
}

/// Converts an `f64` to the nearest `f32` (matching IEEE-754 round-to-nearest-even).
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

/// Converts a non-negative `f64` to `u64` with saturation.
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

/// Converts a non-negative `f64` to `usize` with saturation.
pub(crate) fn f64_to_usize_saturating(val: f64) -> usize {
    usize::try_from(f64_to_u64_saturating(val)).unwrap_or(usize::MAX)
}

/// Converts an `i64` to `f64` without triggering `cast_precision_loss`.
pub(crate) fn i64_to_f64(val: i64) -> f64 {
    let mag = u64_to_f64(val.unsigned_abs());
    if val < 0 { -mag } else { mag }
}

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

/// Converts a `u64` to `f64` without triggering `cast_precision_loss`.
pub(crate) fn u64_to_f64(val: u64) -> f64 {
    let hi = u32::try_from(val >> 32_u32).unwrap_or(0);
    let lo = u32::try_from(val & 0xFFFF_FFFF_u64).unwrap_or(0);
    f64::from(hi).mul_add(4_294_967_296.0_f64, f64::from(lo))
}

/// Converts a `usize` to `f64` without triggering `cast_precision_loss`.
pub(crate) fn usize_to_f64(val: usize) -> f64 {
    u64_to_f64(u64::try_from(val).unwrap_or(u64::MAX))
}
