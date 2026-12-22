//! Interactive 1D gamma-spectrum plot built on retained `rsplot::Plot1D`.
//!
//! Renders foreground/background histograms, fitted ROI Gaussian + continuum
//! curves, selected-nuclide and cursor emission reference lines, feature lines,
//! interactive ROI bands, and an in-plot legend in combined mode.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _, Sizing};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::text::TextField;
use eframe::egui::{self, Color32, FontId, Rect, StrokeKind};
use eframe::egui_wgpu::RenderState;
use iridium::{EmissionKind, NuclideId};
use rsplot::core::items::CurveInterpolation;
use rsplot::{CurveSpec, LineStyle, Plot1D, YAxis};

use super::plot_bounds::{f64_to_f32, f64_to_i64_saturating};
use super::roi_view::{RoiAxisMap, RoiOverlayInput};
use super::spectrum_bkg_options::{
    BkgEvalInput, BkgOverlayOptions, CachedBkgEval, evaluate_spectrum_bkg,
};
use super::{
    LegendEntry, VLine, add_vline, apply_histogram_y_margins, draw_plot_legend,
    padded_histogram_y_bounds,
};
use crate::layout::{UiMetrics, toolbar};
use crate::theme_egui::{ResolvedPlotColorsExt as _, ToEguiColor as _, Tokens};
use crate::widgets::draw_rois;
use luracs_core::settings::Settings;
use luracs_core::{
    AppCommand, MatchOptions, NewRoi, RoiManager, SpectrumManager, background_uncertainty_band,
    currie_critical_limit,
};
use luracs_domain::{EmissionSummary, RoiEvent, RoiInteraction, RoiViewState, Spectrum};

/// Minimum emission intensity (%) drawn as a selected-nuclide vertical line.
/// Filters out sub-pixel (`< 0.5%` height) weak lines on heavy decay chains.
const MIN_MARKER_INTENSITY_PERCENT: f64 = 0.5;

/// Vertical reference line marking a computed spectral feature (e.g. Compton edge, escape peak).
#[derive(Debug, Clone, Copy)]
pub struct FeatureLine {
    /// Line stroke color.
    pub color: Color32,
    /// Energy coordinate in `keV`.
    pub value: f64,
}

/// Inputs for [`compute_poisson_uncertainty_band`].
#[derive(Debug, Clone, Copy)]
pub struct PoissonBandParams<'input> {
    /// Whether `y` is rate-normalized (`CPS`).
    pub cps: bool,
    /// Foreground live time in seconds.
    pub fg_live_time: f64,
    /// Half-width multiplier (`1.0`, `2.0`, `3.0`).
    pub k_sigma: f64,
    /// Whether logarithmic Y clamping is active.
    pub log_y: bool,
    /// Multiplicative ROI normalization factor (`1.0` when unnormalized).
    pub norm_scale: f64,
    /// Raw foreground counts per channel.
    pub raw_fg: &'input [f64],
    /// Optional subtracted background `(bg_counts, bg_live_time, alpha)`.
    pub sub_bg: Option<(&'input [f64], f64, f64)>,
    /// Displayed Y values per channel.
    pub y: &'input [f64],
}

/// Retained UI and viewport state for a single 1D gamma-spectrum plot instance.
pub struct SpectrumPlotState {
    bkg_cache: RefCell<HashMap<String, CachedBkgEval>>,
    /// Active background rendering mode.
    pub bkg_mode: BkgDisplayMode,
    /// Overlay envelopes, scaling, gain-drift alignment, and uncertainty band sigma.
    pub bkg_options: BkgOverlayOptions,
    /// Whether Y values are normalized to counts per second (`counts/s`).
    pub cps: bool,
    /// Matched nuclide's significant photon emissions `(energy_kev, is_xray, height_fraction)`.
    pub cursor_emission_lines: Vec<(f64, bool, Option<f32>)>,
    /// Formatted energy, channel, count, and nuclide readout shown in the toolbar.
    pub cursor_info: String,
    cursor_mode: CursorMode,
    /// Nuclide matched nearest to `cursor_x`, if any.
    pub cursor_nuclide: Option<NuclideId>,
    /// Current cursor X coordinate in `keV`.
    pub cursor_x: f64,
    /// Named vertical spectral feature markers drawn on the plot.
    pub feature_lines: HashMap<String, FeatureLine>,
    last_live_drag_eval: Option<(String, (f64, f64))>,
    /// Whether the Y-axis uses a base-10 logarithmic scale.
    pub log: bool,
    /// Pre-drag bounds of `norm_roi` held steady while the user drags or resizes that ROI,
    /// preventing the normalization denominator and Y-axis range from oscillating mid-drag.
    norm_drag_bound: Option<(f64, f64)>,
    /// Optional ROI tag used to normalize each spectrum by its peak height inside that ROI.
    pub norm_roi: Option<String>,
    /// `Some(name)` in tabbed mode (single spectrum); `None` in combined mode.
    pub owned_spectrum: Option<String>,
    /// Retained `rsplot` widget owning `wgpu` resources for this plot.
    plot: Option<Plot1D>,
    reset_pending: bool,
    /// Interactive ROI overlay selection, drag, and edit-modal state.
    pub roi_view: RoiViewState,
    uncertainty_band: UncertaintyBandMode,
    user_cps_pref: CpsPreference,
    /// Upper X-axis bound (`keV`) synchronized from `Settings::plotting.energy_max`.
    pub x_max: f64,
    /// Current visible X-axis range `(min_kev, max_kev)` read back from `rsplot`.
    pub x_range: (f64, f64),
    y_axis_lock: YAxisLock,
    /// Current visible Y-axis range `(min_y, max_y)` read back from `rsplot`.
    pub y_range: (f64, f64),
}

#[derive(Clone)]
struct BandData {
    fill: Color32,
    lower: Vec<f64>,
    upper: Vec<f64>,
    x_vals: Vec<f64>,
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
struct CurveData {
    /// Area under the curve. `None` = no fill (pen-only).
    fill: Option<Color32>,
    legend: Option<String>,
    /// Outline. `None` = don't draw a line (brush-only).
    stroke: Option<Color32>,
    width: f32,
    x_vals: Vec<f64>,
    y_vals: Vec<f64>,
}

struct MarkerData {
    color: Color32,
    line_height: Option<f32>, // None = full height; Some(h) = fraction of plot height
    line_style: LineStyle,
    width: f32,
    x_kev: f64,
}

struct PlotOverlayCtx<'ctx> {
    commands: &'ctx mut Vec<AppCommand>,
    legend_entries: &'ctx [LegendEntry],
    response: &'ctx rsplot::PlotResponse,
    roi_manager: &'ctx RoiManager,
    settings: &'ctx Settings,
    spectrum_manager: &'ctx SpectrumManager,
    state: &'ctx mut SpectrumPlotState,
}

struct PlotRebuildInput<'label> {
    allow_negative_y: bool,
    bg_curves: Vec<CurveData>,
    bg_dashed_curves: Vec<CurveData>,
    log: bool,
    markers: Vec<MarkerData>,
    primary_curves: Vec<CurveData>,
    reset_pending: bool,
    roi_curves: Vec<RoiCurveGroup>,
    uncertainty_bands: Vec<BandData>,
    y_bottom: f64,
    y_label: &'label str,
}

struct RoiCurveGroup {
    gaussian: CurveData,
    linear: Option<CurveData>,
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum CpsPreference {
    #[default]
    Counts,
    Cps,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum CursorMode {
    #[default]
    Disabled,
    Enabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum UncertaintyBandMode {
    #[default]
    Hidden,
    Visible,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum YAxisLock {
    #[default]
    Locked,
    Unlocked,
}

impl BkgDisplayMode {
    /// All supported background display modes in dropdown order.
    pub const ALL: [Self; 3] = [Self::None, Self::Overlay, Self::Subtract];

    const fn forces_cps(self) -> bool {
        matches!(self, Self::Overlay | Self::Subtract)
    }

    /// Returns `true` when this mode draws a measured background overlay alongside foreground.
    #[must_use]
    pub const fn is_overlay(self) -> bool {
        matches!(self, Self::Overlay)
    }

    /// Returns `true` when negative Y values should be preserved (disabling Log Y-axis).
    #[must_use]
    pub const fn is_signed(self, opts: &BkgOverlayOptions) -> bool {
        self.is_subtract() && opts.signed_subtract
    }

    /// Returns `true` when this mode subtracts measured background from foreground.
    #[must_use]
    pub const fn is_subtract(self) -> bool {
        matches!(self, Self::Subtract)
    }

    /// Human-readable display label for the toolbar dropdown.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "No Background",
            Self::Overlay => "Measured Overlay",
            Self::Subtract => "Measured Subtract",
        }
    }

    /// Returns `true` when this mode requires an attached measured background spectrum to render.
    #[must_use]
    pub const fn requires_measured_background(self) -> bool {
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

    /// Returns the Y-axis label appropriate for this mode.
    #[must_use]
    pub const fn y_axis_label(self, cps: bool) -> &'static str {
        if cps { "CPS" } else { "Counts" }
    }
}

impl CpsPreference {
    const fn as_bool(self) -> bool {
        matches!(self, Self::Cps)
    }

    const fn from_bool(cps: bool) -> Self {
        if cps { Self::Cps } else { Self::Counts }
    }
}

impl CursorMode {
    const fn is_enabled(self) -> bool {
        matches!(self, Self::Enabled)
    }

    const fn toggled(self) -> Self {
        match self {
            Self::Disabled => Self::Enabled,
            Self::Enabled => Self::Disabled,
        }
    }
}

impl fmt::Debug for SpectrumPlotState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SpectrumPlotState")
            .field("bkg_mode", &self.bkg_mode)
            .field("cps", &self.cps)
            .field("cursor_mode", &self.cursor_mode)
            .field("cursor_x", &self.cursor_x)
            .field("log", &self.log)
            .field("norm_roi", &self.norm_roi)
            .field("owned_spectrum", &self.owned_spectrum)
            .field("x_range", &self.x_range)
            .field("y_axis_lock", &self.y_axis_lock)
            .field("y_range", &self.y_range)
            .finish_non_exhaustive()
    }
}

impl SpectrumPlotState {
    /// Creates a tabbed-mode plot bound to a single spectrum `name` with a stable FNV-1a widget ID.
    #[must_use]
    pub fn for_spectrum<S: Into<String>>(render_state: Option<&RenderState>, name: S) -> Self {
        let name = name.into();
        let id = plot_id_from(&name);
        let mut state = Self::with_id(render_state, id);
        state.owned_spectrum = Some(name);
        state
    }

    /// Returns `true` when the interactive nuclide-matching cursor line is active.
    #[must_use]
    pub const fn is_cursor_enabled(&self) -> bool {
        self.cursor_mode.is_enabled()
    }

    /// Returns `true` when X-axis pan/zoom automatically refits Y to the visible data window.
    #[must_use]
    pub const fn is_y_axis_locked(&self) -> bool {
        self.y_axis_lock.is_locked()
    }

    /// Returns the most recently cached background evaluation for `name`, if available.
    #[must_use]
    pub fn last_bkg_eval(&self, name: &str) -> Option<CachedBkgEval> {
        self.bkg_cache.borrow().get(name).cloned()
    }

    /// Creates a combined-mode plot showing all visible spectra.
    #[must_use]
    pub fn new(render_state: Option<&RenderState>) -> Self {
        Self::with_id(render_state, 0_u64)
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

    /// Sets whether the interactive nuclide-matching cursor line is enabled.
    pub fn set_cursor_enabled(&mut self, enabled: bool) {
        self.cursor_mode = if enabled {
            CursorMode::Enabled
        } else {
            CursorMode::Disabled
        };
        if !enabled {
            self.cursor_info.clear();
            self.cursor_nuclide = None;
            self.cursor_emission_lines.clear();
        }
    }

    /// Sets whether the per-channel shaded Poisson uncertainty band is drawn.
    pub const fn set_show_uncertainty_band(&mut self, visible: bool) {
        self.uncertainty_band = UncertaintyBandMode::from_bool(visible);
    }

    /// Sets whether X-axis pan/zoom automatically refits Y to the visible data window.
    pub const fn set_y_axis_locked(&mut self, locked: bool) {
        self.y_axis_lock = if locked {
            YAxisLock::Locked
        } else {
            YAxisLock::Unlocked
        };
    }

    /// Returns `true` when the per-channel shaded Poisson uncertainty band is enabled.
    #[must_use]
    pub const fn shows_uncertainty_band(&self) -> bool {
        self.uncertainty_band.is_visible()
    }

    const fn sync_settings(&mut self, settings: &Settings) {
        self.x_max = settings.plotting.energy_max;
        self.uncertainty_band =
            UncertaintyBandMode::from_bool(settings.temp.spectrum_view_show_uncertainty_band);
    }

    /// Returns the active half-width multiplier (`1.0`, `2.0`, `3.0`) for the
    /// `View -> Spectrum -> Show Uncertainty Band` Poisson envelope.
    #[must_use]
    pub const fn uncertainty_sigma(&self) -> f64 {
        self.bkg_options.band_sigma
    }

    fn with_id(render_state: Option<&RenderState>, plot_id: u64) -> Self {
        let plot = render_state.map(|rs| {
            let mut plot = Plot1D::new(rs, plot_id);
            apply_histogram_y_margins(&mut plot);
            // Disable left-drag rectangle zoom; keep wheel zoom and ROI drag working.
            plot.set_interaction_mode(rsplot::PlotInteractionMode::Select);
            plot.set_x_min_pos(Some(0.0_f64));
            apply_y_axis_lock(&mut plot, true);
            plot
        });
        Self {
            bkg_cache: RefCell::new(HashMap::new()),
            bkg_mode: BkgDisplayMode::None,
            bkg_options: BkgOverlayOptions::default(),
            cps: false,
            cursor_emission_lines: Vec::new(),
            cursor_info: String::new(),
            cursor_mode: CursorMode::Disabled,
            cursor_nuclide: None,
            cursor_x: 250.0_f64,
            feature_lines: HashMap::new(),
            last_live_drag_eval: None,
            log: false,
            norm_drag_bound: None,
            norm_roi: None,
            owned_spectrum: None,
            plot,
            reset_pending: true,
            roi_view: RoiViewState::default(),
            uncertainty_band: UncertaintyBandMode::Hidden,
            user_cps_pref: CpsPreference::Counts,
            x_max: 3000.0_f64,
            x_range: (0.0_f64, 3000.0_f64),
            y_axis_lock: YAxisLock::Locked,
            y_range: (1e-3_f64, 1e4_f64),
        }
    }
}

impl UncertaintyBandMode {
    const fn from_bool(visible: bool) -> Self {
        if visible { Self::Visible } else { Self::Hidden }
    }

    const fn is_visible(self) -> bool {
        matches!(self, Self::Visible)
    }
}

impl YAxisLock {
    const fn is_locked(self) -> bool {
        matches!(self, Self::Locked)
    }

    const fn toggled(self) -> Self {
        match self {
            Self::Locked => Self::Unlocked,
            Self::Unlocked => Self::Locked,
        }
    }
}

fn add_band_curve(plot: &mut Plot1D, band: BandData, log: bool, y_bottom: f64) {
    if band.x_vals.is_empty()
        || band.x_vals.len() != band.upper.len()
        || band.x_vals.len() != band.lower.len()
    {
        return;
    }
    let floor = y_bottom.max(1e-9_f64);
    let (upper, lower): (Vec<f64>, Vec<f64>) = if log {
        (
            band.upper
                .iter()
                .map(|&val| {
                    if val.is_finite() && val > floor {
                        val
                    } else {
                        floor
                    }
                })
                .collect(),
            band.lower
                .iter()
                .map(|&val| {
                    if val.is_finite() && val > floor {
                        val
                    } else {
                        floor
                    }
                })
                .collect(),
        )
    } else {
        (band.upper, band.lower)
    };
    let handle = plot.add_curve(&band.x_vals, &upper, band.fill);
    let mut spec = CurveSpec::new(&band.x_vals, &upper, band.fill);
    spec.line_style = LineStyle::None;
    spec.line_width = 1.0_f32;
    spec.fill = true;
    spec.baseline = rsplot::Baseline::PerPoint(lower);
    spec.interpolation = CurveInterpolation::Linear;
    plot.update_curve_spec(handle, spec);
}

fn add_dashed_curve(plot: &mut Plot1D, curve: &CurveData) {
    let Some(stroke) = curve.stroke else { return };
    if curve.x_vals.is_empty() || curve.x_vals.len() != curve.y_vals.len() {
        return;
    }
    let handle = match &curve.legend {
        Some(name) => plot.add_curve_with_legend(&curve.x_vals, &curve.y_vals, stroke, name),
        None => plot.add_curve(&curve.x_vals, &curve.y_vals, stroke),
    };
    let mut spec = CurveSpec::new(&curve.x_vals, &curve.y_vals, stroke);
    spec.line_style = LineStyle::Dashed;
    spec.line_width = curve.width;
    plot.update_curve_spec(handle, spec);
}

fn add_solid_curve(
    plot: &mut Plot1D,
    curve: &CurveData,
    interpolation: CurveInterpolation,
    log: bool,
    y_bottom: f64,
) {
    if curve.x_vals.is_empty() || curve.x_vals.len() != curve.y_vals.len() {
        return;
    }

    // INVARIANT: In log10 mode, clamp both `baseline` and fill vertices to a
    // strictly positive floor (`>= 1e-9`) so `rsplot`'s fill shader never evaluates `log10(<= 0.0)`.
    let baseline = rsplot::Baseline::Scalar(if log { y_bottom.max(1e-9_f64) } else { 0.0_f64 });
    let clamped_fill_y = |y_vals: &[f64]| -> Vec<f64> {
        let floor = y_bottom.max(1e-9_f64);
        y_vals
            .iter()
            .map(|&val| {
                if val.is_finite() && val > floor {
                    val
                } else {
                    floor
                }
            })
            .collect()
    };

    match (curve.stroke, curve.fill) {
        (None, None) => {}
        (Some(stroke), None) => {
            match &curve.legend {
                Some(name) => plot.add_curve_with_legend_and_interpolation(
                    &curve.x_vals,
                    &curve.y_vals,
                    stroke,
                    name,
                    interpolation,
                ),
                None => plot.add_curve_with_interpolation(
                    &curve.x_vals,
                    &curve.y_vals,
                    stroke,
                    interpolation,
                ),
            };
        }
        (None, Some(fill)) => {
            let fill_y;
            let y_slice: &[f64] = if log {
                fill_y = clamped_fill_y(&curve.y_vals);
                &fill_y
            } else {
                &curve.y_vals
            };
            let handle = match &curve.legend {
                Some(name) => plot.add_curve_with_legend(&curve.x_vals, y_slice, fill, name),
                None => plot.add_curve(&curve.x_vals, y_slice, fill),
            };
            let mut spec = CurveSpec::new(&curve.x_vals, y_slice, fill);
            spec.line_style = LineStyle::None;
            spec.line_width = 1.0_f32;
            spec.fill = true;
            spec.baseline = baseline;
            spec.interpolation = interpolation;
            plot.update_curve_spec(handle, spec);
        }
        (Some(stroke), Some(fill)) => {
            let fill_y;
            let y_slice: &[f64] = if log {
                fill_y = clamped_fill_y(&curve.y_vals);
                &fill_y
            } else {
                &curve.y_vals
            };
            let fill_handle = plot.add_curve(&curve.x_vals, y_slice, fill);
            let mut fill_spec = CurveSpec::new(&curve.x_vals, y_slice, fill);
            fill_spec.line_style = LineStyle::None;
            fill_spec.line_width = 1.0_f32;
            fill_spec.fill = true;
            fill_spec.baseline = baseline;
            fill_spec.interpolation = interpolation;
            plot.update_curve_spec(fill_handle, fill_spec);

            match &curve.legend {
                Some(name) => plot.add_curve_with_legend_and_interpolation(
                    &curve.x_vals,
                    &curve.y_vals,
                    stroke,
                    name,
                    interpolation,
                ),
                None => plot.add_curve_with_interpolation(
                    &curve.x_vals,
                    &curve.y_vals,
                    stroke,
                    interpolation,
                ),
            };
        }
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

fn collect_background_curves(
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
    entries.sort_by(|lhs, rhs| lhs.label.cmp(&rhs.label));
    entries
}

fn collect_markers(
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

fn collect_primary_curves(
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

fn collect_roi_curves(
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

/// Computes `(lower, upper)` per-channel Poisson uncertainty band (`y ± k_sigma * σ`).
///
/// Supports optional error propagation for `Measured Subtract`, optional ROI normalization
/// scaling `norm_scale`, and positive clamping when `log_y` is active.
#[must_use]
pub fn compute_poisson_uncertainty_band(params: &PoissonBandParams<'_>) -> (Vec<f64>, Vec<f64>) {
    let fg_lt = params.fg_live_time.max(1e-6_f64);
    let fg_var_div = if params.cps { fg_lt * fg_lt } else { 1.0_f64 };
    let k_sigma = params.k_sigma.max(0.0_f64);
    let scale = if params.norm_scale.is_finite() && params.norm_scale > 0.0_f64 {
        params.norm_scale
    } else {
        1.0_f64
    };
    let min_pos = if params.log_y {
        params
            .y
            .iter()
            .copied()
            .filter(|val| val.is_finite() && *val > 0.0_f64)
            .fold(f64::INFINITY, f64::min)
    } else {
        0.0_f64
    };
    let log_floor = if min_pos.is_finite() {
        (min_pos * 0.5_f64).clamp(1e-12_f64, 1e-6_f64)
    } else {
        1e-6_f64
    };

    let mut lower = Vec::with_capacity(params.y.len());
    let mut upper = Vec::with_capacity(params.y.len());
    for (idx, &y_val) in params.y.iter().enumerate() {
        let fg_n = params
            .raw_fg
            .get(idx)
            .copied()
            .unwrap_or(0.0_f64)
            .max(0.0_f64);
        let mut var = fg_n / fg_var_div;
        if let Some((bg_counts, bg_lt, alpha)) = params.sub_bg {
            let bg_n = bg_counts.get(idx).copied().unwrap_or(0.0_f64).max(0.0_f64);
            let bg_lt_safe = bg_lt.max(1e-6_f64);
            let bg_div = if params.cps {
                bg_lt_safe * bg_lt_safe
            } else {
                1.0_f64
            };
            var = alpha.powi(2_i32).mul_add(bg_n / bg_div, var);
        }
        let half = k_sigma * var.sqrt() * scale;
        let lo_raw = y_val - half;
        let hi_raw = y_val + half;
        if params.log_y {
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

/// Computes the maximum finite positive channel height of `y` inside `[e_lo, e_hi]`.
#[must_use]
pub fn compute_roi_peak_height(x: &[f64], y: &[f64], e_region: (f64, f64)) -> Option<f64> {
    let (lo, hi) = if e_region.0 <= e_region.1 {
        e_region
    } else {
        (e_region.1, e_region.0)
    };
    let mut best = 0.0_f64;
    for (&x_val, &y_val) in x.iter().zip(y.iter()) {
        if x_val >= lo && x_val <= hi && y_val.is_finite() && y_val > best {
            best = y_val;
        }
    }
    (best > 0.0_f64).then_some(best)
}

fn configure_and_rebuild_plot(plot: &mut Plot1D, input: PlotRebuildInput<'_>) {
    plot.set_graph_x_label("Energy [keV]");
    plot.set_graph_y_label(input.y_label, YAxis::Left);
    plot.set_y_log(input.log);
    plot.set_graph_grid_mode(if input.log {
        rsplot::GraphGrid::MajorAndMinor
    } else {
        rsplot::GraphGrid::Major
    });
    // Log10 axes require a strictly positive floor (`rsplot` computes `log10` itself).
    // Signed subtract mode allows negative Y values.
    if input.log {
        plot.set_y_min_pos(Some(1e-9_f64));
    } else if input.allow_negative_y {
        plot.set_y_min_pos(None);
        plot.set_y_max_pos(Some(1e16_f64));
    } else {
        plot.set_y_min_pos(Some(0.0_f64));
        plot.set_y_max_pos(Some(1e16_f64));
    }
    plot.set_auto_reset_zoom(input.reset_pending);

    let spectrum_max_y = input
        .primary_curves
        .iter()
        .chain(input.bg_curves.iter())
        .flat_map(|curve| curve.y_vals.iter().copied())
        .filter(|val| val.is_finite())
        .reduce(f64::max)
        .filter(|&val| val > 0.0_f64);

    plot.clear();
    for curve in &input.bg_curves {
        add_solid_curve(
            plot,
            curve,
            CurveInterpolation::StepMid,
            input.log,
            input.y_bottom,
        );
    }
    for curve in &input.bg_dashed_curves {
        add_dashed_curve(plot, curve);
    }
    for band in input.uncertainty_bands {
        add_band_curve(plot, band, input.log, input.y_bottom);
    }
    for curve in &input.primary_curves {
        add_solid_curve(
            plot,
            curve,
            CurveInterpolation::StepMid,
            input.log,
            input.y_bottom,
        );
    }
    for group in &input.roi_curves {
        add_solid_curve(
            plot,
            &group.gaussian,
            CurveInterpolation::Linear,
            input.log,
            input.y_bottom,
        );
        if let Some(lin) = &group.linear {
            add_dashed_curve(plot, lin);
        }
    }
    for marker in input.markers {
        let mut line = VLine::new(marker.x_kev, marker.color, marker.line_style, marker.width);
        if let (Some(frac), Some(max_y)) = (marker.line_height, spectrum_max_y) {
            let y_top = (max_y * f64::from(frac)).max(input.y_bottom);
            line = line.with_y_span(input.y_bottom, y_top);
        }
        add_vline(plot, line);
    }
}

fn create_and_select_roi(
    state: &SpectrumPlotState,
    lo: f64,
    hi: f64,
    commands: &mut Vec<AppCommand>,
) {
    let mut new_roi = NewRoi::new(lo, hi);
    new_roi.owner_spectrum.clone_from(&state.owned_spectrum);
    commands.push(AppCommand::AddAndSelectRoi(Box::new(new_roi)));
}

fn draw_live_drag_readout(
    ui: &egui::Ui,
    plot_area: Rect,
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: &RoiManager,
    commands: &mut Vec<AppCommand>,
) {
    let dragged_tag = match &state.roi_view.interaction {
        RoiInteraction::DraggingEdge { tag, .. } | RoiInteraction::DraggingRegion { tag, .. } => {
            tag.clone()
        }
        RoiInteraction::Creating { .. } | RoiInteraction::Editing { .. } | RoiInteraction::Idle => {
            state.last_live_drag_eval = None;
            return;
        }
    };

    let current_bounds = roi_manager.get_roi(&dragged_tag).map(|roi| roi.roi_bound);
    if let Some(bounds) = current_bounds
        && state.last_live_drag_eval.as_ref() != Some(&(dragged_tag.clone(), bounds))
    {
        commands.push(AppCommand::FitRoi {
            tag: dragged_tag.clone(),
            update_all: true,
        });
        state.last_live_drag_eval = Some((dragged_tag.clone(), bounds));
    }

    let evaluated_roi = primary_spectrum_for_view(state, spectrum_manager)
        .and_then(|spec| spec.rois.get(&dragged_tag));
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
    let pad = egui::vec2(6.0_f32, 4.0_f32);
    let margin = egui::vec2(6.0_f32, 6.0_f32);
    let max_text_w = (pad.x + margin.x)
        .mul_add(-2.0_f32, plot_area.width())
        .max(40.0_f32);
    let tokens = crate::theme_egui::tokens_from_ctx(ui.ctx());
    let galley = painter.layout(
        text,
        FontId::monospace(tokens.typography.small),
        tokens.colors.text.primary,
        max_text_w,
    );
    let bg_size = egui::vec2(
        pad.x.mul_add(2.0_f32, galley.size().x),
        pad.y.mul_add(2.0_f32, galley.size().y),
    );
    let max_x = (plot_area.right() - bg_size.x - margin.x).max(plot_area.left() + margin.x);
    let max_y = (plot_area.bottom() - bg_size.y - margin.y).max(plot_area.top() + margin.y);
    let bg_min = egui::pos2(
        (plot_area.left() + margin.x).clamp(plot_area.left(), max_x),
        (plot_area.top() + margin.y).clamp(plot_area.top(), max_y),
    );
    let bg_rect = Rect::from_min_size(bg_min, bg_size).intersect(plot_area);
    let text_pos = egui::pos2(bg_rect.min.x + pad.x, bg_rect.min.y + pad.y);
    painter.rect_filled(
        bg_rect,
        4.0_f32,
        ui.visuals().window_fill.gamma_multiply(0.92_f32),
    );
    painter.rect_stroke(
        bg_rect,
        4.0_f32,
        ui.visuals().window_stroke(),
        StrokeKind::Inside,
    );
    painter.galley(text_pos, galley, ui.visuals().text_color());
}

fn effective_norm_bound(
    state: &SpectrumPlotState,
    roi_manager: &RoiManager,
    tag: &str,
) -> Option<(f64, f64)> {
    if state.norm_roi.as_deref() == Some(tag)
        && let Some(frozen) = state.norm_drag_bound
    {
        return Some(frozen);
    }
    roi_manager.get_roi(tag).map(|roi| roi.roi_bound)
}

/// Emits `CreateSpectrum` + `UpdateForeground` commands materializing the currently
/// configured background-subtracted spectrum as a new `bkgsub_<name>` spectrum.
pub fn emit_hard_background_subtraction(
    state: &SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    name: &str,
    commands: &mut Vec<AppCommand>,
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
        .map_or(1.0_f64, |fg| fg.live_time.max(1e-6_f64));
    let fg_rt = spectrum.foreground.as_ref().and_then(|fg| fg.real_time);
    let net_counts: Vec<f64> = if !eval.baseline.is_empty() {
        let Some(fg_arr) = spectrum.get_foreground(false, state.cps) else {
            return;
        };
        let Some(fg_slice) = fg_arr.as_slice() else {
            return;
        };
        let scale_back = if state.cps { fg_lt } else { 1.0_f64 };
        fg_slice
            .iter()
            .zip(eval.baseline.iter())
            .map(|(&fg_val, &bg_val)| ((fg_val - bg_val) * scale_back).max(0.0_f64))
            .collect()
    } else if !eval.primary.is_empty() {
        let scale_back = if state.cps { fg_lt } else { 1.0_f64 };
        eval.primary
            .iter()
            .map(|&val| (val * scale_back).max(0.0_f64))
            .collect()
    } else {
        return;
    };

    let mut net_name = format!("bkgsub_{name}");
    let mut suffix = 2_usize;
    while spectrum_manager.spectrum_registry.contains_key(&net_name) {
        net_name = format!("bkgsub_{name}_{suffix}");
        suffix = suffix.saturating_add(1_usize);
    }

    commands.push(AppCommand::CreateSpectrum {
        name: net_name.clone(),
        channels: net_counts.len(),
        connection: None,
        load_calibration: false,
    });
    commands.push(AppCommand::UpdateForeground {
        name: net_name,
        package: luracs_clients::WrappedSpectrumPackage {
            y_axis: net_counts.into(),
            live_time: fg_lt,
            real_time: fg_rt,
            calib_coeff: spectrum.calibration_coefficients.clone(),
            timestamp: 0.0_f64,
        },
    });
}

fn eval_spectrum_for_plot(
    state: &SpectrumPlotState,
    name: &str,
    spectrum: &Spectrum,
) -> Option<CachedBkgEval> {
    let x_vals = spectrum.x_axis.as_slice()?;
    let fg_display = spectrum.get_foreground(false, state.cps)?;
    let fg_display_slice = fg_display.as_slice()?;
    let bg_display_arr = spectrum.get_background(false, state.cps);
    let fg_lt = spectrum
        .foreground
        .as_ref()
        .map_or(1.0_f64, |fg| fg.live_time.max(1e-6_f64));
    let bg_lt = spectrum
        .background
        .as_ref()
        .map_or(1.0_f64, |bg| bg.live_time.max(1e-6_f64));
    let exposure_alpha = fg_lt / bg_lt;
    evaluate_spectrum_bkg(
        &state.bkg_cache,
        name,
        &BkgEvalInput {
            bg_display: bg_display_arr.as_ref().and_then(|arr| arr.as_slice()),
            cps: state.cps,
            exposure_alpha,
            fg_display: fg_display_slice,
            mode: state.bkg_mode,
            opts: &state.bkg_options,
            x: x_vals,
        },
    )
}

fn format_cursor_channel_str(
    state: &SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    energy_x: f64,
) -> String {
    state
        .owned_spectrum
        .clone()
        .and_then(|name| {
            let spectrum = spectrum_manager.get_spectrum(&name)?;
            let channel = spectrum.get_channel_from_energy(energy_x);
            let val = if state.bkg_mode.transforms_primary() {
                let eval = eval_spectrum_for_plot(state, &name, spectrum)?;
                let raw = eval.primary.get(channel).copied().unwrap_or(0.0_f64);
                if state.log && !state.bkg_mode.is_signed(&state.bkg_options) {
                    raw.max(1e-6_f64).log10()
                } else {
                    raw
                }
            } else {
                let y_vals = spectrum.get_foreground(state.log, state.cps)?;
                y_vals.get(channel).copied().unwrap_or(0.0_f64)
            };
            Some(if state.cps {
                format!("Chn: {channel}, #: {val:.4} CPS ")
            } else {
                format!("Chn: {channel}, #: {} ", f64_to_i64_saturating(val))
            })
        })
        .unwrap_or_default()
}

fn handle_double_click_peak_snap(
    response: &egui::Response,
    transform: &rsplot::Transform,
    state: &SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    commands: &mut Vec<AppCommand>,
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
    roi_manager: &RoiManager,
    hover_data_x: Option<f64>,
    modal_open: bool,
    commands: &mut Vec<AppCommand>,
) {
    if !ui.is_enabled()
        || modal_open
        || state.roi_view.edit_draft.is_some()
        || ui.ctx().egui_wants_keyboard_input()
    {
        return;
    }

    let (delete_pressed, esc_pressed, r_pressed, l_pressed, c_pressed, v_pressed) =
        ui.input(|inp| {
            let no_mods = !inp.modifiers.ctrl && !inp.modifiers.alt && !inp.modifiers.mac_cmd;
            let cmd = inp.modifiers.ctrl || inp.modifiers.mac_cmd;
            let copy_event = inp.events.iter().any(|ev| matches!(ev, egui::Event::Copy));
            let paste_event = inp
                .events
                .iter()
                .any(|ev| matches!(ev, egui::Event::Paste(_)));
            (
                inp.key_pressed(egui::Key::Delete) || inp.key_pressed(egui::Key::Backspace),
                inp.key_pressed(egui::Key::Escape),
                no_mods && inp.key_pressed(egui::Key::R),
                no_mods && inp.key_pressed(egui::Key::L),
                copy_event || (cmd && inp.key_pressed(egui::Key::C)),
                paste_event || (cmd && inp.key_pressed(egui::Key::V)),
            )
        });

    if delete_pressed && let Some(tag) = roi_manager.selected_roi().map(str::to_owned) {
        commands.push(AppCommand::RemoveRoi { tag });
    }
    if esc_pressed {
        if state.roi_view.interaction.is_active() {
            state.roi_view.interaction = RoiInteraction::default();
        } else {
            commands.push(AppCommand::SelectRoi(None));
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
        ui.input(|inp| {
            for event in &inp.events {
                if let egui::Event::Paste(paste) = event
                    && let Some(width) = paste
                        .strip_prefix("roi:")
                        .and_then(|value| value.parse::<f64>().ok())
                {
                    commands.push(AppCommand::PasteRoiAt {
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
    roi_manager: &RoiManager,
    commands: &mut Vec<AppCommand>,
) {
    for event in roi_events {
        match event {
            RoiEvent::SettingsUpdated(tag) => {
                if state.norm_roi.as_deref() == Some(tag.as_str()) {
                    state.norm_drag_bound = None;
                    refit_y_preserving_x(state, spectrum_manager, Some(roi_manager));
                }
                commands.push(AppCommand::FitRoi {
                    tag,
                    update_all: true,
                });
            }
            RoiEvent::CreateRequested { lo, hi } => {
                create_and_select_roi(state, lo, hi, commands);
            }
            RoiEvent::DeleteRequested(tag) => {
                commands.push(AppCommand::RemoveRoi { tag });
            }
            RoiEvent::Selected(_) | RoiEvent::Deselected => {}
        }
    }
}

/// Builds the `(Option<roi_tag>, label)` options for the ROI peak-height normalization selector,
/// respecting `owned_spectrum` filtering in Tabbed mode.
#[must_use]
pub fn norm_roi_options(
    owned_spectrum: Option<&str>,
    roi_manager: &RoiManager,
) -> Vec<(Option<String>, String)> {
    let mut roi_entries: Vec<(String, String)> = roi_manager
        .registry()
        .iter()
        .filter(|(_, roi)| {
            owned_spectrum.is_none_or(|owned| {
                roi.owner_spectrum
                    .as_deref()
                    .is_none_or(|roi_owner| roi_owner == owned)
            })
        })
        .map(|(tag, roi)| (tag.clone(), format!("Norm to {}", roi.alias)))
        .collect();
    roi_entries.sort_by(|lhs, rhs| lhs.1.cmp(&rhs.1).then_with(|| lhs.0.cmp(&rhs.0)));
    let mut norm_options = Vec::with_capacity(roi_entries.len().saturating_add(1_usize));
    norm_options.push((None, "No Norm".to_owned()));
    for (tag, label) in roi_entries {
        norm_options.push((Some(tag), label));
    }
    norm_options
}

fn plot_id_from(name: &str) -> u64 {
    // FNV-1a, stable across runs so egui's widget state (zoom, hover) is
    // preserved when a tab is closed and reopened.
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for &byte in name.as_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3_u64);
    }
    hash
}

fn populate_cursor_emission_lines(
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    matched: &luracs_domain::Emission,
) {
    // Annihilation renders only the 511 keV line; nuclide matches render all significant emissions.
    let emissions: Vec<EmissionSummary> = if matched.is_annihilation() {
        matched
            .energy_kev
            .as_ref()
            .map(|energy| EmissionSummary {
                energy_kev: iridium::Uncertain::new(energy.value.mean(), energy.value.std_dev()),
                intensity_pct: matched.intensity_percent.as_ref().map_or(
                    iridium::Uncertain::exact(100.0_f64),
                    |intensity| {
                        iridium::Uncertain::new(intensity.value.mean(), intensity.value.std_dev())
                    },
                ),
                kind: matched.r#type,
            })
            .into_iter()
            .collect()
    } else if let Some(id) = matched.parent_nuclide {
        spectrum_manager
            .nuclide_library
            .get_nuclide(id)
            .map_or_else(Vec::new, |nuclide| nuclide.emissions())
    } else {
        Vec::new()
    };

    for em in emissions {
        if !em.is_photon() {
            continue;
        }
        let intensity = em.intensity_pct.value;
        if !intensity.is_finite() || intensity < 9.5_f64 {
            continue;
        }
        let energy = em.energy_kev.value;
        if !energy.is_finite() {
            continue;
        }
        let is_xray = matches!(em.kind, Some(EmissionKind::XRay));
        let line_height = Some((f64_to_f32(intensity) / 100.0_f32).clamp(0.0_f32, 1.0_f32));
        state
            .cursor_emission_lines
            .push((energy, is_xray, line_height));
    }
}

fn primary_spectrum_for_view<'mgr>(
    state: &SpectrumPlotState,
    spectrum_manager: &'mgr SpectrumManager,
) -> Option<&'mgr Spectrum> {
    if let Some(owned) = &state.owned_spectrum {
        return spectrum_manager.get_spectrum(owned);
    }
    let mut names: Vec<&String> = spectrum_manager.spectrum_registry.keys().collect();
    names.sort();
    names
        .into_iter()
        .filter_map(|name| spectrum_manager.spectrum_registry.get(name))
        .find(|spec| spec.show_in_plot && spec.foreground.is_some())
}

fn refit_y_preserving_x(
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: Option<&RoiManager>,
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
    if state.is_cursor_enabled() {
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
    roi_manager: &RoiManager,
    settings: &Settings,
    commands: &mut Vec<AppCommand>,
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
    let y_bottom = resolve_y_bottom(state, spectrum_manager, roi_manager, effective_log);
    let y_label_owned = resolve_normalized_y_label(state, spectrum_manager, roi_manager);
    let y_label = y_label_owned
        .as_deref()
        .unwrap_or_else(|| state.bkg_mode.y_axis_label(state.cps));
    let Some(plot) = state.plot.as_mut() else {
        refresh_cursor_state(state, spectrum_manager, settings);
        return;
    };

    configure_and_rebuild_plot(
        plot,
        PlotRebuildInput {
            allow_negative_y: is_signed,
            bg_curves,
            bg_dashed_curves,
            log: effective_log,
            markers,
            primary_curves,
            reset_pending: state.reset_pending,
            roi_curves,
            uncertainty_bands,
            y_bottom,
            y_label,
        },
    );

    let response = plot.show(ui);
    render_plot_overlays(
        ui,
        &mut PlotOverlayCtx {
            commands,
            legend_entries: &legend_entries,
            response: &response,
            roi_manager,
            settings,
            spectrum_manager,
            state,
        },
    );
}

fn render_plot_overlays(ui: &mut egui::Ui, ctx: &mut PlotOverlayCtx<'_>) {
    let transform = &ctx.response.transform;
    let roi_modal_was_open = ctx.state.roi_view.edit_draft.is_some();
    let x_to_px = |x_kev: f64| transform.data_to_pixel(x_kev, 0.0_f64).x;
    let px_to_x = |px_x: f32| {
        transform
            .pixel_to_data(egui::pos2(px_x, transform.area.center().y))
            .0
    };
    let roi_input = RoiOverlayInput {
        editable: true,
        nuclide_library: &ctx.spectrum_manager.nuclide_library,
        owned_spectrum: ctx.state.owned_spectrum.as_deref(),
        roi_manager: ctx.roi_manager,
    };
    let roi_axis = RoiAxisMap {
        px_to_x: &px_to_x,
        x_to_px: &x_to_px,
    };
    let roi_events = draw_rois(
        ui,
        &ctx.response.response,
        transform.area,
        &roi_input,
        &mut ctx.state.roi_view,
        &roi_axis,
        ctx.commands,
    );
    sync_norm_drag_bound(ctx.state, ctx.roi_manager);
    handle_roi_events(
        roi_events,
        ctx.state,
        ctx.spectrum_manager,
        ctx.roi_manager,
        ctx.commands,
    );

    let hover_data_x = ctx
        .response
        .response
        .hover_pos()
        .filter(|pos| transform.area.contains(*pos))
        .map(|pos| transform.pixel_to_data(pos).0)
        .filter(|x_kev| x_kev.is_finite());

    handle_plot_shortcuts(
        ui,
        ctx.state,
        ctx.spectrum_manager,
        ctx.roi_manager,
        hover_data_x,
        roi_modal_was_open,
        ctx.commands,
    );
    handle_double_click_peak_snap(
        &ctx.response.response,
        transform,
        ctx.state,
        ctx.spectrum_manager,
        ctx.commands,
    );
    draw_live_drag_readout(
        ui,
        transform.area,
        ctx.state,
        ctx.spectrum_manager,
        ctx.roi_manager,
        ctx.commands,
    );
    if !ctx.legend_entries.is_empty() {
        draw_plot_legend(ui, transform.area, ctx.legend_entries);
    }

    sync_bounds_and_cursor(
        ctx.response,
        ctx.state,
        ctx.spectrum_manager,
        Some(ctx.roi_manager),
        ctx.settings,
    );
}

fn render_toolbar(
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: &RoiManager,
    ui: &mut egui::Ui,
    commands: &mut Vec<AppCommand>,
) {
    let metrics = UiMetrics::from_ui(ui);
    let combo_w = metrics.clamp_em(12.5_f32, 136.0_f32, 190.0_f32);
    let cursor_w = metrics.clamp_em(18.0_f32, 140.0_f32, 280.0_f32);
    toolbar(ui, |ui| {
        render_toolbar_buttons(state, spectrum_manager, roi_manager, ui, commands);

        let mut new_mode = state.bkg_mode;
        crate::widgets::CraftSelect::pairs(
            "spectrum_bkg_mode",
            &mut new_mode,
            BkgDisplayMode::ALL
                .into_iter()
                .map(|mode| (mode, mode.label())),
        )
        .a11y_label("Background mode")
        .width(combo_w)
        .show(ui);
        if new_mode != state.bkg_mode {
            set_bkg_mode(
                state,
                spectrum_manager,
                Some(roi_manager),
                new_mode,
                commands,
            );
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

fn render_toolbar_buttons(
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: &RoiManager,
    ui: &mut egui::Ui,
    commands: &mut Vec<AppCommand>,
) {
    if Button::new("Reset Zoom")
        .variant(Variant::SECONDARY)
        .show(ui)
        .clicked()
    {
        state.request_reset();
    }

    let lock_label = if state.is_y_axis_locked() {
        "Unlock y-axis"
    } else {
        "Lock y-axis"
    };
    if Button::new(lock_label)
        .variant(Variant::SECONDARY)
        .show(ui)
        .clicked()
    {
        state.y_axis_lock = state.y_axis_lock.toggled();
        let locked = state.is_y_axis_locked();
        if let Some(plot_widget) = &mut state.plot {
            apply_y_axis_lock(plot_widget, locked);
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
        state.user_cps_pref = CpsPreference::from_bool(state.cps);
        refit_y_preserving_x(state, spectrum_manager, Some(roi_manager));
    }

    if Button::new("Cursor")
        .variant(if state.is_cursor_enabled() {
            Variant::look(Emphasis::Soft, Tone::Accent)
        } else {
            Variant::GHOST
        })
        .show(ui)
        .clicked()
    {
        let next_mode = state.cursor_mode.toggled();
        state.set_cursor_enabled(next_mode.is_enabled());
    }

    if Button::new("Add ROI")
        .variant(Variant::SECONDARY)
        .show(ui)
        .clicked()
    {
        let (lo, hi) = roi_bounds_from_view(state);
        let mut new_roi = NewRoi::new(lo, hi);
        new_roi.owner_spectrum.clone_from(&state.owned_spectrum);
        commands.push(AppCommand::AddAndFitRoi(Box::new(new_roi)));
    }
}

fn resolve_normalized_y_label(
    state: &SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: &RoiManager,
) -> Option<String> {
    let tag = state.norm_roi.as_deref()?;
    let bound = effective_norm_bound(state, roi_manager, tag)?;
    let any_normalized = sorted_visible_spectra(state, spectrum_manager)
        .into_iter()
        .any(|(name, spec)| {
            spec.x_axis.as_slice().is_some_and(|x_vals| {
                spectrum_primary_unscaled(state, name, spec)
                    .and_then(|y_vals| compute_roi_peak_height(x_vals, &y_vals, bound))
                    .is_some()
            })
        });
    if !any_normalized {
        return None;
    }
    roi_manager
        .get_roi(tag)
        .map(|roi| format!("Normalized ({})", roi.alias))
}

fn resolve_y_bottom(
    state: &SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: &RoiManager,
    effective_log: bool,
) -> f64 {
    if !effective_log {
        return 0.0_f64;
    }
    if state.is_y_axis_locked() {
        visible_y_range(state, spectrum_manager, Some(roi_manager))
            .map_or_else(|| state.y_range.0.max(1e-9_f64), |(lo, _)| lo)
    } else {
        state.y_range.0.max(1e-9_f64)
    }
}

fn roi_bounds_from_view(state: &SpectrumPlotState) -> (f64, f64) {
    let (x_min, x_max) = state
        .plot
        .as_ref()
        .map(|plot_widget| {
            let (x0, x1, _, _) = plot_widget.plot().limits;
            (x0, x1)
        })
        .filter(|&(x0, x1)| x1 > x0)
        .unwrap_or(state.x_range);
    let diff = (x_max - x_min).max(1e-6_f64);
    (
        f64::mul_add(diff, 0.15_f64, x_min),
        f64::mul_add(diff, 0.45_f64, x_min),
    )
}

/// Updates `state.bkg_mode`, keeping `CPS` normalization, ROI subtraction state, and Y bounds synced.
pub fn set_bkg_mode(
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: Option<&RoiManager>,
    mode: BkgDisplayMode,
    commands: &mut Vec<AppCommand>,
) {
    // INVARIANT: Measured-background overlay/subtraction modes require rate-normalized
    // `CPS` traces; preserve `user_cps_pref` when entering such modes and restore it
    // when returning to non-CPS modes.
    let was_forced = state.bkg_mode.forces_cps();
    if mode.forces_cps() {
        if !was_forced {
            state.user_cps_pref = CpsPreference::from_bool(state.cps);
        }
        state.cps = true;
        commands.push(AppCommand::SetRoiBkgSub(mode == BkgDisplayMode::Subtract));
    } else {
        if was_forced {
            state.cps = state.user_cps_pref.as_bool();
        }
        commands.push(AppCommand::SetRoiBkgSub(false));
    }
    state.bkg_mode = mode;
    refit_y_preserving_x(state, spectrum_manager, roi_manager);
}

/// Updates `state.norm_roi` and refits Y bounds while preserving X zoom.
pub fn set_norm_roi(
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: &RoiManager,
    norm_roi: Option<String>,
) {
    state.norm_roi = norm_roi;
    refit_y_preserving_x(state, spectrum_manager, Some(roi_manager));
}

/// Find the local peak near `click_x` and return `(lo, hi)` bounds around it.
fn snap_peak_bounds(spectrum: &Spectrum, click_x: f64) -> Option<(f64, f64)> {
    let fg = spectrum.foreground.as_ref()?;
    let x_vals = spectrum.x_axis.as_slice()?;
    let y_vals = fg.y_axis.as_slice()?;
    if x_vals.len() < 3_usize || x_vals.len() != y_vals.len() {
        return None;
    }

    // Closest channel to click_x
    let mut center_idx = 0_usize;
    let mut best_dist = f64::INFINITY;
    for (idx, &x_val) in x_vals.iter().enumerate() {
        let dist = (x_val - click_x).abs();
        if dist < best_dist {
            best_dist = dist;
            center_idx = idx;
        }
    }

    // Search local maximum within ±15 channels
    let search_lo = center_idx.saturating_sub(15_usize);
    let search_hi = center_idx
        .saturating_add(15_usize)
        .min(y_vals.len().saturating_sub(1_usize));
    let mut peak_idx = center_idx;
    let mut peak_y = y_vals.get(peak_idx).copied().unwrap_or(0.0_f64);
    for (idx, &y_val) in y_vals
        .iter()
        .enumerate()
        .take(search_hi.saturating_add(1_usize))
        .skip(search_lo)
    {
        if y_val > peak_y {
            peak_idx = idx;
            peak_y = y_val;
        }
    }

    let half_max = peak_y * 0.5_f64;
    let mut left_idx = peak_idx;
    while left_idx > 0_usize {
        let cur = y_vals.get(left_idx).copied().unwrap_or(0.0_f64);
        let prev = y_vals
            .get(left_idx.saturating_sub(1_usize))
            .copied()
            .unwrap_or(f64::INFINITY);
        if cur > half_max && prev <= cur {
            left_idx = left_idx.saturating_sub(1_usize);
        } else {
            break;
        }
    }
    let mut right_idx = peak_idx;
    while right_idx.saturating_add(1_usize) < y_vals.len() {
        let cur = y_vals.get(right_idx).copied().unwrap_or(0.0_f64);
        let next = y_vals
            .get(right_idx.saturating_add(1_usize))
            .copied()
            .unwrap_or(f64::INFINITY);
        if cur > half_max && next <= cur {
            right_idx = right_idx.saturating_add(1_usize);
        } else {
            break;
        }
    }

    let x_first = x_vals.first().copied()?;
    let x_last = x_vals.last().copied()?;
    let x_left = x_vals.get(left_idx).copied()?;
    let x_right = x_vals.get(right_idx).copied()?;
    let x_peak = x_vals.get(peak_idx).copied()?;
    let fwhm = (x_right - x_left).max((x_last - x_first) * 0.01_f64);
    let lo = 1.5_f64.mul_add(-fwhm, x_peak).max(x_first);
    let hi = 1.5_f64.mul_add(fwhm, x_peak).min(x_last);
    (hi > lo).then_some((lo, hi))
}

fn sorted_visible_spectra<'mgr>(
    state: &SpectrumPlotState,
    spectrum_manager: &'mgr SpectrumManager,
) -> Vec<(&'mgr str, &'mgr Spectrum)> {
    let mut entries: Vec<(&str, &Spectrum)> = spectrum_manager
        .spectrum_registry
        .iter()
        .filter(|(name, spec)| {
            spec.show_in_plot
                && state
                    .owned_spectrum
                    .as_deref()
                    .is_none_or(|owned| owned == name.as_str())
        })
        .map(|(name, spec)| (name.as_str(), spec))
        .collect();
    entries.sort_by_key(|(name, _)| *name);
    entries
}

fn spectrum_norm_scale(
    state: &SpectrumPlotState,
    roi_manager: Option<&RoiManager>,
    x_vals: &[f64],
    y_vals: &[f64],
) -> f64 {
    let Some(tag) = state.norm_roi.as_deref() else {
        return 1.0_f64;
    };
    let Some(bound) = roi_manager.and_then(|mgr| effective_norm_bound(state, mgr, tag)) else {
        return 1.0_f64;
    };
    compute_roi_peak_height(x_vals, y_vals, bound).map_or(1.0_f64, |peak_h| 1.0_f64 / peak_h)
}

fn spectrum_primary_unscaled(
    state: &SpectrumPlotState,
    name: &str,
    spectrum: &Spectrum,
) -> Option<Vec<f64>> {
    if state.bkg_mode.transforms_primary() {
        eval_spectrum_for_plot(state, name, spectrum).map(|eval| eval.primary)
    } else {
        spectrum
            .get_foreground(false, state.cps)
            .map(|y_arr| y_arr.to_vec())
    }
}

fn sync_bounds_and_cursor(
    response: &rsplot::PlotResponse,
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: Option<&RoiManager>,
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
    if state.is_y_axis_locked()
        && let Some((lo, hi)) = visible_y_range(state, spectrum_manager, roi_manager)
        && let Some(plot_widget) = &mut state.plot
    {
        let plot = plot_widget.plot_mut();
        let (x0, x1, y0, y1) = plot.limits;
        if (y0 - lo).abs() > 1e-9_f64 || (y1 - hi).abs() > 1e-9_f64 {
            plot.limits = (x0, x1, lo, hi);
            response.response.ctx.request_repaint();
        }
    }

    if state.is_cursor_enabled()
        && let Some(pointer) = response.response.hover_pos()
        && response.transform.area.contains(pointer)
    {
        let (x_kev, _y) = response.transform.pixel_to_data(pointer);
        if x_kev.is_finite() {
            state.cursor_x = x_kev.clamp(xmin, xmax);
        }
    }
    refresh_cursor_state(state, spectrum_manager, settings);
}

/// Captures or clears the frozen pre-drag ROI bounds when the user drags or resizes `state.norm_roi`.
fn sync_norm_drag_bound(state: &mut SpectrumPlotState, roi_manager: &RoiManager) {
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
                state.norm_drag_bound = roi_manager.get_roi(tag).map(|roi| roi.roi_bound);
            }
        }
        RoiInteraction::Creating { .. }
        | RoiInteraction::DraggingEdge { .. }
        | RoiInteraction::DraggingRegion { .. }
        | RoiInteraction::Editing { .. }
        | RoiInteraction::Idle => {
            state.norm_drag_bound = None;
        }
    }
}

/// Clears `state.norm_roi` if the referenced ROI tag no longer exists in `roi_manager`.
pub fn sync_norm_roi(state: &mut SpectrumPlotState, roi_manager: &RoiManager) {
    if let Some(tag) = state.norm_roi.as_deref()
        && !roi_manager.registry().contains_key(tag)
    {
        state.norm_roi = None;
        state.norm_drag_bound = None;
    }
}

fn update_cursor(
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    settings: &Settings,
) {
    let energy_x = state.cursor_x;
    let matched = spectrum_manager.nuclide_library.match_energy_with(
        energy_x,
        MatchOptions {
            match_only_shown: false,
            window: 33.0_f64,
            weight_by_intensity: false,
            filter_by_intensity_percent: 10.0_f64,
            photons_only: true,
        },
    );

    let channel_str = format_cursor_channel_str(state, spectrum_manager, energy_x);

    if let Some(emission) = &matched {
        let parent = emission
            .parent_nuclide
            .map_or_else(String::new, NuclideId::to_name);
        let e_str = emission
            .energy_kev
            .as_ref()
            .map_or_else(String::new, |qty| format!("{:.1} keV", qty.value.mean()));
        let is_th = emission.parent_nuclide.is_some_and(|id| {
            spectrum_manager
                .nuclide_library
                .decay_chain_ids("Th-232 -- Chain")
                .is_some_and(|chain| chain.contains(&id))
        });
        let is_u = emission.parent_nuclide.is_some_and(|id| {
            spectrum_manager
                .nuclide_library
                .decay_chain_ids("U-238 -- Chain")
                .is_some_and(|chain| chain.contains(&id))
        });
        let suffix = if is_th {
            " (Th-232-Chain)"
        } else if is_u {
            " (U-238-Chain)"
        } else {
            ""
        };
        state.cursor_info =
            format!("E: {energy_x:<4.0} keV, {channel_str}[{parent} {e_str}{suffix}]");
        state.cursor_nuclide = emission.parent_nuclide;
    } else {
        state.cursor_info = format!("E: {energy_x:<4.0} keV, {channel_str}");
        state.cursor_nuclide = None;
    }

    state.cursor_emission_lines.clear();
    if !settings.temp.spectrum_view_emission_lines_to_cursor {
        return;
    }
    if let Some(emission) = &matched {
        populate_cursor_emission_lines(state, spectrum_manager, emission);
    }
}

fn visible_y_range(
    state: &SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: Option<&RoiManager>,
) -> Option<(f64, f64)> {
    let (xmin, xmax) = state.x_range;
    if !matches!(xmax.partial_cmp(&xmin), Some(std::cmp::Ordering::Greater)) {
        return None;
    }

    let mut y_min = f64::INFINITY;
    let mut y_max = f64::NEG_INFINITY;
    let mut any = false;

    let eff_log = state.log && !state.bkg_mode.is_signed(&state.bkg_options);
    for (name, spectrum) in sorted_visible_spectra(state, spectrum_manager) {
        let Some(x_vals) = spectrum.x_axis.as_slice() else {
            continue;
        };
        let Some(y_unscaled) = spectrum_primary_unscaled(state, name, spectrum) else {
            continue;
        };
        let norm_scale = spectrum_norm_scale(state, roi_manager, x_vals, &y_unscaled);

        for (&x_val, &yi_raw) in x_vals.iter().zip(y_unscaled.iter()) {
            let y_val = yi_raw * norm_scale;
            if x_val >= xmin && x_val <= xmax && y_val.is_finite() && (!eff_log || y_val > 0.0_f64)
            {
                any = true;
                if y_val < y_min {
                    y_min = y_val;
                }
                if y_val > y_max {
                    y_max = y_val;
                }
            }
        }
    }

    if !any {
        return None;
    }

    padded_histogram_y_bounds(y_min, y_max, eff_log)
}

fn with_alpha(color: Color32, alpha: u8) -> Color32 {
    let [red, green, blue, _] = color.to_srgba_unmultiplied();
    Color32::from_rgba_unmultiplied(red, green, blue, alpha)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT as _, Queryable as _};
    use ndarray::Array1;

    use super::super::plot_bounds::{f64_to_u64_saturating, usize_to_f64};
    use super::*;
    use luracs_core::ForegroundInput;
    use luracs_core::settings::{PathOverrides, Paths};
    use luracs_core::theme::ColorScheme;
    use luracs_domain::SpectrumData;

    struct PlotHarnessState {
        plot: SpectrumPlotState,
        rm: RoiManager,
        settings: Settings,
        sm: SpectrumManager,
    }

    struct ToolbarStabilityState {
        plot: SpectrumPlotState,
        sm: SpectrumManager,
        toolbar_height: f32,
    }

    fn assert_norm_roi_helpers() {
        let mut ps = SpectrumPlotState::new(None);
        ps.norm_roi = Some("deleted_tag".into());
        let mut rm = RoiManager::new();
        sync_norm_roi(&mut ps, &rm);
        assert_eq!(ps.norm_roi, None);

        let mut r_a = NewRoi::new(10.0_f64, 20.0_f64);
        r_a.alias = Some("ROI_A".into());
        r_a.owner_spectrum = Some("SpecA".into());
        drop(rm.add_roi(r_a));
        let mut r_b = NewRoi::new(30.0_f64, 40.0_f64);
        r_b.alias = Some("ROI_B".into());
        r_b.owner_spectrum = Some("SpecB".into());
        drop(rm.add_roi(r_b));
        let opts_a = norm_roi_options(Some("SpecA"), &rm);
        assert_eq!(opts_a.len(), 2_usize);
        assert_eq!(
            opts_a.get(1_usize).map(|entry| entry.1.as_str()),
            Some("Norm to ROI_A")
        );
    }

    fn assert_plot_mode_and_snap_helpers(harness: &Harness<'_, PlotHarnessState>, dir: &Path) {
        let lin_range = visible_y_range(&harness.state().plot, &harness.state().sm, None);
        assert!(lin_range.is_some());
        assert_ne!(plot_id_from("A"), plot_id_from("B"));
        assert_eq!(with_alpha(Color32::RED, 42_u8).a(), 42_u8);

        let mut wide = SpectrumPlotState::new(None);
        wide.x_range = (0.0_f64, 8192.0_f64);
        let (w_lo, w_hi) = roi_bounds_from_view(&wide);
        let expected_width = 0.30_f64 * 8192.0_f64;
        assert!(((w_hi - w_lo) - expected_width).abs() < 1e-9_f64);

        let mut snap_spec = Spectrum::new(201_usize, "Snap");
        let y_vals: Vec<f64> = (0_i32..201_i32)
            .map(|idx| {
                let dx = f64::from(idx) - 100.0_f64;
                1000.0_f64 * (-0.5_f64 * (dx / 3.0_f64).powi(2_i32)).exp()
            })
            .collect();
        snap_spec.set_foreground(
            SpectrumData {
                y_axis: Array1::from_vec(y_vals),
                channels: 201_usize,
                total_counts: 7500_u64,
                live_time: 10.0_f64,
                real_time: Some(10.0_f64),
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
            None,
        );
        let (s_lo, s_hi) = snap_peak_bounds(&snap_spec, 103.0_f64).unwrap();
        assert!(s_lo < 100.0_f64 && s_hi > 100.0_f64);

        let mut sm_log_cps = SpectrumManager::new(
            ColorScheme::default(),
            dir.to_path_buf(),
            Path::new("/nonexistent"),
        )
        .unwrap();
        let mut low_cps = Spectrum::new(2_usize, "LowCps");
        low_cps.set_foreground(
            SpectrumData {
                y_axis: Array1::from_vec(vec![10.0_f64, 20.0_f64]),
                channels: 2_usize,
                total_counts: 30_u64,
                live_time: 100.0_f64,
                real_time: Some(100.0_f64),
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
        ps_log_cps.x_range = (0.0_f64, 2.0_f64);
        let (lo_lc, hi_lc) = visible_y_range(&ps_log_cps, &sm_log_cps, None).unwrap();
        assert!(lo_lc > 0.0_f64 && lo_lc < 0.2_f64 && hi_lc > 0.2_f64);
    }

    fn build_measured_test_spectrum(channels: usize) -> Spectrum {
        let bg_counts: Vec<f64> = (0_usize..channels)
            .map(|idx| 80.0_f64.mul_add((-usize_to_f64(idx) / 180.0_f64).exp(), 12.0_f64))
            .collect();
        let counts: Vec<f64> = (0_usize..channels)
            .map(|idx| {
                let x_val = usize_to_f64(idx);
                let peak =
                    900.0_f64 * (-0.5_f64 * ((x_val - 110.0_f64) / 3.0_f64).powi(2_i32)).exp();
                bg_counts.get(idx).copied().unwrap_or(0.0_f64) + peak
            })
            .collect();
        let total: f64 = counts.iter().sum();
        let bg_total: f64 = bg_counts.iter().sum();
        let mut spec = Spectrum::new(channels, "Solo");
        spec.set_foreground(
            SpectrumData {
                y_axis: Array1::from_vec(counts),
                channels,
                total_counts: f64_to_u64_saturating(total.round()),
                live_time: 20.0_f64,
                real_time: Some(20.0_f64),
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
                y_axis: Array1::from_vec(bg_counts),
                channels,
                total_counts: f64_to_u64_saturating(bg_total.round()),
                live_time: 20.0_f64,
                real_time: Some(20.0_f64),
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
            None,
        );
        spec
    }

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
    fn bkg_mode_is_slimmed_and_roi_norm_and_poisson_band_math_are_exact() {
        assert_eq!(
            BkgDisplayMode::ALL,
            [
                BkgDisplayMode::None,
                BkgDisplayMode::Overlay,
                BkgDisplayMode::Subtract,
            ]
        );

        let x_vals = [0.0_f64, 10.0_f64, 20.0_f64, 30.0_f64, 40.0_f64];
        let y_vals = [10.0_f64, 100.0_f64, 400.0_f64, 25.0_f64, 0.0_f64];
        assert_eq!(
            compute_roi_peak_height(&x_vals, &y_vals, (10.0_f64, 30.0_f64)),
            Some(400.0_f64)
        );
        assert_eq!(
            compute_roi_peak_height(&x_vals, &y_vals, (35.0_f64, 45.0_f64)),
            None
        );
        assert_eq!(
            compute_roi_peak_height(&x_vals, &y_vals, (100.0_f64, 200.0_f64)),
            None
        );

        // Counts mode: y ± 1σ = y ± sqrt(N)
        let (lo, hi) = compute_poisson_uncertainty_band(&PoissonBandParams {
            cps: false,
            fg_live_time: 10.0_f64,
            k_sigma: 1.0_f64,
            log_y: false,
            norm_scale: 1.0_f64,
            raw_fg: &y_vals,
            sub_bg: None,
            y: &y_vals,
        });
        assert!((lo.get(1_usize).copied().unwrap() - 90.0_f64).abs() < 1e-9_f64);
        assert!((hi.get(1_usize).copied().unwrap() - 110.0_f64).abs() < 1e-9_f64);
        assert!((lo.get(2_usize).copied().unwrap() - 380.0_f64).abs() < 1e-9_f64);
        assert!((hi.get(2_usize).copied().unwrap() - 420.0_f64).abs() < 1e-9_f64);

        // CPS mode: y = N/10, σ = sqrt(N)/10
        let y_cps: Vec<f64> = y_vals.iter().map(|val| val / 10.0_f64).collect();
        let (lo_c, hi_c) = compute_poisson_uncertainty_band(&PoissonBandParams {
            cps: true,
            fg_live_time: 10.0_f64,
            k_sigma: 2.0_f64,
            log_y: false,
            norm_scale: 1.0_f64,
            raw_fg: &y_vals,
            sub_bg: None,
            y: &y_cps,
        });
        assert!((lo_c.get(1_usize).copied().unwrap() - (10.0_f64 - 2.0_f64)).abs() < 1e-9_f64);
        assert!((hi_c.get(1_usize).copied().unwrap() - (10.0_f64 + 2.0_f64)).abs() < 1e-9_f64);

        // Measured Subtract + ROI normalization (peak_h = 40.0):
        // fg_counts = 400 (t=10 -> 40 cps), bg_counts = 900 (t=30 -> 30 cps), alpha = 0.5
        // sigma_sub = sqrt(400/100 + 0.25 * 900/900) = sqrt(4 + 0.25) = sqrt(4.25)
        let bg_counts = [0.0_f64, 100.0_f64, 900.0_f64, 0.0_f64, 0.0_f64];
        let norm_scale = 1.0_f64 / 40.0_f64;
        let y_sub_norm: Vec<f64> = y_cps
            .iter()
            .zip(bg_counts.iter())
            .map(|(&fg_val, &bg_val)| {
                0.5_f64.mul_add(-(bg_val / 30.0_f64), fg_val).max(0.0_f64) * norm_scale
            })
            .collect();
        let (lo_s, hi_s) = compute_poisson_uncertainty_band(&PoissonBandParams {
            cps: true,
            fg_live_time: 10.0_f64,
            k_sigma: 1.0_f64,
            log_y: false,
            norm_scale,
            raw_fg: &y_vals,
            sub_bg: Some((&bg_counts, 30.0_f64, 0.5_f64)),
            y: &y_sub_norm,
        });
        let expected_sigma = 4.25_f64.sqrt() * norm_scale;
        let sub_val_2 = y_sub_norm.get(2_usize).copied().unwrap();
        assert!(
            (hi_s.get(2_usize).copied().unwrap() - (sub_val_2 + expected_sigma)).abs() < 1e-9_f64
        );
        assert!(
            (lo_s.get(2_usize).copied().unwrap() - (sub_val_2 - expected_sigma)).abs() < 1e-9_f64
        );

        // Log Y mode clamps lower bound strictly positive
        let (lo_log, _) = compute_poisson_uncertainty_band(&PoissonBandParams {
            cps: false,
            fg_live_time: 1.0_f64,
            k_sigma: 3.0_f64,
            log_y: true,
            norm_scale: 1.0_f64,
            raw_fg: &[1.0_f64, 0.0_f64],
            sub_bg: None,
            y: &[1.0_f64, 0.0_f64],
        });
        assert!(lo_log.first().copied().unwrap_or(0.0_f64) > 0.0_f64);
        assert!(lo_log.get(1_usize).copied().unwrap_or(0.0_f64) > 0.0_f64);

        assert_norm_roi_helpers();
    }

    #[test]
    fn dragging_norm_roi_freezes_norm_scale_until_release() {
        let mut rm = RoiManager::new();
        let tag = rm.add_roi(NewRoi::new(100.0_f64, 120.0_f64));
        let x_vals: Vec<f64> = (0_i32..300_i32).map(f64::from).collect();
        let mut y_vals = vec![1.0_f64; 300_usize];
        if let Some(cell) = y_vals.get_mut(110_usize) {
            *cell = 500.0_f64;
        }
        if let Some(cell) = y_vals.get_mut(210_usize) {
            *cell = 50.0_f64;
        }

        let mut ps = SpectrumPlotState::new(None);
        let sm = SpectrumManager::new(
            ColorScheme::default(),
            Path::new("/nonexistent").to_path_buf(),
            Path::new("/nonexistent"),
        )
        .unwrap();
        set_norm_roi(&mut ps, &sm, &rm, Some(tag.clone()));
        assert_eq!(ps.norm_roi.as_deref(), Some(tag.as_str()));

        // Before drag: normalized to peak height 500 -> scale = 1/500
        let scale_before = spectrum_norm_scale(&ps, Some(&rm), &x_vals, &y_vals);
        assert!((scale_before - 1.0_f64 / 500.0_f64).abs() < 1e-12_f64);

        // Start dragging the normed ROI to a low-count region (200..220)
        ps.roi_view.interaction = RoiInteraction::DraggingRegion {
            tag: tag.clone(),
            grab_x: 110.0_f64,
            initial_bound: (100.0_f64, 120.0_f64),
        };
        rm.set_roi_bound_raw(&tag, (200.0_f64, 220.0_f64));
        sync_norm_drag_bound(&mut ps, &rm);

        // Mid-drag: scale stays frozen at pre-drag 1/500 instead of jumping 10x to 1/50
        let scale_mid = spectrum_norm_scale(&ps, Some(&rm), &x_vals, &y_vals);
        assert!((scale_mid - 1.0_f64 / 500.0_f64).abs() < 1e-12_f64);

        // Release drag: interaction returns to Idle -> scale updates to new peak height 50
        ps.roi_view.interaction = RoiInteraction::Idle;
        sync_norm_drag_bound(&mut ps, &rm);
        let scale_after = spectrum_norm_scale(&ps, Some(&rm), &x_vals, &y_vals);
        assert!((scale_after - 1.0_f64 / 50.0_f64).abs() < 1e-12_f64);
    }

    fn setup_cal_spec_manager(dir: &Path) -> SpectrumManager {
        let mut sm = SpectrumManager::new(
            ColorScheme::default(),
            dir.to_path_buf(),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        sm.create_spectrum("CalSpec", 128_usize, None, false)
            .unwrap();
        let y_arr: Array1<f64> = (0_i32..128_i32)
            .map(|idx| {
                let delta = f64::from(idx) - 66.0_f64;
                500.0_f64.mul_add((-0.5_f64 * delta * delta / 4.0_f64).exp(), 10.0_f64)
            })
            .collect();
        sm.set_foreground_spectrum(
            "CalSpec",
            ForegroundInput::Raw(SpectrumData {
                y_axis: y_arr,
                channels: 128_usize,
                total_counts: 5000_u64,
                live_time: 10.0_f64,
                real_time: Some(10.0_f64),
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
            .apply_calibration(vec![10.0_f64, 0.0_f64]);
        sm
    }

    #[test]
    fn kittest_spectrum_plot_toolbar_and_helpers() {
        let dir = std::env::temp_dir().join("luracs_spectrum_plot_test");
        drop(std::fs::create_dir_all(&dir));
        let mut settings = make_test_settings(&dir);
        settings.plotting.brush = true;
        settings.temp.spectrum_view_emission_lines_to_cursor = true;

        let sm = setup_cal_spec_manager(&dir);

        let mut plot = SpectrumPlotState::new(None);
        plot.x_range = (0.0_f64, 1280.0_f64);
        plot.cursor_x = 661.7_f64;

        let mut harness = Harness::builder()
            .with_context_setup(crate::install_craft_runtime)
            .with_size(egui::vec2(960.0_f32, 480.0_f32))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut PlotHarnessState| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    let mut cmds = Vec::new();
                    render(ui, &mut st.plot, &st.sm, &st.rm, &st.settings, &mut cmds);
                    for cmd in cmds {
                        if let AppCommand::AddAndFitRoi(roi) = cmd {
                            let tag = st.rm.add_roi(*roi);
                            st.rm
                                .on_roi_change(&mut st.sm.spectrum_registry, &tag, true, true);
                        }
                    }
                },
                PlotHarnessState {
                    plot,
                    rm: RoiManager::new(),
                    settings,
                    sm,
                },
            );
        harness.run();

        // Toggle y-axis lock, Log, CPS, Cursor, Add ROI
        harness.get_by_label("Unlock y-axis").click();
        harness.run();
        assert!(!harness.state().plot.is_y_axis_locked());

        harness.get_by_label("Lock y-axis").click();
        harness.run();
        assert!(harness.state().plot.is_y_axis_locked());

        harness.get_by_label("Log").click();
        harness.run();
        assert!(harness.state().plot.log);
        let (log_curves, _) = collect_primary_curves(
            &harness.state().plot,
            &harness.state().sm,
            &harness.state().rm,
            &harness.state().settings,
        );
        assert!(log_curves.iter().all(|curve| curve.fill.is_some()));

        harness.get_by_label("CPS").click();
        harness.run();
        assert!(harness.state().plot.cps);

        harness.get_by_label("Cursor").click();
        harness.run();
        assert!(harness.state().plot.is_cursor_enabled());

        harness.get_by_label("Add ROI").click();
        harness.run();
        assert_eq!(harness.state().rm.registry().len(), 1_usize);

        harness.get_by_label("Reset Zoom").click();
        harness.run();

        assert_plot_mode_and_snap_helpers(&harness, &dir);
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
        let mut rm = RoiManager::new();

        let n_ch = 256_usize;
        let spec = build_measured_test_spectrum(n_ch);
        sm.spectrum_registry.insert("Solo".into(), spec);

        let mut roi = NewRoi::new(100.0_f64, 120.0_f64);
        roi.alias = Some("ROI_1".into());
        let roi_tag = rm.add_roi(roi);

        let tokens = crate::theme_egui::tokens_from_ctx(&egui::Context::default());
        let mut ps = SpectrumPlotState::new(None);
        ps.x_range = (0.0_f64, usize_to_f64(n_ch));
        ps.cps = true;

        // Measured Overlay + envelopes
        ps.bkg_mode = BkgDisplayMode::Overlay;
        ps.bkg_options.uncertainty_sigma = Some(1.0_f64);
        ps.bkg_options.show_currie_lc = true;
        ps.bkg_options.highlight_net_excess = true;
        let (bgs, dashed) = collect_background_curves(&ps, &sm, &rm, &settings, &tokens);
        let (prims_overlay, bands_overlay) = collect_primary_curves(&ps, &sm, &rm, &settings);
        assert_eq!(bgs.len(), 2_usize, "baseline + FG>BG highlight");
        assert_eq!(dashed.len(), 3_usize, "±1σ upper/lower + Currie L_C");
        assert_eq!(prims_overlay.len(), 1_usize);
        assert!(bands_overlay.is_empty());

        // Measured Subtract + ROI normalization + Poisson uncertainty band
        ps.bkg_options = BkgOverlayOptions::default();
        ps.bkg_mode = BkgDisplayMode::Subtract;
        ps.norm_roi = Some(roi_tag);
        ps.set_show_uncertainty_band(true);
        let (prims_sub, bands_sub) = collect_primary_curves(&ps, &sm, &rm, &settings);
        assert_eq!(prims_sub.len(), 1_usize);
        assert_eq!(bands_sub.len(), 1_usize);
        let norm_peak = prims_sub
            .first()
            .and_then(|curve| curve.y_vals.get(110_usize))
            .copied()
            .unwrap();
        assert!(
            (norm_peak - 1.0_f64).abs() < 1e-6_f64,
            "ROI peak should normalize to 1.0, got {norm_peak}"
        );
        let band = bands_sub.first().unwrap();
        assert!(band.upper.get(110_usize).copied().unwrap() > 1.0_f64);
        assert!(band.lower.get(110_usize).copied().unwrap() < 1.0_f64);
        assert!(visible_y_range(&ps, &sm, Some(&rm)).is_some());

        // Hard background subtraction emits CreateSpectrum + UpdateForeground for bkgsub_Solo
        let mut cmds = Vec::new();
        emit_hard_background_subtraction(&ps, &sm, "Solo", &mut cmds);
        assert_eq!(cmds.len(), 2_usize);
        assert!(matches!(
            cmds.first(),
            Some(AppCommand::CreateSpectrum { name, .. }) if name == "bkgsub_Solo"
        ));

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn measured_subtract_with_zero_bg_live_time_skips_spectrum_instead_of_exploding_band() {
        let dir = std::env::temp_dir().join(format!("luracs_zero_bg_lt_{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = make_test_settings(&dir);
        let mut sm = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            Path::new("/nonexistent"),
        )
        .unwrap();
        let rm = RoiManager::new();

        let n_ch = 64_usize;
        let mut spec = Spectrum::new(n_ch, "ZeroBgLt");
        spec.set_foreground(
            SpectrumData {
                y_axis: Array1::from_elem(n_ch, 100.0_f64),
                channels: n_ch,
                total_counts: 6400_u64,
                live_time: 10.0_f64,
                real_time: Some(10.0_f64),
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
                y_axis: Array1::from_elem(n_ch, 50.0_f64),
                channels: n_ch,
                total_counts: 3200_u64,
                live_time: 0.0_f64,
                real_time: Some(0.0_f64),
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
        ps.set_show_uncertainty_band(true);
        let (prims, bands) = collect_primary_curves(&ps, &sm, &rm, &settings);
        assert!(
            prims.is_empty() && bands.is_empty(),
            "zero live-time background must be skipped under Measured Subtract rather than falling back or exploding band"
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn spectrum_plot_toolbar_disabled_cps_ignores_clicks_and_keeps_stable_height() {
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

        let mut plot = SpectrumPlotState::new(None);
        plot.bkg_mode = BkgDisplayMode::Overlay;
        plot.cps = true;

        let mut harness = Harness::builder()
            .with_context_setup(crate::install_craft_runtime)
            .with_size(egui::vec2(1024.0_f32, 240.0_f32))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut ToolbarStabilityState| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let start_y = ui.cursor().top();
                        let mut cmds = Vec::new();
                        let rm = RoiManager::new();
                        render_toolbar(&mut st.plot, &st.sm, &rm, ui, &mut cmds);
                        st.toolbar_height = ui.cursor().top() - start_y;
                    });
                },
                ToolbarStabilityState {
                    plot,
                    sm,
                    toolbar_height: 0.0_f32,
                },
            );

        harness.run();
        let h_before = harness.state().toolbar_height;
        assert!(h_before > 0.0_f32, "toolbar must have positive height");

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
            harness.state().plot.cps,
            "disabled CPS button must ignore clicks"
        );

        // Toggling Log and Cursor between Ghost and Soft Accent must not shift toolbar height.
        harness.get_by_label("Log").click();
        harness.get_by_label("Cursor").click();
        harness.run();
        let h_after = harness.state().toolbar_height;
        assert!(
            (h_before - h_after).abs() < 1.0_f32,
            "toolbar height must stay stable across toggle states: before={h_before}, after={h_after}"
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn visible_y_range_linear_anchors_at_zero_without_negative_padding() {
        let mut sm = SpectrumManager::new(
            ColorScheme::default(),
            Path::new("/nonexistent").to_path_buf(),
            Path::new("/nonexistent"),
        )
        .unwrap();
        let mut spec = Spectrum::new(3_usize, "Hist");
        spec.set_foreground(
            SpectrumData {
                y_axis: Array1::from_vec(vec![0.0_f64, 50.0_f64, 100.0_f64]),
                channels: 3_usize,
                total_counts: 150_u64,
                live_time: 10.0_f64,
                real_time: Some(10.0_f64),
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
        ps.x_range = (0.0_f64, 3.0_f64);

        let (lo, hi) = visible_y_range(&ps, &sm, None).unwrap();
        assert!((lo - 0.0_f64).abs() < f64::EPSILON);
        assert!(
            (hi - 115.0_f64).abs() < 1e-12_f64,
            "expected +15% headroom (115.0), got {hi}"
        );
    }
}
