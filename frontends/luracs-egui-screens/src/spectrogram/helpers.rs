//! Pure computation helpers for the spectrogram screen: energy-axis calibration,
//! square-pixel waterfall geometry, ROI hit-testing, and formatting.

use std::collections::HashMap;

use egui_histogram_lut::HistogramLutState;
use luracs_domain::datetime;
use ndarray::Array1;

use luracs_core::SpectrogramRoi;
use luracs_core::spectrogram::WrappedSpectrogramData;
use luracs_domain::Edge;
use luracs_numerics::polyval;

use super::{MIN_SG_ROI_WIDTH, ROI_GRAB_PX, SgRoiInteraction};

/// Refreshes histogram samples and level bounds for the active spectrogram.
///
/// On first load of a spectrogram, starts at zoom-fit + Auto; afterwards
/// preserves manual zoom/levels and only updates levels while `lut_auto` is on.
/// Returns `true` when transitioning from uninitialized to initialized.
pub(super) fn apply_lut_data(
    lut_state: &mut HistogramLutState,
    lut_auto: &mut bool,
    lut_initialized: &mut bool,
    samples: &[f64],
    min_val: f32,
    max_val: f32,
) -> bool {
    lut_state.set_data(samples, 48, false);
    let vmin = if min_val.is_finite() {
        f64::from(min_val)
    } else {
        0.0
    };
    let vmax = if max_val.is_finite() {
        f64::from(max_val).max(vmin + 1.0)
    } else {
        vmin + 1.0
    };
    lut_state.set_level_bounds(Some((vmin, vmax)));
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

/// Standardizes each energy channel independently across the time axis (`pad_rows..pad_rows + n_rows`)
/// in-place: `z[t, c] = (x[t, c] - mean_c) / std_c`.
///
/// Channels with fewer than 2 rows or zero variance across time are set to `0.0`.
/// Returns `(min_val, max_val)` across the standardized real rows.
pub(super) fn z_score_waterfall_in_time(
    data: &mut [f32],
    pad_rows: usize,
    n_rows: usize,
    channels: usize,
) -> (f32, f32) {
    if n_rows == 0 || channels == 0 {
        return (0.0, 0.0);
    }
    if n_rows < 2 {
        let start = pad_rows * channels;
        let end = (pad_rows + n_rows) * channels;
        if end <= data.len() {
            data[start..end].fill(0.0);
        }
        return (0.0, 0.0);
    }

    let n = n_rows as f64;
    let mut min_z = f32::INFINITY;
    let mut max_z = f32::NEG_INFINITY;

    for c in 0..channels {
        let mut sum = 0.0f64;
        let mut count = 0usize;
        for r in 0..n_rows {
            let v = f64::from(data[(pad_rows + r) * channels + c]);
            if v.is_finite() {
                sum += v;
                count += 1;
            }
        }
        if count < 2 {
            for r in 0..n_rows {
                data[(pad_rows + r) * channels + c] = 0.0;
            }
            min_z = min_z.min(0.0);
            max_z = max_z.max(0.0);
            continue;
        }
        let mean = sum / (count as f64);
        let mut sq_sum = 0.0f64;
        for r in 0..n_rows {
            let v = f64::from(data[(pad_rows + r) * channels + c]);
            if v.is_finite() {
                let d = v - mean;
                sq_sum = d.mul_add(d, sq_sum);
            }
        }
        let std_dev = (sq_sum / (count as f64).min(n)).sqrt();
        if !std_dev.is_finite() || std_dev <= 0.0 {
            for r in 0..n_rows {
                data[(pad_rows + r) * channels + c] = 0.0;
            }
            min_z = min_z.min(0.0);
            max_z = max_z.max(0.0);
            continue;
        }
        let inv_std = 1.0 / std_dev;
        for r in 0..n_rows {
            let idx = (pad_rows + r) * channels + c;
            let v = f64::from(data[idx]);
            let z = if v.is_finite() {
                ((v - mean) * inv_std) as f32
            } else {
                0.0
            };
            data[idx] = z;
            if z < min_z {
                min_z = z;
            }
            if z > max_z {
                max_z = z;
            }
        }
    }

    if !min_z.is_finite() || !max_z.is_finite() {
        (0.0, 0.0)
    } else {
        (min_z, max_z)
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
    let (lo, hi) = (
        base_region.0.min(base_region.1),
        base_region.0.max(base_region.1),
    );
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
            // NOTE: half-bin energy padding (`±0.5 * step`) aligns centered
            // histogram bars with waterfall image column edges.
            return (
                0.5f64.mul_add(-step, e0),
                step,
                0.5f64.mul_add(step, e_last),
            );
        }
    }
    (0.0, 1.0, channels as f64)
}

pub(super) fn epoch_to_local_string(ts: f64) -> String {
    datetime::from_unix_secs(ts as i64)
        .map(|dt| dt.strftime("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_default()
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

pub(super) fn format_y_timestamp(ts: f64, show_date: bool) -> String {
    if ts <= 0.0 || !ts.is_finite() {
        return String::new();
    }
    let fmt = if show_date {
        "%H:%M:%S\n%m-%d"
    } else {
        "%H:%M:%S"
    };
    datetime::from_unix_secs(ts as i64)
        .map(|dt| dt.strftime(fmt).to_string())
        .unwrap_or_default()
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

/// Compute the total waterfall texture height in rows so the image is padded
/// to at least the number of square pixels needed to fill the plot viewport
/// at full X extent.
pub(super) fn padded_waterfall_rows(
    n_rows: usize,
    channels: usize,
    plot_size: (f64, f64),
) -> usize {
    let (w, h) = plot_size;
    let min_rows = if w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0 && channels > 0 {
        ((channels as f64) * (h / w)).ceil().max(1.0) as usize
    } else {
        1
    };
    n_rows.max(min_rows)
}

/// Compute Y-axis limits `(y_lo, y_hi)` within `[0.0, y_len]` that keep
/// waterfall image pixels 1:1 square (`px_per_col == px_per_row`) for the
/// current visible X range `x_vis` and plot viewport size `plot_size`.
pub(super) fn square_pixel_y_limits(
    x_vis: (f64, f64),
    x_scale: f64,
    plot_size: (f64, f64),
    y_len: f64,
    prev_y_len: f64,
    current_y: Option<(f64, f64)>,
    anchor_top: bool,
) -> (f64, f64) {
    let (w, h) = plot_size;
    if !w.is_finite()
        || !h.is_finite()
        || w <= 0.0
        || h <= 0.0
        || !x_scale.is_finite()
        || x_scale <= 0.0
        || !y_len.is_finite()
        || y_len <= 0.0
    {
        return (0.0, y_len.max(1.0));
    }

    let vis_cols = ((x_vis.1 - x_vis.0).abs() / x_scale).max(1e-6);
    let target_y_span = (vis_cols * (h / w)).clamp(1e-6, y_len);

    let pinned_to_top =
        anchor_top || current_y.is_none_or(|(lo, hi)| (hi.max(lo) - prev_y_len).abs() < 1e-3);
    if pinned_to_top {
        return ((y_len - target_y_span).max(0.0), y_len);
    }

    let (cur_lo, cur_hi) = current_y.unwrap_or((0.0, y_len));
    let y_center = 0.5 * (cur_lo + cur_hi);
    let half_span = 0.5 * target_y_span;
    let mut new_lo = y_center - half_span;
    let mut new_hi = y_center + half_span;
    if new_hi > y_len {
        new_hi = y_len;
        new_lo = (y_len - target_y_span).max(0.0);
    } else if new_lo < 0.0 {
        new_lo = 0.0;
        new_hi = target_y_span.min(y_len);
    }
    (new_lo, new_hi)
}
