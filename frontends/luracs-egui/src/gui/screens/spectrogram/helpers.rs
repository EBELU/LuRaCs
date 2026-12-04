use std::collections::HashMap;

use chrono::{DateTime, Local, TimeZone};
use egui_histogram_lut::HistogramLutState;
use ndarray::Array1;

use luracs_core::spectrogram::WrappedSpectrogramData;
use luracs_core::SpectrogramRoi;
use luracs_domain::Edge;
use luracs_numerics::polyval;

use super::{MIN_SG_ROI_WIDTH, ROI_GRAB_PX, SgRoiInteraction};

// ===========================================================================
// Helpers
// ===========================================================================

/// Refresh histogram samples and level bounds for the active spectrogram.
/// On first load of a spectrogram, starts at zoom-fit + Auto; afterwards
/// preserves manual zoom/levels and only updates levels while `lut_auto` is on.
/// Returns `true` when transitioning from uninitialized to initialized.
pub(super) fn apply_lut_data(
    lut_state: &mut HistogramLutState,
    lut_auto: &mut bool,
    lut_initialized: &mut bool,
    samples: &[f64],
    max_val: f32,
) -> bool {
    lut_state.set_data(samples, 48, false);
    let vmax = f64::from(max_val).max(1.0);
    lut_state.set_level_bounds(Some((0.0, vmax)));
    if !*lut_initialized {
        *lut_auto = true;
        lut_state.auto_level();
        lut_state.auto_range();
        *lut_initialized = true;
        return true;
    }
    if *lut_auto {
        lut_state.auto_level();
    }
    false
}

pub(super) fn energy_axis(p: &WrappedSpectrogramData) -> Option<Array1<f64>> {
    let coeffs = &p.calibration_coefficients;
    if coeffs.is_empty() {
        return None;
    }
    let concat = p.concat.max(1) as f64;
    let channels = p.spect_channels;
    Some(Array1::from_iter(
        (0..channels).map(|i| polyval(coeffs, i as f64 * concat)),
    ))
}

/// Shared calibrated X-axis extent `(x_origin, x_scale, x_end)` for both the
/// bar plot and the waterfall image.
pub(super) fn energy_x_extent(p: &WrappedSpectrogramData) -> (f64, f64, f64) {
    let channels = p.spect_channels.max(1);
    if let Some(x_axis) = energy_axis(p)
        && x_axis.len() >= 2
    {
        let e0 = x_axis[0];
        let e_last = x_axis[x_axis.len() - 1];
        let step = (e_last - e0) / (x_axis.len() - 1) as f64;
        if step.is_finite() && step > 0.0 {
            return (0.5f64.mul_add(-step, e0), step, 0.5f64.mul_add(step, e_last));
        }
    }
    (0.0, 1.0, channels as f64)
}

/// Hit-test spectrogram ROIs at pixel `px_x`.
///
/// Edges take priority over interior hits so narrow ROIs stay resizable.
/// Among multiple interior hits, the narrowest ROI wins so nested ROIs remain reachable.
pub(super) fn hit_test_sg_rois(
    registry: &HashMap<String, SpectrogramRoi>,
    interaction: &SgRoiInteraction,
    x_to_px: &impl Fn(f64) -> f32,
    px_x: f32,
) -> Option<(String, Option<Edge>)> {
    let mut best_edge: Option<(f32, String, Edge)> = None;
    let mut best_interior: Option<(f32, String)> = None;

    let mut tags: Vec<&String> = registry.keys().collect();
    tags.sort();

    for tag in tags {
        let Some(roi) = registry.get(tag) else {
            continue;
        };
        let (raw_lo, raw_hi) = interaction.live_override_for(tag).unwrap_or(roi.e_region);
        let lo_px = x_to_px(raw_lo.min(raw_hi));
        let hi_px = x_to_px(raw_lo.max(raw_hi));
        let (min_px, max_px) = (lo_px.min(hi_px), lo_px.max(hi_px));

        let dist_lo = (px_x - min_px).abs();
        let dist_hi = (px_x - max_px).abs();
        let (edge_dist, edge) = if dist_lo <= dist_hi {
            (dist_lo, Edge::Lower)
        } else {
            (dist_hi, Edge::Upper)
        };
        if edge_dist <= ROI_GRAB_PX
            && best_edge
                .as_ref()
                .is_none_or(|(best_d, _, _)| edge_dist < *best_d)
        {
            best_edge = Some((edge_dist, tag.clone(), edge));
        }

        if px_x > min_px && px_x < max_px {
            let width = max_px - min_px;
            if best_interior
                .as_ref()
                .is_none_or(|(best_w, _)| width < *best_w)
            {
                best_interior = Some((width, tag.clone()));
            }
        }
    }

    if let Some((_, tag, edge)) = best_edge {
        Some((tag, Some(edge)))
    } else {
        best_interior.map(|(_, tag)| (tag, None))
    }
}

/// Compute clamped `(lo, hi)` energy bounds while dragging an edge or translating an ROI.
pub(super) fn compute_sg_roi_drag_bounds(
    base_region: (f64, f64),
    edge: Option<Edge>,
    grab_x: f64,
    data_x: f64,
    x_limits: (f64, f64),
) -> (f64, f64) {
    let (lim_lo, lim_hi) = (x_limits.0.min(x_limits.1), x_limits.0.max(x_limits.1));
    let (lo, hi) = (base_region.0.min(base_region.1), base_region.0.max(base_region.1));
    match edge {
        Some(Edge::Lower) => {
            let max_lo = (hi - MIN_SG_ROI_WIDTH).max(lim_lo);
            (data_x.clamp(lim_lo, max_lo), hi)
        }
        Some(Edge::Upper) => {
            let min_hi = (lo + MIN_SG_ROI_WIDTH).min(lim_hi);
            (lo, data_x.clamp(min_hi, lim_hi))
        }
        None => {
            let width = (hi - lo).max(MIN_SG_ROI_WIDTH);
            let max_lo = (lim_hi - width).max(lim_lo);
            let new_lo = (lo + (data_x - grab_x)).clamp(lim_lo, max_lo);
            let new_hi = (new_lo + width).min(lim_hi);
            (new_lo, new_hi)
        }
    }
}

pub(super) fn epoch_to_local_string(ts: f64) -> String {
    Local
        .timestamp_opt(ts as i64, 0)
        .single()
        .map(|dt: DateTime<Local>| dt.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_default()
}

pub(super) fn format_y_timestamp(ts: f64, show_date: bool) -> String {
    if ts <= 0.0 || !ts.is_finite() {
        return String::new();
    }
    let fmt = if show_date {
        "%H:%M:%S\n%m-%d"
    } else {
        "%H:%M:%S"
    };
    Local
        .timestamp_opt(ts as i64, 0)
        .single()
        .map(|dt: DateTime<Local>| dt.format(fmt).to_string())
        .unwrap_or_default()
}

pub(super) fn format_duration(seconds: f64) -> String {
    if seconds <= 0.0 {
        return "0".into();
    }
    let s = seconds.floor() as i64;
    let h = s / 3600;
    let m = (s % 3600) / 60;
    let sec = s % 60;
    if h > 0 {
        format!("{}:{:02}:{:02}", h, m, sec)
    } else {
        format!("{}:{:02}", m, sec)
    }
}

pub(super) fn format_duration_secs(seconds: f64) -> String {
    format_duration(seconds)
}

pub(super) fn format_dose(dose: f64) -> (f64, &'static str) {
    if dose < 5e-1 {
        (dose * 1e3, "nSv")
    } else if dose > 5e2 {
        (dose * 1e-3, "mSv")
    } else {
        (dose, "uSv")
    }
}

