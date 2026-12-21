//! Interactive 1D gamma-spectrum plot built on retained `rsplot::Plot1D`.
//!
//! Renders foreground/background histograms, fitted ROI Gaussian + continuum
//! curves, selected-nuclide and cursor emission reference lines, feature lines,
//! interactive ROI bands, and an in-plot legend in combined mode.

use std::collections::HashMap;

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _, Sizing};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::text::TextField;
use crate::theme_egui::{ResolvedPlotColorsExt, ToEguiColor};
use eframe::egui::{self, Color32};
use eframe::egui_wgpu::RenderState;
use iridium::{EmissionKind, NuclideId};
use rsplot::core::items::CurveInterpolation;
use rsplot::{CurveSpec, LineStyle, Plot1D, YAxis};

use super::spectrum_bkg_options::{
    BkgOverlayOptions, CachedBkgEval, evaluate_spectrum_bkg,
};
use super::{
    LegendEntry, VLine, add_vline, apply_histogram_y_margins, draw_plot_legend,
    padded_histogram_y_bounds,
};

use crate::widgets::draw_rois;
use crate::layout::{UiMetrics, toolbar};
use luracs_core::{
    NewRoi, SpectrumManager, background_uncertainty_band, currie_critical_limit,
};
use luracs_core::settings::Settings;
use luracs_domain::{RoiEvent, RoiInteraction, RoiViewState};

/// Minimum emission intensity (%) drawn as a selected-nuclide vertical line.
/// Filters out sub-pixel (`< 0.5%` height) weak lines on heavy decay chains.
const MIN_MARKER_INTENSITY_PERCENT: f64 = 0.5;

/// Background spectrum rendering mode for [`SpectrumPlotState`].
/// How measured background spectra are displayed on the spectrum plot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BkgDisplayMode {
    /// Displays foreground spectra only.
    #[default]
    None,
    /// Overlays each spectrum's measured background alongside the foreground (forces CPS mode).
    Overlay,
    /// Displays background-subtracted spectra and fits ROIs against subtracted counts (forces CPS mode).
    Subtract,
}

#[derive(Clone)]
struct BandData {
    x: Vec<f64>,
    upper: Vec<f64>,
    lower: Vec<f64>,
    fill: Color32,
}

#[derive(Clone)]
struct CurveData {
    x: Vec<f64>,
    y: Vec<f64>,
    /// Outline. `None` = don't draw a line (brush-only).
    stroke: Option<Color32>,
    /// Area under the curve. `None` = no fill (pen-only).
    fill: Option<Color32>,
    width: f32,
    legend: Option<String>,
}

/// Vertical reference line marking a computed spectral feature (e.g. Compton edge, escape peak).
#[derive(Debug, Clone)]
pub struct FeatureLine {
    /// Energy coordinate in `keV`.
    pub value: f64,
    /// Line stroke color.
    pub color: Color32,
}

struct MarkerData {
    x: f64,
    color: Color32,
    width: f32,
    line_style: LineStyle,
    line_height: Option<f32>, // None = full height; Some(h) = fraction of plot height
}

struct RoiCurveGroup {
    gaussian: CurveData,
    linear: Option<CurveData>,
}

/// Retained UI and viewport state for a single 1D gamma-spectrum plot instance.
pub struct SpectrumPlotState {
    /// Retained `rsplot` widget owning `wgpu` resources for this plot.
    plot: Option<Plot1D>,

    /// Whether the Y-axis uses a base-10 logarithmic scale.
    pub log: bool,
    /// Whether Y values are normalized to counts per second (`counts/s`).
    pub cps: bool,
    /// Remembered user CPS preference restored when leaving `Overlay`/`Subtract` mode.
    pub user_cps_pref: bool,
    /// Active background rendering mode.
    pub bkg_mode: BkgDisplayMode,
    /// Optional ROI tag used to normalize each spectrum by its peak height inside that ROI.
    pub norm_roi: Option<String>,
    /// Pre-drag bounds of `norm_roi` held steady while the user drags or resizes that ROI,
    /// preventing the normalization denominator and Y-axis range from oscillating mid-drag.
    norm_drag_bound: Option<(f64, f64)>,
    /// Whether to draw the per-channel shaded Poisson uncertainty band around each spectrum.
    pub show_uncertainty_band: bool,
    /// Overlay envelopes, scaling, gain-drift alignment, and uncertainty band sigma.
    pub bkg_options: BkgOverlayOptions,
    /// Whether the interactive nuclide-matching cursor line is active.
    pub cursor_enabled: bool,
    /// When `true`, X-axis pan/zoom automatically refits Y to the visible data window.
    pub y_axis_locked: bool,

    /// `Some(name)` in tabbed mode (single spectrum); `None` in combined mode.
    pub owned_spectrum: Option<String>,

    /// Current visible X-axis range `(min_kev, max_kev)` read back from `rsplot`.
    pub x_range: (f64, f64),
    /// Current visible Y-axis range `(min_y, max_y)` read back from `rsplot`.
    pub y_range: (f64, f64),
    /// Upper X-axis bound (`keV`) synchronized from `Settings::plotting.energy_max`.
    pub x_max: f64,

    /// Current cursor X coordinate in `keV`.
    pub cursor_x: f64,
    /// Nuclide matched nearest to `cursor_x`, if any.
    pub cursor_nuclide: Option<NuclideId>,
    /// Formatted energy, channel, count, and nuclide readout shown in the toolbar.
    pub cursor_info: String,
    /// Matched nuclide's significant photon emissions `(energy_kev, is_xray, height_fraction)`.
    pub cursor_emission_lines: Vec<(f64, bool, Option<f32>)>,

    /// Named vertical spectral feature markers drawn on the plot.
    pub feature_lines: HashMap<String, FeatureLine>,

    reset_pending: bool,

    /// Interactive ROI overlay selection, drag, and edit-modal state.
    pub roi_view: RoiViewState,
    last_live_drag_eval: Option<(String, (f64, f64))>,
    bkg_cache: std::cell::RefCell<HashMap<String, CachedBkgEval>>,
}

fn add_band_curve(plot: &mut Plot1D, b: BandData, log: bool, y_bottom: f64) {
    if b.x.is_empty() || b.x.len() != b.upper.len() || b.x.len() != b.lower.len() {
        return;
    }
    let floor = y_bottom.max(1e-9);
    let (upper, lower): (Vec<f64>, Vec<f64>) = if log {
        (
            b.upper
                .iter()
                .map(|&v| if v.is_finite() && v > floor { v } else { floor })
                .collect(),
            b.lower
                .iter()
                .map(|&v| if v.is_finite() && v > floor { v } else { floor })
                .collect(),
        )
    } else {
        (b.upper, b.lower)
    };
    let handle = plot.add_curve(&b.x, &upper, b.fill);
    let mut spec = CurveSpec::new(&b.x, &upper, b.fill);
    spec.line_style = LineStyle::None;
    spec.line_width = 1.0;
    spec.fill = true;
    spec.baseline = rsplot::Baseline::PerPoint(lower);
    spec.interpolation = CurveInterpolation::Linear;
    plot.update_curve_spec(handle, spec);
}

fn add_dashed_curve(plot: &mut Plot1D, c: CurveData) {
    let Some(stroke) = c.stroke else { return };
    if c.x.is_empty() || c.x.len() != c.y.len() {
        return;
    }
    let handle = match &c.legend {
        Some(name) => plot.add_curve_with_legend(&c.x, &c.y, stroke, name),
        None => plot.add_curve(&c.x, &c.y, stroke),
    };
    let mut spec = CurveSpec::new(&c.x, &c.y, stroke);
    spec.line_style = LineStyle::Dashed;
    spec.line_width = c.width;
    plot.update_curve_spec(handle, spec);
}

fn add_solid_curve(
    plot: &mut Plot1D,
    c: CurveData,
    interpolation: CurveInterpolation,
    log: bool,
    y_bottom: f64,
) {
    if c.x.is_empty() || c.x.len() != c.y.len() {
        return;
    }

    // INVARIANT: In log10 mode, clamp both `baseline` and fill vertices to a
    // strictly positive floor (`>= 1e-9`) so `rsplot`'s fill shader never evaluates `log10(<= 0.0)`.
    let baseline = rsplot::Baseline::Scalar(if log { y_bottom.max(1e-9) } else { 0.0 });
    let clamped_fill_y = |y: &[f64]| -> Vec<f64> {
        let floor = y_bottom.max(1e-9);
        y.iter()
            .map(|&v| if v.is_finite() && v > floor { v } else { floor })
            .collect()
    };

    match (c.stroke, c.fill) {
        (None, None) => {} // nothing to draw

        (Some(stroke), None) => {
            // Pen-only: one stroked curve.
            match &c.legend {
                Some(name) => plot.add_curve_with_legend_and_interpolation(
                    &c.x,
                    &c.y,
                    stroke,
                    name,
                    interpolation,
                ),
                None => plot.add_curve_with_interpolation(&c.x, &c.y, stroke, interpolation),
            };
        }

        (None, Some(fill)) => {
            // Brush-only: filled area, no stroke. Fill inherits `spec.color`,
            // so `spec.color` is the fill colour (already alpha-blended by
            // the collector via `with_alpha`).
            let fill_y;
            let y_slice: &[f64] = if log {
                fill_y = clamped_fill_y(&c.y);
                &fill_y
            } else {
                &c.y
            };
            let handle = match &c.legend {
                Some(name) => plot.add_curve_with_legend(&c.x, y_slice, fill, name),
                None => plot.add_curve(&c.x, y_slice, fill),
            };
            let mut spec = CurveSpec::new(&c.x, y_slice, fill);
            spec.line_style = LineStyle::None;
            spec.line_width = 1.0; // ignored when line_style is None
            spec.fill = true;
            spec.baseline = baseline;
            spec.interpolation = interpolation;
            plot.update_curve_spec(handle, spec);
        }

        (Some(stroke), Some(fill)) => {
            // Pen + brush: fill first (under), stroke second (over).
            // Legend goes on the stroke curve — the picker shows one entry
            // per spectrum, not two.
            let fill_y;
            let y_slice: &[f64] = if log {
                fill_y = clamped_fill_y(&c.y);
                &fill_y
            } else {
                &c.y
            };
            let fill_handle = plot.add_curve(&c.x, y_slice, fill);
            let mut fill_spec = CurveSpec::new(&c.x, y_slice, fill);
            fill_spec.line_style = LineStyle::None;
            fill_spec.line_width = 1.0;
            fill_spec.fill = true;
            fill_spec.baseline = baseline;
            fill_spec.interpolation = interpolation;
            plot.update_curve_spec(fill_handle, fill_spec);

            match &c.legend {
                Some(name) => plot.add_curve_with_legend_and_interpolation(
                    &c.x,
                    &c.y,
                    stroke,
                    name,
                    interpolation,
                ),
                None => plot.add_curve_with_interpolation(&c.x, &c.y, stroke, interpolation),
            };
        }
    }
}

/// Y-range that fits the visible data in the current x-window.
///
/// Used by the y-axis lock to re-fit y each frame as the user pans or zooms x.
/// Mirrors pyqtgraph's `enableAutoRange(axis='y')` + `setAutoVisible(y=True)`
/// combination: only data whose x falls inside `state.x_range` contributes.
///
/// * Linear mode: anchors at 0 (or `y_min` if negative) with +15% headroom (`padded_histogram_y_bounds`).
/// * Log mode: anchors at `y_min` with +15% headroom in log10 space, staying strictly positive.
///
/// Returns `None` when the window contains no finite data (empty region,
/// spectrum not loaded, or all-zero data in log mode → all NaN).
fn apply_y_axis_lock(plot_widget: &mut Plot1D, locked: bool) {
    let plot = plot_widget.plot_mut();
    if locked {
        plot.set_scroll_zoom_axes_override(Some((true, false)));
        plot.set_pan_axes_override(Some((true, false)));
    } else {
        plot.set_scroll_zoom_axes_override(None);
        plot.set_pan_axes_override(None);
    }
}

fn eval_spectrum_for_plot(
    state: &SpectrumPlotState,
    name: &str,
    spectrum: &luracs_domain::Spectrum,
) -> Option<CachedBkgEval> {
    let x = spectrum.x_axis.as_slice()?;
    let fg_display = spectrum.get_foreground(false, state.cps)?;
    let fg_display_slice = fg_display.as_slice()?;
    let fg_counts = spectrum.get_foreground(false, false)?;
    let fg_counts_slice = fg_counts.as_slice()?;
    let bg_display_arr = spectrum.get_background(false, state.cps);
    let bg_counts_arr = spectrum.get_background(false, false);
    let fg_lt = spectrum
        .foreground
        .as_ref()
        .map_or(1.0, |s| s.live_time.max(1e-6));
    let bg_lt = spectrum
        .background
        .as_ref()
        .map_or(1.0, |s| s.live_time.max(1e-6));
    let exposure_alpha = fg_lt / bg_lt;
    evaluate_spectrum_bkg(
        &state.bkg_cache,
        name,
        x,
        fg_display_slice,
        fg_counts_slice,
        bg_display_arr.as_ref().and_then(|a| a.as_slice()),
        bg_counts_arr.as_ref().and_then(|a| a.as_slice()),
        exposure_alpha,
        state.cps,
        state.bkg_mode,
        &state.bkg_options,
    )
}

/// Computes the maximum finite positive channel height of `y` inside `[e_lo, e_hi]`.
#[must_use]
pub fn compute_roi_peak_height(x: &[f64], y: &[f64], e_region: (f64, f64)) -> Option<f64> {
    let (lo, hi) = if e_region.0 <= e_region.1 {
        e_region
    } else {
        (e_region.1, e_region.0)
    };
    let mut best = 0.0_f64;
    for (&xi, &yi) in x.iter().zip(y.iter()) {
        if xi >= lo && xi <= hi && yi.is_finite() && yi > best {
            best = yi;
        }
    }
    (best > 0.0).then_some(best)
}

/// Computes `(lower, upper)` per-channel Poisson uncertainty band (`y ± k_sigma * σ`)
/// with optional error propagation for `Measured Subtract`, optional ROI normalization
/// scaling `norm_scale`, and positive clamping when `log_y` is active.
#[must_use]
#[expect(
    clippy::too_many_arguments,
    reason = "pure uncertainty-band math helper takes curve, raw counts, live times, scale, and log flag"
)]
pub fn compute_poisson_uncertainty_band(
    y: &[f64],
    raw_fg: &[f64],
    fg_live_time: f64,
    cps: bool,
    sub_bg: Option<(&[f64], f64, f64)>,
    norm_scale: f64,
    k_sigma: f64,
    log_y: bool,
) -> (Vec<f64>, Vec<f64>) {
    let fg_lt = fg_live_time.max(1e-6);
    let fg_var_div = if cps { fg_lt * fg_lt } else { 1.0 };
    let k = k_sigma.max(0.0);
    let scale = if norm_scale.is_finite() && norm_scale > 0.0 {
        norm_scale
    } else {
        1.0
    };
    let min_pos = if log_y {
        y.iter()
            .copied()
            .filter(|v| v.is_finite() && *v > 0.0)
            .fold(f64::INFINITY, f64::min)
    } else {
        0.0
    };
    let log_floor = if min_pos.is_finite() {
        (min_pos * 0.5).clamp(1e-12, 1e-6)
    } else {
        1e-6
    };

    let mut lower = Vec::with_capacity(y.len());
    let mut upper = Vec::with_capacity(y.len());
    for (i, &yi) in y.iter().enumerate() {
        let fg_n = raw_fg.get(i).copied().unwrap_or(0.0).max(0.0);
        let mut var = fg_n / fg_var_div;
        if let Some((bg_counts, bg_lt, alpha)) = sub_bg {
            let bg_n = bg_counts.get(i).copied().unwrap_or(0.0).max(0.0);
            let bg_lt_safe = bg_lt.max(1e-6);
            let bg_div = if cps { bg_lt_safe * bg_lt_safe } else { 1.0 };
            var = alpha.powi(2).mul_add(bg_n / bg_div, var);
        }
        let half = k * var.sqrt() * scale;
        let lo_raw = yi - half;
        let hi_raw = yi + half;
        if log_y {
            lower.push(if lo_raw.is_finite() && lo_raw > log_floor {
                lo_raw
            } else {
                log_floor
            });
            upper.push(if hi_raw.is_finite() && hi_raw > log_floor {
                hi_raw
            } else {
                log_floor
            });
        } else {
            lower.push(lo_raw);
            upper.push(hi_raw);
        }
    }
    (lower, upper)
}

/// Clears `state.norm_roi` if the referenced ROI tag no longer exists in `roi_manager`.
pub fn sync_norm_roi(state: &mut SpectrumPlotState, roi_manager: &luracs_core::RoiManager) {
    if let Some(tag) = state.norm_roi.as_deref()
        && !roi_manager.registry().contains_key(tag)
    {
        state.norm_roi = None;
        state.norm_drag_bound = None;
    }
}

/// Captures or clears the frozen pre-drag ROI bounds when the user drags or resizes `state.norm_roi`.
fn sync_norm_drag_bound(state: &mut SpectrumPlotState, roi_manager: &luracs_core::RoiManager) {
    let Some(norm_tag) = state.norm_roi.as_deref() else {
        state.norm_drag_bound = None;
        return;
    };
    match &state.roi_view.interaction {
        RoiInteraction::DraggingRegion {
            tag, initial_bound, ..
        } if tag == norm_tag => {
            state.norm_drag_bound = Some(*initial_bound);
        }
        RoiInteraction::DraggingEdge { tag, .. } if tag == norm_tag => {
            if state.norm_drag_bound.is_none() {
                state.norm_drag_bound = roi_manager.get_roi(tag).map(|r| r.roi_bound);
            }
        }
        _ => {
            state.norm_drag_bound = None;
        }
    }
}

fn effective_norm_bound(
    state: &SpectrumPlotState,
    roi_manager: &luracs_core::RoiManager,
    tag: &str,
) -> Option<(f64, f64)> {
    if state.norm_roi.as_deref() == Some(tag)
        && let Some(frozen) = state.norm_drag_bound
    {
        return Some(frozen);
    }
    roi_manager.get_roi(tag).map(|roi| roi.roi_bound)
}

/// Builds the `(Option<roi_tag>, label)` options for the ROI peak-height normalization selector,
/// respecting `owned_spectrum` filtering in Tabbed mode.
#[must_use]
pub fn norm_roi_options(
    owned_spectrum: Option<&str>,
    roi_manager: &luracs_core::RoiManager,
) -> Vec<(Option<String>, String)> {
    let mut roi_entries: Vec<(String, String)> = roi_manager
        .registry()
        .iter()
        .filter(|(_, roi)| {
            owned_spectrum
                .is_none_or(|owned| roi.owner_spectrum.as_deref().is_none_or(|o| o == owned))
        })
        .map(|(tag, roi)| (tag.clone(), format!("Norm to {}", roi.alias)))
        .collect();
    roi_entries.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    let mut norm_options = Vec::with_capacity(roi_entries.len() + 1);
    norm_options.push((None, "No Norm".to_owned()));
    for (tag, label) in roi_entries {
        norm_options.push((Some(tag), label));
    }
    norm_options
}

/// Updates `state.norm_roi` and refits Y bounds while preserving X zoom.
pub fn set_norm_roi(
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: &luracs_core::RoiManager,
    norm_roi: Option<String>,
) {
    state.norm_roi = norm_roi;
    refit_y_preserving_x(state, spectrum_manager, Some(roi_manager));
}

fn spectrum_norm_scale(
    state: &SpectrumPlotState,
    roi_manager: Option<&luracs_core::RoiManager>,
    x: &[f64],
    y: &[f64],
) -> f64 {
    let Some(tag) = state.norm_roi.as_deref() else {
        return 1.0;
    };
    let Some(bound) = roi_manager.and_then(|rm| effective_norm_bound(state, rm, tag)) else {
        return 1.0;
    };
    compute_roi_peak_height(x, y, bound).map_or(1.0, |h| 1.0 / h)
}

fn spectrum_primary_unscaled(
    state: &SpectrumPlotState,
    name: &str,
    spectrum: &luracs_domain::Spectrum,
) -> Option<Vec<f64>> {
    if state.bkg_mode.transforms_primary() {
        eval_spectrum_for_plot(state, name, spectrum).map(|e| e.primary)
    } else {
        spectrum.get_foreground(false, state.cps).map(|y| y.to_vec())
    }
}

fn collect_background_curves(
    state: &SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: &luracs_core::RoiManager,
    settings: &Settings,
    tokens: &crate::theme_egui::Tokens,
) -> (Vec<CurveData>, Vec<CurveData>) {
    let pen = settings.plotting.pen;
    let brush = settings.plotting.brush;
    let mut solid_out = Vec::new();
    let mut dashed_out = Vec::new();
    if (!pen && !brush) || state.bkg_mode == BkgDisplayMode::None {
        return (solid_out, dashed_out);
    }

    let mut x_span: Option<(f64, f64)> = None;
    for (name, spectrum) in &spectrum_manager.spectrum_registry {
        if !spectrum.show_in_plot {
            continue;
        }
        if let Some(owned) = &state.owned_spectrum
            && owned != name
        {
            continue;
        }
        let Some(x) = spectrum.x_axis.as_slice() else {
            continue;
        };
        if let (Some(&first), Some(&last)) = (x.first(), x.last()) {
            x_span = Some(match x_span {
                Some((a, b)) => (a.min(first), b.max(last)),
                None => (first, last),
            });
        }

        if !state.bkg_mode.is_overlay() {
            continue;
        }

        let Some(eval) = eval_spectrum_for_plot(state, name, spectrum) else {
            continue;
        };
        if eval.baseline.is_empty() {
            continue;
        }

        let bkg_color = spectrum.color_background.to_egui();
        let norm_scale = spectrum_primary_unscaled(state, name, spectrum)
            .map_or(1.0, |y| spectrum_norm_scale(state, Some(roi_manager), x, &y));
        let scaled_baseline: Vec<f64> = if (norm_scale - 1.0).abs() <= 1e-12 {
            eval.baseline.clone()
        } else {
            eval.baseline.iter().map(|&v| v * norm_scale).collect()
        };

        solid_out.push(CurveData {
            x: x.to_vec(),
            y: scaled_baseline,
            stroke: pen.then_some(bkg_color),
            fill: brush.then(|| with_alpha(bkg_color, 64)),
            width: 2.0,
            legend: Some(format!("{name} (bkg)")),
        });

        let fg_lt = spectrum
            .foreground
            .as_ref()
            .map_or(1.0, |s| s.live_time.max(1e-6));
        let bg_lt = spectrum
            .background
            .as_ref()
            .map_or(fg_lt, |s| s.live_time.max(1e-6));
        let counts_per_unit = if state.cps {
            bg_lt / eval.effective_scale.max(1e-9)
        } else {
            1.0
        };

        if let Some(k) = state.bkg_options.uncertainty_sigma {
            let (lo, hi) = background_uncertainty_band(&eval.baseline, counts_per_unit, k);
            let lo: Vec<f64> = lo.into_iter().map(|v| v * norm_scale).collect();
            let hi: Vec<f64> = hi.into_iter().map(|v| v * norm_scale).collect();
            let env_color = with_alpha(bkg_color, 170);
            dashed_out.push(CurveData {
                x: x.to_vec(),
                y: hi,
                stroke: Some(env_color),
                fill: None,
                width: 1.2,
                legend: Some(format!("{name} (±{k:.0}σ)")),
            });
            dashed_out.push(CurveData {
                x: x.to_vec(),
                y: lo,
                stroke: Some(env_color),
                fill: None,
                width: 1.2,
                legend: None,
            });
        }

        if state.bkg_options.show_currie_lc {
            let alpha_ratio = (fg_lt / bg_lt) * eval.effective_scale;
            let lc: Vec<f64> = currie_critical_limit(
                &eval.baseline,
                if state.cps { fg_lt } else { 1.0 },
                alpha_ratio,
            )
            .into_iter()
            .map(|v| v * norm_scale)
            .collect();
            dashed_out.push(CurveData {
                x: x.to_vec(),
                y: lc,
                stroke: Some(tokens.colors.status.warning),
                fill: None,
                width: 1.5,
                legend: Some(format!("{name} (Currie L_C)")),
            });
        }

        if state.bkg_options.highlight_net_excess
            && let Some(fg_arr) = spectrum.get_foreground(false, state.cps)
            && let Some(fg_slice) = fg_arr.as_slice()
        {
            let excess_y: Vec<f64> = fg_slice
                .iter()
                .zip(eval.baseline.iter())
                .map(|(&f, &b)| (if f > b { f } else { b }) * norm_scale)
                .collect();
            solid_out.push(CurveData {
                x: x.to_vec(),
                y: excess_y,
                stroke: None,
                fill: Some(with_alpha(tokens.colors.accent.accent, 72)),
                width: 1.0,
                legend: Some(format!("{name} (FG > BG)")),
            });
        }
    }

    // Horizontal zero reference line for Signed Subtract views.
    if let Some((x0, x1)) = x_span
        && x1 > x0
        && state.bkg_mode.is_subtract()
        && state.bkg_options.signed_subtract
    {
        let ref_color = with_alpha(tokens.colors.text.muted, 150);
        dashed_out.push(CurveData {
            x: vec![x0, x1],
            y: vec![0.0, 0.0],
            stroke: Some(ref_color),
            fill: None,
            width: 1.2,
            legend: None,
        });
    }

    (solid_out, dashed_out)
}

fn collect_markers(
    state: &SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    tokens: &crate::theme_egui::Tokens,
) -> Vec<MarkerData> {
    let emission_color = if tokens.dark_mode {
        Color32::LIGHT_BLUE
    } else {
        tokens.colors.accent.accent
    };
    let cursor_emission_color = if tokens.dark_mode {
        Color32::from_rgb(255, 200, 0)
    } else {
        tokens.colors.status.warning
    };
    let cursor_line_color = if tokens.dark_mode {
        Color32::GREEN
    } else {
        tokens.colors.status.success
    };
    let mut markers = Vec::new();
    let (xmin, xmax) = state.x_range;
    let cull_x = xmin.is_finite() && xmax.is_finite() && xmax > xmin;

    for nuclide_id in spectrum_manager.nuclide_library.selected().iter() {
        let Some(nuclide) = spectrum_manager.nuclide_library.get_nuclide(*nuclide_id) else {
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
            let line_height = Some((intensity as f32 / 100.0).clamp(0.0, 1.0));
            markers.push(MarkerData {
                x: energy,
                color: emission_color,
                width: 2.0,
                line_style: if dashed {
                    LineStyle::Dashed
                } else {
                    LineStyle::Solid
                },
                line_height,
            });
        }
    }

    // Cursor emission lines: X-rays dashed, gamma lines solid.
    for &(energy, is_xray, line_height) in &state.cursor_emission_lines {
        markers.push(MarkerData {
            x: energy,
            color: cursor_emission_color,
            width: 1.5,
            line_style: if is_xray {
                LineStyle::Dashed
            } else {
                LineStyle::Solid
            },
            line_height,
        });
    }

    for fl in state.feature_lines.values() {
        markers.push(MarkerData {
            x: fl.value,
            color: fl.color,
            width: 2.0,
            line_style: LineStyle::Solid,
            line_height: None,
        });
    }

    if state.cursor_enabled {
        markers.push(MarkerData {
            x: state.cursor_x,
            color: cursor_line_color,
            width: 2.0,
            line_style: LineStyle::Solid,
            line_height: None,
        });
    }

    markers
}

fn collect_primary_curves(
    state: &SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: &luracs_core::RoiManager,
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
    for (name, spectrum) in &spectrum_manager.spectrum_registry {
        if !spectrum.show_in_plot {
            continue;
        }
        if let Some(owned) = &state.owned_spectrum
            && owned != name
        {
            continue;
        }
        if state.bkg_mode.requires_measured_background() && spectrum.background.is_none() {
            continue;
        }
        let Some(x) = spectrum.x_axis.as_slice() else {
            continue;
        };

        let eval_opt = if state.bkg_mode.transforms_primary() {
            let Some(eval) = eval_spectrum_for_plot(state, name, spectrum) else {
                continue;
            };
            Some(eval)
        } else {
            None
        };
        let mut y_vec = if let Some(eval) = &eval_opt {
            eval.primary.clone()
        } else {
            let Some(y) = spectrum.get_foreground(false, state.cps) else {
                continue;
            };
            y.to_vec()
        };

        let norm_scale = spectrum_norm_scale(state, Some(roi_manager), x, &y_vec);
        if (norm_scale - 1.0).abs() > 1e-12 {
            for v in &mut y_vec {
                *v *= norm_scale;
            }
        }

        let fg_color = spectrum.color_foreground.to_egui();
        if state.show_uncertainty_band
            && let Some(raw_fg_arr) = spectrum.get_foreground(false, false)
            && let Some(raw_fg) = raw_fg_arr.as_slice()
        {
            let fg_lt = spectrum
                .foreground
                .as_ref()
                .map_or(1.0, |s| s.live_time.max(1e-6));
            let aligned_bg_counts: Option<(Vec<f64>, f64, f64)> = if state.bkg_mode.is_subtract()
                && let Some(eval) = &eval_opt
                && let Some(bg) = spectrum.background.as_ref()
                && bg.live_time > 0.0
                && eval.effective_scale > 0.0
            {
                let bg_lt = bg.live_time;
                let alpha = eval.effective_scale;
                let counts: Vec<f64> = if state.bkg_options.auto_gain_align {
                    // `eval.baseline` is already gain-aligned and scaled (`alpha * aligned_bg_cps`),
                    // so `(b / alpha) * bg_lt` recovers the gain-aligned raw background counts.
                    eval.baseline
                        .iter()
                        .map(|&b| ((b / alpha) * bg_lt).max(0.0))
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
                .map(|(c, lt, a)| (c.as_slice(), *lt, *a));
            let (lower, upper) = compute_poisson_uncertainty_band(
                &y_vec,
                raw_fg,
                fg_lt,
                state.cps,
                sub_bg,
                norm_scale,
                state.bkg_options.band_sigma,
                eff_log,
            );
            bands.push(BandData {
                x: x.to_vec(),
                upper,
                lower,
                fill: with_alpha(fg_color, 56),
            });
        }

        out.push(CurveData {
            x: x.to_vec(),
            y: y_vec,
            stroke: pen.then_some(fg_color),
            fill: brush.then(|| with_alpha(fg_color, 96)),
            width: 2.0,
            legend: Some(name.clone()),
        });
    }

    (out, bands)
}

fn collect_roi_curves(
    state: &SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: &luracs_core::RoiManager,
    text_color: egui::Color32,
) -> Vec<RoiCurveGroup> {
    let mut out = Vec::new();

    for (name, spectrum) in &spectrum_manager.spectrum_registry {
        if !spectrum.show_in_plot {
            continue;
        }
        if let Some(owned) = &state.owned_spectrum
            && owned != name
        {
            continue;
        }
        if state.bkg_mode == BkgDisplayMode::Subtract && spectrum.background.is_none() {
            continue;
        }

        let norm_scale = spectrum.x_axis.as_slice().map_or(1.0, |x| {
            spectrum_primary_unscaled(state, name, spectrum)
                .map_or(1.0, |y| spectrum_norm_scale(state, Some(roi_manager), x, &y))
        });

        for group in roi_manager.evaluate_roi_group_curves(
            spectrum,
            state.owned_spectrum.as_deref(),
            state.cps,
        ) {
            let total_y = if (norm_scale - 1.0).abs() <= 1e-12 {
                group.total_y
            } else {
                group.total_y.into_iter().map(|v| v * norm_scale).collect()
            };
            let continuum_y = group.continuum_y.map(|lin_y| {
                if (norm_scale - 1.0).abs() <= 1e-12 {
                    lin_y
                } else {
                    lin_y.into_iter().map(|v| v * norm_scale).collect()
                }
            });
            out.push(RoiCurveGroup {
                gaussian: CurveData {
                    x: group.x.clone(),
                    y: total_y,
                    stroke: Some(text_color),
                    fill: None,
                    width: 2.0,
                    legend: None,
                },
                linear: continuum_y.map(|lin_y| CurveData {
                    x: group.x,
                    y: lin_y,
                    stroke: Some(text_color),
                    fill: None,
                    width: 1.0,
                    legend: None,
                }),
            });
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn configure_and_rebuild_plot(
    plot: &mut Plot1D,
    y_label: &str,
    log: bool,
    allow_negative_y: bool,
    reset_pending: bool,
    y_bottom: f64,
    bg_curves: Vec<CurveData>,
    bg_dashed_curves: Vec<CurveData>,
    uncertainty_bands: Vec<BandData>,
    primary_curves: Vec<CurveData>,
    roi_curves: Vec<RoiCurveGroup>,
    markers: Vec<MarkerData>,
) {
    plot.set_graph_x_label("Energy [keV]");
    plot.set_graph_y_label(y_label, YAxis::Left);
    plot.set_y_log(log);
    plot.set_graph_grid_mode(if log {
        rsplot::GraphGrid::MajorAndMinor
    } else {
        rsplot::GraphGrid::Major
    });
    // Log10 axes require a strictly positive floor (`rsplot` computes `log10` itself).
    // Signed subtract mode allows negative Y values.
    if log {
        plot.set_y_min_pos(Some(1e-9));
    } else if allow_negative_y {
        plot.set_y_min_pos(None);
        plot.set_y_max_pos(Some(1e16));
    } else {
        plot.set_y_min_pos(Some(0.0));
        plot.set_y_max_pos(Some(1e16));
    }
    plot.set_auto_reset_zoom(reset_pending);

    let spectrum_max_y = primary_curves
        .iter()
        .chain(bg_curves.iter())
        .flat_map(|c| c.y.iter().copied())
        .filter(|y| y.is_finite())
        .reduce(f64::max)
        .filter(|&y| y > 0.0);

    plot.clear();
    for curve in bg_curves {
        add_solid_curve(plot, curve, CurveInterpolation::StepMid, log, y_bottom);
    }
    for curve in bg_dashed_curves {
        add_dashed_curve(plot, curve);
    }
    for band in uncertainty_bands {
        add_band_curve(plot, band, log, y_bottom);
    }
    for curve in primary_curves {
        add_solid_curve(plot, curve, CurveInterpolation::StepMid, log, y_bottom);
    }
    for group in roi_curves {
        add_solid_curve(
            plot,
            group.gaussian,
            CurveInterpolation::Linear,
            log,
            y_bottom,
        );
        if let Some(lin) = group.linear {
            add_dashed_curve(plot, lin);
        }
    }
    for m in markers {
        let mut line = VLine::new(m.x, m.color, m.line_style, m.width);
        if let (Some(frac), Some(max_y)) = (m.line_height, spectrum_max_y) {
            let y_top = (max_y * f64::from(frac)).max(y_bottom);
            line = line.with_y_span(y_bottom, y_top);
        }
        add_vline(plot, line);
    }
}

fn create_and_select_roi(
    state: &SpectrumPlotState,
    lo: f64,
    hi: f64,
    commands: &mut Vec<luracs_core::AppCommand>,
) {
    let mut nr = luracs_core::NewRoi::new(lo, hi);
    nr.owner_spectrum = state.owned_spectrum.clone();
    commands.push(luracs_core::AppCommand::AddAndSelectRoi(Box::new(nr)));
}

fn draw_live_drag_readout(
    ui: &egui::Ui,
    plot_area: egui::Rect,
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: &luracs_core::RoiManager,
    commands: &mut Vec<luracs_core::AppCommand>,
) {
    let dragged_tag = match &state.roi_view.interaction {
        luracs_domain::RoiInteraction::DraggingEdge { tag, .. }
        | luracs_domain::RoiInteraction::DraggingRegion { tag, .. } => tag.clone(),
        _ => {
            state.last_live_drag_eval = None;
            return;
        }
    };

    let current_bounds = roi_manager.get_roi(&dragged_tag).map(|r| r.roi_bound);
    if let Some(bounds) = current_bounds
        && state.last_live_drag_eval.as_ref() != Some(&(dragged_tag.clone(), bounds))
    {
        commands.push(luracs_core::AppCommand::FitRoi {
            tag: dragged_tag.clone(),
            update_all: true,
        });
        state.last_live_drag_eval = Some((dragged_tag.clone(), bounds));
    }

    let evaluated_roi =
        primary_spectrum_for_view(state, spectrum_manager).and_then(|s| s.rois.get(&dragged_tag));
    let Some(roi) = evaluated_roi.or_else(|| roi_manager.get_roi(&dragged_tag)) else {
        return;
    };

    let text = roi.fit.as_ref().map_or_else(
        || {
            format!(
                "{}: {:.1}–{:.1}  |  Counts: {:.0}",
                roi.alias, roi.roi_bound.0, roi.roi_bound.1, roi.roi_counts
            )
        },
        |fit| {
            format!(
                "{}: {:.1}–{:.1}  |  Net: {:.0} ± {:.0}  |  μ: {:.2}  |  FWHM: {:.2}",
                roi.alias,
                roi.roi_bound.0,
                roi.roi_bound.1,
                fit.n,
                fit.n_err,
                fit.mu(),
                fit.fwhm()
            )
        },
    );

    let painter = ui.painter_at(plot_area);
    let pad = egui::vec2(6.0, 4.0);
    let margin = egui::vec2(6.0, 6.0);
    let max_text_w = (pad.x + margin.x)
        .mul_add(-2.0, plot_area.width())
        .max(40.0);
    let tokens = crate::theme_egui::tokens_from_ctx(ui.ctx());
    let galley = painter.layout(
        text,
        egui::FontId::monospace(tokens.typography.small),
        tokens.colors.text.primary,
        max_text_w,
    );
    let bg_size = galley.size() + pad * 2.0;
    let max_x = (plot_area.right() - bg_size.x - margin.x).max(plot_area.left() + margin.x);
    let max_y = (plot_area.bottom() - bg_size.y - margin.y).max(plot_area.top() + margin.y);
    let bg_min = egui::pos2(
        (plot_area.left() + margin.x).clamp(plot_area.left(), max_x),
        (plot_area.top() + margin.y).clamp(plot_area.top(), max_y),
    );
    let bg_rect = egui::Rect::from_min_size(bg_min, bg_size).intersect(plot_area);
    let text_pos = bg_rect.min + pad;
    painter.rect_filled(bg_rect, 4.0, ui.visuals().window_fill.gamma_multiply(0.92));
    painter.rect_stroke(
        bg_rect,
        4.0,
        ui.visuals().window_stroke(),
        egui::StrokeKind::Inside,
    );
    painter.galley(text_pos, galley, ui.visuals().text_color());
}

fn handle_double_click_peak_snap(
    response: &egui::Response,
    transform: &rsplot::Transform,
    state: &SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    commands: &mut Vec<luracs_core::AppCommand>,
) {
    if !response.double_clicked() {
        return;
    }
    let Some(pos) = response.interact_pointer_pos() else {
        return;
    };
    if !transform.area.contains(pos) {
        return;
    }
    let click_x = transform.pixel_to_data(pos).0;
    if click_x.is_finite()
        && let Some((lo, hi)) = primary_spectrum_for_view(state, spectrum_manager)
            .and_then(|spec| snap_peak_bounds(spec, click_x))
    {
        create_and_select_roi(state, lo, hi, commands);
    }
}

fn handle_plot_shortcuts(
    ui: &egui::Ui,
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: &luracs_core::RoiManager,
    hover_data_x: Option<f64>,
    modal_open: bool,
    commands: &mut Vec<luracs_core::AppCommand>,
) {
    if !ui.is_enabled()
        || modal_open
        || state.roi_view.edit_draft.is_some()
        || ui.ctx().egui_wants_keyboard_input()
    {
        return;
    }

    let (delete_pressed, esc_pressed, r_pressed, l_pressed, c_pressed, v_pressed) = ui.input(|i| {
        let no_mods = !i.modifiers.ctrl && !i.modifiers.alt && !i.modifiers.mac_cmd;
        let cmd = i.modifiers.ctrl || i.modifiers.mac_cmd;
        let copy_event = i.events.iter().any(|e| matches!(e, egui::Event::Copy));
        let paste_event = i.events.iter().any(|e| matches!(e, egui::Event::Paste(_)));
        (
            i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace),
            i.key_pressed(egui::Key::Escape),
            no_mods && i.key_pressed(egui::Key::R),
            no_mods && i.key_pressed(egui::Key::L),
            copy_event || (cmd && i.key_pressed(egui::Key::C)),
            paste_event || (cmd && i.key_pressed(egui::Key::V)),
        )
    });

    if delete_pressed && let Some(tag) = roi_manager.selected_roi().map(str::to_string) {
        commands.push(luracs_core::AppCommand::RemoveRoi { tag });
    }
    if esc_pressed {
        if state.roi_view.interaction.is_active() {
            state.roi_view.interaction = Default::default();
        } else {
            commands.push(luracs_core::AppCommand::SelectRoi(None));
        }
    }
    if r_pressed {
        state.request_reset();
    }
    if l_pressed {
        state.log = !state.log;
        refit_y_preserving_x(state, spectrum_manager, Some(roi_manager));
    }
    if c_pressed && let Some(width) = roi_manager.selected_roi_width() {
        ui.ctx().copy_text(format!("roi:{width}"));
    }
    if v_pressed && let Some(center_x) = hover_data_x {
        ui.input(|i| {
            for event in &i.events {
                if let egui::Event::Paste(paste) = event
                    && let Some(width) = paste
                        .strip_prefix("roi:")
                        .and_then(|value| value.parse::<f64>().ok())
                {
                    commands.push(luracs_core::AppCommand::PasteRoiAt {
                        center_x,
                        owner_spectrum: state.owned_spectrum.clone(),
                        width,
                    });
                }
            }
        });
    }
}

fn handle_roi_events(
    roi_events: Vec<RoiEvent>,
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: &luracs_core::RoiManager,
    commands: &mut Vec<luracs_core::AppCommand>,
) {
    for event in roi_events {
        match event {
            RoiEvent::SettingsUpdated(tag) => {
                if state.norm_roi.as_deref() == Some(tag.as_str()) {
                    state.norm_drag_bound = None;
                    refit_y_preserving_x(state, spectrum_manager, Some(roi_manager));
                }
                commands.push(luracs_core::AppCommand::FitRoi {
                    tag,
                    update_all: true,
                });
            }
            RoiEvent::CreateRequested { lo, hi } => {
                create_and_select_roi(state, lo, hi, commands);
            }
            RoiEvent::DeleteRequested(tag) => {
                commands.push(luracs_core::AppCommand::RemoveRoi { tag });
            }
            RoiEvent::Selected(_) | RoiEvent::Deselected => {}
        }
    }
}

fn plot_id_from(name: &str) -> u64 {
    // FNV-1a, stable across runs so egui's widget state (zoom, hover) is
    // preserved when a tab is closed and reopened.
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in name.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn primary_spectrum_for_view<'a>(
    state: &SpectrumPlotState,
    spectrum_manager: &'a SpectrumManager,
) -> Option<&'a luracs_domain::Spectrum> {
    if let Some(owned) = &state.owned_spectrum {
        return spectrum_manager.get_spectrum(owned);
    }
    spectrum_manager
        .spectrum_registry
        .values()
        .find(|s| s.show_in_plot && s.foreground.is_some())
}

fn refit_y_preserving_x(
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: Option<&luracs_core::RoiManager>,
) {
    if let Some((lo, hi)) = visible_y_range(state, spectrum_manager, roi_manager)
        && let Some(plot_widget) = &mut state.plot
    {
        let plot = plot_widget.plot_mut();
        let (x0, x1, _, _) = plot.limits;
        plot.limits = (x0, x1, lo, hi);
    }
}

fn refresh_cursor_state(
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    settings: &Settings,
) {
    if state.cursor_enabled {
        update_cursor(state, spectrum_manager, settings);
    } else {
        state.cursor_info.clear();
        state.cursor_nuclide = None;
        state.cursor_emission_lines.clear();
    }
}

/// Renders the spectrum plot toolbar, `rsplot::Plot1D` canvas, ROI overlay, and legend.
pub fn render(
    ui: &mut egui::Ui,
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: &luracs_core::RoiManager,
    settings: &Settings,
    commands: &mut Vec<luracs_core::AppCommand>,
) {
    state.sync_settings(settings);
    sync_norm_roi(state, roi_manager);
    sync_norm_drag_bound(state, roi_manager);

    ui.add_enabled_ui(state.roi_view.edit_draft.is_none(), |ui| {
        render_toolbar(state, spectrum_manager, roi_manager, ui, commands);
    });

    let tokens = crate::theme_egui::tokens_from_ctx(ui.ctx());
    let (bg_curves, bg_dashed_curves) =
        collect_background_curves(state, spectrum_manager, roi_manager, settings, &tokens);
    let (primary_curves, uncertainty_bands) =
        collect_primary_curves(state, spectrum_manager, roi_manager, settings);
    let legend_entries = if state.owned_spectrum.is_none() {
        let mut all_bg = bg_curves.clone();
        all_bg.extend(bg_dashed_curves.iter().cloned());
        collect_combined_legend_entries(&primary_curves, &all_bg)
    } else {
        Vec::new()
    };
    let roi_curves = collect_roi_curves(
        state,
        spectrum_manager,
        roi_manager,
        tokens.colors.text.primary,
    );
    let markers = collect_markers(state, spectrum_manager, &tokens);

    let is_signed = state.bkg_mode.is_signed(&state.bkg_options);
    let effective_log = state.log && !is_signed;
    let y_bottom = if effective_log {
        if state.y_axis_locked {
            visible_y_range(state, spectrum_manager, Some(roi_manager))
                .map_or_else(|| state.y_range.0.max(1e-9), |(lo, _)| lo)
        } else {
            state.y_range.0.max(1e-9)
        }
    } else {
        0.0
    };
    let any_normalized = state.norm_roi.as_deref().is_some_and(|tag| {
        effective_norm_bound(state, roi_manager, tag).is_some_and(|bound| {
            spectrum_manager
                .spectrum_registry
                .iter()
                .filter(|(name, s)| {
                    s.show_in_plot
                        && state
                            .owned_spectrum
                            .as_deref()
                            .is_none_or(|owned| owned == name.as_str())
                })
                .any(|(name, s)| {
                    s.x_axis.as_slice().is_some_and(|x| {
                        spectrum_primary_unscaled(state, name, s)
                            .and_then(|y| compute_roi_peak_height(x, &y, bound))
                            .is_some()
                    })
                })
        })
    });
    let y_label_owned: Option<String> = if any_normalized {
        state
            .norm_roi
            .as_deref()
            .and_then(|tag| roi_manager.get_roi(tag))
            .map(|roi| format!("Normalized ({})", roi.alias))
    } else {
        None
    };
    let y_label = y_label_owned
        .as_deref()
        .unwrap_or_else(|| state.bkg_mode.y_axis_label(state.cps));
    let Some(plot) = state.plot.as_mut() else {
        refresh_cursor_state(state, spectrum_manager, settings);
        return;
    };

    configure_and_rebuild_plot(
        plot,
        y_label,
        effective_log,
        is_signed,
        state.reset_pending,
        y_bottom,
        bg_curves,
        bg_dashed_curves,
        uncertainty_bands,
        primary_curves,
        roi_curves,
        markers,
    );

    let response = plot.show(ui);
    let transform = &response.transform;

    let roi_modal_was_open = state.roi_view.edit_draft.is_some();
    let roi_events = draw_rois(
        ui,
        &response.response,
        transform.area,
        roi_manager,
        &spectrum_manager.nuclide_library,
        state.owned_spectrum.as_deref(),
        &mut state.roi_view,
        |x| transform.data_to_pixel(x, 0.0).x,
        |px| {
            transform
                .pixel_to_data(egui::pos2(px, transform.area.center().y))
                .0
        },
        true,
        commands,
    );
    sync_norm_drag_bound(state, roi_manager);
    handle_roi_events(roi_events, state, spectrum_manager, roi_manager, commands);

    let hover_data_x = response
        .response
        .hover_pos()
        .filter(|p| transform.area.contains(*p))
        .map(|p| transform.pixel_to_data(p).0)
        .filter(|x| x.is_finite());

    handle_plot_shortcuts(
        ui,
        state,
        spectrum_manager,
        roi_manager,
        hover_data_x,
        roi_modal_was_open,
        commands,
    );
    handle_double_click_peak_snap(
        &response.response,
        transform,
        state,
        spectrum_manager,
        commands,
    );
    draw_live_drag_readout(
        ui,
        transform.area,
        state,
        spectrum_manager,
        roi_manager,
        commands,
    );
    if !legend_entries.is_empty() {
        draw_plot_legend(ui, transform.area, &legend_entries);
    }

    sync_bounds_and_cursor(&response, state, spectrum_manager, Some(roi_manager), settings);
}

fn collect_combined_legend_entries(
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
    entries.sort_by(|a, b| a.label.cmp(&b.label));
    entries
}

fn render_toolbar(
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: &luracs_core::RoiManager,
    ui: &mut egui::Ui,
    commands: &mut Vec<luracs_core::AppCommand>,
) {
    let metrics = UiMetrics::from_ui(ui);
    let combo_w = metrics.clamp_em(12.5, 136.0, 190.0);
    let cursor_w = metrics.clamp_em(18.0, 140.0, 280.0);
    toolbar(ui, |ui| {
        if Button::new("Reset Zoom")
            .variant(Variant::SECONDARY)
            .show(ui)
            .clicked()
        {
            state.request_reset();
        }

        let lock_label = if state.y_axis_locked {
            "Unlock y-axis"
        } else {
            "Lock y-axis"
        };
        if Button::new(lock_label)
            .variant(Variant::SECONDARY)
            .show(ui)
            .clicked()
        {
            state.y_axis_locked = !state.y_axis_locked;
            if let Some(plot_widget) = &mut state.plot {
                apply_y_axis_lock(plot_widget, state.y_axis_locked);
            }
        }

        if Button::new("Log")
            .variant(if state.log {
                Variant::look(Emphasis::Soft, Tone::Accent)
            } else {
                Variant::GHOST
            })
            .show(ui)
            .clicked()
        {
            state.log = !state.log;
            refit_y_preserving_x(state, spectrum_manager, Some(roi_manager));
        }

        let cps_enabled = !state.bkg_mode.forces_cps();
        if Button::new("CPS")
            .variant(if state.cps {
                Variant::look(Emphasis::Soft, Tone::Accent)
            } else {
                Variant::GHOST
            })
            .enabled(cps_enabled)
            .show(ui)
            .clicked()
        {
            state.cps = !state.cps;
            state.user_cps_pref = state.cps;
            refit_y_preserving_x(state, spectrum_manager, Some(roi_manager));
        }

        if Button::new("Cursor")
            .variant(if state.cursor_enabled {
                Variant::look(Emphasis::Soft, Tone::Accent)
            } else {
                Variant::GHOST
            })
            .show(ui)
            .clicked()
        {
            state.cursor_enabled = !state.cursor_enabled;
            if !state.cursor_enabled {
                state.cursor_info.clear();
                state.cursor_nuclide = None;
                state.cursor_emission_lines.clear();
            }
        }

        if Button::new("Add ROI")
            .variant(Variant::SECONDARY)
            .show(ui)
            .clicked()
        {
            let (lo, hi) = roi_bounds_from_view(state);
            let mut nr = NewRoi::new(lo, hi);
            nr.owner_spectrum = state.owned_spectrum.clone();
            commands.push(luracs_core::AppCommand::AddAndFitRoi(Box::new(nr)));
        }

        let mut new_mode = state.bkg_mode;
        crate::widgets::CraftSelect::pairs(
            "spectrum_bkg_mode",
            &mut new_mode,
            BkgDisplayMode::ALL.into_iter().map(|m| (m, m.label())),
        )
        .a11y_label("Background mode")
        .width(combo_w)
        .show(ui);
        if new_mode != state.bkg_mode {
            set_bkg_mode(state, spectrum_manager, Some(roi_manager), new_mode, commands);
        }

        let mut info = state.cursor_info.clone();
        ui.allocate_ui(egui::vec2(cursor_w, ui.spacing().interact_size.y), |ui| {
            TextField::new("Cursor info", Bind::bound(&mut info))
                .placeholder("Cursor")
                .read_only(true)
                .sizing(Sizing::FillWidth)
                .show(ui);
        });
    });
}

fn roi_bounds_from_view(state: &SpectrumPlotState) -> (f64, f64) {
    let (x_min, x_max) = state
        .plot
        .as_ref()
        .map(|p| {
            let (x0, x1, _, _) = p.plot().limits;
            (x0, x1)
        })
        .filter(|&(x0, x1)| x1 > x0)
        .unwrap_or(state.x_range);
    let diff = (x_max - x_min).max(1e-6);
    (
        f64::mul_add(diff, 0.15, x_min),
        f64::mul_add(diff, 0.45, x_min),
    )
}

/// Emits `CreateSpectrum` + `UpdateForeground` commands materializing the currently
/// configured background-subtracted spectrum as a new `bkgsub_<name>` spectrum.
pub fn emit_hard_background_subtraction(
    state: &SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    name: &str,
    commands: &mut Vec<luracs_core::AppCommand>,
) {
    let Some(spectrum) = spectrum_manager.spectrum_registry.get(name) else {
        return;
    };
    let Some(eval) = eval_spectrum_for_plot(state, name, spectrum) else {
        return;
    };
    let fg_lt = spectrum
        .foreground
        .as_ref()
        .map_or(1.0, |s| s.live_time.max(1e-6));
    let fg_rt = spectrum.foreground.as_ref().and_then(|s| s.real_time);
    let net_counts: Vec<f64> = if !eval.baseline.is_empty() {
        let Some(fg_arr) = spectrum.get_foreground(false, state.cps) else {
            return;
        };
        let Some(fg_slice) = fg_arr.as_slice() else {
            return;
        };
        let scale_back = if state.cps { fg_lt } else { 1.0 };
        fg_slice
            .iter()
            .zip(eval.baseline.iter())
            .map(|(&f, &b)| ((f - b) * scale_back).max(0.0))
            .collect()
    } else if !eval.primary.is_empty() {
        let scale_back = if state.cps { fg_lt } else { 1.0 };
        eval.primary
            .iter()
            .map(|&v| (v * scale_back).max(0.0))
            .collect()
    } else {
        return;
    };

    let mut net_name = format!("bkgsub_{name}");
    let mut suffix = 2usize;
    while spectrum_manager.spectrum_registry.contains_key(&net_name) {
        net_name = format!("bkgsub_{name}_{suffix}");
        suffix += 1;
    }

    commands.push(luracs_core::AppCommand::CreateSpectrum {
        name: net_name.clone(),
        channels: net_counts.len(),
        connection: None,
        load_calibration: false,
    });
    commands.push(luracs_core::AppCommand::UpdateForeground {
        name: net_name,
        package: luracs_clients::WrappedSpectrumPackage {
            y_axis: net_counts.into(),
            live_time: fg_lt,
            real_time: fg_rt,
            calib_coeff: spectrum.calibration_coefficients.clone(),
            timestamp: 0.0,
        },
    });
}

/// Updates `state.bkg_mode`, keeping `CPS` normalization, ROI subtraction state, and Y bounds synced.
pub fn set_bkg_mode(
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: Option<&luracs_core::RoiManager>,
    mode: BkgDisplayMode,
    commands: &mut Vec<luracs_core::AppCommand>,
) {
    // INVARIANT: Measured-background overlay/subtraction modes require rate-normalized
    // `CPS` traces; preserve `user_cps_pref` when entering such modes and restore it
    // when returning to non-CPS modes.
    let was_forced = state.bkg_mode.forces_cps();
    if mode.forces_cps() {
        if !was_forced {
            state.user_cps_pref = state.cps;
        }
        state.cps = true;
        commands.push(luracs_core::AppCommand::SetRoiBkgSub(
            mode == BkgDisplayMode::Subtract,
        ));
    } else {
        if was_forced {
            state.cps = state.user_cps_pref;
        }
        commands.push(luracs_core::AppCommand::SetRoiBkgSub(false));
    }
    state.bkg_mode = mode;
    refit_y_preserving_x(state, spectrum_manager, roi_manager);
}

/// Find the local peak near `click_x` and return `(lo, hi)` bounds around it.
fn snap_peak_bounds(spectrum: &luracs_domain::Spectrum, click_x: f64) -> Option<(f64, f64)> {
    let fg = spectrum.foreground.as_ref()?;
    let x = spectrum.x_axis.as_slice()?;
    let y = fg.y_axis.as_slice()?;
    if x.len() < 3 || x.len() != y.len() {
        return None;
    }

    // Closest channel to click_x
    let mut center_idx = 0usize;
    let mut best_dist = f64::INFINITY;
    for (i, &xi) in x.iter().enumerate() {
        let d = (xi - click_x).abs();
        if d < best_dist {
            best_dist = d;
            center_idx = i;
        }
    }

    // Search local maximum within ±15 channels
    let search_lo = center_idx.saturating_sub(15);
    let search_hi = (center_idx + 15).min(y.len() - 1);
    let mut peak_idx = center_idx;
    for (i, &yi) in y.iter().enumerate().take(search_hi + 1).skip(search_lo) {
        if yi > y[peak_idx] {
            peak_idx = i;
        }
    }

    let peak_y = y[peak_idx];
    let half_max = peak_y * 0.5;
    let mut left_idx = peak_idx;
    while left_idx > 0 && y[left_idx] > half_max && y[left_idx - 1] <= y[left_idx] {
        left_idx -= 1;
    }
    let mut right_idx = peak_idx;
    while right_idx + 1 < y.len() && y[right_idx] > half_max && y[right_idx + 1] <= y[right_idx] {
        right_idx += 1;
    }

    let fwhm = (x[right_idx] - x[left_idx]).max((x[x.len() - 1] - x[0]) * 0.01);
    let lo = 1.5f64.mul_add(-fwhm, x[peak_idx]).max(x[0]);
    let hi = 1.5f64.mul_add(fwhm, x[peak_idx]).min(x[x.len() - 1]);
    (hi > lo).then_some((lo, hi))
}

fn sync_bounds_and_cursor(
    response: &rsplot::PlotResponse,
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: Option<&luracs_core::RoiManager>,
    settings: &Settings,
) {
    let (xmin, xmax) = (response.transform.x.min, response.transform.x.max);
    let (ymin, ymax) = (response.transform.y.min, response.transform.y.max);
    state.x_range = (xmin, xmax);
    state.y_range = (ymin, ymax);

    if state.reset_pending {
        if let Some(plot) = &mut state.plot {
            plot.set_auto_reset_zoom(false);
        }
        state.reset_pending = false;
    }

    // Re-fit y to the visible x-window each frame when y-axis lock is enabled.
    if state.y_axis_locked
        && let Some((lo, hi)) = visible_y_range(state, spectrum_manager, roi_manager)
        && let Some(plot_widget) = &mut state.plot
    {
        let plot = plot_widget.plot_mut();
        let (x0, x1, y0, y1) = plot.limits;
        if (y0 - lo).abs() > 1e-9 || (y1 - hi).abs() > 1e-9 {
            plot.limits = (x0, x1, lo, hi);
            response.response.ctx.request_repaint();
        }
    }

    if state.cursor_enabled
        && let Some(pointer) = response.response.hover_pos()
        && response.transform.area.contains(pointer)
    {
        let (x, _y) = response.transform.pixel_to_data(pointer);
        if x.is_finite() {
            state.cursor_x = x.clamp(xmin, xmax);
        }
    }
    refresh_cursor_state(state, spectrum_manager, settings);
}

fn update_cursor(
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    settings: &Settings,
) {
    use luracs_core::MatchOptions;
    use luracs_domain::EmissionSummary;

    let x = state.cursor_x;
    let matched = spectrum_manager.nuclide_library.match_energy_with(
        x,
        MatchOptions {
            match_only_shown: false,
            window: 33.0,
            weight_by_intensity: false,
            filter_by_intensity_percent: 10.0,
            photons_only: true,
        },
    );

    let channel_str = state
        .owned_spectrum
        .clone()
        .and_then(|name| {
            let spectrum = spectrum_manager.get_spectrum(&name)?;
            let ch = spectrum.get_channel_from_energy(x);
            let val = if state.bkg_mode.transforms_primary() {
                let eval = eval_spectrum_for_plot(state, &name, spectrum)?;
                let raw = eval.primary.get(ch).copied().unwrap_or(0.0);
                if state.log && !state.bkg_mode.is_signed(&state.bkg_options) {
                    raw.max(1e-6).log10()
                } else {
                    raw
                }
            } else {
                let y = spectrum.get_foreground(state.log, state.cps)?;
                y.get(ch).copied().unwrap_or(0.0)
            };
            Some(if state.cps {
                format!("Chn: {}, #: {:.4} CPS ", ch, val)
            } else {
                format!("Chn: {}, #: {} ", ch, val as i64)
            })
        })
        .unwrap_or_default();

    if let Some(m) = &matched {
        let parent = m.parent_nuclide.map(|id| id.to_name()).unwrap_or_default();
        let e_str = m
            .energy_kev
            .as_ref()
            .map(|q| format!("{:.1} keV", q.value.mean()))
            .unwrap_or_default();
        let is_th = m.parent_nuclide.is_some_and(|id| {
            spectrum_manager
                .nuclide_library
                .decay_chain_ids("Th-232 -- Chain")
                .map(|chain| chain.contains(&id))
                .unwrap_or(false)
        });
        let is_u = m.parent_nuclide.is_some_and(|id| {
            spectrum_manager
                .nuclide_library
                .decay_chain_ids("U-238 -- Chain")
                .map(|chain| chain.contains(&id))
                .unwrap_or(false)
        });
        let suffix = if is_th {
            " (Th-232-Chain)"
        } else if is_u {
            " (U-238-Chain)"
        } else {
            ""
        };
        state.cursor_info = format!(
            "E: {:<4.0} keV, {channel_str}[{} {}{}]",
            x, parent, e_str, suffix
        );
        state.cursor_nuclide = m.parent_nuclide;
    } else {
        state.cursor_info = format!("E: {:<4.0} keV, {channel_str}", x);
        state.cursor_nuclide = None;
    }

    state.cursor_emission_lines.clear();
    if !settings.temp.spectrum_view_emission_lines_to_cursor {
        return;
    }
    let Some(m) = &matched else {
        return;
    };

    // Annihilation renders only the 511 keV line; nuclide matches render all significant emissions.
    let emissions: Vec<EmissionSummary> = if m.is_annihilation() {
        m.energy_kev
            .as_ref()
            .map(|e| EmissionSummary {
                energy_kev: iridium::Uncertain::new(e.value.mean(), e.value.std_dev()),
                intensity_pct: m
                    .intensity_percent
                    .as_ref()
                    .map_or(iridium::Uncertain::exact(100.0), |i| {
                        iridium::Uncertain::new(i.value.mean(), i.value.std_dev())
                    }),
                kind: m.r#type,
            })
            .into_iter()
            .collect()
    } else if let Some(id) = m.parent_nuclide {
        spectrum_manager
            .nuclide_library
            .get_nuclide(id)
            .map(|n| n.emissions())
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    for em in emissions {
        if !em.is_photon() {
            continue;
        }
        let intensity = em.intensity_pct.value;
        if !intensity.is_finite() || intensity < 9.5 {
            continue;
        }
        let energy = em.energy_kev.value;
        if !energy.is_finite() {
            continue;
        }
        let is_xray = matches!(em.kind, Some(EmissionKind::XRay));
        let line_height = Some((intensity as f32 / 100.0).clamp(0.0, 1.0));
        state
            .cursor_emission_lines
            .push((energy, is_xray, line_height));
    }
}

fn visible_y_range(
    state: &SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: Option<&luracs_core::RoiManager>,
) -> Option<(f64, f64)> {
    let (xmin, xmax) = state.x_range;
    if !matches!(xmax.partial_cmp(&xmin), Some(std::cmp::Ordering::Greater)) {
        return None;
    }

    let mut y_min = f64::INFINITY;
    let mut y_max = f64::NEG_INFINITY;
    let mut any = false;

    let eff_log = state.log && !state.bkg_mode.is_signed(&state.bkg_options);
    for (name, spectrum) in &spectrum_manager.spectrum_registry {
        if !spectrum.show_in_plot {
            continue;
        }
        if let Some(owned) = &state.owned_spectrum
            && owned != name
        {
            continue;
        }
        let Some(x) = spectrum.x_axis.as_slice() else {
            continue;
        };
        let Some(y_unscaled) = spectrum_primary_unscaled(state, name, spectrum) else {
            continue;
        };
        let norm_scale = spectrum_norm_scale(state, roi_manager, x, &y_unscaled);

        for (&xi, &yi_raw) in x.iter().zip(y_unscaled.iter()) {
            let yi = yi_raw * norm_scale;
            if xi >= xmin && xi <= xmax && yi.is_finite() && (!eff_log || yi > 0.0) {
                any = true;
                if yi < y_min {
                    y_min = yi;
                }
                if yi > y_max {
                    y_max = yi;
                }
            }
        }
    }

    if !any {
        return None;
    }

    padded_histogram_y_bounds(y_min, y_max, eff_log)
}

fn with_alpha(c: Color32, a: u8) -> Color32 {
    let [r, g, b, _] = c.to_srgba_unmultiplied();
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

impl BkgDisplayMode {
    /// All supported background display modes in dropdown order.
    pub const ALL: [Self; 3] = [Self::None, Self::Overlay, Self::Subtract];

    /// Human-readable display label for the toolbar dropdown.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "No Background",
            Self::Overlay => "Measured Overlay",
            Self::Subtract => "Measured Subtract",
        }
    }

    const fn forces_cps(self) -> bool {
        matches!(self, Self::Overlay | Self::Subtract)
    }

    /// Returns `true` when this mode draws a measured background overlay alongside foreground.
    #[must_use]
    pub const fn is_overlay(self) -> bool {
        matches!(self, Self::Overlay)
    }

    /// Returns `true` when this mode subtracts measured background from foreground.
    #[must_use]
    pub const fn is_subtract(self) -> bool {
        matches!(self, Self::Subtract)
    }

    /// Returns `true` when this mode replaces the primary foreground curve with a transformed curve.
    #[must_use]
    pub const fn transforms_primary(self) -> bool {
        self.is_subtract()
    }

    /// Returns `true` when this mode can utilize an attached measured background spectrum.
    #[must_use]
    pub const fn uses_measured_background(self) -> bool {
        matches!(self, Self::Overlay | Self::Subtract)
    }

    /// Returns `true` when this mode requires an attached measured background spectrum to render.
    #[must_use]
    pub const fn requires_measured_background(self) -> bool {
        matches!(self, Self::Subtract)
    }

    /// Returns `true` when negative Y values should be preserved (disabling Log Y-axis).
    #[must_use]
    pub const fn is_signed(self, opts: &BkgOverlayOptions) -> bool {
        self.is_subtract() && opts.signed_subtract
    }

    /// Returns the Y-axis label appropriate for this mode.
    #[must_use]
    pub const fn y_axis_label(self, cps: bool) -> &'static str {
        if cps { "CPS" } else { "Counts" }
    }
}

impl SpectrumPlotState {
    /// Creates a tabbed-mode plot bound to a single spectrum `name` with a stable FNV-1a widget ID.
    pub fn for_spectrum(render_state: Option<&RenderState>, name: impl Into<String>) -> Self {
        let name = name.into();
        let id = plot_id_from(&name);
        let mut s = Self::with_id(render_state, id);
        s.owned_spectrum = Some(name);
        s
    }

    /// Creates a combined-mode plot showing all visible spectra.
    pub fn new(render_state: Option<&RenderState>) -> Self {
        Self::with_id(render_state, 0)
    }

    /// Returns the most recently cached background evaluation for `name`, if available.
    #[must_use]
    pub fn last_bkg_eval(&self, name: &str) -> Option<CachedBkgEval> {
        self.bkg_cache.borrow().get(name).cloned()
    }

    /// Returns the active half-width multiplier (`1.0`, `2.0`, `3.0`) for the
    /// `View -> Spectrum -> Show Uncertainty Band` Poisson envelope.
    #[must_use]
    pub const fn uncertainty_sigma(&self) -> f64 {
        self.bkg_options.band_sigma
    }

    /// Schedules an axis auto-fit on the next rendered frame.
    pub const fn request_reset(&mut self) {
        self.reset_pending = true;
    }

    /// Re-applies `colors` to the retained `rsplot::Plot1D` widget.
    pub fn retheme(&mut self, colors: &luracs_core::theme::ResolvedPlotColors) {
        if let Some(plot) = &mut self.plot {
            colors.apply_to(plot);
        }
    }
    const fn sync_settings(&mut self, settings: &Settings) {
        self.x_max = settings.plotting.energy_max;
        self.show_uncertainty_band = settings.temp.spectrum_view_show_uncertainty_band;
    }
    fn with_id(render_state: Option<&RenderState>, plot_id: u64) -> Self {
        let plot = render_state.map(|rs| {
            let mut plot = Plot1D::new(rs, plot_id);
            apply_histogram_y_margins(&mut plot);
            // Disable left-drag rectangle zoom; keep wheel zoom and ROI drag working.
            plot.set_interaction_mode(rsplot::PlotInteractionMode::Select);
            plot.set_x_min_pos(Some(0.0));
            apply_y_axis_lock(&mut plot, true);
            plot
        });
        Self {
            plot,
            log: false,
            cps: false,
            user_cps_pref: false,
            bkg_mode: BkgDisplayMode::None,
            norm_roi: None,
            norm_drag_bound: None,
            show_uncertainty_band: false,
            bkg_options: BkgOverlayOptions::default(),
            cursor_enabled: false,
            y_axis_locked: true,
            owned_spectrum: None,
            x_range: (0.0, 3000.0),
            y_range: (1e-3, 1e4),
            x_max: 3000.0,
            cursor_x: 250.0,
            cursor_nuclide: None,
            cursor_info: String::new(),
            cursor_emission_lines: Vec::new(),
            feature_lines: HashMap::new(),
            reset_pending: true,
            roi_view: RoiViewState::default(),
            last_live_drag_eval: None,
            bkg_cache: std::cell::RefCell::new(HashMap::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;
    use luracs_core::ForegroundInput;
    use luracs_core::settings::{PathOverrides, Paths};
    use luracs_core::theme::ColorScheme;
    use luracs_domain::SpectrumData;

    fn make_test_settings(dir: &Path) -> Settings {
        let paths = Paths::with_overrides(
            PathOverrides::default()
                .config(dir.join("cfg"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.to_path_buf()),
        )
        .unwrap();
        Settings::builder().paths(paths).build().unwrap()
    }

    #[test]
    fn test_kittest_spectrum_plot_toolbar_and_helpers() {
        use ndarray::Array1;
        let dir = std::env::temp_dir().join("luracs_spectrum_plot_test");
        drop(std::fs::create_dir_all(&dir));
        let mut settings = make_test_settings(&dir);
        settings.plotting.brush = true;
        settings.temp.spectrum_view_emission_lines_to_cursor = true;

        let mut sm = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        sm.create_spectrum("CalSpec", 128, None, false).unwrap();
        let y: Array1<f64> = (0..128)
            .map(|i| {
                let d = i as f64 - 66.0;
                500.0f64.mul_add((-0.5 * d * d / 4.0).exp(), 10.0)
            })
            .collect();
        sm.set_foreground_spectrum(
            "CalSpec",
            ForegroundInput::Raw(SpectrumData {
                y_axis: y,
                channels: 128,
                total_counts: 5000,
                live_time: 10.0,
                real_time: Some(10.0),
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            }),
        )
        .unwrap();
        sm.spectrum_registry
            .get_mut("CalSpec")
            .unwrap()
            .apply_calibration(vec![10.0, 0.0]);

        struct State {
            plot_state: SpectrumPlotState,
            sm: SpectrumManager,
            rm: luracs_core::RoiManager,
            settings: Settings,
        }

        let mut plot_state = SpectrumPlotState::new(None);
        plot_state.x_range = (0.0, 1280.0);
        plot_state.cursor_x = 661.7;

        let mut harness = Harness::builder().with_context_setup(crate::install_craft_runtime)
            .with_size(egui::vec2(960.0, 480.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    let mut cmds = Vec::new();
                    render(
                        ui,
                        &mut st.plot_state,
                        &st.sm,
                        &st.rm,
                        &st.settings,
                        &mut cmds,
                    );
                    for cmd in cmds {
                        if let luracs_core::AppCommand::AddAndFitRoi(roi) = cmd {
                            let tag = st.rm.add_roi(*roi);
                            st.rm
                                .on_roi_change(&mut st.sm.spectrum_registry, &tag, true, true);
                        }
                    }
                },
                State {
                    plot_state,
                    sm,
                    rm: luracs_core::RoiManager::new(),
                    settings,
                },
            );
        harness.run();

        // Toggle y-axis lock, Log, CPS, Cursor, Add ROI
        harness.get_by_label("Unlock y-axis").click();
        harness.run();
        assert!(!harness.state().plot_state.y_axis_locked);

        harness.get_by_label("Lock y-axis").click();
        harness.run();
        assert!(harness.state().plot_state.y_axis_locked);

        harness.get_by_label("Log").click();
        harness.run();
        assert!(harness.state().plot_state.log);
        let (log_curves, _) = collect_primary_curves(
            &harness.state().plot_state,
            &harness.state().sm,
            &harness.state().rm,
            &harness.state().settings,
        );
        assert!(log_curves.iter().all(|c| c.fill.is_some()));

        harness.get_by_label("CPS").click();
        harness.run();
        assert!(harness.state().plot_state.cps);

        harness.get_by_label("Cursor").click();
        harness.run();
        assert!(harness.state().plot_state.cursor_enabled);

        harness.get_by_label("Add ROI").click();
        harness.run();
        assert_eq!(harness.state().rm.registry().len(), 1);

        harness.get_by_label("Reset Zoom").click();
        harness.run();

        // Mode & range helpers
        let lin_range = visible_y_range(&harness.state().plot_state, &harness.state().sm, None);
        assert!(lin_range.is_some());
        assert_ne!(plot_id_from("A"), plot_id_from("B"));
        assert_eq!(with_alpha(Color32::RED, 42).a(), 42);
        let mut wide = SpectrumPlotState::new(None);
        wide.x_range = (0.0, 8192.0);
        let (w_lo, w_hi) = roi_bounds_from_view(&wide);
        let expected_width = 0.30 * 8192.0;
        assert!(((w_hi - w_lo) - expected_width).abs() < 1e-9);

        // Snap-to-peak helper
        let mut snap_spec = luracs_domain::Spectrum::new(201, "Snap");
        let y_vals: Vec<f64> = (0..201)
            .map(|i| {
                let dx = i as f64 - 100.0;
                1000.0 * (-0.5 * (dx / 3.0).powi(2)).exp()
            })
            .collect();
        snap_spec.set_foreground(
            SpectrumData {
                y_axis: Array1::from_vec(y_vals),
                channels: 201,
                total_counts: 7500,
                live_time: 10.0,
                real_time: Some(10.0),
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
            None,
        );
        let (s_lo, s_hi) = snap_peak_bounds(&snap_spec, 103.0).unwrap();
        assert!(s_lo < 100.0 && s_hi > 100.0);

        // Log + CPS visible_y_range with sub-1.0 CPS values (must stay positive, lo < y_max < hi)
        let mut sm_log_cps = SpectrumManager::new(
            luracs_core::theme::ColorScheme::default(),
            Path::new("/nonexistent").to_path_buf(),
            Path::new("/nonexistent"),
        )
        .unwrap();
        let mut low_cps = luracs_domain::Spectrum::new(2, "LowCps");
        low_cps.set_foreground(
            SpectrumData {
                y_axis: Array1::from_vec(vec![10.0, 20.0]),
                channels: 2,
                total_counts: 30,
                live_time: 100.0,
                real_time: Some(100.0),
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
            None,
        );
        sm_log_cps
            .spectrum_registry
            .insert("LowCps".into(), low_cps);
        let mut ps_log_cps = SpectrumPlotState::new(None);
        ps_log_cps.log = true;
        ps_log_cps.cps = true;
        ps_log_cps.x_range = (0.0, 2.0);
        let (lo_lc, hi_lc) = visible_y_range(&ps_log_cps, &sm_log_cps, None).unwrap();
        assert!(lo_lc > 0.0 && lo_lc < 0.2 && hi_lc > 0.2);

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn visible_y_range_linear_anchors_at_zero_without_negative_padding() {
        let mut sm = SpectrumManager::new(
            luracs_core::theme::ColorScheme::default(),
            std::path::Path::new("/nonexistent").to_path_buf(),
            std::path::Path::new("/nonexistent"),
        )
        .unwrap();
        let mut spec = luracs_domain::Spectrum::new(3, "Hist");
        spec.set_foreground(
            luracs_domain::SpectrumData {
                y_axis: ndarray::Array1::from_vec(vec![0.0, 50.0, 100.0]),
                channels: 3,
                total_counts: 150,
                live_time: 10.0,
                real_time: Some(10.0),
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
            None,
        );
        sm.spectrum_registry.insert("Hist".into(), spec);

        let mut ps = SpectrumPlotState::new(None);
        ps.log = false;
        ps.cps = false;
        ps.x_range = (0.0, 3.0);

        let (lo, hi) = visible_y_range(&ps, &sm, None).unwrap();
        assert_eq!(lo, 0.0);
        assert!(
            (hi - 115.0).abs() < 1e-12,
            "expected +15% headroom (115.0), got {hi}"
        );
    }

    #[test]
    fn spectrum_plot_toolbar_disabled_cps_ignores_clicks_and_keeps_stable_height() {
        use egui_kittest::kittest::NodeT;

        let dir = std::env::temp_dir().join(format!(
            "luracs_spectrum_toolbar_stability_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let sm = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();

        struct State {
            plot_state: SpectrumPlotState,
            sm: SpectrumManager,
            toolbar_height: f32,
        }

        let mut plot_state = SpectrumPlotState::new(None);
        plot_state.bkg_mode = BkgDisplayMode::Overlay;
        plot_state.cps = true;

        let mut harness = Harness::builder()
            .with_context_setup(crate::install_craft_runtime)
            .with_size(egui::vec2(1024.0, 240.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let start_y = ui.cursor().top();
                        let mut cmds = Vec::new();
                        let rm = luracs_core::RoiManager::new();
                        render_toolbar(&mut st.plot_state, &st.sm, &rm, ui, &mut cmds);
                        st.toolbar_height = ui.cursor().top() - start_y;
                    });
                },
                State {
                    plot_state,
                    sm,
                    toolbar_height: 0.0,
                },
            );

        harness.run();
        let h_before = harness.state().toolbar_height;
        assert!(h_before > 0.0, "toolbar must have positive height");

        // CPS toggle is disabled while Overlay background mode is active.
        assert!(
            harness.get_by_label("CPS").accesskit_node().is_disabled(),
            "CPS toggle must be disabled when background overlay is active"
        );
        let cps_center = harness.get_by_label("CPS").rect().center();
        harness.event(egui::Event::PointerMoved(cps_center));
        harness.event(egui::Event::PointerButton {
            pos: cps_center,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        harness.event(egui::Event::PointerButton {
            pos: cps_center,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        harness.run();
        assert!(
            harness.state().plot_state.cps,
            "disabled CPS button must ignore clicks"
        );

        // Toggling Log and Cursor between Ghost and Soft Accent must not shift toolbar height.
        harness.get_by_label("Log").click();
        harness.get_by_label("Cursor").click();
        harness.run();
        let h_after = harness.state().toolbar_height;
        assert!(
            (h_before - h_after).abs() < 1.0,
            "toolbar height must stay stable across toggle states: before={h_before}, after={h_after}"
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn measured_bkg_overlay_subtract_roi_norm_and_uncertainty_band_collect_curves() {
        let dir = std::env::temp_dir().join(format!(
            "luracs_spectrum_measured_modes_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = make_test_settings(&dir);
        let mut sm = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            Path::new("/nonexistent"),
        )
        .unwrap();
        let mut rm = luracs_core::RoiManager::new();

        let n = 256_usize;
        let bg_counts: Vec<f64> = (0..n)
            .map(|i| 80.0f64.mul_add((-(i as f64) / 180.0).exp(), 12.0))
            .collect();
        let counts: Vec<f64> = (0..n)
            .map(|i| {
                let x = i as f64;
                let pk = 900.0 * (-0.5 * ((x - 110.0) / 3.0).powi(2)).exp();
                bg_counts[i] + pk
            })
            .collect();
        let total: f64 = counts.iter().sum();
        let bg_total: f64 = bg_counts.iter().sum();
        let mut spec = luracs_domain::Spectrum::new(n, "Solo");
        spec.set_foreground(
            SpectrumData {
                y_axis: ndarray::Array1::from_vec(counts),
                channels: n,
                total_counts: total.round() as u64,
                live_time: 20.0,
                real_time: Some(20.0),
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
            None,
        );
        spec.set_background(
            SpectrumData {
                y_axis: ndarray::Array1::from_vec(bg_counts),
                channels: n,
                total_counts: bg_total.round() as u64,
                live_time: 20.0,
                real_time: Some(20.0),
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
            None,
        );
        sm.spectrum_registry.insert("Solo".into(), spec);

        let mut roi = NewRoi::new(100.0, 120.0);
        roi.alias = Some("ROI_1".into());
        let roi_tag = rm.add_roi(roi);

        let tokens = crate::theme_egui::tokens_from_ctx(&egui::Context::default());
        let mut ps = SpectrumPlotState::new(None);
        ps.x_range = (0.0, n as f64);
        ps.cps = true;

        // Measured Overlay + envelopes
        ps.bkg_mode = BkgDisplayMode::Overlay;
        ps.bkg_options.uncertainty_sigma = Some(1.0);
        ps.bkg_options.show_currie_lc = true;
        ps.bkg_options.highlight_net_excess = true;
        let (bgs, dashed) = collect_background_curves(&ps, &sm, &rm, &settings, &tokens);
        let (prims, bands) = collect_primary_curves(&ps, &sm, &rm, &settings);
        assert_eq!(bgs.len(), 2, "baseline + FG>BG highlight");
        assert_eq!(dashed.len(), 3, "±1σ upper/lower + Currie L_C");
        assert_eq!(prims.len(), 1);
        assert!(bands.is_empty());

        // Measured Subtract + ROI normalization + Poisson uncertainty band
        ps.bkg_options = BkgOverlayOptions::default();
        ps.bkg_mode = BkgDisplayMode::Subtract;
        ps.norm_roi = Some(roi_tag);
        ps.show_uncertainty_band = true;
        let (prims, bands) = collect_primary_curves(&ps, &sm, &rm, &settings);
        assert_eq!(prims.len(), 1);
        assert_eq!(bands.len(), 1);
        assert!(
            (prims[0].y[110] - 1.0).abs() < 1e-6,
            "ROI peak should normalize to 1.0, got {}",
            prims[0].y[110]
        );
        assert!(bands[0].upper[110] > 1.0 && bands[0].lower[110] < 1.0);
        assert!(visible_y_range(&ps, &sm, Some(&rm)).is_some());

        // Hard background subtraction emits CreateSpectrum + UpdateForeground for bkgsub_Solo
        let mut cmds = Vec::new();
        emit_hard_background_subtraction(&ps, &sm, "Solo", &mut cmds);
        assert_eq!(cmds.len(), 2);
        assert!(matches!(
            &cmds[0],
            luracs_core::AppCommand::CreateSpectrum { name, .. } if name == "bkgsub_Solo"
        ));

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn bkg_mode_is_slimmed_and_roi_norm_and_poisson_band_math_are_exact() {
        assert_eq!(
            BkgDisplayMode::ALL,
            [
                BkgDisplayMode::None,
                BkgDisplayMode::Overlay,
                BkgDisplayMode::Subtract,
            ]
        );

        let x = [0.0, 10.0, 20.0, 30.0, 40.0];
        let y = [10.0, 100.0, 400.0, 25.0, 0.0];
        assert_eq!(compute_roi_peak_height(&x, &y, (10.0, 30.0)), Some(400.0));
        assert_eq!(compute_roi_peak_height(&x, &y, (35.0, 45.0)), None);
        assert_eq!(compute_roi_peak_height(&x, &y, (100.0, 200.0)), None);

        // Counts mode: y ± 1σ = y ± sqrt(N)
        let (lo, hi) = compute_poisson_uncertainty_band(&y, &y, 10.0, false, None, 1.0, 1.0, false);
        assert!((lo[1] - 90.0).abs() < 1e-9);
        assert!((hi[1] - 110.0).abs() < 1e-9);
        assert!((lo[2] - 380.0).abs() < 1e-9);
        assert!((hi[2] - 420.0).abs() < 1e-9);

        // CPS mode: y = N/10, σ = sqrt(N)/10
        let y_cps: Vec<f64> = y.iter().map(|v| v / 10.0).collect();
        let (lo_c, hi_c) =
            compute_poisson_uncertainty_band(&y_cps, &y, 10.0, true, None, 1.0, 2.0, false);
        assert!((lo_c[1] - (10.0 - 2.0)).abs() < 1e-9);
        assert!((hi_c[1] - (10.0 + 2.0)).abs() < 1e-9);

        // Measured Subtract + ROI normalization (peak_h = 40.0):
        // fg_counts = 400 (t=10 -> 40 cps), bg_counts = 900 (t=30 -> 30 cps), alpha = 0.5
        // sigma_sub = sqrt(400/100 + 0.25 * 900/900) = sqrt(4 + 0.25) = sqrt(4.25)
        let bg_counts = [0.0, 100.0, 900.0, 0.0, 0.0];
        let norm_scale = 1.0 / 40.0;
        let y_sub_norm: Vec<f64> = y_cps
            .iter()
            .zip(bg_counts.iter())
            .map(|(&f, &b)| 0.5f64.mul_add(-(b / 30.0), f).max(0.0) * norm_scale)
            .collect();
        let (lo_s, hi_s) = compute_poisson_uncertainty_band(
            &y_sub_norm,
            &y,
            10.0,
            true,
            Some((&bg_counts, 30.0, 0.5)),
            norm_scale,
            1.0,
            false,
        );
        let expected_sigma = 4.25_f64.sqrt() * norm_scale;
        assert!((hi_s[2] - (y_sub_norm[2] + expected_sigma)).abs() < 1e-9);
        assert!((lo_s[2] - (y_sub_norm[2] - expected_sigma)).abs() < 1e-9);

        // Log Y mode clamps lower bound strictly positive
        let (lo_log, _) =
            compute_poisson_uncertainty_band(&[1.0, 0.0], &[1.0, 0.0], 1.0, false, None, 1.0, 3.0, true);
        assert!(lo_log[0] > 0.0);
        assert!(lo_log[1] > 0.0);

        // Deleted norm_roi auto-resets to None
        let mut ps = SpectrumPlotState::new(None);
        ps.norm_roi = Some("deleted_tag".into());
        let mut rm = luracs_core::RoiManager::new();
        sync_norm_roi(&mut ps, &rm);
        assert_eq!(ps.norm_roi, None);

        // norm_roi_options filters out ROIs owned by other spectra in tabbed mode
        let mut r_a = NewRoi::new(10.0, 20.0);
        r_a.alias = Some("ROI_A".into());
        r_a.owner_spectrum = Some("SpecA".into());
        drop(rm.add_roi(r_a));
        let mut r_b = NewRoi::new(30.0, 40.0);
        r_b.alias = Some("ROI_B".into());
        r_b.owner_spectrum = Some("SpecB".into());
        drop(rm.add_roi(r_b));
        let opts_a = norm_roi_options(Some("SpecA"), &rm);
        assert_eq!(opts_a.len(), 2);
        assert_eq!(opts_a[1].1, "Norm to ROI_A");
    }

    #[test]
    fn measured_subtract_with_zero_bg_live_time_skips_spectrum_instead_of_exploding_band() {
        let dir = std::env::temp_dir().join(format!(
            "luracs_zero_bg_lt_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = make_test_settings(&dir);
        let mut sm = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            Path::new("/nonexistent"),
        )
        .unwrap();
        let rm = luracs_core::RoiManager::new();

        let n = 64_usize;
        let mut spec = luracs_domain::Spectrum::new(n, "ZeroBgLt");
        spec.set_foreground(
            SpectrumData {
                y_axis: ndarray::Array1::from_elem(n, 100.0),
                channels: n,
                total_counts: 6400,
                live_time: 10.0,
                real_time: Some(10.0),
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
            None,
        );
        spec.set_background(
            SpectrumData {
                y_axis: ndarray::Array1::from_elem(n, 50.0),
                channels: n,
                total_counts: 3200,
                live_time: 0.0,
                real_time: Some(0.0),
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
            None,
        );
        sm.spectrum_registry.insert("ZeroBgLt".into(), spec);

        let mut ps = SpectrumPlotState::new(None);
        ps.bkg_mode = BkgDisplayMode::Subtract;
        ps.cps = true;
        ps.show_uncertainty_band = true;
        let (prims, bands) = collect_primary_curves(&ps, &sm, &rm, &settings);
        assert!(
            prims.is_empty() && bands.is_empty(),
            "zero live-time background must be skipped under Measured Subtract rather than falling back or exploding band"
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn dragging_norm_roi_freezes_norm_scale_until_release() {
        let mut rm = luracs_core::RoiManager::new();
        let tag = rm.add_roi(NewRoi::new(100.0, 120.0));
        let x: Vec<f64> = (0..300).map(f64::from).collect();
        let mut y = vec![1.0_f64; 300];
        y[110] = 500.0;
        y[210] = 50.0;

        let mut ps = SpectrumPlotState::new(None);
        ps.norm_roi = Some(tag.clone());

        // Before drag: normalized to peak height 500 -> scale = 1/500
        let scale_before = spectrum_norm_scale(&ps, Some(&rm), &x, &y);
        assert!((scale_before - 1.0 / 500.0).abs() < 1e-12);

        // Start dragging the normed ROI to a low-count region (200..220)
        ps.roi_view.interaction = RoiInteraction::DraggingRegion {
            tag: tag.clone(),
            grab_x: 110.0,
            initial_bound: (100.0, 120.0),
        };
        rm.set_roi_bound_raw(&tag, (200.0, 220.0));
        sync_norm_drag_bound(&mut ps, &rm);

        // Mid-drag: scale stays frozen at pre-drag 1/500 instead of jumping 10x to 1/50
        let scale_mid = spectrum_norm_scale(&ps, Some(&rm), &x, &y);
        assert!((scale_mid - 1.0 / 500.0).abs() < 1e-12);

        // Release drag: interaction returns to Idle -> scale updates to new peak height 50
        ps.roi_view.interaction = RoiInteraction::Idle;
        sync_norm_drag_bound(&mut ps, &rm);
        let scale_after = spectrum_norm_scale(&ps, Some(&rm), &x, &y);
        assert!((scale_after - 1.0 / 50.0).abs() < 1e-12);
    }
}
