//! Spectrum plot: primary / background / ROI curves, nuclide reference
//! lines, cursor, feature lines.
//!
//! Port of `luracs.gui.spectrum_plot.SpectrumPlot` targeting **rsplot 0.6.1**.
//!
//! ## rsplot integration (verified against docs.rs 0.6.1)
//!
//! * `Plot1D::new(&RenderState, u64)` — one per plot; the second arg is a
//!   unique widget id. In tabbed mode each tab uses `plot_id_from(name)`.
//! * `plot.clear()` every frame, then re-add curves / markers. This mirrors
//!   Python's `plot_widget.clear()` on every `_redraw()`. With
//!   `set_auto_reset_zoom(false)` the axis limits survive across frames, so
//!   user pan/zoom is preserved.
//! * Log axis: `plot.set_y_log(true/false)`. The x/y data stays linear;
//!   rsplot labels and scales the axis.
//! * Solid curves: `plot.add_curve_with_legend(&x, &y, color, "legend")`.
//! * Dashed curves (ROI linear background): `add_curve` then
//!   `update_curve_spec(handle, CurveSpec::new(...).with line_style =
//!   LineStyle::Dashed)`.
//! * Markers: `plot.add_marker_data(&Marker::vline(x).with_line_style(...))`
//!   for nuclide / feature / cursor vertical lines.
//! * Pointer position: `response.transform.pixel_to_data(pos)` after
//!   `plot.show(ui)`.
//!
//! * **Fill-under-line**: works in both linear and log mode. In log mode,
//!   `spec.baseline` is set to the positive log floor (`y_bottom > 0.0`) and
//!   non-positive fill vertices are clamped to `y_bottom` so `fill.wgsl` never
//!   evaluates `log(0.0)`.
//! ## Bugs fixed vs Python
//!
//! * **CPS desync**: returning from Overlay/Subtract to None used to leave
//!   `cps = true` forever. We remember `user_cps_pref` and restore it.
//! * **Cursor crash**: `parent_nuclide + "..."` raised on `None`. We branch
//!   on `Option`.
//! * **Dead guard** removed: `live_time is not None`.
//!

use std::collections::HashMap;

use crate::theme_egui::{ResolvedPlotColorsExt, ToEguiColor};
use eframe::egui::{self, Color32};
use eframe::egui_wgpu::RenderState;
use iridium::{EmissionKind, NuclideId};
use rsplot::core::items::CurveInterpolation;
use rsplot::{CurveSpec, LineStyle, Plot1D, YAxis};

use super::{
    LegendEntry, VLine, add_vline, apply_histogram_y_margins, draw_plot_legend,
    padded_histogram_y_bounds,
};

use crate::gui::draw_rois;
use crate::gui::layout::{UiMetrics, toolbar};
use luracs_core::NewRoi;
use luracs_core::SpectrumManager;
use luracs_core::settings::Settings;
use luracs_core::theme::ThemeDefinition;
use luracs_domain::RoiEvent;
use luracs_domain::RoiViewState;

/// Minimum emission intensity (%) drawn as a selected-nuclide vertical line.
/// Filters out sub-pixel (`< 0.5%` height) weak lines on heavy decay chains.
const MIN_MARKER_INTENSITY_PERCENT: f64 = 0.5;

// ===========================================================================
// Mode
// ===========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BkgDisplayMode {
    #[default]
    None,
    Overlay,
    Subtract,
}

// ===========================================================================
// Curve data (library-agnostic)
// ===========================================================================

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

// ===========================================================================
// Feature lines
// ===========================================================================

#[derive(Debug, Clone)]
pub struct FeatureLine {
    pub value: f64,
    pub color: Color32,
}

// ---------------------------------------------------------------------------
// Markers
// ---------------------------------------------------------------------------

struct MarkerData {
    x: f64,
    color: Color32,
    width: f32,
    line_style: LineStyle,
    line_height: Option<f32>, // None = full height; Some(h) = fraction of plot height
}

// ---------------------------------------------------------------------------
// ROI curves
// ---------------------------------------------------------------------------

struct RoiCurveGroup {
    gaussian: CurveData,
    linear: Option<CurveData>,
}

// ===========================================================================
// State
// ===========================================================================

pub struct SpectrumPlotState {
    /// Retained rsplot widget (owns wgpu resources for this plot).
    plot: Option<Plot1D>,

    // View toggles
    pub log: bool,
    pub cps: bool,
    /// Remembered cps preference while Overlay/Subtract force cps = true.
    pub user_cps_pref: bool,
    pub bkg_mode: BkgDisplayMode,
    /// Scale factor applied to background overlay / subtraction preview (`1.0` = live-time normalized).
    pub bkg_scale: f64,
    pub cursor_enabled: bool,
    pub y_axis_locked: bool,

    /// `Some(name)` in tabbed mode; `None` in combined mode.
    pub owned_spectrum: Option<String>,

    // View bounds (read back from the plot each frame)
    pub x_range: (f64, f64),
    pub y_range: (f64, f64),
    pub x_max: f64,

    // Cursor
    pub cursor_x: f64,
    pub cursor_nuclide: Option<NuclideId>,
    pub cursor_info: String,
    /// Matched nuclide's significant emissions, refreshed each frame while
    /// the cursor is enabled and the setting is on. `(energy_keV, is_xray, height_fraction)`.
    /// Drawn as amber vlines so the cursor shows *all* of the matched
    /// nuclide's peaks, not just the one under the pointer.
    pub cursor_emission_lines: Vec<(f64, bool, Option<f32>)>,

    // Feature lines
    pub feature_lines: HashMap<String, FeatureLine>,

    // When true, the next frame is allowed to auto-fit after rebuilding.
    reset_pending: bool,

    pub roi_view: RoiViewState,
    last_live_drag_eval: Option<(String, (f64, f64))>,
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

    let baseline = rsplot::Baseline::Scalar(if log { y_bottom.max(1e-6) } else { 0.0 });
    let clamped_fill_y = |y: &[f64]| -> Vec<f64> {
        let floor = y_bottom.max(1e-6);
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

fn collect_background_curves(
    state: &SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    settings: &Settings,
) -> Vec<CurveData> {
    let pen = settings.plotting.pen;
    let brush = settings.plotting.brush;
    if state.bkg_mode != BkgDisplayMode::Overlay || (!pen && !brush) {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (name, spectrum) in &spectrum_manager.spectrum_registry {
        if !spectrum.show_in_plot || spectrum.background.is_none() {
            continue;
        }
        if let Some(owned) = &state.owned_spectrum
            && owned != name
        {
            continue;
        }
        let Some(y) = scaled_background(spectrum, false, state.cps, state.bkg_scale) else {
            continue;
        };
        let Some(x) = spectrum.x_axis.as_slice() else {
            continue;
        };

        out.push(CurveData {
            x: x.to_vec(),
            y: y.to_vec(),
            stroke: pen.then_some(spectrum.color_background.to_egui()),
            fill: brush.then(|| with_alpha(spectrum.color_background.to_egui(), 64)),
            width: 2.0,
            legend: Some(format!("{name} (bkg)")),
        });
    }
    out
}

fn collect_markers(
    state: &SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    tokens: &luracs_ui_theme::Tokens,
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

    // Cursor emission lines — the matched nuclide's emissions, amber.
    // X-rays dashed; everything else solid (mirrors Python's `update_cursor_lines`).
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

// ---------------------------------------------------------------------------
// Primary / background
// ---------------------------------------------------------------------------

fn collect_primary_curves(
    state: &SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    settings: &Settings,
) -> Vec<CurveData> {
    let pen = settings.plotting.pen;
    let brush = settings.plotting.brush;
    if !pen && !brush {
        return Vec::new();
    }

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

        let y = match state.bkg_mode {
            BkgDisplayMode::Subtract => scaled_bkg_sub(spectrum, false, state.bkg_scale),
            _ => spectrum.get_foreground(false, state.cps),
        };
        let Some(y) = y else { continue };
        let Some(x) = spectrum.x_axis.as_slice() else {
            continue;
        };

        out.push(CurveData {
            x: x.to_vec(),
            y: y.to_vec(),
            stroke: pen.then_some(spectrum.color_foreground.to_egui()),
            fill: brush.then(|| with_alpha(spectrum.color_foreground.to_egui(), 96)),
            width: 2.0,
            legend: Some(name.clone()),
        });
    }

    out
}

fn collect_roi_curves(
    state: &SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: &luracs_core::RoiManager,
    theme_def: &ThemeDefinition,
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

        for group in roi_manager.evaluate_roi_group_curves(
            spectrum,
            state.owned_spectrum.as_deref(),
            state.cps,
        ) {
            out.push(RoiCurveGroup {
                gaussian: CurveData {
                    x: group.x.clone(),
                    y: group.total_y,
                    stroke: Some(theme_def.colors.text.to_egui()),
                    fill: None,
                    width: 2.0,
                    legend: None,
                },
                linear: group.continuum_y.map(|lin_y| CurveData {
                    x: group.x,
                    y: lin_y,
                    stroke: Some(theme_def.colors.text.to_egui()),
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
    cps: bool,
    log: bool,
    reset_pending: bool,
    y_bottom: f64,
    bg_curves: Vec<CurveData>,
    primary_curves: Vec<CurveData>,
    roi_curves: Vec<RoiCurveGroup>,
    markers: Vec<MarkerData>,
) {
    plot.set_graph_x_label("Energy [keV]");
    plot.set_graph_y_label(if cps { "CPS" } else { "Counts" }, YAxis::Left);
    plot.set_y_log(log);
    plot.set_graph_grid_mode(if log {
        rsplot::GraphGrid::MajorAndMinor
    } else {
        rsplot::GraphGrid::Major
    });
    // Log10 axes require a strictly positive floor (`rsplot` computes `log10` itself).
    // In linear mode, anchor histograms at 0 (background-subtracted spectra may dip below 0
    // if visible_y_range allows negative y_min).
    plot.set_y_min_pos(Some(if log { 1e-6 } else { 0.0 }));
    if !log {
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
    let galley = painter.layout(
        text,
        egui::FontId::monospace(11.5),
        ui.visuals().text_color(),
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
        refit_y_preserving_x(state, spectrum_manager);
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
    state: &SpectrumPlotState,
    commands: &mut Vec<luracs_core::AppCommand>,
) {
    for event in roi_events {
        match event {
            RoiEvent::SettingsUpdated(tag) => {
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

fn refit_y_preserving_x(state: &mut SpectrumPlotState, spectrum_manager: &SpectrumManager) {
    if let Some((lo, hi)) = visible_y_range(state, spectrum_manager)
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

// ===========================================================================
// Render
// ===========================================================================

pub fn render(
    ui: &mut egui::Ui,
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: &luracs_core::RoiManager,
    settings: &Settings,
    theme_def: &ThemeDefinition,
    commands: &mut Vec<luracs_core::AppCommand>,
) {
    state.sync_settings(settings);

    ui.add_enabled_ui(state.roi_view.edit_draft.is_none(), |ui| {
        render_toolbar(state, spectrum_manager, ui, commands);
    });

    let bg_curves = collect_background_curves(state, spectrum_manager, settings);
    let primary_curves = collect_primary_curves(state, spectrum_manager, settings);
    let legend_entries = if state.owned_spectrum.is_none() {
        collect_combined_legend_entries(&primary_curves, &bg_curves)
    } else {
        Vec::new()
    };
    let roi_curves = collect_roi_curves(state, spectrum_manager, roi_manager, theme_def);
    let tokens = luracs_ui_theme::tokens_from_ctx(ui.ctx());
    let markers = collect_markers(state, spectrum_manager, &tokens);

    let y_bottom = if state.log {
        if state.y_axis_locked {
            visible_y_range(state, spectrum_manager)
                .map_or_else(|| state.y_range.0.max(1e-6), |(lo, _)| lo)
        } else {
            state.y_range.0.max(1e-6)
        }
    } else {
        0.0
    };
    let Some(plot) = state.plot.as_mut() else {
        refresh_cursor_state(state, spectrum_manager, settings);
        return;
    };

    configure_and_rebuild_plot(
        plot,
        state.cps,
        state.log,
        state.reset_pending,
        y_bottom,
        bg_curves,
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
    handle_roi_events(roi_events, state, commands);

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

    sync_bounds_and_cursor(&response, state, spectrum_manager, settings);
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

// ===========================================================================
// Toolbar
// ===========================================================================

fn render_toolbar(
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    ui: &mut egui::Ui,
    commands: &mut Vec<luracs_core::AppCommand>,
) {
    let metrics = UiMetrics::from_ui(ui);
    let combo_w = metrics.clamp_em(14.0, 150.0, 220.0);
    let cursor_w = metrics.clamp_em(20.0, 160.0, 320.0);
    toolbar(ui, |ui| {
        if ui.button("Reset Zoom").clicked() {
            state.request_reset();
        }

        let lock_label = if state.y_axis_locked {
            "Unlock y-axis"
        } else {
            "Lock y-axis"
        };
        if ui.button(lock_label).clicked() {
            state.y_axis_locked = !state.y_axis_locked;
            if let Some(plot_widget) = &mut state.plot {
                apply_y_axis_lock(plot_widget, state.y_axis_locked);
            }
        }

        if ui.toggle_value(&mut state.log, "Log").changed() {
            refit_y_preserving_x(state, spectrum_manager);
        }

        let cps_enabled = state.bkg_mode == BkgDisplayMode::None;
        ui.add_enabled_ui(cps_enabled, |ui| {
            if ui.toggle_value(&mut state.cps, "CPS").changed() {
                state.user_cps_pref = state.cps;
                refit_y_preserving_x(state, spectrum_manager);
            }
        });

        if ui
            .toggle_value(&mut state.cursor_enabled, "Cursor")
            .changed()
            && !state.cursor_enabled
        {
            state.cursor_info.clear();
            state.cursor_nuclide = None;
            state.cursor_emission_lines.clear();
        }

        if ui.button("Add ROI").clicked() {
            let (lo, hi) = roi_bounds_from_view(state);
            let mut nr = NewRoi::new(lo, hi);
            nr.owner_spectrum = state.owned_spectrum.clone();
            commands.push(luracs_core::AppCommand::AddAndFitRoi(Box::new(nr)));
        }

        let em = (luracs_ui_theme::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
        let mut new_mode = state.bkg_mode;
        luracs_ui_kit::CraftSelect::new("spectrum_bkg_mode", state.bkg_mode.label())
            .width(combo_w)
            .show(ui, |ui| {
                for m in [
                    BkgDisplayMode::None,
                    BkgDisplayMode::Overlay,
                    BkgDisplayMode::Subtract,
                ] {
                    luracs_ui_kit::CraftSelect::option_value(ui, &mut new_mode, m, m.label());
                }
            });
        if new_mode != state.bkg_mode {
            set_bkg_mode(state, spectrum_manager, new_mode, commands);
        }
        if state.bkg_mode != BkgDisplayMode::None {
            ui.label("Bkg ×");
            luracs_ui_kit::NumberField::new(&mut state.bkg_scale)
                .id_salt("spectrum_bkg_scale")
                .range(0.0..=10.0)
                .speed(0.02)
                .fixed_decimals(2)
                .width(72.0 * em)
                .show(ui);
            if (state.bkg_scale - 1.0).abs() > 1e-6 && ui.small_button("1×").clicked() {
                state.bkg_scale = 1.0;
            }
        }

        let mut info = state.cursor_info.clone();
        ui.add(
            egui::TextEdit::singleline(&mut info)
                .desired_width(cursor_w)
                .interactive(false)
                .hint_text("Cursor"),
        );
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

fn scaled_background(
    spectrum: &luracs_domain::Spectrum,
    log: bool,
    cps: bool,
    scale: f64,
) -> Option<ndarray::Array1<f64>> {
    if (scale - 1.0).abs() < 1e-12 {
        return spectrum.get_background(log, cps);
    }
    let raw = spectrum.get_background(false, cps)?;
    let scaled = raw.mapv(|v| v * scale);
    if log {
        Some(scaled.mapv(|v| if v > 0.0 { v.log10() } else { f64::NAN }))
    } else {
        Some(scaled)
    }
}

fn scaled_bkg_sub(
    spectrum: &luracs_domain::Spectrum,
    log: bool,
    scale: f64,
) -> Option<ndarray::Array1<f64>> {
    if (scale - 1.0).abs() < 1e-12 {
        return spectrum.get_bkg_sub(log);
    }
    let fg = spectrum.get_foreground(false, true)?;
    let Some(bg) = spectrum.get_background(false, true) else {
        return Some(fg);
    };
    let sub = fg - bg.mapv(|v| v * scale);
    if log {
        Some(sub.mapv(|v| if v > 0.0 { v.log10() } else { f64::NAN }))
    } else {
        Some(sub)
    }
}

// ===========================================================================
// Mode transitions
// ===========================================================================

fn set_bkg_mode(
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    mode: BkgDisplayMode,
    commands: &mut Vec<luracs_core::AppCommand>,
) {
    match mode {
        BkgDisplayMode::None => {
            state.cps = state.user_cps_pref;
            commands.push(luracs_core::AppCommand::SetRoiBkgSub(false));
        }
        BkgDisplayMode::Overlay => {
            state.user_cps_pref = state.cps;
            state.cps = true;
            commands.push(luracs_core::AppCommand::SetRoiBkgSub(false));
        }
        BkgDisplayMode::Subtract => {
            state.user_cps_pref = state.cps;
            state.cps = true;
            commands.push(luracs_core::AppCommand::SetRoiBkgSub(true));
        }
    }
    state.bkg_mode = mode;
    refit_y_preserving_x(state, spectrum_manager);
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
        && let Some((lo, hi)) = visible_y_range(state, spectrum_manager)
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

// ===========================================================================
// Cursor text
// ===========================================================================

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
        .as_ref()
        .and_then(|name| spectrum_manager.get_spectrum(name))
        .and_then(|spectrum| {
            let ch = spectrum.get_channel_from_energy(x);
            let y = match state.bkg_mode {
                BkgDisplayMode::Subtract => spectrum.get_bkg_sub(state.log),
                _ => spectrum.get_foreground(state.log, state.cps),
            }?;
            let val = y.get(ch).copied().unwrap_or(0.0);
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

    // --- Rebuild the amber emission-lines list (Python: update_cursor_lines) ---
    state.cursor_emission_lines.clear();
    if !settings.temp.spectrum_view_emission_lines_to_cursor {
        return;
    }
    let Some(m) = &matched else {
        return;
    };

    // Python: annihilation → just the 511 keV line; otherwise every emission
    // of the matched nuclide.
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
) -> Option<(f64, f64)> {
    let (xmin, xmax) = state.x_range;
    if !matches!(xmax.partial_cmp(&xmin), Some(std::cmp::Ordering::Greater)) {
        return None;
    }

    let mut y_min = f64::INFINITY;
    let mut y_max = f64::NEG_INFINITY;
    let mut any = false;

    for (name, spectrum) in &spectrum_manager.spectrum_registry {
        if !spectrum.show_in_plot {
            continue;
        }
        if let Some(owned) = &state.owned_spectrum
            && owned != name
        {
            continue;
        }
        let y = match state.bkg_mode {
            BkgDisplayMode::Subtract => scaled_bkg_sub(spectrum, false, state.bkg_scale),
            _ => spectrum.get_foreground(false, state.cps),
        };
        let Some(y) = y else { continue };
        let Some(x) = spectrum.x_axis.as_slice() else {
            continue;
        };

        for (&xi, &yi) in x.iter().zip(y.iter()) {
            if xi >= xmin && xi <= xmax && yi.is_finite() && (!state.log || yi > 0.0) {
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

    padded_histogram_y_bounds(y_min, y_max, state.log)
}

// ===========================================================================
// Small helpers
// ===========================================================================

fn with_alpha(c: Color32, a: u8) -> Color32 {
    let [r, g, b, _] = c.to_srgba_unmultiplied();
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

impl BkgDisplayMode {
    const fn label(self) -> &'static str {
        match self {
            Self::None => "No Background",
            Self::Overlay => "Background Overlay",
            Self::Subtract => "Background Subtract",
        }
    }
}

impl SpectrumPlotState {
    pub fn for_spectrum(render_state: Option<&RenderState>, name: impl Into<String>) -> Self {
        let name = name.into();
        let id = plot_id_from(&name);
        let mut s = Self::with_id(render_state, id);
        s.owned_spectrum = Some(name);
        s
    }

    pub fn new(render_state: Option<&RenderState>) -> Self {
        Self::with_id(render_state, 0)
    }
    pub const fn request_reset(&mut self) {
        self.reset_pending = true;
    }
    pub fn retheme(&mut self, colors: &luracs_core::theme::ResolvedPlotColors) {
        if let Some(plot) = &mut self.plot {
            colors.apply_to(plot);
        }
    }
    const fn sync_settings(&mut self, settings: &Settings) {
        self.x_max = settings.plotting.energy_max;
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
            bkg_scale: 1.0,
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
    use luracs_core::theme;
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
        let theme = theme::dark();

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
            theme: ThemeDefinition,
        }

        let mut plot_state = SpectrumPlotState::new(None);
        plot_state.x_range = (0.0, 1280.0);
        plot_state.cursor_x = 661.7;

        let mut harness = Harness::builder()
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
                        &st.theme,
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
                    theme,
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
        let log_curves = collect_primary_curves(
            &harness.state().plot_state,
            &harness.state().sm,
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
        let lin_range = visible_y_range(&harness.state().plot_state, &harness.state().sm);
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

        // Background scaling preview helper
        let mut bkg_spec = luracs_domain::Spectrum::new(2, "BkgScale");
        bkg_spec.set_foreground(
            SpectrumData {
                y_axis: Array1::from_vec(vec![100.0, 200.0]),
                channels: 2,
                total_counts: 300,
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
        bkg_spec.set_background(
            SpectrumData {
                y_axis: Array1::from_vec(vec![20.0, 40.0]),
                channels: 2,
                total_counts: 60,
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
        // fg_cps = [10, 20], bg_cps = [2, 4]; with scale=2.0 -> [6, 12]
        let sub = scaled_bkg_sub(&bkg_spec, false, 2.0).unwrap();
        assert!((sub[0] - 6.0).abs() < 1e-12);
        assert!((sub[1] - 12.0).abs() < 1e-12);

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
        let (lo_lc, hi_lc) = visible_y_range(&ps_log_cps, &sm_log_cps).unwrap();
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

        let (lo, hi) = visible_y_range(&ps, &sm).unwrap();
        assert_eq!(lo, 0.0);
        assert!(
            (hi - 115.0).abs() < 1e-12,
            "expected +15% headroom (115.0), got {hi}"
        );
    }
}
