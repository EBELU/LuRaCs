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
//! **Fill-under-line**: linear-mode only. `update_curve_spec` (required
//!   to set `spec.fill`) breaks the log transform in rsplot 0.6.1 — every
//!   curve disappears, not just the filled one. Fill is gated on
//!   `!state.log` in the two collectors; the spectrum toolbar shows a
//!   muted "fill disabled in log" hint when both Log and Brush are on,
//!   and the settings dialog shows a footnote. Revisit if rsplot fixes
//!   the spec path or exposes a fill-at-construction API.
//! ## Bugs fixed vs Python
//!
//! * **CPS desync**: returning from Overlay/Subtract to None used to leave
//!   `cps = true` forever. We remember `user_cps_pref` and restore it.
//! * **Cursor crash**: `parent_nuclide + "..."` raised on `None`. We branch
//!   on `Option`.
//! * **Dead guard** removed: `live_time is not None`.
//!

use std::collections::HashMap;

use eframe::egui::{self, Color32};
use eframe::egui_wgpu::RenderState;
use ndarray::Array1;
use nucleide_nuclei::NuclideId;
use rsplot::core::items::CurveInterpolation;
use rsplot::{CurveSpec, LineStyle, Marker, Plot1D, YAxis};

use crate::containers::{BkgType, Roi, RoiEvent, draw_rois};
use crate::containers::{EmissionType, RoiViewState};
use crate::core::NewRoi;
use crate::core::SpectrumManager;
use crate::gui::peak_id_hud::{PeakIdCache, draw_peak_id_hud};
use crate::settings::Settings;
use crate::theme_manager::ThemeDefinition;
use crate::utils::{multi_gaussian, polyval};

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

impl BkgDisplayMode {
    const fn label(self) -> &'static str {
        match self {
            Self::None => "No Background",
            Self::Overlay => "Background Overlay",
            Self::Subtract => "Background Subtract",
        }
    }
}

// ===========================================================================
// Feature lines
// ===========================================================================

#[derive(Debug, Clone)]
pub struct FeatureLine {
    pub value: f64,
    pub color: Color32,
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
    pub peak_id_enabled: bool,
    pub peak_id_cache: PeakIdCache,
    last_live_drag_eval: Option<(String, (f64, f64))>,
    pub events: crate::core::WidgetEventQueue,
}

impl SpectrumPlotState {
    pub fn new(render_state: &RenderState) -> Self {
        Self::with_id(render_state, 0)
    }

    pub fn for_spectrum(render_state: &RenderState, name: impl Into<String>) -> Self {
        let name = name.into();
        let id = plot_id_from(&name);
        let mut s = Self::with_id(render_state, id);
        s.owned_spectrum = Some(name);
        s
    }

    fn with_id(render_state: &RenderState, plot_id: u64) -> Self {
        let mut plot = Plot1D::new(render_state, plot_id);
        // Disable left-drag rectangle zoom; keep wheel zoom and ROI drag working.
        plot.set_interaction_mode(rsplot::PlotInteractionMode::Select);
        plot.set_x_min_pos(Some(0.0));
        Self::with_plot(Some(plot))
    }

    #[must_use]
    pub(crate) fn new_headless() -> Self {
        Self::with_plot(None)
    }

    fn with_plot(plot: Option<Plot1D>) -> Self {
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
            peak_id_enabled: false,
            peak_id_cache: PeakIdCache::default(),
            last_live_drag_eval: None,
            events: crate::core::WidgetEventQueue::new(),
        }
    }

    const fn sync_settings(&mut self, settings: &Settings) {
        self.x_max = settings.plotting.energy_max;
    }

    pub const fn request_reset(&mut self) {
        self.reset_pending = true;
    }

    pub fn retheme(&mut self, colors: &crate::theme_manager::ResolvedPlotColors) {
        if let Some(plot) = &mut self.plot {
            colors.apply_to(plot);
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

// ===========================================================================
// Render
// ===========================================================================

pub fn render(
    state: &mut SpectrumPlotState,
    spectrum_manager: &mut SpectrumManager,
    settings: &Settings,
    theme_def: &ThemeDefinition,
    ui: &mut egui::Ui,
) {
    state.sync_settings(settings);

    render_toolbar(state, spectrum_manager, settings, ui);

    let bg_curves = collect_background_curves(state, spectrum_manager, settings);
    let primary_curves = collect_primary_curves(state, spectrum_manager, settings);
    let roi_curves = collect_roi_curves(state, spectrum_manager, theme_def);
    let markers = collect_markers(state, spectrum_manager);

    let Some(plot) = state.plot.as_mut() else {
        if state.cursor_enabled {
            update_cursor(state, spectrum_manager, settings);
        } else {
            state.cursor_info.clear();
            state.cursor_nuclide = None;
            state.cursor_emission_lines.clear();
        }
        return;
    };

    // --- Axis labels ---
    plot.set_graph_x_label("Energy [keV]");
    plot.set_graph_y_label(if state.cps { "CPS" } else { "Counts" }, YAxis::Left);

    // --- Log mode ---
    plot.set_y_log(state.log);

    // Log10 axes require a strictly positive floor (`rsplot` computes `log10` itself).
    plot.set_y_min_pos(Some(if state.log { 1e-6 } else { 0.0 }));
    if !state.log {
        plot.set_y_max_pos(Some(1e16));
    }

    // --- One-shot auto-fit if we've requested a reset ---
    plot.set_auto_reset_zoom(state.reset_pending);

    let spectrum_max_y = primary_curves
        .iter()
        .chain(bg_curves.iter())
        .flat_map(|c| c.y.iter().copied())
        .filter(|y| y.is_finite())
        .reduce(f64::max)
        .filter(|&y| y > 0.0);
    let y_bottom = if state.log {
        state.y_range.0.max(1e-6)
    } else {
        0.0
    };

    // --- Rebuild every frame ---
    plot.clear();

    for curve in bg_curves {
        add_solid_curve(plot, curve, CurveInterpolation::StepPost);
    }
    for curve in primary_curves {
        add_solid_curve(plot, curve, CurveInterpolation::StepPost);
    }
    for group in roi_curves {
        add_solid_curve(plot, group.gaussian, CurveInterpolation::Linear);
        if let Some(lin) = group.linear {
            add_dashed_curve(plot, lin);
        }
    }

    // --- Markers: nuclide lines, feature lines, cursor ---
    for m in markers {
        if let (Some(frac), Some(max_y)) = (m.line_height, spectrum_max_y) {
            let y_top = (max_y * f64::from(frac)).max(y_bottom);
            let xs = [m.x, m.x];
            let ys = [y_bottom, y_top];
            let handle = plot.add_curve(&xs, &ys, m.color);
            let mut spec = CurveSpec::new(&xs, &ys, m.color);
            spec.line_style = m.line_style;
            spec.line_width = m.width;
            plot.update_curve_spec(handle, spec);
        } else {
            let mut marker = Marker::vline(m.x)
                .with_line_style(m.line_style)
                .with_line_width(m.width)
                .with_draggable(false);
            marker.color = m.color;
            plot.add_marker_data(&marker);
        }
    }

    // --- Show ---
    let response = plot.show(ui);

    // --- ROI overlay & interaction ---
    let transform = &response.transform;
    let roi_events = draw_rois(
        ui,
        &response.response,
        transform.area,
        &mut spectrum_manager.roi_manager,
        state.owned_spectrum.as_deref(),
        &mut state.roi_view,
        |x| transform.data_to_pixel(x, 0.0).x,
        |px| {
            transform
                .pixel_to_data(egui::pos2(px, transform.area.center().y))
                .0
        },
        true,
    );

    let use_chi2 = settings.optimizer.use_chi2_weight;
    for event in roi_events {
        match event {
            RoiEvent::SettingsUpdated(tag) => {
                spectrum_manager.roi_manager.on_roi_change(
                    &mut spectrum_manager.spectrum_registry,
                    &tag,
                    use_chi2,
                    true,
                );
            }
            RoiEvent::CreateRequested { lo, hi } => {
                let mut nr = crate::core::NewRoi::new(lo, hi);
                nr.owner_spectrum = state.owned_spectrum.clone();
                let tag = spectrum_manager.roi_manager.add_roi(nr);
                spectrum_manager.roi_manager.select_roi(&tag);
                spectrum_manager.roi_manager.on_roi_change(
                    &mut spectrum_manager.spectrum_registry,
                    &tag,
                    use_chi2,
                    true,
                );
            }
            RoiEvent::DeleteRequested(tag) => {
                spectrum_manager.roi_manager.remove_roi(
                    &mut spectrum_manager.spectrum_registry,
                    &tag,
                    true,
                    use_chi2,
                );
            }
            RoiEvent::Selected(_) | RoiEvent::Deselected => {}
        }
    }

    let hover_data_x = response
        .response
        .hover_pos()
        .filter(|p| transform.area.contains(*p))
        .map(|p| transform.pixel_to_data(p).0)
        .filter(|x| x.is_finite());

    handle_plot_shortcuts(ui, state, spectrum_manager, use_chi2, hover_data_x);

    // Double-click on the plot snaps a new fitted ROI to the nearest local peak
    if response.response.double_clicked()
        && let Some(pos) = response.response.interact_pointer_pos()
        && transform.area.contains(pos)
    {
        let click_x = transform.pixel_to_data(pos).0;
        if click_x.is_finite()
            && let Some(bounds) = primary_spectrum_for_view(state, spectrum_manager)
                .and_then(|spec| snap_peak_bounds(spec, click_x))
        {
            let mut nr = crate::core::NewRoi::new(bounds.0, bounds.1);
            nr.owner_spectrum = state.owned_spectrum.clone();
            let tag = spectrum_manager.roi_manager.add_roi(nr);
            spectrum_manager.roi_manager.select_roi(&tag);
            spectrum_manager.roi_manager.on_roi_change(
                &mut spectrum_manager.spectrum_registry,
                &tag,
                use_chi2,
                true,
            );
        }
    }

    draw_live_drag_readout(ui, transform.area, state, spectrum_manager, use_chi2);

    // --- Peak ID HUD ---
    let mut peak_id_cache = std::mem::take(&mut state.peak_id_cache);
    peak_id_cache.update_if_needed(state, spectrum_manager);
    draw_peak_id_hud(
        ui,
        transform.area,
        &peak_id_cache.badges,
        state,
        spectrum_manager,
        use_chi2,
        |x| transform.data_to_pixel(x, 0.0).x,
        |y| transform.data_to_pixel(0.0, y).y,
    );
    state.peak_id_cache = peak_id_cache;

    // --- Read back bounds ---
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

    // --- Y-axis lock: re-fit y to the visible x-window each frame ---
    // Runs after `show()` so `state.x_range` reflects this frame's viewport.
    // Writing `plot.limits` directly matches the existing gesture-write
    // pattern (see rsplot's `commit()`), so the change is picked up on the
    // next frame's `show()` with a 1-frame lag invisible at 60 fps.
    if state.y_axis_locked
        && let Some((lo, hi)) = visible_y_range(state, spectrum_manager)
        && let Some(plot_widget) = &mut state.plot
    {
        let plot = plot_widget.plot_mut();
        let (x0, x1, _, _) = plot.limits;
        plot.limits = (x0, x1, lo, hi);
    }

    // --- Cursor ---
    if state.cursor_enabled {
        if let Some(pointer) = response.response.hover_pos()
            && response.transform.area.contains(pointer)
        {
            let (x, _y) = response.transform.pixel_to_data(pointer);
            if x.is_finite() {
                state.cursor_x = x.clamp(xmin, xmax);
            }
        }
        update_cursor(state, spectrum_manager, settings);
    } else {
        state.cursor_info.clear();
        state.cursor_nuclide = None;
        state.cursor_emission_lines.clear();
    }
}

// ===========================================================================
// Toolbar
// ===========================================================================

fn render_toolbar(
    state: &mut SpectrumPlotState,
    spectrum_manager: &mut SpectrumManager,
    settings: &Settings,
    ui: &mut egui::Ui,
) {
    ui.horizontal_wrapped(|ui| {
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
                if state.y_axis_locked {
                    plot_widget
                        .plot_mut()
                        .set_scroll_zoom_axes_override(Some((true, false)));
                    plot_widget
                        .plot_mut()
                        .set_pan_axes_override(Some((true, false)));
                } else {
                    plot_widget.plot_mut().set_scroll_zoom_axes_override(None);
                    plot_widget.plot_mut().set_pan_axes_override(None);
                }
            }
        }

        if ui.toggle_value(&mut state.log, "Log").changed() {
            refit_y_preserving_x(state, spectrum_manager);
        }
        // Warn when log is on and the user has brush configured: the fill is
        // silently disabled in log mode (update_curve_spec poisons the log
        // transform), so the brush setting is being ignored right now.
        if state.log && settings.plotting.brush {
            ui.label(
                egui::RichText::new("ⓘ fill disabled in log")
                    .small()
                    .italics()
                    .color(ui.visuals().weak_text_color()),
            )
            .on_hover_text(
                "Brush fill only works in linear mode.\n\n\
                 The plotting library's log transform does not survive the \
                 fill path, so fill is turned off in log view. The spectrum \
                 outline still renders. Switch off Log to see the fill.",
            );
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
            let tag = spectrum_manager.roi_manager.add_roi(nr);
            let use_chi2 = settings.optimizer.use_chi2_weight;
            spectrum_manager.roi_manager.on_roi_change(
                &mut spectrum_manager.spectrum_registry,
                &tag,
                use_chi2,
                true,
            );
        }

        let has_calibrated = spectrum_manager.spectrum_registry.iter().any(|(name, s)| {
            s.show_in_plot
                && s.calibrated
                && state.owned_spectrum.as_ref().is_none_or(|o| o == name)
        });
        ui.add_enabled_ui(has_calibrated, |ui| {
            let resp = ui
                .toggle_value(&mut state.peak_id_enabled, "Peak ID")
                .on_hover_text(
                    "Detect peaks and match nuclides inline (click a badge to create an ROI)",
                );
            if resp.changed() && !state.peak_id_enabled {
                state.peak_id_cache.clear();
            }
        });
        if !has_calibrated && state.peak_id_enabled {
            state.peak_id_enabled = false;
            state.peak_id_cache.clear();
        }

        let mut new_mode = state.bkg_mode;
        egui::ComboBox::from_id_salt("spectrum_bkg_mode")
            .selected_text(state.bkg_mode.label())
            .width(200.0)
            .show_ui(ui, |ui| {
                for m in [
                    BkgDisplayMode::None,
                    BkgDisplayMode::Overlay,
                    BkgDisplayMode::Subtract,
                ] {
                    ui.selectable_value(&mut new_mode, m, m.label());
                }
            });
        if new_mode != state.bkg_mode {
            set_bkg_mode(state, spectrum_manager, new_mode);
        }
        if state.bkg_mode != BkgDisplayMode::None {
            ui.label("Bkg ×");
            ui.add(
                egui::DragValue::new(&mut state.bkg_scale)
                    .range(0.0..=10.0)
                    .speed(0.02)
                    .fixed_decimals(2),
            );
            if (state.bkg_scale - 1.0).abs() > 1e-6 && ui.small_button("1×").clicked() {
                state.bkg_scale = 1.0;
            }
        }

        let mut info = state.cursor_info.clone();
        ui.add(
            egui::TextEdit::singleline(&mut info)
                .desired_width(320.0)
                .interactive(false)
                .hint_text("Cursor"),
        );
    });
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

fn add_solid_curve(plot: &mut Plot1D, c: CurveData, interpolation: CurveInterpolation) {
    if c.x.is_empty() || c.x.len() != c.y.len() {
        return;
    }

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
            let handle = match &c.legend {
                Some(name) => plot.add_curve_with_legend(&c.x, &c.y, fill, name),
                None => plot.add_curve(&c.x, &c.y, fill),
            };
            let mut spec = CurveSpec::new(&c.x, &c.y, fill);
            spec.line_style = LineStyle::None;
            spec.line_width = 1.0; // ignored when line_style is None
            spec.fill = true;
            spec.interpolation = interpolation;
            plot.update_curve_spec(handle, spec);
        }

        (Some(stroke), Some(fill)) => {
            // Pen + brush: fill first (under), stroke second (over).
            // Legend goes on the stroke curve — the picker shows one entry
            // per spectrum, not two.
            let fill_handle = plot.add_curve(&c.x, &c.y, fill);
            let mut fill_spec = CurveSpec::new(&c.x, &c.y, fill);
            fill_spec.line_style = LineStyle::None;
            fill_spec.line_width = 1.0;
            fill_spec.fill = true;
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
            stroke: pen.then_some(spectrum.color_foreground),
            fill: (brush && !state.log).then(|| with_alpha(spectrum.color_foreground, 96)),
            width: 2.0,
            legend: Some(name.clone()),
        });
    }

    out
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
            stroke: pen.then_some(spectrum.color_background),
            fill: (brush && !state.log).then(|| with_alpha(spectrum.color_background, 64)),
            width: 2.0,
            legend: Some(format!("{name} (bkg)")),
        });
    }
    out
}

// ---------------------------------------------------------------------------
// ROI curves
// ---------------------------------------------------------------------------

struct RoiCurveGroup {
    gaussian: CurveData,
    linear: Option<CurveData>,
}

fn collect_roi_curves(
    state: &SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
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

        let mut seen_groups: std::collections::HashSet<(u64, u64, usize)> =
            std::collections::HashSet::new();
        for resolved in spectrum.rois.values() {
            let Some(fit) = &resolved.fit else { continue };
            let Some(roi) = spectrum_manager.roi_manager.get_roi(&resolved.tag) else {
                continue;
            };
            if roi.owner_spectrum != state.owned_spectrum {
                continue;
            }

            let (x_min, x_max) = match (fit.region_lower, fit.region_upper) {
                (Some(lo), Some(hi)) => (lo, hi),
                _ => roi.roi_bound,
            };
            if !seen_groups.insert((x_min.to_bits(), x_max.to_bits(), fit.params.len())) {
                continue;
            }

            let x_slice: Vec<f64> = spectrum
                .x_axis
                .iter()
                .copied()
                .filter(|&x| x > x_min && x < x_max)
                .collect();
            if x_slice.is_empty() {
                continue;
            }

            let x_arr = Array1::from_vec(x_slice.clone());
            let gauss = multi_gaussian(x_arr.view(), fit.params.as_slice().unwrap_or(&[]));
            let lin = if roi.bkg_type != BkgType::None {
                fit.bkg_params
                    .as_ref()
                    .map(|bp| {
                        let coeffs = bp.as_slice().unwrap_or(&[]);
                        x_arr.mapv(|x| polyval(coeffs, x))
                    })
                    .unwrap_or_else(|| Array1::zeros(x_arr.len()))
            } else {
                Array1::zeros(x_arr.len())
            };

            let lt = spectrum
                .foreground
                .as_ref()
                .map(|f| f.live_time)
                .unwrap_or(1.0)
                .max(1e-9);
            let scale = if state.cps { 1.0 / lt } else { 1.0 };

            let gauss_y: Vec<f64> = gauss
                .iter()
                .zip(lin.iter())
                .map(|(g, l)| (g + l) * scale)
                .collect();
            let lin_y: Vec<f64> = lin.iter().map(|l| l * scale).collect();

            out.push(RoiCurveGroup {
                gaussian: CurveData {
                    x: x_slice.clone(),
                    y: gauss_y,
                    stroke: Some(theme_def.colors.text),
                    fill: None,
                    width: 2.0,
                    legend: None,
                },
                linear: if roi.bkg_type != BkgType::None {
                    Some(CurveData {
                        x: x_slice,
                        y: lin_y,
                        stroke: Some(theme_def.colors.text),
                        fill: None,
                        width: 1.0,
                        legend: None,
                    })
                } else {
                    None
                },
            });
        }
    }
    out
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

fn collect_markers(
    state: &SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
) -> Vec<MarkerData> {
    let mut markers = Vec::new();

    for nuclide_id in spectrum_manager.nuclide_library.selected().iter() {
        let Some(nuclide) = spectrum_manager.nuclide_library.get_nuclide(*nuclide_id) else {
            continue;
        };
        for em in &nuclide.emissions {
            let Some(energy) = em.energy_kev.as_ref().map(|q| q.value.mean()) else {
                continue;
            };
            let dashed = matches!(em.r#type, Some(EmissionType::XRay));
            let line_height = em
                .intensity_percent
                .as_ref()
                .map(|q| (q.value.mean() as f32 / 100.0).clamp(0.0, 1.0));
            markers.push(MarkerData {
                x: energy,
                color: Color32::LIGHT_BLUE,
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
            color: Color32::from_rgb(255, 200, 0),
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
            color: Color32::GREEN,
            width: 2.0,
            line_style: LineStyle::Solid,
            line_height: None,
        });
    }

    markers
}

// ===========================================================================
// Cursor text
// ===========================================================================

fn update_cursor(
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    settings: &Settings,
) {
    use crate::containers::{Emission, EmissionOrigin};
    use crate::core::MatchOptions;

    let x = state.cursor_x;
    let matched = spectrum_manager.nuclide_library.match_energy_with(
        x,
        MatchOptions {
            match_only_shown: false,
            window: 33.0,
            weight_by_intensity: false,
            filter_by_intensity_percent: 10.0,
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

    let is_annihilation = matches!(m.origin, Some(EmissionOrigin::Annihilation));

    // Python: annihilation → just the 511 keV line; otherwise every emission
    // of the matched nuclide.
    let emissions: Vec<&Emission> = if is_annihilation {
        vec![m]
    } else if let Some(id) = m.parent_nuclide {
        spectrum_manager
            .nuclide_library
            .get_nuclide(id)
            .map(|n| n.emissions.iter().collect())
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    for em in emissions {
        let intensity = em
            .intensity_percent
            .as_ref()
            .map(|q| q.value.mean())
            .unwrap_or(0.0);
        if intensity < 9.5 {
            continue;
        }
        let Some(energy) = em.energy_kev.as_ref().map(|q| q.value.mean()) else {
            continue;
        };
        let is_xray = matches!(em.r#type, Some(EmissionType::XRay));
        let line_height = em
            .intensity_percent
            .as_ref()
            .map(|q| (q.value.mean() as f32 / 100.0).clamp(0.0, 1.0));
        state
            .cursor_emission_lines
            .push((energy, is_xray, line_height));
    }
}

// ===========================================================================
// Mode transitions
// ===========================================================================

fn set_bkg_mode(
    state: &mut SpectrumPlotState,
    spectrum_manager: &mut SpectrumManager,
    mode: BkgDisplayMode,
) {
    match mode {
        BkgDisplayMode::None => {
            state.cps = state.user_cps_pref;
            spectrum_manager.roi_manager.set_bkg_sub(false);
        }
        BkgDisplayMode::Overlay => {
            state.user_cps_pref = state.cps;
            state.cps = true;
            spectrum_manager.roi_manager.set_bkg_sub(false);
        }
        BkgDisplayMode::Subtract => {
            state.user_cps_pref = state.cps;
            state.cps = true;
            spectrum_manager.roi_manager.set_bkg_sub(true);
        }
    }
    state.bkg_mode = mode;
    refit_y_preserving_x(state, spectrum_manager);

    let SpectrumManager {
        roi_manager,
        spectrum_registry,
        ..
    } = spectrum_manager;
    roi_manager.update_roi(spectrum_registry, None, None, true);
}

// ===========================================================================
// Small helpers
// ===========================================================================

fn with_alpha(c: Color32, a: u8) -> Color32 {
    let [r, g, b, _] = c.to_srgba_unmultiplied();
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

/// Y-range that fits the visible data in the current x-window.
///
/// Used by the y-axis lock to re-fit y each frame as the user pans or zooms x.
/// Mirrors pyqtgraph's `enableAutoRange(axis='y')` + `setAutoVisible(y=True)`
/// combination: only data whose x falls inside `state.x_range` contributes.
///
/// * Linear mode: `y` from `get_foreground(false, …)` is raw counts, so the
///   fit floor is 0 (matches `set_y_min_pos(Some(0.0))`) and the ceiling is
///   `max * 1.05` for a small margin.
/// * Log mode: `y` from `get_foreground(true, …)` is already `log10(counts)`,
///   so the fit floor is `max - 6` (six decades of headroom below the peak)
///   and the ceiling is `max + 0.5`.
///
/// Returns `None` when the window contains no finite data (empty region,
/// spectrum not loaded, or all-zero data in log mode → all NaN).
fn refit_y_preserving_x(state: &mut SpectrumPlotState, spectrum_manager: &SpectrumManager) {
    if let Some((lo, hi)) = visible_y_range(state, spectrum_manager)
        && let Some(plot_widget) = &mut state.plot
    {
        let plot = plot_widget.plot_mut();
        let (x0, x1, _, _) = plot.limits;
        plot.limits = (x0, x1, lo, hi);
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
                if yi > y_max {
                    y_max = yi;
                }
            }
        }
    }

    if !any || !y_max.is_finite() {
        return None;
    }

    if state.log {
        Some(((y_max * 1e-5).max(1e-6), (y_max * 3.0).max(1e-3)))
    } else {
        Some((0.0, f64::mul_add(y_max, 1.05, 1.0)))
    }
}

fn scaled_background(
    spectrum: &crate::containers::Spectrum,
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
    spectrum: &crate::containers::Spectrum,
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

fn primary_spectrum_for_view<'a>(
    state: &SpectrumPlotState,
    spectrum_manager: &'a SpectrumManager,
) -> Option<&'a crate::containers::Spectrum> {
    if let Some(owned) = &state.owned_spectrum {
        return spectrum_manager.get_spectrum(owned);
    }
    spectrum_manager
        .spectrum_registry
        .values()
        .find(|s| s.show_in_plot && s.foreground.is_some())
}

/// Find the local peak near `click_x` and return `(lo, hi)` bounds around it.
fn snap_peak_bounds(spectrum: &crate::containers::Spectrum, click_x: f64) -> Option<(f64, f64)> {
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

fn draw_live_drag_readout(
    ui: &egui::Ui,
    plot_area: egui::Rect,
    state: &mut SpectrumPlotState,
    spectrum_manager: &mut SpectrumManager,
    use_chi2: bool,
) {
    let dragged_tag = match &state.roi_view.interaction {
        crate::containers::RoiInteraction::DraggingEdge { tag, .. }
        | crate::containers::RoiInteraction::DraggingRegion { tag, .. } => tag.clone(),
        _ => {
            state.last_live_drag_eval = None;
            return;
        }
    };

    let current_bounds = spectrum_manager
        .roi_manager
        .get_roi(&dragged_tag)
        .map(|r| r.roi_bound);
    if let Some(bounds) = current_bounds
        && state.last_live_drag_eval.as_ref() != Some(&(dragged_tag.clone(), bounds))
    {
        spectrum_manager.roi_manager.on_roi_change(
            &mut spectrum_manager.spectrum_registry,
            &dragged_tag,
            use_chi2,
            true,
        );
        state.last_live_drag_eval = Some((dragged_tag.clone(), bounds));
    }

    let evaluated_roi =
        primary_spectrum_for_view(state, spectrum_manager).and_then(|s| s.rois.get(&dragged_tag));
    let Some(roi) = evaluated_roi.or_else(|| spectrum_manager.roi_manager.get_roi(&dragged_tag))
    else {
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
    let pos = plot_area.left_top() + egui::vec2(10.0, 10.0);
    let galley = painter.layout_no_wrap(
        text,
        egui::FontId::monospace(11.5),
        ui.visuals().text_color(),
    );
    let bg_rect = egui::Rect::from_min_size(
        pos - egui::vec2(6.0, 4.0),
        galley.size() + egui::vec2(12.0, 8.0),
    );
    painter.rect_filled(bg_rect, 4.0, ui.visuals().window_fill.gamma_multiply(0.92));
    painter.rect_stroke(
        bg_rect,
        4.0,
        ui.visuals().window_stroke(),
        egui::StrokeKind::Inside,
    );
    painter.galley(pos, galley, ui.visuals().text_color());
}

fn handle_plot_shortcuts(
    ui: &egui::Ui,
    state: &mut SpectrumPlotState,
    spectrum_manager: &mut SpectrumManager,
    use_chi2: bool,
    hover_data_x: Option<f64>,
) {
    if ui.ctx().egui_wants_keyboard_input() {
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

    if delete_pressed
        && let Some(tag) = spectrum_manager
            .roi_manager
            .selected_roi()
            .map(str::to_string)
    {
        spectrum_manager.roi_manager.remove_roi(
            &mut spectrum_manager.spectrum_registry,
            &tag,
            true,
            use_chi2,
        );
    }
    if esc_pressed {
        if state.roi_view.interaction.is_active() {
            state.roi_view.interaction = Default::default();
        } else {
            spectrum_manager.roi_manager.clear_selection();
        }
    }
    if r_pressed {
        state.request_reset();
    }
    if l_pressed {
        state.log = !state.log;
        refit_y_preserving_x(state, spectrum_manager);
    }
    if c_pressed && let Some(width) = spectrum_manager.roi_manager.copy_selection_width() {
        ui.ctx().copy_text(format!("roi:{width}"));
    }
    if v_pressed
        && let Some(center_x) = hover_data_x
        && let Some(tag) = spectrum_manager
            .roi_manager
            .paste_roi_at(center_x, state.owned_spectrum.clone())
    {
        spectrum_manager.roi_manager.on_roi_change(
            &mut spectrum_manager.spectrum_registry,
            &tag,
            use_chi2,
            true,
        );
    }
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

#[cfg(test)]
mod tests {
    use std::path::Path;

    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;
    use crate::ForegroundInput;
    use crate::containers::SpectrumData;
    use crate::gui::ColorScheme;
    use crate::settings::{PathOverrides, Paths};
    use crate::theme_manager;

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
        let dir = std::env::temp_dir().join("luracs_spectrum_plot_test");
        drop(std::fs::create_dir_all(&dir));
        let mut settings = make_test_settings(&dir);
        settings.plotting.brush = true;
        settings.temp.spectrum_view_emission_lines_to_cursor = true;
        let theme = theme_manager::dark();

        let mut sm = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            Path::new("resources/nuclide_data"),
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
            settings: Settings,
            theme: ThemeDefinition,
        }

        let mut plot_state = SpectrumPlotState::new_headless();
        plot_state.x_range = (0.0, 1280.0);
        plot_state.cursor_x = 661.7;

        let mut harness = Harness::builder()
            .with_size(egui::vec2(960.0, 480.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    render(&mut st.plot_state, &mut st.sm, &st.settings, &st.theme, ui);
                },
                State {
                    plot_state,
                    sm,
                    settings,
                    theme,
                },
            );
        harness.run();

        // Toggle y-axis lock, Log, CPS, Cursor, Peak ID, Add ROI
        harness.get_by_label("Unlock y-axis").click();
        harness.run();
        assert!(!harness.state().plot_state.y_axis_locked);

        harness.get_by_label("Lock y-axis").click();
        harness.run();
        assert!(harness.state().plot_state.y_axis_locked);

        harness.get_by_label("Log").click();
        harness.run();
        assert!(harness.state().plot_state.log);
        assert!(harness.query_by_label("ⓘ fill disabled in log").is_some());

        harness.get_by_label("CPS").click();
        harness.run();
        assert!(harness.state().plot_state.cps);

        harness.get_by_label("Cursor").click();
        harness.run();
        assert!(harness.state().plot_state.cursor_enabled);

        harness.get_by_label("Peak ID").click();
        harness.run();
        assert!(harness.state().plot_state.peak_id_enabled);

        harness.get_by_label("Add ROI").click();
        harness.run();
        assert_eq!(harness.state().sm.roi_manager.registry().len(), 1);

        harness.get_by_label("Reset Zoom").click();
        harness.run();

        // Mode & range helpers
        let lin_range = visible_y_range(&harness.state().plot_state, &harness.state().sm);
        assert!(lin_range.is_some());
        assert_ne!(plot_id_from("A"), plot_id_from("B"));
        assert_eq!(with_alpha(Color32::RED, 42).a(), 42);
        let mut wide = SpectrumPlotState::new_headless();
        wide.x_range = (0.0, 8192.0);
        let (w_lo, w_hi) = roi_bounds_from_view(&wide);
        let expected_width = 0.30 * 8192.0;
        assert!(((w_hi - w_lo) - expected_width).abs() < 1e-9);

        // Snap-to-peak helper
        let mut snap_spec = crate::containers::Spectrum::new(201, "Snap");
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
        let mut bkg_spec = crate::containers::Spectrum::new(2, "BkgScale");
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
            crate::gui::ColorScheme::default(),
            Path::new("/nonexistent").to_path_buf(),
            Path::new("/nonexistent"),
        )
        .unwrap();
        let mut low_cps = crate::containers::Spectrum::new(2, "LowCps");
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
        let mut ps_log_cps = SpectrumPlotState::new_headless();
        ps_log_cps.log = true;
        ps_log_cps.cps = true;
        ps_log_cps.x_range = (0.0, 2.0);
        let (lo_lc, hi_lc) = visible_y_range(&ps_log_cps, &sm_log_cps).unwrap();
        assert!(lo_lc > 0.0 && lo_lc < 0.2 && hi_lc > 0.2);

        drop(std::fs::remove_dir_all(&dir));
    }
}
