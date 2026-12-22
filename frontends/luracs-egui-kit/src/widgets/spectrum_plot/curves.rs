//! Collection of spectrum curves, background overlays, uncertainty bands, ROI fits, and markers.

use eframe::egui::Color32;
use iridium::{EmissionKind, NuclideId};
use rsplot::LineStyle;

use super::math::{
    PoissonBandParams, compute_poisson_uncertainty_band, eval_spectrum_for_plot,
    sorted_visible_spectra, spectrum_norm_scale, spectrum_primary_unscaled,
};
use super::{BkgDisplayMode, SpectrumPlotState, with_alpha};
use crate::theme_egui::{ToEguiColor as _, Tokens};
use crate::widgets::LegendEntry;
use crate::widgets::plot_bounds::f64_to_f32;
use crate::widgets::spectrum_bkg_options::CachedBkgEval;
use luracs_core::settings::Settings;
use luracs_core::{
    RoiManager, SpectrumManager, background_uncertainty_band, currie_critical_limit,
};
use luracs_domain::Spectrum;

/// Minimum emission intensity (%) drawn as a selected-nuclide vertical line.
/// Filters out sub-pixel (`< 0.5%` height) weak lines on heavy decay chains.
const MIN_MARKER_INTENSITY_PERCENT: f64 = 0.5;

#[derive(Clone)]
pub(super) struct BandData {
    pub(super) fill: Color32,
    pub(super) lower: Vec<f64>,
    pub(super) upper: Vec<f64>,
    pub(super) x_vals: Vec<f64>,
}

struct BkgOverlayCtx<'ctx> {
    name: &'ctx str,
    roi_manager: &'ctx RoiManager,
    settings: &'ctx Settings,
    spectrum: &'ctx Spectrum,
    state: &'ctx SpectrumPlotState,
    tokens: &'ctx Tokens,
    x_vals: &'ctx [f64],
}

#[derive(Clone)]
pub(super) struct CurveData {
    /// Area under the curve. `None` = no fill (pen-only).
    pub(super) fill: Option<Color32>,
    pub(super) legend: Option<String>,
    /// Outline. `None` = don't draw a line (brush-only).
    pub(super) stroke: Option<Color32>,
    pub(super) width: f32,
    pub(super) x_vals: Vec<f64>,
    pub(super) y_vals: Vec<f64>,
}

pub(super) struct MarkerData {
    pub(super) color: Color32,
    pub(super) line_height: Option<f32>, // None = full height; Some(h) = fraction of plot height
    pub(super) line_style: LineStyle,
    pub(super) width: f32,
    pub(super) x_kev: f64,
}

pub(super) struct RoiCurveGroup {
    pub(super) gaussian: CurveData,
    pub(super) linear: Option<CurveData>,
}

fn append_background_envelopes(
    ctx: &BkgOverlayCtx<'_>,
    eval: &CachedBkgEval,
    bkg_color: Color32,
    norm_scale: f64,
    solid_out: &mut Vec<CurveData>,
    dashed_out: &mut Vec<CurveData>,
) {
    let fg_lt = ctx
        .spectrum
        .foreground
        .as_ref()
        .map_or(1.0_f64, |fg| fg.live_time.max(1e-6_f64));
    let bg_lt = ctx
        .spectrum
        .background
        .as_ref()
        .map_or(fg_lt, |bg| bg.live_time.max(1e-6_f64));
    let counts_per_unit = if ctx.state.cps {
        bg_lt / eval.effective_scale.max(1e-9_f64)
    } else {
        1.0_f64
    };

    if let Some(k_sigma) = ctx.state.bkg_options.uncertainty_sigma {
        let (lo, hi) = background_uncertainty_band(&eval.baseline, counts_per_unit, k_sigma);
        let lo_scaled: Vec<f64> = lo.into_iter().map(|val| val * norm_scale).collect();
        let hi_scaled: Vec<f64> = hi.into_iter().map(|val| val * norm_scale).collect();
        let env_color = with_alpha(bkg_color, 170_u8);
        dashed_out.push(CurveData {
            fill: None,
            legend: Some(format!("{} (±{k_sigma:.0}σ)", ctx.name)),
            stroke: Some(env_color),
            width: 1.2_f32,
            x_vals: ctx.x_vals.to_vec(),
            y_vals: hi_scaled,
        });
        dashed_out.push(CurveData {
            fill: None,
            legend: None,
            stroke: Some(env_color),
            width: 1.2_f32,
            x_vals: ctx.x_vals.to_vec(),
            y_vals: lo_scaled,
        });
    }

    if ctx.state.bkg_options.show_currie_lc {
        let alpha_ratio = (fg_lt / bg_lt) * eval.effective_scale;
        let currie: Vec<f64> = currie_critical_limit(
            &eval.baseline,
            if ctx.state.cps { fg_lt } else { 1.0_f64 },
            alpha_ratio,
        )
        .into_iter()
        .map(|val| val * norm_scale)
        .collect();
        dashed_out.push(CurveData {
            fill: None,
            legend: Some(format!("{} (Currie L_C)", ctx.name)),
            stroke: Some(ctx.tokens.colors.status.warning),
            width: 1.5_f32,
            x_vals: ctx.x_vals.to_vec(),
            y_vals: currie,
        });
    }

    if ctx.state.bkg_options.highlight_net_excess
        && let Some(fg_arr) = ctx.spectrum.get_foreground(false, ctx.state.cps)
        && let Some(fg_slice) = fg_arr.as_slice()
    {
        let excess_y: Vec<f64> = fg_slice
            .iter()
            .zip(eval.baseline.iter())
            .map(|(&fg_val, &bg_val)| (if fg_val > bg_val { fg_val } else { bg_val }) * norm_scale)
            .collect();
        solid_out.push(CurveData {
            fill: Some(with_alpha(ctx.tokens.colors.accent.accent, 72_u8)),
            legend: Some(format!("{} (FG > BG)", ctx.name)),
            stroke: None,
            width: 1.0_f32,
            x_vals: ctx.x_vals.to_vec(),
            y_vals: excess_y,
        });
    }
}

fn append_selected_nuclide_markers(
    state: &SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    emission_color: Color32,
    markers: &mut Vec<MarkerData>,
) {
    let (xmin, xmax) = state.x_range;
    let cull_x = xmin.is_finite() && xmax.is_finite() && xmax > xmin;
    let mut selected_ids: Vec<NuclideId> = spectrum_manager
        .nuclide_library
        .selected()
        .iter()
        .copied()
        .collect();
    selected_ids.sort_by_key(|id| (id.a(), id.z()));

    for nuclide_id in selected_ids {
        let Some(nuclide) = spectrum_manager.nuclide_library.get_nuclide(nuclide_id) else {
            continue;
        };
        for em in nuclide.emissions() {
            if !em.is_photon() {
                continue;
            }
            let intensity = em.intensity_pct.value;
            if !intensity.is_finite() || intensity < MIN_MARKER_INTENSITY_PERCENT {
                continue;
            }
            let energy = em.energy_kev.value;
            if !energy.is_finite() || (cull_x && (energy < xmin || energy > xmax)) {
                continue;
            }
            let dashed = matches!(em.kind, Some(EmissionKind::XRay));
            let line_height = Some((f64_to_f32(intensity) / 100.0_f32).clamp(0.0_f32, 1.0_f32));
            markers.push(MarkerData {
                color: emission_color,
                line_height,
                line_style: if dashed {
                    LineStyle::Dashed
                } else {
                    LineStyle::Solid
                },
                width: 2.0_f32,
                x_kev: energy,
            });
        }
    }
}

fn append_spectrum_background_overlays(
    ctx: &BkgOverlayCtx<'_>,
    solid_out: &mut Vec<CurveData>,
    dashed_out: &mut Vec<CurveData>,
) {
    let Some(eval) = eval_spectrum_for_plot(ctx.state, ctx.name, ctx.spectrum) else {
        return;
    };
    if eval.baseline.is_empty() {
        return;
    }

    let bkg_color = ctx.spectrum.color_background.to_egui();
    let norm_scale = spectrum_primary_unscaled(ctx.state, ctx.name, ctx.spectrum)
        .map_or(1.0_f64, |y_vals| {
            spectrum_norm_scale(ctx.state, Some(ctx.roi_manager), ctx.x_vals, &y_vals)
        });
    let scaled_baseline: Vec<f64> = if (norm_scale - 1.0_f64).abs() <= 1e-12_f64 {
        eval.baseline.clone()
    } else {
        eval.baseline.iter().map(|&val| val * norm_scale).collect()
    };

    solid_out.push(CurveData {
        fill: ctx
            .settings
            .plotting
            .brush
            .then(|| with_alpha(bkg_color, 64_u8)),
        legend: Some(format!("{} (bkg)", ctx.name)),
        stroke: ctx.settings.plotting.pen.then_some(bkg_color),
        width: 2.0_f32,
        x_vals: ctx.x_vals.to_vec(),
        y_vals: scaled_baseline,
    });

    append_background_envelopes(ctx, &eval, bkg_color, norm_scale, solid_out, dashed_out);
}

fn build_primary_uncertainty_band(
    state: &SpectrumPlotState,
    spectrum: &Spectrum,
    y_vec: &[f64],
    eval_opt: Option<&CachedBkgEval>,
    norm_scale: f64,
    eff_log: bool,
    x_vals: &[f64],
) -> Option<BandData> {
    if !state.shows_uncertainty_band() {
        return None;
    }
    let raw_fg_arr = spectrum.get_foreground(false, false)?;
    let raw_fg = raw_fg_arr.as_slice()?;
    let fg_lt = spectrum
        .foreground
        .as_ref()
        .map_or(1.0_f64, |fg| fg.live_time.max(1e-6_f64));
    let aligned_bg_counts: Option<(Vec<f64>, f64, f64)> = if state.bkg_mode.is_subtract()
        && let Some(eval) = eval_opt
        && let Some(bg) = spectrum.background.as_ref()
        && bg.live_time > 0.0_f64
        && eval.effective_scale > 0.0_f64
    {
        let bg_lt = bg.live_time;
        let alpha = eval.effective_scale;
        let counts: Vec<f64> = if state.bkg_options.gain_align.is_auto() {
            // `eval.baseline` is already gain-aligned and scaled (`alpha * aligned_bg_cps`),
            // so `(b / alpha) * bg_lt` recovers the gain-aligned raw background counts.
            eval.baseline
                .iter()
                .map(|&val| ((val / alpha) * bg_lt).max(0.0_f64))
                .collect()
        } else {
            bg.y_axis.as_slice().unwrap_or(&[]).to_vec()
        };
        Some((counts, bg_lt, alpha))
    } else {
        None
    };
    let sub_bg = aligned_bg_counts
        .as_ref()
        .map(|(counts, live_time, alpha)| (counts.as_slice(), *live_time, *alpha));
    let (lower, upper) = compute_poisson_uncertainty_band(&PoissonBandParams {
        cps: state.cps,
        fg_live_time: fg_lt,
        k_sigma: state.bkg_options.band_sigma,
        log_y: eff_log,
        norm_scale,
        raw_fg,
        sub_bg,
        y: y_vec,
    });
    Some(BandData {
        fill: with_alpha(spectrum.color_foreground.to_egui(), 56_u8),
        lower,
        upper,
        x_vals: x_vals.to_vec(),
    })
}

pub(super) fn collect_background_curves(
    state: &SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: &RoiManager,
    settings: &Settings,
    tokens: &Tokens,
) -> (Vec<CurveData>, Vec<CurveData>) {
    let mut solid_out = Vec::new();
    let mut dashed_out = Vec::new();
    if (!settings.plotting.pen && !settings.plotting.brush)
        || state.bkg_mode == BkgDisplayMode::None
    {
        return (solid_out, dashed_out);
    }

    let mut x_span: Option<(f64, f64)> = None;
    for (name, spectrum) in sorted_visible_spectra(state, spectrum_manager) {
        let Some(x_vals) = spectrum.x_axis.as_slice() else {
            continue;
        };
        if let (Some(&first), Some(&last)) = (x_vals.first(), x_vals.last()) {
            x_span = Some(match x_span {
                Some((lo, hi)) => (lo.min(first), hi.max(last)),
                None => (first, last),
            });
        }
        if state.bkg_mode.is_overlay() {
            append_spectrum_background_overlays(
                &BkgOverlayCtx {
                    name,
                    roi_manager,
                    settings,
                    spectrum,
                    state,
                    tokens,
                    x_vals,
                },
                &mut solid_out,
                &mut dashed_out,
            );
        }
    }

    // Horizontal zero reference line for Signed Subtract views.
    if let Some((x0, x1)) = x_span
        && x1 > x0
        && state.bkg_mode.is_subtract()
        && state.bkg_options.signed_subtract
    {
        dashed_out.push(CurveData {
            fill: None,
            legend: None,
            stroke: Some(with_alpha(tokens.colors.text.muted, 150_u8)),
            width: 1.2_f32,
            x_vals: vec![x0, x1],
            y_vals: vec![0.0_f64, 0.0_f64],
        });
    }

    (solid_out, dashed_out)
}

pub(super) fn collect_combined_legend_entries(
    primary_curves: &[CurveData],
    bg_curves: &[CurveData],
) -> Vec<LegendEntry> {
    let mut entries: Vec<LegendEntry> = primary_curves
        .iter()
        .chain(bg_curves.iter())
        .filter_map(|curve| {
            let label = curve.legend.as_ref()?;
            let color = curve.stroke.or(curve.fill)?;
            Some(LegendEntry::solid(label.clone(), color))
        })
        .collect();
    entries.sort_by(|lhs, rhs| lhs.label.cmp(&rhs.label));
    entries
}

pub(super) fn collect_markers(
    state: &SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    tokens: &Tokens,
) -> Vec<MarkerData> {
    let emission_color = if tokens.dark_mode {
        Color32::LIGHT_BLUE
    } else {
        tokens.colors.accent.accent
    };
    let cursor_emission_color = if tokens.dark_mode {
        Color32::from_rgb(255_u8, 200_u8, 0_u8)
    } else {
        tokens.colors.status.warning
    };
    let cursor_line_color = if tokens.dark_mode {
        Color32::GREEN
    } else {
        tokens.colors.status.success
    };
    let mut markers = Vec::new();
    append_selected_nuclide_markers(state, spectrum_manager, emission_color, &mut markers);

    // Cursor emission lines: X-rays dashed, gamma lines solid.
    for &(energy, is_xray, line_height) in &state.cursor_emission_lines {
        markers.push(MarkerData {
            color: cursor_emission_color,
            line_height,
            line_style: if is_xray {
                LineStyle::Dashed
            } else {
                LineStyle::Solid
            },
            width: 1.5_f32,
            x_kev: energy,
        });
    }

    let mut feature_keys: Vec<&String> = state.feature_lines.keys().collect();
    feature_keys.sort();
    for key in feature_keys {
        if let Some(feature_line) = state.feature_lines.get(key) {
            markers.push(MarkerData {
                color: feature_line.color,
                line_height: None,
                line_style: LineStyle::Solid,
                width: 2.0_f32,
                x_kev: feature_line.value,
            });
        }
    }

    if state.is_cursor_enabled() {
        markers.push(MarkerData {
            color: cursor_line_color,
            line_height: None,
            line_style: LineStyle::Solid,
            width: 2.0_f32,
            x_kev: state.cursor_x,
        });
    }

    markers
}

pub(super) fn collect_primary_curves(
    state: &SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: &RoiManager,
    settings: &Settings,
) -> (Vec<CurveData>, Vec<BandData>) {
    let pen = settings.plotting.pen;
    let brush = settings.plotting.brush;
    if !pen && !brush {
        return (Vec::new(), Vec::new());
    }

    let eff_log = state.log && !state.bkg_mode.is_signed(&state.bkg_options);
    let mut out = Vec::new();
    let mut bands = Vec::new();
    for (name, spectrum) in sorted_visible_spectra(state, spectrum_manager) {
        if state.bkg_mode.requires_measured_background() && spectrum.background.is_none() {
            continue;
        }
        let Some(x_vals) = spectrum.x_axis.as_slice() else {
            continue;
        };

        let eval_opt = state
            .bkg_mode
            .transforms_primary()
            .then(|| eval_spectrum_for_plot(state, name, spectrum))
            .flatten();
        if state.bkg_mode.transforms_primary() && eval_opt.is_none() {
            continue;
        }
        let mut y_vec = if let Some(eval) = &eval_opt {
            eval.primary.clone()
        } else {
            let Some(y_arr) = spectrum.get_foreground(false, state.cps) else {
                continue;
            };
            y_arr.to_vec()
        };

        let norm_scale = spectrum_norm_scale(state, Some(roi_manager), x_vals, &y_vec);
        if (norm_scale - 1.0_f64).abs() > 1e-12_f64 {
            for val in &mut y_vec {
                *val *= norm_scale;
            }
        }

        if let Some(band) = build_primary_uncertainty_band(
            state,
            spectrum,
            &y_vec,
            eval_opt.as_ref(),
            norm_scale,
            eff_log,
            x_vals,
        ) {
            bands.push(band);
        }

        let fg_color = spectrum.color_foreground.to_egui();
        out.push(CurveData {
            fill: brush.then(|| with_alpha(fg_color, 96_u8)),
            legend: Some(name.to_owned()),
            stroke: pen.then_some(fg_color),
            width: 2.0_f32,
            x_vals: x_vals.to_vec(),
            y_vals: y_vec,
        });
    }

    (out, bands)
}

pub(super) fn collect_roi_curves(
    state: &SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: &RoiManager,
    text_color: Color32,
) -> Vec<RoiCurveGroup> {
    let mut out = Vec::new();

    for (name, spectrum) in sorted_visible_spectra(state, spectrum_manager) {
        if state.bkg_mode == BkgDisplayMode::Subtract && spectrum.background.is_none() {
            continue;
        }

        let norm_scale = spectrum.x_axis.as_slice().map_or(1.0_f64, |x_vals| {
            spectrum_primary_unscaled(state, name, spectrum).map_or(1.0_f64, |y_vals| {
                spectrum_norm_scale(state, Some(roi_manager), x_vals, &y_vals)
            })
        });

        for group in roi_manager.evaluate_roi_group_curves(
            spectrum,
            state.owned_spectrum.as_deref(),
            state.cps,
        ) {
            let total_y = if (norm_scale - 1.0_f64).abs() <= 1e-12_f64 {
                group.total_y
            } else {
                group
                    .total_y
                    .into_iter()
                    .map(|val| val * norm_scale)
                    .collect()
            };
            let continuum_y = group.continuum_y.map(|lin_y| {
                if (norm_scale - 1.0_f64).abs() <= 1e-12_f64 {
                    lin_y
                } else {
                    lin_y.into_iter().map(|val| val * norm_scale).collect()
                }
            });
            out.push(RoiCurveGroup {
                gaussian: CurveData {
                    fill: None,
                    legend: None,
                    stroke: Some(text_color),
                    width: 2.0_f32,
                    x_vals: group.x.clone(),
                    y_vals: total_y,
                },
                linear: continuum_y.map(|lin_y| CurveData {
                    fill: None,
                    legend: None,
                    stroke: Some(text_color),
                    width: 1.0_f32,
                    x_vals: group.x,
                    y_vals: lin_y,
                }),
            });
        }
    }
    out
}
