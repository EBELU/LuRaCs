//! Real-time values tab: side-by-side CPS and dose-rate strip charts
//! (X inverted so newest is on the right), plus a per-device table.
//!
//! Port of `luracs/gui/tabs/real_time_values.py`. Qt's per-device `PlotDataItem`
//! and `InfiniteLine` are gone — rsplot is immediate-mode, so the plots are
//! rebuilt each frame from `cps_buffers` / `dr_buffers`. Per-device color and
//! buffer state live on the tab and are updated by `App::handle_run_manager_event`
//! when `RealTimeBuffersUpdated` / `DeviceConnected` / `DeviceRemoved` events
//! arrive.

use std::collections::HashMap;

use crate::gui::layout::{ScrollMode, SizeSpec, Split};
use crate::gui::widgets::form_grid::{MISSING_VALUE, data_table};
use crate::gui::widgets::{
    LegendEntry, apply_default_y_margins, draw_plot_legend, padded_y_bounds,
    padded_y_bounds_from_iter,
};
use crate::theme_egui::{ResolvedPlotColorsExt, ToEguiColor};
use eframe::egui::{self, Color32};
use eframe::egui_wgpu::RenderState;
use rsplot::core::items::CurveInterpolation;
use rsplot::{LineStyle, Marker, Plot1D, PlotInteractionMode, YAxis};

use luracs_core::settings::Settings;
use luracs_core::theme::{ColorRotator, ColorScheme};
use luracs_numerics::nanmean;

/// Bottom tab rendering live count-rate (CPS) and dose-rate (μSv/h) strip charts.
pub struct RealTimeValuesTab {
    cps_plot: Option<Plot1D>,
    dr_plot: Option<Plot1D>,

    /// Per-device line color, assigned on first appearance.
    colors: HashMap<String, Color32>,
    color_rotator: ColorRotator,

    /// Count-rate history buffers (counts/s) keyed by detector name.
    pub cps_buffers: HashMap<String, Vec<f64>>,
    /// Dose-rate history buffers (μSv/h) keyed by detector name.
    pub dr_buffers: HashMap<String, Vec<f64>>,
}

impl RealTimeValuesTab {
    /// Creates a new [`RealTimeValuesTab`] with retained CPS and dose-rate `Plot1D` widgets.
    pub fn new(render_state: Option<&RenderState>, scheme: ColorScheme) -> Self {
        let (cps_plot, dr_plot) = render_state.map_or((None, None), |rs| {
            // IDs 0x3001 / 0x3002 — distinct from the spectrum (0x0000+h)
            // and spectrogram (0x2001/0x2002) plot ids.
            let mut cps_plot = Plot1D::new(rs, 0x3001);
            apply_default_y_margins(&mut cps_plot);
            cps_plot.set_auto_reset_zoom(false);
            cps_plot.set_graph_x_label("Time [s]");
            cps_plot.set_graph_y_label("CPS", YAxis::Left);
            cps_plot.plot_mut().x_inverted = true;
            cps_plot.set_x_min_pos(Some(0.0));
            cps_plot.set_interaction_mode(PlotInteractionMode::Select);

            let mut dr_plot = Plot1D::new(rs, 0x3002);
            apply_default_y_margins(&mut dr_plot);
            dr_plot.set_auto_reset_zoom(false);
            dr_plot.set_graph_x_label("Time [s]");
            dr_plot.set_graph_y_label("Dose Rate [μSv/h]", YAxis::Left);
            dr_plot.plot_mut().x_inverted = true;
            dr_plot.set_x_min_pos(Some(0.0));
            dr_plot.set_interaction_mode(PlotInteractionMode::Select);

            cps_plot
                .plot_mut()
                .set_scroll_zoom_axes_override(Some((false, false)));
            cps_plot
                .plot_mut()
                .set_pan_axes_override(Some((false, false)));

            dr_plot
                .plot_mut()
                .set_scroll_zoom_axes_override(Some((false, false)));
            dr_plot
                .plot_mut()
                .set_pan_axes_override(Some((false, false)));

            (Some(cps_plot), Some(dr_plot))
        });

        Self::with_plots(cps_plot, dr_plot, scheme)
    }
    /// Applies updated plot colors to the retained CPS and dose-rate plots.
    pub fn retheme(&mut self, colors: &luracs_core::theme::ResolvedPlotColors) {
        if let Some(plot) = &mut self.cps_plot {
            colors.apply_to(plot);
        }
        if let Some(plot) = &mut self.dr_plot {
            colors.apply_to(plot);
        }
    }

    /// Switches the per-device line color palette and clears cached color assignments.
    pub fn set_color_scheme(&mut self, scheme: ColorScheme) {
        self.color_rotator = ColorRotator::new(scheme);
        self.colors.clear();
    }

    /// Initializes empty CPS and dose-rate buffers and assigns a line color for `name`.
    pub fn device_connected(&mut self, name: &str) {
        self.ensure_color(name);
        self.cps_buffers.entry(name.to_string()).or_default();
        self.dr_buffers.entry(name.to_string()).or_default();
    }

    /// Drops cached color and time-series buffers when detector `name` disconnects.
    pub fn device_removed(&mut self, name: &str) {
        self.colors.remove(name);
        self.cps_buffers.remove(name);
        self.dr_buffers.remove(name);
    }

    /// Replaces the CPS (counts/s) and dose-rate (μSv/h) history buffers for detector `name`.
    pub fn update_buffers(&mut self, name: &str, cps: Vec<f64>, dr: Vec<f64>) {
        self.ensure_color(name);
        self.cps_buffers.insert(name.to_string(), cps);
        self.dr_buffers.insert(name.to_string(), dr);
    }

    /// Renders the side-by-side CPS and dose-rate strip charts and summary statistics table.
    ///
    /// # Panics
    ///
    /// Panics only if computing fallback Y-axis padding for finite default ranges fails
    /// (infallible in practice).
    pub fn render(&mut self, ui: &mut egui::Ui, show_mean_lines: bool, settings: &Settings) {
        let queue_len = settings.real_time.values_buffer_length;
        let dt = settings.scanning.update_loop_delay_s;
        let x_max = queue_len as f64 * dt;

        // X axis: time-ago, i.e. [(n-1)*dt, ..., dt, 0]. Oldest value at
        // index 0 (left edge after X inversion), newest at index n-1
        // (right edge).
        let x_axis: Vec<f64> = (0..queue_len)
            .map(|i| (queue_len - 1 - i) as f64 * dt)
            .collect();

        // Ensure every device with a buffer has a color (safety net in case
        // an update arrived before its `DeviceConnected` event was drained).
        // `collect()` releases the immutable borrow on `self` before `ensure_color(&mut self)`.
        #[allow(clippy::needless_collect)]
        for name in self.cps_buffers.keys().cloned().collect::<Vec<_>>() {
            self.ensure_color(&name);
        }
        #[allow(clippy::needless_collect)]
        for name in self.dr_buffers.keys().cloned().collect::<Vec<_>>() {
            self.ensure_color(&name);
        }

        // Shared Y limits across all devices with ±15% padding.
        let (cps_lo, cps_hi) = padded_y_bounds_from_iter(
            self.cps_buffers
                .values()
                .flat_map(|b| b.iter().copied())
                .filter(|v| v.is_finite())
                .map(|v| v.max(-1.0)),
            false,
        )
        .unwrap_or_else(|| padded_y_bounds(0.0, 1.0, false).unwrap());
        let (dr_lo, dr_hi) = padded_y_bounds_from_iter(
            self.dr_buffers
                .values()
                .flat_map(|b| b.iter().copied())
                .filter(|v| v.is_finite())
                .map(|v| v.max(-1.0)),
            false,
        )
        .unwrap_or_else(|| padded_y_bounds(0.0, 0.01, false).unwrap());

        // Pin the view. X is fixed (0..x_max) so the scroll window is
        // stable; Y auto-fits the data each frame with ±15% padding.
        if let Some(plot) = &mut self.cps_plot {
            plot.plot_mut().limits = (0.0, x_max, cps_lo, cps_hi);
        }
        if let Some(plot) = &mut self.dr_plot {
            plot.plot_mut().limits = (0.0, x_max, dr_lo, dr_hi);
        }

        // Split borrows so the closures can each take a disjoint field.
        let cps_plot = &mut self.cps_plot;
        let dr_plot = &mut self.dr_plot;
        let colors = &self.colors;
        let cps_bufs = &self.cps_buffers;
        let dr_bufs = &self.dr_buffers;

        // Two plots share ~2/3 of the row; table gets the remaining ~1/3.
        Split::horizontal("realtime_values_split")
            .resizable(true)
            .pane(
                SizeSpec::Fraction {
                    ratio: 0.66,
                    min: 300.0,
                    max: None,
                },
                ScrollMode::None,
                |ui| {
                    Split::horizontal("realtime_plots_split")
                        .resizable(true)
                        .pane(SizeSpec::Fill { min: 0.0 }, ScrollMode::None, |ui| {
                            if let Some(plot) = cps_plot {
                                draw_strip_plot(
                                    plot,
                                    &x_axis,
                                    cps_bufs,
                                    colors,
                                    show_mean_lines,
                                    ui,
                                );
                            }
                        })
                        .pane(SizeSpec::Fill { min: 0.0 }, ScrollMode::None, |ui| {
                            if let Some(plot) = dr_plot {
                                draw_strip_plot(
                                    plot,
                                    &x_axis,
                                    dr_bufs,
                                    colors,
                                    show_mean_lines,
                                    ui,
                                );
                            }
                        })
                        .show(ui);
                },
            )
            .pane(SizeSpec::Fill { min: 200.0 }, ScrollMode::None, |ui| {
                draw_table(cps_bufs, dr_bufs, ui);
            })
            .show(ui);
    }
    fn with_plots(cps_plot: Option<Plot1D>, dr_plot: Option<Plot1D>, scheme: ColorScheme) -> Self {
        Self {
            cps_plot,
            dr_plot,
            colors: HashMap::new(),
            color_rotator: ColorRotator::new(scheme),
            cps_buffers: HashMap::new(),
            dr_buffers: HashMap::new(),
        }
    }
    fn ensure_color(&mut self, name: &str) -> Color32 {
        if let Some(&c) = self.colors.get(name) {
            return c;
        }
        let c = self.color_rotator.next_color().to_egui();
        self.colors.insert(name.to_string(), c);
        c
    }
}

// ---------------------------------------------------------------------------
// Drawing helpers
// ---------------------------------------------------------------------------

fn draw_strip_plot(
    plot: &mut Plot1D,
    x_axis: &[f64],
    buffers: &HashMap<String, Vec<f64>>,
    colors: &HashMap<String, Color32>,
    show_mean_lines: bool,
    ui: &mut egui::Ui,
) {
    plot.clear();

    // Stable iteration order so the plot looks consistent frame-to-frame.
    let mut names: Vec<&String> = buffers.keys().collect();
    names.sort();

    let mut legend_entries: Vec<LegendEntry> = Vec::with_capacity(names.len());

    for name in names {
        let color = colors.get(name).copied().unwrap_or(Color32::LIGHT_BLUE);
        let Some(buf) = buffers.get(name) else {
            continue;
        };
        if buf.is_empty() {
            continue;
        }

        // Python: np.clip(cps_buffer, -1, None) — floor at -1 so small
        // negative spikes from uncertainty are visible but deep negatives
        // aren't.
        let clipped: Vec<f64> = buf.iter().map(|&v| v.max(-1.0)).collect();

        // Buffer is [oldest, ..., newest]. Our x_axis is likewise
        // [(n-1)*dt, ..., 0] so oldest gets the largest x. Skip NaN.
        let pairs: Vec<[f64; 2]> = x_axis
            .iter()
            .zip(clipped.iter())
            .filter(|&(_, &y)| y.is_finite())
            .map(|(&x, &y)| [x, y])
            .collect();
        if pairs.is_empty() {
            continue;
        }

        let xs: Vec<f64> = pairs.iter().map(|p| p[0]).collect();
        let ys: Vec<f64> = pairs.iter().map(|p| p[1]).collect();
        plot.add_curve_with_legend_and_interpolation(
            &xs,
            &ys,
            color,
            name,
            CurveInterpolation::Linear,
        );
        legend_entries.push(LegendEntry::solid(name.clone(), color));

        // Mean line (dashed, same color) when enabled.
        if show_mean_lines
            && let Some(mean) = nanmean(&clipped)
            && mean.is_finite()
        {
            let mut m = Marker::hline(mean)
                .with_line_style(LineStyle::Dashed)
                .with_line_width(1.0)
                .with_draggable(false);
            m.color = color;
            plot.add_marker_data(&m);
        }
    }

    let response = plot.show(ui);
    draw_plot_legend(ui, response.transform.area, &legend_entries);
}

fn draw_table(
    cps_buffers: &HashMap<String, Vec<f64>>,
    dr_buffers: &HashMap<String, Vec<f64>>,
    ui: &mut egui::Ui,
) {
    data_table(ui, "realtime_values_table", None, |ui| {
        ui.strong("Device");
        ui.strong("Count Rate\n[s⁻¹]");
        ui.strong("Dose Rate\n[μSv/h]");
        ui.end_row();

        let mut names: Vec<&String> = cps_buffers.keys().collect();
        names.sort();
        for name in names {
            // Python: cps_array[-1] / dr_array[-1] — the most
            // recent sample.
            let cps = cps_buffers
                .get(name)
                .and_then(|v| v.last())
                .copied()
                .unwrap_or(f64::NAN);
            let dr = dr_buffers
                .get(name)
                .and_then(|v| v.last())
                .copied()
                .unwrap_or(f64::NAN);

            ui.label(name);
            ui.monospace(format_cell(cps, 2));
            ui.monospace(format_cell(dr, 3));
            ui.end_row();
        }
    });
}

fn format_cell(v: f64, decimals: usize) -> String {
    if v.is_finite() {
        format!("{:.*}", decimals, v)
    } else {
        MISSING_VALUE.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    #[test]
    fn test_real_time_values_table_and_format_cell() {
        assert_eq!(format_cell(12.3456, 2), "12.35");
        assert_eq!(format_cell(0.5678, 3), "0.568");
        assert_eq!(format_cell(f64::NAN, 2), "—");
        assert_eq!(format_cell(f64::INFINITY, 2), "—");

        let mut cps = HashMap::new();
        let mut dr = HashMap::new();
        cps.insert("DetA".to_string(), vec![1.0, 25.5]);
        dr.insert("DetA".to_string(), vec![0.1, 0.25]);
        cps.insert("DetEmpty".to_string(), vec![]);
        dr.insert("DetEmpty".to_string(), vec![]);

        type BufMap = HashMap<String, Vec<f64>>;

        let mut harness = Harness::builder()
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (cps, dr): &mut (BufMap, BufMap)| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    draw_table(cps, dr, ui);
                },
                (cps, dr),
            );
        harness.run();
        assert!(harness.query_by_label("DetA").is_some());
        assert!(harness.query_by_label("25.50").is_some());
        assert!(harness.query_by_label("0.250").is_some());
        assert!(harness.query_by_label("DetEmpty").is_some());
        assert!(harness.query_all_by_label("—").next().is_some());
    }
}
