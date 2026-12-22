//! `rsplot::Plot1D` curve submission, axis configuration, and vertical marker rendering.

use rsplot::core::items::CurveInterpolation;
use rsplot::{CurveSpec, LineStyle, Plot1D, YAxis};

use super::curves::{BandData, CurveData, MarkerData, RoiCurveGroup};
use crate::widgets::{VLine, add_vline};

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
