//! Real-time values tab displaying side-by-side CPS and dose-rate strip charts
//! (with inverted X so the newest sample is on the right) and a per-device table.

use std::collections::HashMap;

use craft_behavior::{ColumnKey, ColumnWidth, DisplayOrder, ItemSource, Selection};
use craft_ui_contract::contract::{Bind, ColumnAlign, ColumnSpec, ShowCollection as _};
use craft_ui_widgets::list::ListRow;
use craft_ui_widgets::table::Table;
use eframe::egui::{self, Color32};
use eframe::egui_wgpu::RenderState;
use luracs_egui_kit::layout::{ScrollMode, SizeSpec, Split};
use luracs_egui_kit::theme_egui::{ResolvedPlotColorsExt as _, ToEguiColor as _};
use luracs_egui_kit::widgets::form_grid::MISSING_VALUE;
use luracs_egui_kit::widgets::{
    LegendEntry, apply_default_y_margins, draw_plot_legend, padded_y_bounds,
    padded_y_bounds_from_iter,
};
use rsplot::core::items::CurveInterpolation;
use rsplot::{LineStyle, Marker, Plot1D, PlotInteractionMode, YAxis};

use luracs_core::settings::Settings;
use luracs_core::theme::{ColorRotator, ColorScheme};
use luracs_numerics::nanmean;

const COL_CPS: ColumnKey = ColumnKey::new("cps");
const COL_DEVICE: ColumnKey = ColumnKey::new("device");
const COL_DR: ColumnKey = ColumnKey::new("dr");
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;

#[derive(Default)]
struct StripPlotCache {
    fingerprint: Option<u64>,
    legend: Vec<LegendEntry>,
}

/// Dockable tab showing live count-rate and dose-rate strip charts and a
/// latest-values table per connected detector.
pub struct RealTimeValuesTab {
    color_rotator: ColorRotator,
    /// Per-device line color assigned on first appearance.
    colors: HashMap<String, Color32>,
    /// Rolling count-rate history per device in counts/s, populated by [`Self::update_buffers`].
    pub cps_buffers: HashMap<String, Vec<f64>>,
    cps_cache: StripPlotCache,
    cps_plot: Option<Plot1D>,
    /// Rolling dose-rate history per device in µSv/h, populated by [`Self::update_buffers`].
    pub dr_buffers: HashMap<String, Vec<f64>>,
    dr_cache: StripPlotCache,
    dr_plot: Option<Plot1D>,
}

impl std::fmt::Debug for RealTimeValuesTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RealTimeValuesTab")
            .field("cps_buffers", &self.cps_buffers)
            .field("dr_buffers", &self.dr_buffers)
            .field("colors", &self.colors)
            .finish_non_exhaustive()
    }
}

impl RealTimeValuesTab {
    /// Registers a newly connected device, assigning it a persistent plot color
    /// and empty rate buffers.
    pub fn device_connected(&mut self, name: &str) {
        self.ensure_color(name);
        self.cps_buffers.entry(name.to_owned()).or_default();
        self.dr_buffers.entry(name.to_owned()).or_default();
    }

    /// Removes a disconnected device's color assignment and rolling buffers.
    pub fn device_removed(&mut self, name: &str) {
        self.colors.remove(name);
        self.cps_buffers.remove(name);
        self.dr_buffers.remove(name);
    }

    fn ensure_color(&mut self, name: &str) -> Color32 {
        ensure_color_entry(&mut self.colors, &mut self.color_rotator, name)
    }

    /// Creates a new real-time values tab with optional GPU-backed CPS and
    /// dose-rate strip charts.
    #[must_use]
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
            cps_plot.set_x_min_pos(Some(0.0_f64));
            cps_plot.set_interaction_mode(PlotInteractionMode::Pan);

            let mut dr_plot = Plot1D::new(rs, 0x3002);
            apply_default_y_margins(&mut dr_plot);
            dr_plot.set_auto_reset_zoom(false);
            dr_plot.set_graph_x_label("Time [s]");
            dr_plot.set_graph_y_label("Dose Rate [μSv/h]", YAxis::Left);
            dr_plot.plot_mut().x_inverted = true;
            dr_plot.set_x_min_pos(Some(0.0_f64));
            dr_plot.set_interaction_mode(PlotInteractionMode::Pan);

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

    /// Renders the CPS and dose-rate strip charts alongside the latest-values table.
    pub fn render(&mut self, ui: &mut egui::Ui, show_mean_lines: bool, settings: &Settings) {
        let queue_len = settings.real_time.values_buffer_length;
        let dt_secs = settings.scanning.update_loop_delay_s;
        let x_max = usize_to_f64(queue_len) * dt_secs;

        // X axis: time-ago, i.e. [(n-1)*dt, ..., dt, 0]. Oldest value at
        // index 0 (left edge after X inversion), newest at index n-1
        // (right edge).
        let x_axis: Vec<f64> = (0..queue_len)
            .map(|idx| usize_to_f64(queue_len.saturating_sub(1).saturating_sub(idx)) * dt_secs)
            .collect();

        // Ensure every device with a buffer has a color (safety net in case
        // an update arrived before its `DeviceConnected` event was drained).
        let mut device_names: Vec<String> = self
            .cps_buffers
            .keys()
            .chain(self.dr_buffers.keys())
            .cloned()
            .collect();
        device_names.sort();
        device_names.dedup();
        for name in &device_names {
            ensure_color_entry(&mut self.colors, &mut self.color_rotator, name);
        }

        // Shared Y limits across all devices with ±15% padding.
        let (cps_lo, cps_hi) = padded_y_bounds_from_iter(
            self.cps_buffers
                .values()
                .flat_map(|buf| buf.iter().copied())
                .filter(|val| val.is_finite())
                .map(|val| val.max(-1.0)),
            false,
        )
        .unwrap_or_else(|| padded_y_bounds(0.0, 1.0, false).unwrap_or((-0.15_f64, 1.15_f64)));
        let (dr_lo, dr_hi) = padded_y_bounds_from_iter(
            self.dr_buffers
                .values()
                .flat_map(|buf| buf.iter().copied())
                .filter(|val| val.is_finite())
                .map(|val| val.max(-1.0)),
            false,
        )
        .unwrap_or_else(|| {
            padded_y_bounds(0.0, 0.01, false).unwrap_or((-0.001_5_f64, 0.011_5_f64))
        });

        // Pin the view. X is fixed (0..x_max) so the scroll window is
        // stable; Y auto-fits the data each frame with ±15% padding.
        if let Some(plot) = &mut self.cps_plot {
            plot.plot_mut().limits = (0.0_f64, x_max, cps_lo, cps_hi);
        }
        if let Some(plot) = &mut self.dr_plot {
            plot.plot_mut().limits = (0.0_f64, x_max, dr_lo, dr_hi);
        }

        // Split borrows so the closures can each take a disjoint field.
        let cps_plot = &mut self.cps_plot;
        let cps_cache = &mut self.cps_cache;
        let dr_plot = &mut self.dr_plot;
        let dr_cache = &mut self.dr_cache;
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
                |plots_ui| {
                    Split::horizontal("realtime_plots_split")
                        .resizable(true)
                        .pane(SizeSpec::Fill { min: 0.0 }, ScrollMode::None, |cps_ui| {
                            if let Some(plot) = cps_plot {
                                draw_strip_plot(
                                    plot,
                                    cps_cache,
                                    &x_axis,
                                    cps_bufs,
                                    colors,
                                    show_mean_lines,
                                    cps_ui,
                                );
                            }
                        })
                        .pane(SizeSpec::Fill { min: 0.0 }, ScrollMode::None, |dr_ui| {
                            if let Some(plot) = dr_plot {
                                draw_strip_plot(
                                    plot,
                                    dr_cache,
                                    &x_axis,
                                    dr_bufs,
                                    colors,
                                    show_mean_lines,
                                    dr_ui,
                                );
                            }
                        })
                        .show(plots_ui);
                },
            )
            .pane(
                SizeSpec::Fill { min: 200.0 },
                ScrollMode::None,
                |table_ui| {
                    draw_table(cps_bufs, dr_bufs, table_ui);
                },
            )
            .show(ui);
    }

    /// Applies updated plot theme colors to the CPS and dose-rate plots.
    pub fn retheme(&mut self, colors: &luracs_core::theme::ResolvedPlotColors) {
        if let Some(plot) = &mut self.cps_plot {
            colors.apply_to(plot);
        }
        if let Some(plot) = &mut self.dr_plot {
            colors.apply_to(plot);
        }
    }

    /// Replaces the device color palette and clears cached color assignments.
    pub fn set_color_scheme(&mut self, scheme: ColorScheme) {
        self.color_rotator = ColorRotator::new(scheme);
        self.colors.clear();
    }

    /// Replaces the rolling CPS and dose-rate history buffers for `name`.
    pub fn update_buffers(&mut self, name: &str, cps: Vec<f64>, dr: Vec<f64>) {
        self.ensure_color(name);
        self.cps_buffers.insert(name.to_owned(), cps);
        self.dr_buffers.insert(name.to_owned(), dr);
    }

    fn with_plots(cps_plot: Option<Plot1D>, dr_plot: Option<Plot1D>, scheme: ColorScheme) -> Self {
        Self {
            cps_buffers: HashMap::new(),
            cps_cache: StripPlotCache::default(),
            dr_buffers: HashMap::new(),
            dr_cache: StripPlotCache::default(),
            color_rotator: ColorRotator::new(scheme),
            colors: HashMap::new(),
            cps_plot,
            dr_plot,
        }
    }
}

struct RealTimeSource<'slice>(&'slice [String]);

impl DisplayOrder<String> for RealTimeSource<'_> {
    fn index_of(&self, key: &String) -> Option<usize> {
        self.0.iter().position(|name| name == key)
    }

    fn key(&self, at: usize) -> String {
        self.0.get(at).cloned().unwrap_or_default()
    }

    fn len(&self) -> usize {
        self.0.len()
    }

    fn text(&self, at: usize) -> Option<std::borrow::Cow<'_, str>> {
        self.0
            .get(at)
            .map(|name| std::borrow::Cow::Borrowed(name.as_str()))
    }
}

impl ItemSource<String> for RealTimeSource<'_> {}

fn draw_strip_plot(
    plot: &mut Plot1D,
    cache: &mut StripPlotCache,
    x_axis: &[f64],
    buffers: &HashMap<String, Vec<f64>>,
    colors: &HashMap<String, Color32>,
    show_mean_lines: bool,
    ui: &mut egui::Ui,
) {
    // Stable iteration order so the plot looks consistent frame-to-frame.
    let mut names: Vec<&String> = buffers.keys().collect();
    names.sort();

    let fallback_color = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
        .colors
        .accent
        .accent;
    let fingerprint = strip_plot_fingerprint(
        x_axis,
        &names,
        buffers,
        colors,
        fallback_color,
        show_mean_lines,
    );

    if cache.fingerprint != Some(fingerprint) {
        plot.clear();
        cache.legend.clear();
        cache.legend.reserve(names.len());
        for name in names {
            let color = colors.get(name).copied().unwrap_or(fallback_color);
            let Some(buf) = buffers.get(name) else {
                continue;
            };
            if buf.is_empty() {
                continue;
            }

            // NOTE: floor at -1.0 so small negative uncertainty spikes remain visible
            // while deep invalid/sentinel negatives do not distort the Y axis.
            let clipped: Vec<f64> = buf.iter().map(|&val| val.max(-1.0)).collect();

            // Buffer is [oldest, ..., newest]. Our x_axis is likewise
            // [(n-1)*dt, ..., 0] so oldest gets the largest x. Skip NaN.
            let mut xs = Vec::new();
            let mut ys = Vec::new();
            for (&time_x, &val_y) in x_axis.iter().zip(clipped.iter()) {
                if val_y.is_finite() {
                    xs.push(time_x);
                    ys.push(val_y);
                }
            }
            if xs.is_empty() {
                continue;
            }

            plot.add_curve_with_legend_and_interpolation(
                &xs,
                &ys,
                color,
                name,
                CurveInterpolation::Linear,
            );
            cache.legend.push(LegendEntry::solid(name.clone(), color));

            // Mean line (dashed, same color) when enabled.
            if show_mean_lines
                && let Some(mean) = nanmean(&clipped)
                && mean.is_finite()
            {
                let mut marker = Marker::hline(mean)
                    .with_line_style(LineStyle::Dashed)
                    .with_line_width(1.0)
                    .with_draggable(false);
                marker.color = color;
                plot.add_marker_data(&marker);
            }
        }
        cache.fingerprint = Some(fingerprint);
    }

    let response = luracs_egui_kit::widgets::show_plot_1d(ui, plot);
    draw_plot_legend(ui, response.transform.area, &cache.legend);
}

fn draw_table(
    cps_buffers: &HashMap<String, Vec<f64>>,
    dr_buffers: &HashMap<String, Vec<f64>>,
    ui: &mut egui::Ui,
) {
    let mut names: Vec<String> = cps_buffers.keys().cloned().collect();
    if names.is_empty() {
        crate::render_empty_table(ui, "No detectors connected.");
        return;
    }
    names.sort();

    let columns = vec![
        ColumnSpec::new(COL_DEVICE, "Device", ColumnWidth::fill(1.0))
            .at_least(68.0)
            .resizable(),
        ColumnSpec::new(COL_CPS, "Count Rate [s⁻¹]", ColumnWidth::Content)
            .at_least(108.0)
            .numeric()
            .align(ColumnAlign::Start)
            .resizable(),
        ColumnSpec::new(COL_DR, "Dose Rate [μSv/h]", ColumnWidth::Content)
            .at_least(116.0)
            .numeric()
            .align(ColumnAlign::Start)
            .resizable(),
    ];
    let mut selection = Selection::<String>::default();
    let source = RealTimeSource(&names);
    drop(
        Table::<String>::new("Real-Time Values", columns)
            .striped(true)
            .empty("No detectors connected.")
            .selection(Bind::bound(&mut selection))
            .show_items(ui, &source, &mut |name, icx| {
                let cps = cps_buffers
                    .get(name)
                    .and_then(|vals| vals.last())
                    .copied()
                    .unwrap_or(f64::NAN);
                let dr_val = dr_buffers
                    .get(name)
                    .and_then(|vals| vals.last())
                    .copied()
                    .unwrap_or(f64::NAN);

                ListRow::new(name.clone())
                    .cells(icx.cells())
                    .state(icx.row.clone())
                    .cell(COL_CPS, format_cell(cps, 2))
                    .cell(COL_DR, format_cell(dr_val, 3))
            }),
    );
}

fn ensure_color_entry(
    colors: &mut HashMap<String, Color32>,
    rotator: &mut ColorRotator,
    name: &str,
) -> Color32 {
    if let Some(&color) = colors.get(name) {
        return color;
    }
    let color = rotator.next_color().to_egui();
    colors.insert(name.to_owned(), color);
    color
}

fn format_cell(val: f64, decimals: usize) -> String {
    if val.is_finite() {
        format!("{val:.decimals$}")
    } else {
        MISSING_VALUE.into()
    }
}

fn strip_plot_fingerprint(
    x_axis: &[f64],
    names: &[&String],
    buffers: &HashMap<String, Vec<f64>>,
    colors: &HashMap<String, Color32>,
    fallback_color: Color32,
    show_mean_lines: bool,
) -> u64 {
    let mut hash = FNV_OFFSET;
    let mix = |mut acc: u64, val: u64| -> u64 {
        acc ^= val;
        acc.wrapping_mul(FNV_PRIME)
    };
    hash = mix(hash, x_axis.len() as u64);
    hash = mix(hash, x_axis.first().map_or(0, |val| val.to_bits()));
    hash = mix(hash, x_axis.last().map_or(0, |val| val.to_bits()));
    hash = mix(hash, u64::from(show_mean_lines));
    hash = mix(
        hash,
        u64::from(u32::from_le_bytes(fallback_color.to_array())),
    );
    hash = mix(hash, names.len() as u64);
    for &name in names {
        for &byte in name.as_bytes() {
            hash = mix(hash, u64::from(byte));
        }
        let color = colors.get(name).copied().unwrap_or(fallback_color);
        hash = mix(hash, u64::from(u32::from_le_bytes(color.to_array())));
        if let Some(buf) = buffers.get(name) {
            hash = mix(hash, buf.len() as u64);
            hash = mix(hash, buf.as_ptr() as usize as u64);
            hash = mix(hash, buf.first().map_or(0, |val| val.to_bits()));
            hash = mix(hash, buf.last().map_or(0, |val| val.to_bits()));
        }
    }
    hash
}

fn usize_to_f64(val: usize) -> f64 {
    f64::from(u32::try_from(val).unwrap_or(u32::MAX))
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;

    use super::*;

    type BufMap = HashMap<String, Vec<f64>>;

    #[test]
    fn real_time_values_tab_lifecycle_and_render() {
        let mut tab = RealTimeValuesTab::new(None, ColorScheme::default());
        tab.device_connected("DetA");
        tab.update_buffers("DetA", vec![10.0_f64, 20.0_f64], vec![0.1_f64, 0.2_f64]);
        assert!(tab.cps_buffers.contains_key("DetA"));
        assert!(tab.dr_buffers.contains_key("DetA"));
        tab.set_color_scheme(ColorScheme::default());
        let theme_mgr = luracs_core::theme::ThemeManager::in_memory(None);
        tab.retheme(&theme_mgr.resolved_plot_colors());

        let paths = luracs_core::settings::Paths::with_overrides(
            luracs_core::settings::PathOverrides::default(),
        )
        .expect("in-memory paths");
        let settings = Settings::with_in_memory(paths);
        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (tab_state, app_settings): &mut (RealTimeValuesTab, Settings)| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    tab_state.render(ui, true, app_settings);
                },
                (tab, settings),
            );
        harness.run();
        assert!(harness.query_all_by_label("DetA").next().is_some());

        harness.state_mut().0.device_removed("DetA");
        assert!(!harness.state().0.cps_buffers.contains_key("DetA"));
    }

    #[test]
    fn real_time_values_table_and_format_cell() {
        assert_eq!(format_cell(12.3456, 2), "12.35");
        assert_eq!(format_cell(0.5678, 3), "0.568");
        assert_eq!(format_cell(f64::NAN, 2), "—");
        assert_eq!(format_cell(f64::INFINITY, 2), "—");

        let mut cps = HashMap::new();
        let mut dr_map = HashMap::new();
        cps.insert("DetA".to_owned(), vec![1.0_f64, 25.5_f64]);
        dr_map.insert("DetA".to_owned(), vec![0.1_f64, 0.25_f64]);
        cps.insert("DetEmpty".to_owned(), vec![]);
        dr_map.insert("DetEmpty".to_owned(), vec![]);

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (cps_bufs, dr_bufs): &mut (BufMap, BufMap)| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    draw_table(cps_bufs, dr_bufs, ui);
                },
                (cps, dr_map),
            );
        harness.run();
        assert!(harness.query_all_by_label("DetA").next().is_some());
        assert!(harness.query_by_label("25.50").is_some());
        assert!(harness.query_by_label("0.250").is_some());
        assert!(harness.query_all_by_label("DetEmpty").next().is_some());
        assert!(harness.query_all_by_label("—").next().is_some());
    }
}
