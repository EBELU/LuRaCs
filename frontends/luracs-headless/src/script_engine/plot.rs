use luracs_core::AppCore;
use rgb::RGB8;
use textplots::{Chart, ColorPlot as _, Shape};

use super::ScriptOutput;

type PlotSeries = (String, Vec<(f32, f32)>, u64, RGB8);

fn build_plot_series(
    names: Vec<String>,
    core: &AppCore,
    emin: Option<f64>,
    emax: Option<f64>,
    log_scale: bool,
    cps: bool,
) -> Vec<PlotSeries> {
    let registry = &core.spectrum_manager().spectrum_registry;
    let mut series: Vec<PlotSeries> = Vec::new();
    for spec_name in names {
        let Some(spectrum) = registry.get(&spec_name) else {
            continue;
        };
        let Some(data) = spectrum.foreground.as_ref() else {
            continue;
        };

        let len = spectrum.x_axis.len().min(data.y_axis.len());
        let divisor = if cps && data.live_time > 0.0_f64 {
            data.live_time
        } else {
            1.0_f64
        };

        let points: Vec<(f32, f32)> = spectrum
            .x_axis
            .iter()
            .zip(data.y_axis.iter())
            .take(len)
            .filter(|&(&x, _)| emin.is_none_or(|lo| x >= lo) && emax.is_none_or(|hi| x <= hi))
            .map(|(&x, &y)| {
                let scaled = y / divisor;
                let y_val = if log_scale {
                    // NOTE: Shifts counts by +1 before log10 so zero-count bins
                    // map to 0.0 instead of -inf.
                    (scaled.max(0.0_f64) + 1.0_f64).log10()
                } else {
                    scaled
                };
                (f64_to_f32(x), f64_to_f32(y_val))
            })
            .collect();

        if !points.is_empty() {
            let fg = spectrum.color_foreground;
            let color = RGB8::new(fg.red, fg.green, fg.blue);
            series.push((spec_name, points, data.total_counts, color));
        }
    }
    series
}

fn collect_plot_names(target: &str, core: &AppCore, out: &mut ScriptOutput) -> Option<Vec<String>> {
    let registry = &core.spectrum_manager().spectrum_registry;
    if target == "all" {
        let mut keys: Vec<String> = registry.keys().cloned().collect();
        keys.sort();
        if keys.is_empty() {
            out.line("(no spectra loaded)");
            return None;
        }
        Some(keys)
    } else if registry.contains_key(target) {
        Some(vec![target.to_owned()])
    } else {
        out.line(format!("Spectrum '{target}' not found."));
        None
    }
}

pub(super) fn f64_to_f32(val: f64) -> f32 {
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

pub(super) fn handle_plot(
    target: &str,
    emin: Option<f64>,
    emax: Option<f64>,
    log_scale: bool,
    cps: bool,
    core: &AppCore,
    out: &mut ScriptOutput,
) {
    if let (Some(lo), Some(hi)) = (emin, emax)
        && lo >= hi
    {
        out.line(format!("Emin ({lo}) must be less than Emax ({hi})."));
        return;
    }

    let Some(names) = collect_plot_names(target, core, out) else {
        return;
    };

    let series = build_plot_series(names, core, emin, emax, log_scale, cps);
    if series.is_empty() {
        out.line("(no spectrum data in selected range)");
        return;
    }

    let (data_xmin, data_xmax) = series
        .iter()
        .flat_map(|(_, pts, _, _)| pts.iter())
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), &(x, _)| {
            (lo.min(x), hi.max(x))
        });
    let xmin = emin.map_or(data_xmin, f64_to_f32);
    let mut xmax = emax.map_or(data_xmax, f64_to_f32);
    // INVARIANT: `textplots::Chart` requires a strictly positive X span.
    if (xmax - xmin).abs() < f32::EPSILON {
        xmax = xmin + 1.0_f32;
    }

    let unit = if cps { "cps" } else { "counts" };
    let scale = if log_scale { "log10" } else { "linear" };
    let summary: Vec<String> = series
        .iter()
        .map(|(name, pts, total, color)| {
            format!(
                "\x1B[38;2;{};{};{}m{name}\x1B[0m ({} pts, {total} total)",
                color.r,
                color.g,
                color.b,
                pts.len()
            )
        })
        .collect();
    out.line(format!("[{unit}, {scale}] {}", summary.join(" | ")));

    let mut chart = Chart::new(120, 40, xmin, xmax);
    let shapes: Vec<(Shape<'_>, RGB8)> = series
        .iter()
        .map(|(_, pts, _, color)| (Shape::Lines(pts), *color))
        .collect();
    let chart = shapes.iter().fold(&mut chart, |chart_ref, (shape, color)| {
        chart_ref.linecolorplot(shape, *color)
    });
    chart.axis();
    chart.figures();
    let rendered = chart.to_string();
    out.push_multiline(&rendered);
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
