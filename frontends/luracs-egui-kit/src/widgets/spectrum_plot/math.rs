//! Spectral math, Poisson uncertainty bands, ROI normalization, axis bounds, and peak snapping.

use super::SpectrumPlotState;
use crate::widgets::padded_histogram_y_bounds;
use crate::widgets::spectrum_bkg_options::{BkgEvalInput, CachedBkgEval, evaluate_spectrum_bkg};
use luracs_core::{RoiManager, SpectrumManager};
use luracs_domain::{RoiInteraction, Spectrum};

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

fn channel_variance(params: &PoissonBandParams<'_>, idx: usize, fg_var_div: f64) -> f64 {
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
    var
}

fn clamp_log_bound(val: f64, floor: f64) -> f64 {
    if val.is_finite() && val > floor {
        val
    } else {
        floor
    }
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
    let log_floor = positive_log_floor(params.y, params.log_y);

    let mut lower = Vec::with_capacity(params.y.len());
    let mut upper = Vec::with_capacity(params.y.len());
    for (idx, &y_val) in params.y.iter().enumerate() {
        let half = k_sigma * channel_variance(params, idx, fg_var_div).sqrt() * scale;
        let lo_raw = y_val - half;
        let hi_raw = y_val + half;
        if params.log_y {
            lower.push(clamp_log_bound(lo_raw, log_floor));
            upper.push(clamp_log_bound(hi_raw, log_floor));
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

pub(super) fn effective_norm_bound(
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

pub(super) fn eval_spectrum_for_plot(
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
        .map_or(fg_lt, |bg| bg.live_time.max(1e-6_f64));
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

fn positive_log_floor(y: &[f64], log_y: bool) -> f64 {
    if !log_y {
        return 1e-6_f64;
    }
    let min_pos = y
        .iter()
        .copied()
        .filter(|val| val.is_finite() && *val > 0.0_f64)
        .fold(f64::INFINITY, f64::min);
    if min_pos.is_finite() {
        (min_pos * 0.5_f64).clamp(1e-12_f64, 1e-6_f64)
    } else {
        1e-6_f64
    }
}

pub(super) fn primary_spectrum_for_view<'mgr>(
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

pub(super) fn refit_y_preserving_x(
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

pub(super) fn resolve_normalized_y_label(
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

pub(super) fn resolve_y_bottom(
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

/// Find the local peak near `click_x` and return `(lo, hi)` bounds around it.
pub(super) fn snap_peak_bounds(spectrum: &Spectrum, click_x: f64) -> Option<(f64, f64)> {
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

pub(super) fn sorted_visible_spectra<'mgr>(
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

pub(super) fn spectrum_norm_scale(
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

pub(super) fn spectrum_primary_unscaled(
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

/// Captures or clears the frozen pre-drag ROI bounds when the user drags or resizes `state.norm_roi`.
pub(super) fn sync_norm_drag_bound(state: &mut SpectrumPlotState, roi_manager: &RoiManager) {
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

pub(super) fn visible_y_range(
    state: &SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: Option<&RoiManager>,
) -> Option<(f64, f64)> {
    let (xmin, xmax) = state.x_range;
    if !matches!(xmax.partial_cmp(&xmin), Some(std::cmp::Ordering::Greater)) {
        return None;
    }

    let visible = sorted_visible_spectra(state, spectrum_manager);
    let fingerprint = visible_y_fingerprint(state, &visible, roi_manager);
    if let Some((cached_fp, cached_res)) = *state.cached_visible_y.borrow()
        && cached_fp == fingerprint
    {
        return cached_res;
    }

    let mut y_min = f64::INFINITY;
    let mut y_max = f64::NEG_INFINITY;
    let mut any = false;

    let eff_log = state.log && !state.bkg_mode.is_signed(&state.bkg_options);
    let transforms_primary = state.bkg_mode.transforms_primary();

    for (name, spectrum) in &visible {
        let Some(x_vals) = spectrum.x_axis.as_slice() else {
            continue;
        };
        let (lo_idx, hi_idx) = visible_x_slice_range(x_vals, xmin, xmax);

        if !transforms_primary
            && let Some(fg) = spectrum.foreground.as_ref()
            && let Some(raw_y) = fg.y_axis.as_slice()
        {
            let cps_scale = if state.cps && fg.live_time > 0.0_f64 {
                1.0_f64 / fg.live_time
            } else {
                1.0_f64
            };
            let norm_scale = state
                .norm_roi
                .as_deref()
                .and_then(|tag| roi_manager.and_then(|mgr| effective_norm_bound(state, mgr, tag)))
                .and_then(|bound| compute_roi_peak_height(x_vals, raw_y, bound))
                .map_or(1.0_f64, |peak_h| 1.0_f64 / (peak_h * cps_scale));
            let total_scale = cps_scale * norm_scale;

            let x_slice = x_vals.get(lo_idx..hi_idx).unwrap_or_default();
            let y_slice = raw_y.get(lo_idx..hi_idx).unwrap_or_default();
            for (&x_val, &yi_raw) in x_slice.iter().zip(y_slice.iter()) {
                let y_val = yi_raw * total_scale;
                if x_val >= xmin
                    && x_val <= xmax
                    && y_val.is_finite()
                    && (!eff_log || y_val > 0.0_f64)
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
            continue;
        }

        let Some(y_unscaled) = spectrum_primary_unscaled(state, name, spectrum) else {
            continue;
        };
        let norm_scale = spectrum_norm_scale(state, roi_manager, x_vals, &y_unscaled);
        let x_slice = x_vals.get(lo_idx..hi_idx).unwrap_or_default();
        let y_slice = y_unscaled.get(lo_idx..hi_idx).unwrap_or_default();
        for (&x_val, &yi_raw) in x_slice.iter().zip(y_slice.iter()) {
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

    let result = if any {
        padded_histogram_y_bounds(y_min, y_max, eff_log)
    } else {
        None
    };
    *state.cached_visible_y.borrow_mut() = Some((fingerprint, result));
    result
}

fn visible_x_slice_range(x_vals: &[f64], xmin: f64, xmax: f64) -> (usize, usize) {
    let is_ascending = x_vals
        .first()
        .zip(x_vals.last())
        .is_some_and(|(first, last)| first <= last);
    if !is_ascending {
        return (0, x_vals.len());
    }
    let lo = x_vals.partition_point(|&xv| xv < xmin);
    let hi = x_vals.partition_point(|&xv| xv <= xmax);
    (lo, hi)
}

fn visible_y_fingerprint(
    state: &SpectrumPlotState,
    visible: &[(&str, &Spectrum)],
    roi_manager: Option<&RoiManager>,
) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;
    let mix = |mut acc: u64, val: u64| -> u64 {
        acc ^= val;
        acc.wrapping_mul(FNV_PRIME)
    };
    let mut hash = FNV_OFFSET;
    hash = mix(hash, state.x_range.0.to_bits());
    hash = mix(hash, state.x_range.1.to_bits());
    hash = mix(hash, u64::from(state.log));
    hash = mix(hash, u64::from(state.cps));
    hash = mix(hash, state.bkg_mode as u64);
    hash = state.bkg_options.mix_fingerprint(hash);
    if let Some(tag) = state.norm_roi.as_deref()
        && let Some((lo, hi)) = roi_manager.and_then(|mgr| effective_norm_bound(state, mgr, tag))
    {
        hash = mix(hash, 1);
        hash = mix(hash, lo.to_bits());
        hash = mix(hash, hi.to_bits());
    } else {
        hash = mix(hash, 0);
    }
    hash = mix(hash, visible.len() as u64);
    for (name, spec) in visible {
        for &byte in name.as_bytes() {
            hash = mix(hash, u64::from(byte));
        }
        hash = mix(hash, spec.x_axis.len() as u64);
        hash = mix(hash, spec.x_axis.first().map_or(0, |val| val.to_bits()));
        hash = mix(hash, spec.x_axis.last().map_or(0, |val| val.to_bits()));
        if let Some(fg) = spec.foreground.as_ref() {
            hash = mix(hash, fg.total_counts);
            hash = mix(hash, fg.live_time.to_bits());
            hash = mix(hash, fg.y_axis.len() as u64);
            hash = mix(hash, fg.y_axis.as_ptr() as usize as u64);
        } else {
            hash = mix(hash, 0);
        }
        if let Some(bg) = spec.background.as_ref() {
            hash = mix(hash, bg.total_counts);
            hash = mix(hash, bg.live_time.to_bits());
            hash = mix(hash, bg.y_axis.len() as u64);
            hash = mix(hash, bg.y_axis.as_ptr() as usize as u64);
        } else {
            hash = mix(hash, 0);
        }
    }
    hash
}
