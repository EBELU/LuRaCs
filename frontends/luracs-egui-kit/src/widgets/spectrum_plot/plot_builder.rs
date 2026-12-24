//! `rsplot::Plot1D` curve submission, axis configuration, and vertical marker rendering.

use eframe::egui::Color32;
use luracs_core::settings::Settings;
use luracs_core::{RoiManager, SpectrumManager};
use luracs_domain::{Spectrum, SpectrumData};
use rsplot::core::items::CurveInterpolation;
use rsplot::{CurveSpec, LineStyle, Plot1D, YAxis};

use super::curves::{BandData, CurveData, MarkerData, RoiCurveGroup};
use super::math::sorted_visible_spectra;
use super::{BkgDisplayMode, SpectrumPlotState, UncertaintyBandMode};
use crate::theme_egui::Tokens;
use crate::widgets::{VLine, add_vline};

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;

pub(super) struct PlotRebuildInput<'label> {
    pub(super) allow_negative_y: bool,
    pub(super) bg_curves: Vec<CurveData>,
    pub(super) bg_dashed_curves: Vec<CurveData>,
    pub(super) log: bool,
    pub(super) markers: Vec<MarkerData>,
    pub(super) primary_curves: Vec<CurveData>,
    pub(super) reset_pending: bool,
    pub(super) roi_curves: Vec<RoiCurveGroup>,
    pub(super) uncertainty_bands: Vec<BandData>,
    pub(super) y_bottom: f64,
    pub(super) y_label: &'label str,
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

pub(super) fn apply_y_axis_lock(plot_widget: &mut Plot1D, locked: bool) {
    let plot = plot_widget.plot_mut();
    if locked {
        plot.set_scroll_zoom_axes_override(Some((true, false)));
        plot.set_pan_axes_override(Some((true, false)));
    } else {
        plot.set_scroll_zoom_axes_override(None);
        plot.set_pan_axes_override(None);
    }
}

fn fnv_bytes(mut hash: u64, bytes: &[u8]) -> u64 {
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    fnv_u64(hash, bytes.len() as u64)
}

fn fnv_color(hash: u64, color: Color32) -> u64 {
    let [red, green, blue, alpha] = color.to_array();
    let packed = u32::from_le_bytes([red, green, blue, alpha]);
    fnv_u64(hash, u64::from(packed))
}

const fn fnv_u64(mut hash: u64, value: u64) -> u64 {
    hash ^= value;
    hash.wrapping_mul(FNV_PRIME)
}

fn hash_spectrum_data(mut hash: u64, data: Option<&SpectrumData>) -> u64 {
    let Some(data) = data else {
        return fnv_u64(hash, 0);
    };
    hash = fnv_u64(hash, 1);
    hash = fnv_u64(hash, data.channels as u64);
    hash = fnv_u64(hash, data.total_counts);
    hash = fnv_u64(hash, data.live_time.to_bits());
    hash = fnv_u64(hash, data.real_time.map_or(0, f64::to_bits));
    hash = fnv_u64(hash, data.y_axis.as_ptr() as usize as u64);
    hash = fnv_u64(hash, data.y_axis.first().map_or(0, |val| val.to_bits()));
    fnv_u64(hash, data.y_axis.last().map_or(0, |val| val.to_bits()))
}

fn hash_spectrum_rois(mut hash: u64, spec: &Spectrum) -> u64 {
    let mut roi_tags: Vec<&String> = spec.rois.keys().collect();
    roi_tags.sort();
    hash = fnv_u64(hash, roi_tags.len() as u64);
    for tag in roi_tags {
        let Some(roi) = spec.rois.get(tag) else {
            continue;
        };
        hash = fnv_bytes(hash, roi.tag.as_bytes());
        hash = fnv_u64(hash, roi.roi_bound.0.to_bits());
        hash = fnv_u64(hash, roi.roi_bound.1.to_bits());
        hash = fnv_u64(hash, roi.region_bound.0.to_bits());
        hash = fnv_u64(hash, roi.region_bound.1.to_bits());
        hash = fnv_u64(hash, roi.fit_type as u64);
        hash = fnv_u64(hash, roi.bkg_type as u64);
        if let Some(fit) = &roi.fit {
            hash = fnv_u64(hash, 1);
            hash = fnv_u64(hash, fit.amplitude().to_bits());
            hash = fnv_u64(hash, fit.mu().to_bits());
            hash = fnv_u64(hash, fit.sigma().to_bits());
            hash = fnv_u64(hash, fit.peak_area.to_bits());
        } else {
            hash = fnv_u64(hash, 0);
        }
    }
    hash
}

/// Computes a fast `O(S + R)` fingerprint covering every input that affects
/// `rsplot` curves, markers, or the combined legend.
#[expect(
    clippy::too_many_arguments,
    reason = "fingerprint combines plot state, managers, settings, tokens, and resolved axis flags"
)]
pub(super) fn compute_plot_fingerprint(
    state: &SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: &RoiManager,
    settings: &Settings,
    tokens: &Tokens,
    is_signed: bool,
    effective_log: bool,
    y_bottom: f64,
    y_label: &str,
) -> u64 {
    let mut hash = FNV_OFFSET;
    let bkg_mode_tag = match state.bkg_mode {
        BkgDisplayMode::None => 0_u64,
        BkgDisplayMode::Overlay => 1_u64,
        BkgDisplayMode::Subtract => 2_u64,
    };
    let band_tag = match state.uncertainty_band {
        UncertaintyBandMode::Hidden => 0_u64,
        UncertaintyBandMode::Visible => 1_u64,
    };
    hash = fnv_u64(hash, bkg_mode_tag);
    hash = state.bkg_options.mix_fingerprint(hash);
    hash = fnv_u64(hash, u64::from(state.cps));
    hash = fnv_u64(hash, u64::from(effective_log));
    hash = fnv_u64(hash, u64::from(is_signed));
    hash = fnv_u64(hash, band_tag);
    hash = fnv_u64(hash, u64::from(state.is_cursor_enabled()));
    if state.is_cursor_enabled() {
        hash = fnv_u64(hash, state.cursor_x.to_bits());
    }
    hash = fnv_u64(hash, u64::from(settings.plotting.pen));
    hash = fnv_u64(hash, u64::from(settings.plotting.brush));
    hash = fnv_u64(hash, y_bottom.to_bits());
    hash = fnv_bytes(hash, y_label.as_bytes());
    hash = fnv_color(hash, tokens.colors.text.primary);
    hash = fnv_color(hash, tokens.colors.text.muted);
    hash = fnv_color(hash, tokens.colors.accent.accent);
    hash = fnv_color(hash, tokens.colors.status.warning);
    hash = fnv_color(hash, tokens.colors.status.success);

    if let Some(norm) = &state.norm_roi {
        hash = fnv_bytes(hash, norm.as_bytes());
    }
    if let Some((lo, hi)) = state.norm_drag_bound {
        hash = fnv_u64(hash, lo.to_bits());
        hash = fnv_u64(hash, hi.to_bits());
    }
    hash = fnv_u64(hash, roi_manager.groupings().len() as u64);

    for &(energy, is_xray, line_height) in &state.cursor_emission_lines {
        hash = fnv_u64(hash, energy.to_bits());
        hash = fnv_u64(hash, u64::from(is_xray));
        hash = fnv_u64(hash, u64::from(line_height.map_or(0_u32, f32::to_bits)));
    }

    let mut feature_keys: Vec<&String> = state.feature_lines.keys().collect();
    feature_keys.sort();
    for key in feature_keys {
        if let Some(line) = state.feature_lines.get(key) {
            hash = fnv_bytes(hash, key.as_bytes());
            hash = fnv_u64(hash, line.value.to_bits());
            hash = fnv_color(hash, line.color);
        }
    }

    let mut selected_nuclides: Vec<_> = spectrum_manager
        .nuclide_library
        .selected()
        .iter()
        .copied()
        .collect();
    selected_nuclides.sort_by_key(|id| (id.a(), id.z()));
    if !selected_nuclides.is_empty() {
        hash = fnv_u64(hash, state.x_range.0.to_bits());
        hash = fnv_u64(hash, state.x_range.1.to_bits());
        for nid in selected_nuclides {
            hash = fnv_u64(hash, u64::from(nid.a()));
            hash = fnv_u64(hash, u64::from(nid.z()));
        }
    }

    let visible = sorted_visible_spectra(state, spectrum_manager);
    hash = fnv_u64(hash, visible.len() as u64);
    for (name, spec) in visible {
        hash = fnv_bytes(hash, name.as_bytes());
        hash = fnv_u64(hash, u64::from(spec.fit_rois));
        hash = fnv_u64(hash, u64::from(spec.calibrated));
        hash = fnv_bytes(hash, &spec.color_foreground.to_array());
        hash = fnv_bytes(hash, &spec.color_background.to_array());
        hash = fnv_u64(hash, spec.x_axis.len() as u64);
        hash = fnv_u64(hash, spec.x_axis.first().map_or(0, |val| val.to_bits()));
        hash = fnv_u64(hash, spec.x_axis.last().map_or(0, |val| val.to_bits()));
        hash = hash_spectrum_data(hash, spec.foreground.as_ref());
        hash = hash_spectrum_data(hash, spec.background.as_ref());
        hash = hash_spectrum_rois(hash, spec);
    }

    hash
}

pub(super) fn configure_and_rebuild_plot(plot: &mut Plot1D, input: PlotRebuildInput<'_>) {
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
