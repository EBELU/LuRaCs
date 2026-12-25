//! Interactive 1D gamma-spectrum plot built on retained `rsplot::Plot1D`.
//!
//! Renders foreground/background histograms, fitted ROI Gaussian + continuum
//! curves, selected-nuclide and cursor emission reference lines, feature lines,
//! interactive ROI bands, and an in-plot legend in combined mode.

mod curves;
mod interaction;
mod math;
mod plot_builder;
#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;

use eframe::egui::{self, Color32};
use eframe::egui_wgpu::RenderState;
use iridium::NuclideId;
use rsplot::Plot1D;

use super::apply_histogram_y_margins;
use super::plot_bounds::f64_to_f32;
use super::plot_export::show_plot_1d_with_mode;
use super::roi_view::should_suppress_plot_pan;
use super::spectrum_bkg_options::{BkgOverlayOptions, CachedBkgEval};
use crate::theme_egui::ResolvedPlotColorsExt as _;
use crate::widgets::LegendEntry;
use luracs_core::settings::Settings;
use luracs_core::{AppCommand, RoiManager, SpectrumManager};
use luracs_domain::RoiViewState;

pub use math::{PoissonBandParams, compute_poisson_uncertainty_band, compute_roi_peak_height};

type VisibleYCacheEntry = (u64, Option<(f64, f64)>);

/// Vertical reference line marking a computed spectral feature (e.g. Compton edge, escape peak).
#[derive(Debug, Clone, Copy)]
pub struct FeatureLine {
    /// Line stroke color.
    pub color: Color32,
    /// Energy coordinate in `keV`.
    pub value: f64,
}

/// Retained UI and viewport state for a single 1D gamma-spectrum plot instance.
pub struct SpectrumPlotState {
    pub(super) bkg_cache: RefCell<HashMap<String, CachedBkgEval>>,
    /// Active background rendering mode.
    pub bkg_mode: BkgDisplayMode,
    /// Overlay envelopes, scaling, gain-drift alignment, and uncertainty band sigma.
    pub bkg_options: BkgOverlayOptions,
    pub(super) cached_legend_entries: Vec<LegendEntry>,
    pub(super) cached_visible_y: RefCell<Option<VisibleYCacheEntry>>,
    /// Whether Y values are normalized to counts per second (`counts/s`).
    pub cps: bool,
    /// Matched nuclide's significant photon emissions `(energy_kev, is_xray, height_fraction)`.
    pub cursor_emission_lines: Vec<(f64, bool, Option<f32>)>,
    /// Formatted energy, channel, count, and nuclide readout shown in the toolbar.
    pub cursor_info: String,
    pub(super) cursor_mode: CursorMode,
    /// Nuclide matched nearest to `cursor_x`, if any.
    pub cursor_nuclide: Option<NuclideId>,
    /// Current cursor X coordinate in `keV`.
    pub cursor_x: f64,
    /// Named vertical spectral feature markers drawn on the plot.
    pub feature_lines: HashMap<String, FeatureLine>,
    pub(super) last_live_drag_eval: Option<(String, (f64, f64))>,
    /// Last rendered `rsplot` inner plot canvas rectangle in screen coordinates.
    pub last_plot_area: Option<egui::Rect>,
    pub(super) last_plot_fingerprint: Option<u64>,
    /// Whether the Y-axis uses a base-10 logarithmic scale.
    pub log: bool,
    /// Pre-drag bounds of `norm_roi` held steady while the user drags or resizes that ROI,
    /// preventing the normalization denominator and Y-axis range from oscillating mid-drag.
    pub(super) norm_drag_bound: Option<(f64, f64)>,
    /// Optional ROI tag used to normalize each spectrum by its peak height inside that ROI.
    pub norm_roi: Option<String>,
    /// `Some(name)` in tabbed mode (single spectrum); `None` in combined mode.
    pub owned_spectrum: Option<String>,
    /// Retained `rsplot` widget owning `wgpu` resources for this plot.
    pub(super) plot: Option<Plot1D>,
    pub(super) reset_pending: bool,
    /// Interactive ROI overlay selection, drag, and edit-modal state.
    pub roi_view: RoiViewState,
    uncertainty_band: UncertaintyBandMode,
    pub(super) user_cps_pref: CpsPreference,
    /// Upper X-axis bound (`keV`) synchronized from `Settings::plotting.energy_max`.
    pub x_max: f64,
    /// Current visible X-axis range `(min_kev, max_kev)` read back from `rsplot`.
    pub x_range: (f64, f64),
    pub(super) y_axis_lock: YAxisLock,
    /// Current visible Y-axis range `(min_y, max_y)` read back from `rsplot`.
    pub y_range: (f64, f64),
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
pub(super) enum CpsPreference {
    #[default]
    Counts,
    Cps,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum CursorMode {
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
pub(super) enum YAxisLock {
    #[default]
    Locked,
    Unlocked,
}

impl BkgDisplayMode {
    /// All supported background display modes in dropdown order.
    pub const ALL: [Self; 3] = [Self::None, Self::Overlay, Self::Subtract];

    pub(super) const fn forces_cps(self) -> bool {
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
    pub(super) const fn as_bool(self) -> bool {
        matches!(self, Self::Cps)
    }

    pub(super) const fn from_bool(cps: bool) -> Self {
        if cps { Self::Cps } else { Self::Counts }
    }
}

impl CursorMode {
    pub(super) const fn is_enabled(self) -> bool {
        matches!(self, Self::Enabled)
    }

    pub(super) const fn toggled(self) -> Self {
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
            // Default to M1 pan (no box-zoom); ROI drags dynamically yield to Select mode.
            plot.set_interaction_mode(rsplot::PlotInteractionMode::Pan);
            plot.set_x_min_pos(Some(0.0_f64));
            plot_builder::apply_y_axis_lock(&mut plot, true);
            plot
        });
        Self {
            bkg_cache: RefCell::new(HashMap::new()),
            bkg_mode: BkgDisplayMode::None,
            bkg_options: BkgOverlayOptions::default(),
            cached_legend_entries: Vec::new(),
            cached_visible_y: RefCell::new(None),
            cps: false,
            cursor_emission_lines: Vec::new(),
            cursor_info: String::new(),
            cursor_mode: CursorMode::Disabled,
            cursor_nuclide: None,
            cursor_x: 250.0_f64,
            feature_lines: HashMap::new(),
            last_live_drag_eval: None,
            last_plot_area: None,
            last_plot_fingerprint: None,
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
    pub(super) const fn is_locked(self) -> bool {
        matches!(self, Self::Locked)
    }

    pub(super) const fn toggled(self) -> Self {
        match self {
            Self::Locked => Self::Unlocked,
            Self::Unlocked => Self::Locked,
        }
    }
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
    let Some(eval) = math::eval_spectrum_for_plot(state, name, spectrum) else {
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

pub(super) fn plot_id_from(name: &str) -> u64 {
    // FNV-1a, stable across runs so egui's widget state (zoom, hover) is
    // preserved when a tab is closed and reopened.
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for &byte in name.as_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3_u64);
    }
    hash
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
    math::sync_norm_drag_bound(state, roi_manager);

    ui.add_enabled_ui(state.roi_view.edit_draft.is_none(), |ui| {
        interaction::render_toolbar(state, spectrum_manager, roi_manager, ui, commands);
    });

    let tokens = crate::theme_egui::tokens_from_ctx(ui.ctx());
    let is_signed = state.bkg_mode.is_signed(&state.bkg_options);
    let effective_log = state.log && !is_signed;
    let y_bottom = math::resolve_y_bottom(state, spectrum_manager, roi_manager, effective_log);
    let y_label_owned = math::resolve_normalized_y_label(state, spectrum_manager, roi_manager);
    let y_label = y_label_owned
        .as_deref()
        .unwrap_or_else(|| state.bkg_mode.y_axis_label(state.cps));

    if state.plot.is_none() {
        interaction::refresh_cursor_state(state, spectrum_manager, settings);
        return;
    }

    let fingerprint = plot_builder::compute_plot_fingerprint(
        state,
        spectrum_manager,
        roi_manager,
        settings,
        &tokens,
        is_signed,
        effective_log,
        y_bottom,
        y_label,
    );
    let needs_rebuild = state.reset_pending || state.last_plot_fingerprint != Some(fingerprint);

    if needs_rebuild {
        let (bg_curves, bg_dashed_curves) = curves::collect_background_curves(
            state,
            spectrum_manager,
            roi_manager,
            settings,
            &tokens,
        );
        let (primary_curves, uncertainty_bands) =
            curves::collect_primary_curves(state, spectrum_manager, roi_manager, settings);
        state.cached_legend_entries = if state.owned_spectrum.is_none() {
            let mut all_bg = bg_curves.clone();
            all_bg.extend(bg_dashed_curves.iter().cloned());
            curves::collect_combined_legend_entries(&primary_curves, &all_bg)
        } else {
            Vec::new()
        };
        let roi_curves = curves::collect_roi_curves(
            state,
            spectrum_manager,
            roi_manager,
            tokens.colors.text.primary,
        );
        let markers = curves::collect_markers(state, spectrum_manager, &tokens);

        if let Some(plot) = state.plot.as_mut() {
            plot_builder::configure_and_rebuild_plot(
                plot,
                plot_builder::PlotRebuildInput {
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
        }
        state.last_plot_fingerprint = Some(fingerprint);
    } else if let Some(plot) = state.plot.as_mut() {
        plot.set_auto_reset_zoom(false);
    }

    let Some(x_limits) = state.plot.as_ref().map(|plot| plot.x_limits()) else {
        return;
    };
    let mode = resolve_plot_interaction_mode(ui, state, roi_manager, x_limits);
    let Some(plot) = state.plot.as_mut() else {
        return;
    };
    let response = show_plot_1d_with_mode(ui, plot, mode);
    let legend_entries = std::mem::take(&mut state.cached_legend_entries);
    interaction::render_plot_overlays(
        ui,
        &mut interaction::PlotOverlayCtx {
            commands,
            legend_entries: &legend_entries,
            response: &response,
            roi_manager,
            settings,
            spectrum_manager,
            state,
        },
    );
    state.cached_legend_entries = legend_entries;
}

fn resolve_plot_interaction_mode(
    ui: &egui::Ui,
    state: &SpectrumPlotState,
    roi_manager: &RoiManager,
    x_limits: (f64, f64),
) -> rsplot::PlotInteractionMode {
    let (x_lo, x_hi) = x_limits;
    if let Some(plot_area) = state.last_plot_area
        && (x_hi - x_lo).abs() > f64::EPSILON
    {
        let x_to_px = |x: f64| -> f32 {
            let frac = ((x - x_lo) / (x_hi - x_lo)).clamp(-4.0_f64, 5.0_f64);
            plot_area.left() + f64_to_f32(frac * f64::from(plot_area.width()))
        };
        if should_suppress_plot_pan(
            ui,
            plot_area,
            roi_manager,
            state.owned_spectrum.as_deref(),
            &state.roi_view,
            &x_to_px,
        ) {
            return rsplot::PlotInteractionMode::Select;
        }
        return rsplot::PlotInteractionMode::Pan;
    }
    if state.roi_view.interaction.is_active() || ui.input(|inp| inp.modifiers.shift) {
        rsplot::PlotInteractionMode::Select
    } else {
        rsplot::PlotInteractionMode::Pan
    }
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
    math::refit_y_preserving_x(state, spectrum_manager, roi_manager);
}

/// Updates `state.norm_roi` and refits Y bounds while preserving X zoom.
pub fn set_norm_roi(
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: &RoiManager,
    norm_roi: Option<String>,
) {
    state.norm_roi = norm_roi;
    math::refit_y_preserving_x(state, spectrum_manager, Some(roi_manager));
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

pub(super) fn with_alpha(color: Color32, alpha: u8) -> Color32 {
    let [red, green, blue, _] = color.to_srgba_unmultiplied();
    Color32::from_rgba_unmultiplied(red, green, blue, alpha)
}
