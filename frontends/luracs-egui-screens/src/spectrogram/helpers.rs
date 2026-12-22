//! Pure computation helpers for the spectrogram screen: energy-axis calibration,
//! square-pixel waterfall geometry, ROI hit-testing, and formatting.

use std::collections::HashMap;

use egui_histogram_lut::HistogramLutState;
use luracs_core::SpectrogramRoi;
use luracs_core::spectrogram::WrappedSpectrogramData;
use luracs_domain::Edge;
use luracs_domain::datetime;
use luracs_numerics::polyval;
use ndarray::Array1;

use super::{MIN_SG_ROI_WIDTH, ROI_GRAB_PX, SgRoiInteraction};

#[derive(Clone, Copy)]
struct ChannelColumn {
    channels: usize,
    col: usize,
    n_rows: usize,
    pad_rows: usize,
}

impl ChannelColumn {
    fn apply_z_score(self, data: &mut [f32], mean: f64, inv_std: f64) -> (f32, f32) {
        let mut min_z = f32::INFINITY;
        let mut max_z = f32::NEG_INFINITY;
        for row in 0..self.n_rows {
            if let Some(cell) = data.get_mut(self.cell_index(row)) {
                let val = f64::from(*cell);
                let z_val = if val.is_finite() {
                    crate::f64_to_f32((val - mean) * inv_std)
                } else {
                    0.0_f32
                };
                *cell = z_val;
                min_z = min_z.min(z_val);
                max_z = max_z.max(z_val);
            }
        }
        (min_z, max_z)
    }

    const fn cell_index(self, row: usize) -> usize {
        self.pad_rows
            .saturating_add(row)
            .saturating_mul(self.channels)
            .saturating_add(self.col)
    }

    fn mean_and_count(self, data: &[f32]) -> (f64, usize) {
        let mut sum = 0.0_f64;
        let mut count = 0_usize;
        for row in 0..self.n_rows {
            if let Some(&raw) = data.get(self.cell_index(row)) {
                let val = f64::from(raw);
                if val.is_finite() {
                    sum += val;
                    count = count.saturating_add(1);
                }
            }
        }
        let mean = if count > 0 {
            sum / crate::usize_to_f64(count)
        } else {
            0.0_f64
        };
        (mean, count)
    }

    fn std_dev(self, data: &[f32], mean: f64, count: usize) -> f64 {
        let mut sq_sum = 0.0_f64;
        for row in 0..self.n_rows {
            if let Some(&raw) = data.get(self.cell_index(row)) {
                let val = f64::from(raw);
                if val.is_finite() {
                    let diff = val - mean;
                    sq_sum = diff.mul_add(diff, sq_sum);
                }
            }
        }
        let denom = crate::usize_to_f64(count).min(crate::usize_to_f64(self.n_rows));
        (sq_sum / denom).sqrt()
    }

    fn zero_out(self, data: &mut [f32]) {
        for row in 0..self.n_rows {
            if let Some(cell) = data.get_mut(self.cell_index(row)) {
                *cell = 0.0_f32;
            }
        }
    }
}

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
        0.0_f64
    };
    let vmax = if max_val.is_finite() {
        f64::from(max_val).max(vmin + 1.0_f64)
    } else {
        vmin + 1.0_f64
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

pub(super) fn energy_axis(packet: &WrappedSpectrogramData) -> Option<Array1<f64>> {
    let coeffs = &packet.calibration_coefficients;
    if coeffs.is_empty() {
        return None;
    }
    let concat = crate::usize_to_f64(packet.concat.max(1));
    let channels = packet.spect_channels;
    Some(Array1::from_iter((0..channels).map(|ch_idx| {
        polyval(coeffs, crate::usize_to_f64(ch_idx) * concat)
    })))
}

/// Shared calibrated X-axis extent `(x_origin, x_scale, x_end)` for both the
/// bar plot and the waterfall image.
pub(super) fn energy_x_extent(packet: &WrappedSpectrogramData) -> (f64, f64, f64) {
    let channels = packet.spect_channels.max(1);
    if let Some(x_axis) = energy_axis(packet)
        && x_axis.len() >= 2
        && let (Some(&e0), Some(&e_last)) = (x_axis.first(), x_axis.last())
    {
        let step = (e_last - e0) / crate::usize_to_f64(x_axis.len().saturating_sub(1));
        if step.is_finite() && step > 0.0_f64 {
            // NOTE: half-bin energy padding (`±0.5 * step`) aligns centered
            // histogram bars with waterfall image column edges.
            return (
                0.5_f64.mul_add(-step, e0),
                step,
                0.5_f64.mul_add(step, e_last),
            );
        }
    }
    (0.0_f64, 1.0_f64, crate::usize_to_f64(channels))
}

pub(super) fn epoch_to_local_string(ts: f64) -> String {
    datetime::from_unix_secs(crate::f64_to_i64_saturating(ts))
        .map_or_default(|dt| dt.strftime("%Y-%m-%d %H:%M:%S").to_string())
}

pub(super) fn format_dose(dose: f64) -> (f64, &'static str) {
    if dose < 5e-1_f64 {
        (dose * 1e3_f64, "nSv")
    } else if dose > 5e2_f64 {
        (dose * 1e-3_f64, "mSv")
    } else {
        (dose, "uSv")
    }
}

pub(super) fn format_duration(seconds: f64) -> String {
    if seconds <= 0.0_f64 {
        return "0".into();
    }
    let total = crate::f64_to_u64_saturating(seconds.floor());
    let hours = total / 3600;
    let mins = (total % 3600) / 60;
    let secs = total % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{secs:02}")
    } else {
        format!("{mins}:{secs:02}")
    }
}

pub(super) fn format_duration_secs(seconds: f64) -> String {
    format_duration(seconds)
}

pub(super) fn format_y_timestamp(ts: f64, show_date: bool) -> String {
    if ts <= 0.0_f64 || !ts.is_finite() {
        return String::new();
    }
    let fmt = if show_date {
        "%H:%M:%S\n%m-%d"
    } else {
        "%H:%M:%S"
    };
    datetime::from_unix_secs(crate::f64_to_i64_saturating(ts))
        .map_or_default(|dt| dt.strftime(fmt).to_string())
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

    best_edge.map_or_else(
        || best_interior.map(|(_, tag)| (tag, None)),
        |(_, tag, edge)| Some((tag, Some(edge))),
    )
}

/// Compute the total waterfall texture height in rows so the image is padded
/// to at least the number of square pixels needed to fill the plot viewport
/// at full X extent.
pub(super) fn padded_waterfall_rows(
    n_rows: usize,
    channels: usize,
    plot_size: (f64, f64),
) -> usize {
    let (width, height) = plot_size;
    let min_rows = if width.is_finite()
        && height.is_finite()
        && width > 0.0_f64
        && height > 0.0_f64
        && channels > 0
    {
        crate::f64_to_usize_saturating(
            (crate::usize_to_f64(channels) * (height / width))
                .ceil()
                .max(1.0_f64),
        )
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
    let (width, height) = plot_size;
    if !width.is_finite()
        || !height.is_finite()
        || width <= 0.0_f64
        || height <= 0.0_f64
        || !x_scale.is_finite()
        || x_scale <= 0.0_f64
        || !y_len.is_finite()
        || y_len <= 0.0_f64
    {
        return (0.0_f64, y_len.max(1.0_f64));
    }

    let vis_cols = ((x_vis.1 - x_vis.0).abs() / x_scale).max(1e-6_f64);
    let target_y_span = (vis_cols * (height / width)).clamp(1e-6_f64, y_len);

    let pinned_to_top =
        anchor_top || current_y.is_none_or(|(lo, hi)| (hi.max(lo) - prev_y_len).abs() < 1e-3_f64);
    if pinned_to_top {
        return ((y_len - target_y_span).max(0.0_f64), y_len);
    }

    let (cur_lo, cur_hi) = current_y.unwrap_or((0.0_f64, y_len));
    let y_center = f64::midpoint(cur_lo, cur_hi);
    let half_span = 0.5_f64 * target_y_span;
    let mut new_lo = y_center - half_span;
    let mut new_hi = y_center + half_span;
    if new_hi > y_len {
        new_hi = y_len;
        new_lo = (y_len - target_y_span).max(0.0_f64);
    } else if new_lo < 0.0_f64 {
        new_lo = 0.0_f64;
        new_hi = target_y_span.min(y_len);
    }
    (new_lo, new_hi)
}

fn z_score_channel(data: &mut [f32], column: ChannelColumn) -> (f32, f32) {
    let (mean, count) = column.mean_and_count(data);
    if count < 2 {
        column.zero_out(data);
        return (0.0_f32, 0.0_f32);
    }
    let std_dev = column.std_dev(data, mean, count);
    if !std_dev.is_finite() || std_dev <= 0.0_f64 {
        column.zero_out(data);
        return (0.0_f32, 0.0_f32);
    }
    column.apply_z_score(data, mean, 1.0_f64 / std_dev)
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
        return (0.0_f32, 0.0_f32);
    }
    if n_rows < 2 {
        let start = pad_rows.saturating_mul(channels);
        let end = pad_rows.saturating_add(n_rows).saturating_mul(channels);
        if let Some(slice) = data.get_mut(start..end) {
            slice.fill(0.0_f32);
        }
        return (0.0_f32, 0.0_f32);
    }

    let mut min_z = f32::INFINITY;
    let mut max_z = f32::NEG_INFINITY;

    for col in 0..channels {
        let column = ChannelColumn {
            channels,
            col,
            n_rows,
            pad_rows,
        };
        let (col_min, col_max) = z_score_channel(data, column);
        min_z = min_z.min(col_min);
        max_z = max_z.max(col_max);
    }

    if min_z.is_finite() && max_z.is_finite() {
        (min_z, max_z)
    } else {
        (0.0_f32, 0.0_f32)
    }
}
