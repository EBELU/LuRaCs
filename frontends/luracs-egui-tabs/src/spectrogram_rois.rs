//! Spectrogram ROIs bottom tab displaying per-ROI count-rate strip charts
//! (newest on the right), arithmetic calculated ROIs, and a live statistics panel.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::Arc;

use craft_behavior::{ColumnKey, ColumnWidth, DisplayOrder, ItemSource};
use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{
    CollectionEvent, ColumnAlign, ColumnEvent, ColumnSort, ColumnSpec, Props as _, SelectMode,
    Show as _, ShowCollection as _, Sizing,
};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::list::ListRow;
use craft_ui_widgets::notices::{Notice, NoticeLayout};
use craft_ui_widgets::table::{Table, sort_rows};
use eframe::egui::{self, Color32};
use eframe::egui_wgpu::RenderState;
use luracs_egui_kit::layout::{ScrollMode, SizeSpec, Split, UiMetrics, toolbar};
use luracs_egui_kit::theme_egui::{ResolvedPlotColorsExt as _, ToEguiColor as _};
use luracs_egui_kit::widgets::apply_default_y_margins;
use luracs_egui_kit::widgets::table_sort::{SortDir, cmp_opt_f64, cmp_str_ci};
use rsplot::core::items::CurveInterpolation;
use rsplot::{Plot1D, YAxis};

use luracs_core::SpectrogramManager;
use luracs_core::settings::Settings;
use luracs_core::theme::ResolvedPlotColors;
use luracs_core::theme::{ColorRotator, ColorScheme};

const COL_LAST: ColumnKey = ColumnKey::new("last");
const COL_MEAN_STD: ColumnKey = ColumnKey::new("mean_std");
const COL_ROI: ColumnKey = ColumnKey::new("roi");
const COL_SPECTROGRAM: ColumnKey = ColumnKey::new("spectrogram");

/// Bottom tab rendering per-ROI strip charts, calculated ROI plots, and summary
/// statistics (`last`, `mean ± std`) over the configured display window.
pub struct SpectrogramRoisTab {
    calc_roi_counter: usize,
    calc_rois: Vec<CalcRoi>,
    color_rotator: ColorRotator,
    colors: HashMap<String, Color32>,
    next_plot_id: u64,
    plot_colors: Option<ResolvedPlotColors>,
    plot_fingerprints: HashMap<String, u64>,
    plots: HashMap<String, Plot1D>,
    /// Map from `roi_tag` to `(spectrogram_name -> counts_series)`.
    roi_data: HashMap<String, HashMap<String, Vec<f64>>>,
    stats_sort: ColumnSort,
}

impl std::fmt::Debug for SpectrogramRoisTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpectrogramRoisTab")
            .field("calc_roi_counter", &self.calc_roi_counter)
            .field("calc_rois", &self.calc_rois)
            .field("colors", &self.colors)
            .field("next_plot_id", &self.next_plot_id)
            .field("roi_data", &self.roi_data)
            .field("stats_sort", &self.stats_sort)
            .finish_non_exhaustive()
    }
}

impl SpectrogramRoisTab {
    /// Appends a new calculated ROI slot (`CAL_N`) with default addition operator.
    pub fn add_calc_roi(&mut self) {
        let label = format!("CAL_{}", self.calc_roi_counter);
        self.calc_roi_counter = self.calc_roi_counter.saturating_add(1);
        self.calc_rois.push(CalcRoi {
            label,
            op: CalcOp::Add,
            roi1: String::new(),
            roi2: String::new(),
            sg1: String::new(),
            sg2: String::new(),
        });
    }

    fn build_stats_rows(
        &self,
        roi_tags: &[String],
        spectrogram_manager: &SpectrogramManager,
        display_len: f64,
    ) -> Vec<StatsRow> {
        let mut stats_rows = Vec::new();
        for tag in roi_tags {
            let alias = spectrogram_manager
                .roi_registry
                .get(tag)
                .map_or(tag.as_str(), |roi| roi.alias.as_str());
            let Some(series_map) = self.roi_data.get(tag) else {
                continue;
            };
            let mut specs: Vec<&String> = series_map.keys().collect();
            specs.sort();
            for spec in specs {
                let Some(data) = series_map.get(spec) else {
                    continue;
                };
                let dt_secs = spectrogram_manager.get_spectrogram(spec).map_or(
                    1.0_f64,
                    luracs_core::spectrogram::Spectrogram::save_interval,
                );
                let window_vals: Vec<f64> = data
                    .iter()
                    .rev()
                    .enumerate()
                    .take_while(|&(idx, _)| usize_to_f64(idx) * dt_secs <= display_len)
                    .map(|(_, &val)| val)
                    .filter(|val| val.is_finite())
                    .collect();
                let last = data.last().copied().unwrap_or(0.0_f64);
                let (mean, std) = mean_std(&window_vals);
                stats_rows.push(StatsRow {
                    last,
                    mean,
                    roi_alias: alias.to_owned(),
                    roi_tag: tag.clone(),
                    spec_name: spec.clone(),
                    std,
                });
            }
        }
        sort_rows(&mut stats_rows, Some(&self.stats_sort), compare_stats_rows);
        stats_rows
    }

    fn ensure_color(&mut self, spec_name: &str) -> Color32 {
        if let Some(&color) = self.colors.get(spec_name) {
            return color;
        }
        let color = self.color_rotator.next_color().to_egui();
        self.colors.insert(spec_name.to_owned(), color);
        color
    }

    fn ensure_plot<'plot>(
        &'plot mut self,
        roi_tag: &str,
        alias: &str,
        render_state: &RenderState,
    ) -> &'plot mut Plot1D {
        match self.plots.entry(roi_tag.to_owned()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let id = self.next_plot_id;
                self.next_plot_id = self.next_plot_id.saturating_add(1);
                let mut plot = Plot1D::new(render_state, id);
                apply_default_y_margins(&mut plot);
                plot.set_graph_x_label("Time [s]");
                plot.set_graph_y_label(format!("CPS ({alias})"), YAxis::Left);
                plot.plot_mut().x_inverted = true;
                plot.set_x_min_pos(Some(0.0_f64));
                if let Some(colors) = &self.plot_colors {
                    colors.apply_to(&mut plot);
                }
                entry.insert(plot)
            }
        }
    }

    /// Creates a new spectrogram ROIs tab with the given palette scheme.
    #[must_use]
    pub fn new(scheme: ColorScheme) -> Self {
        Self {
            calc_roi_counter: 0,
            calc_rois: Vec::new(),
            color_rotator: ColorRotator::new(scheme),
            colors: HashMap::new(),
            next_plot_id: 0x5000,
            plot_colors: None,
            plot_fingerprints: HashMap::new(),
            plots: HashMap::new(),
            roi_data: HashMap::new(),
            stats_sort: ColumnSort::ascending(COL_ROI),
        }
    }

    /// Updates the cached per-ROI count series for spectrogram `spec_name`.
    pub fn on_counts_updated(&mut self, spec_name: &str, counts: &Arc<HashMap<String, Vec<f64>>>) {
        self.ensure_color(spec_name);
        let mut entries: Vec<(&String, &Vec<f64>)> = counts.iter().collect();
        entries.sort_by_key(|&(tag, _)| tag);
        for (roi_tag, series) in entries {
            self.roi_data
                .entry(roi_tag.clone())
                .or_default()
                .insert(spec_name.to_owned(), series.clone());
        }
    }

    /// Removes cached data and the strip-chart plot for a deleted ROI.
    pub fn on_roi_removed(&mut self, roi_tag: &str) {
        self.roi_data.remove(roi_tag);
        self.plot_fingerprints.remove(roi_tag);
        self.plots.remove(roi_tag);
    }

    /// Removes color assignment and ROI count series for a closed spectrogram.
    pub fn on_spectrogram_closed(&mut self, spec_name: &str) {
        self.colors.remove(spec_name);
        self.roi_data.values_mut().for_each(|map| {
            map.remove(spec_name);
        });
    }

    fn render_calc_roi_plot(
        &mut self,
        ui: &mut egui::Ui,
        calc: &CalcRoi,
        spectrogram_manager: &SpectrogramManager,
        render_state: Option<&RenderState>,
        plot_h: f32,
    ) {
        let Some(rs) = render_state else {
            return;
        };
        let series1 = self
            .roi_data
            .get(&calc.roi1)
            .and_then(|map| map.get(&calc.sg1))
            .cloned();
        let series2 = self
            .roi_data
            .get(&calc.roi2)
            .and_then(|map| map.get(&calc.sg2))
            .cloned();
        let dt1 = spectrogram_manager.get_spectrogram(&calc.sg1).map_or(
            1.0_f64,
            luracs_core::spectrogram::Spectrogram::save_interval,
        );
        let dt2 = spectrogram_manager.get_spectrogram(&calc.sg2).map_or(
            1.0_f64,
            luracs_core::spectrogram::Spectrogram::save_interval,
        );
        let dt_secs = dt1.max(dt2);

        let calc_key = calc.label.clone();
        let calc_color = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
            .colors
            .accent
            .accent;
        let fingerprint = calc_plot_fingerprint(
            calc,
            series1.as_deref(),
            series2.as_deref(),
            dt_secs,
            calc_color,
        );
        let needs_rebuild = self.plot_fingerprints.get(&calc_key) != Some(&fingerprint);
        if needs_rebuild {
            self.plot_fingerprints.insert(calc_key.clone(), fingerprint);
        }
        let plot = self.ensure_plot(&calc_key, &calc.label, rs);
        if needs_rebuild {
            plot.clear();
            if let (Some(s1), Some(s2)) = (series1, series2) {
                let len = s1.len().min(s2.len());
                if len > 0 {
                    let tail1 = s1.get(s1.len().saturating_sub(len)..).unwrap_or_default();
                    let tail2 = s2.get(s2.len().saturating_sub(len)..).unwrap_or_default();
                    let y_vals: Vec<f64> = tail1
                        .iter()
                        .zip(tail2)
                        .map(|(&lhs, &rhs)| calc.op.apply(lhs, rhs))
                        .collect();
                    let x_vals: Vec<f64> = (0..len)
                        .map(|idx| {
                            usize_to_f64(len.saturating_sub(1).saturating_sub(idx)) * dt_secs
                        })
                        .collect();
                    plot.add_curve_with_legend_and_interpolation(
                        &x_vals,
                        &y_vals,
                        calc_color,
                        &calc.label,
                        CurveInterpolation::Linear,
                    );
                }
            }
        }
        ui.allocate_ui(egui::vec2(ui.available_width(), plot_h), |alloc_ui| {
            drop(luracs_egui_kit::widgets::show_plot_1d(alloc_ui, plot));
        });
    }

    fn render_calc_roi_rows(
        &mut self,
        ui: &mut egui::Ui,
        roi_tags: &[String],
        spectrogram_manager: &SpectrogramManager,
        render_state: Option<&RenderState>,
        plot_h: f32,
        metrics: UiMetrics,
    ) {
        let mut sg_names: Vec<String> = spectrogram_manager
            .spectrogram_registry
            .iter()
            .cloned()
            .collect();
        sg_names.sort();
        let mut remove_calc_idx: Option<usize> = None;
        let mut calc_rois = std::mem::take(&mut self.calc_rois);

        for (idx, calc) in calc_rois.iter_mut().enumerate() {
            if let Some(first_sg) = sg_names.first() {
                if calc.sg1.is_empty() {
                    calc.sg1.clone_from(first_sg);
                }
                if calc.sg2.is_empty() {
                    calc.sg2.clone_from(first_sg);
                }
            }
            if render_calc_roi_toolbar(ui, calc, &sg_names, roi_tags, spectrogram_manager, metrics)
            {
                remove_calc_idx = Some(idx);
            }
            self.render_calc_roi_plot(ui, calc, spectrogram_manager, render_state, plot_h);
        }

        if let Some(idx) = remove_calc_idx {
            let removed = calc_rois.remove(idx);
            self.plots.remove(&removed.label);
        }
        self.calc_rois = calc_rois;
    }

    /// Renders the spectrogram ROIs tab with an optional `wgpu` render state.
    pub fn render_impl(
        &mut self,
        ui: &mut egui::Ui,
        spectrogram_manager: &SpectrogramManager,
        settings: &Settings,
        render_state: Option<&RenderState>,
        compact: bool,
    ) {
        let mut roi_tags: Vec<String> = spectrogram_manager.roi_registry.keys().cloned().collect();
        roi_tags.sort();

        if roi_tags.is_empty() && self.calc_rois.is_empty() {
            Notice::new(Tone::Neutral, "No spectrogram ROIs defined.")
                .layout(NoticeLayout::Centred)
                .sizing(Sizing::Fill)
                .show(ui);
            return;
        }

        let display_len = settings.spectrogram.roi_display_duration_s;
        let stats_rows = self.build_stats_rows(&roi_tags, spectrogram_manager, display_len);
        let plot_h = compute_plot_height(ui.available_height(), compact);
        let metrics = UiMetrics::from_ui(ui);

        let mut next_stats_sort = self.stats_sort.clone();
        let tab_cell = std::cell::RefCell::new(self);

        Split::horizontal("spectrogram_rois_split")
            .resizable(true)
            .pane(
                SizeSpec::Fraction {
                    ratio: 0.72,
                    min: 320.0,
                    max: None,
                },
                ScrollMode::Vertical,
                |plots_ui| {
                    let mut tab_ref = tab_cell.borrow_mut();
                    tab_ref.render_roi_plots(
                        plots_ui,
                        &roi_tags,
                        spectrogram_manager,
                        render_state,
                        plot_h,
                    );
                    tab_ref.render_calc_roi_rows(
                        plots_ui,
                        &roi_tags,
                        spectrogram_manager,
                        render_state,
                        plot_h,
                        metrics,
                    );
                },
            )
            .pane(
                SizeSpec::Fill { min: 200.0 },
                ScrollMode::None,
                |stats_ui| {
                    render_stats_table(stats_ui, &stats_rows, &mut next_stats_sort);
                },
            )
            .show(ui);

        tab_cell.into_inner().stats_sort = next_stats_sort;
    }

    fn render_roi_plots(
        &mut self,
        ui: &mut egui::Ui,
        roi_tags: &[String],
        spectrogram_manager: &SpectrogramManager,
        render_state: Option<&RenderState>,
        plot_h: f32,
    ) {
        let Some(rs) = render_state else {
            return;
        };
        let fallback = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
            .colors
            .accent
            .accent;

        for tag in roi_tags {
            let alias = spectrogram_manager
                .roi_registry
                .get(tag)
                .map_or(tag.as_str(), |roi| roi.alias.as_str())
                .to_owned();
            let series_snapshot: Vec<(String, Vec<f64>, Color32, f64)> =
                self.roi_data.get(tag).map_or_default(|map| {
                    let mut specs: Vec<&String> = map.keys().collect();
                    specs.sort();
                    specs
                        .into_iter()
                        .filter_map(|spec| {
                            let series = map.get(spec)?;
                            let col = self.colors.get(spec).copied().unwrap_or(fallback);
                            let dt_secs = spectrogram_manager.get_spectrogram(spec).map_or(
                                1.0_f64,
                                luracs_core::spectrogram::Spectrogram::save_interval,
                            );
                            Some((spec.clone(), series.clone(), col, dt_secs))
                        })
                        .collect()
                });

            let fingerprint = roi_series_fingerprint(&series_snapshot);
            let needs_rebuild = self.plot_fingerprints.get(tag) != Some(&fingerprint);
            if needs_rebuild {
                self.plot_fingerprints.insert(tag.clone(), fingerprint);
            }
            let plot = self.ensure_plot(tag, &alias, rs);
            if needs_rebuild {
                plot.clear();
                for (spec_name, data, color, dt_secs) in &series_snapshot {
                    if data.is_empty() {
                        continue;
                    }
                    let len = data.len();
                    let x_vals: Vec<f64> = (0..len)
                        .map(|idx| {
                            usize_to_f64(len.saturating_sub(1).saturating_sub(idx)) * dt_secs
                        })
                        .collect();
                    plot.add_curve_with_legend_and_interpolation(
                        &x_vals,
                        data,
                        *color,
                        spec_name,
                        CurveInterpolation::Linear,
                    );
                }
            }

            ui.allocate_ui(egui::vec2(ui.available_width(), plot_h), |alloc_ui| {
                drop(luracs_egui_kit::widgets::show_plot_1d(alloc_ui, plot));
            });
        }
    }

    /// Applies updated plot theme colors to all active ROI strip charts.
    pub fn retheme(&mut self, colors: &ResolvedPlotColors) {
        self.plots.values_mut().for_each(|plot| {
            colors.apply_to(plot);
        });
        self.plot_colors = Some(colors.clone());
    }

    /// Replaces the spectrogram color palette and clears cached color assignments.
    pub fn set_color_scheme(&mut self, scheme: ColorScheme) {
        self.color_rotator = ColorRotator::new(scheme);
        self.colors.clear();
        self.plot_fingerprints.clear();
    }
}

/// Binary arithmetic operator for combining two spectrogram ROI series.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CalcOp {
    /// Element-wise sum (`a + b`).
    Add,
    /// Element-wise ratio (`a / b`, yielding `0.0` when `b == 0.0`).
    Div,
    /// Element-wise difference (`a - b`).
    Sub,
}

impl CalcOp {
    fn apply(self, lhs: f64, rhs: f64) -> f64 {
        match self {
            Self::Add => lhs + rhs,
            Self::Div => {
                if rhs == 0.0_f64 {
                    0.0_f64
                } else {
                    lhs / rhs
                }
            }
            Self::Sub => lhs - rhs,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Add => "+",
            Self::Div => "/",
            Self::Sub => "-",
        }
    }
}

/// User-defined calculated ROI combining two spectrogram ROI count series.
#[derive(Debug, Clone)]
struct CalcRoi {
    label: String,
    op: CalcOp,
    roi1: String,
    roi2: String,
    sg1: String,
    sg2: String,
}

struct StatsRow {
    last: f64,
    mean: f64,
    roi_alias: String,
    roi_tag: String,
    spec_name: String,
    std: f64,
}

struct StatsSource<'slice>(&'slice [StatsRow]);

impl DisplayOrder<(String, String)> for StatsSource<'_> {
    fn index_of(&self, key: &(String, String)) -> Option<usize> {
        self.0
            .iter()
            .position(|row| row.roi_tag == key.0 && row.spec_name == key.1)
    }

    fn key(&self, at: usize) -> (String, String) {
        self.0.get(at).map_or_else(
            || (String::new(), String::new()),
            |row| (row.roi_tag.clone(), row.spec_name.clone()),
        )
    }

    fn len(&self) -> usize {
        self.0.len()
    }

    fn text(&self, at: usize) -> Option<std::borrow::Cow<'_, str>> {
        self.0
            .get(at)
            .map(|row| std::borrow::Cow::Borrowed(row.roi_alias.as_str()))
    }
}

impl ItemSource<(String, String)> for StatsSource<'_> {}

fn calc_plot_fingerprint(
    calc: &CalcRoi,
    series1: Option<&[f64]>,
    series2: Option<&[f64]>,
    dt_secs: f64,
    color: Color32,
) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;
    let mix = |mut acc: u64, val: u64| -> u64 {
        acc ^= val;
        acc.wrapping_mul(FNV_PRIME)
    };
    let mut hash = FNV_OFFSET;
    hash = mix(hash, calc.op as u64);
    hash = mix(hash, dt_secs.to_bits());
    hash = mix(hash, u64::from(u32::from_le_bytes(color.to_array())));
    for bytes in [
        calc.label.as_bytes(),
        calc.roi1.as_bytes(),
        calc.roi2.as_bytes(),
        calc.sg1.as_bytes(),
        calc.sg2.as_bytes(),
    ] {
        hash = mix(hash, bytes.len() as u64);
        for &byte in bytes {
            hash = mix(hash, u64::from(byte));
        }
    }
    for series in [series1, series2] {
        if let Some(vals) = series {
            hash = mix(hash, vals.len() as u64);
            hash = mix(hash, vals.first().map_or(0, |val| val.to_bits()));
            hash = mix(hash, vals.last().map_or(0, |val| val.to_bits()));
        } else {
            hash = mix(hash, 0);
        }
    }
    hash
}

fn compare_stats_rows(lhs: &StatsRow, rhs: &StatsRow, col: &ColumnKey) -> std::cmp::Ordering {
    let ord = match col {
        key if *key == COL_ROI => cmp_str_ci(&lhs.roi_alias, &rhs.roi_alias, SortDir::Asc),
        key if *key == COL_SPECTROGRAM => cmp_str_ci(&lhs.spec_name, &rhs.spec_name, SortDir::Asc),
        key if *key == COL_LAST => cmp_opt_f64(Some(lhs.last), Some(rhs.last), SortDir::Asc),
        key if *key == COL_MEAN_STD => cmp_opt_f64(Some(lhs.mean), Some(rhs.mean), SortDir::Asc),
        _ => std::cmp::Ordering::Equal,
    };
    ord.then_with(|| lhs.roi_tag.cmp(&rhs.roi_tag))
        .then_with(|| lhs.spec_name.cmp(&rhs.spec_name))
}

fn compute_plot_height(avail_h: f32, compact: bool) -> f32 {
    if compact {
        if avail_h >= 90.0 {
            (avail_h * 0.48).clamp(90.0, 160.0)
        } else {
            avail_h.max(40.0)
        }
    } else {
        (avail_h * 0.55).clamp(150.0, 260.0)
    }
}

fn mean_std(vals: &[f64]) -> (f64, f64) {
    if vals.is_empty() {
        return (0.0_f64, 0.0_f64);
    }
    let count = usize_to_f64(vals.len());
    let mean = vals.iter().sum::<f64>() / count;
    let var = vals.iter().map(|val| (val - mean).powi(2)).sum::<f64>() / count;
    (mean, var.sqrt())
}

fn render_calc_roi_toolbar(
    ui: &mut egui::Ui,
    calc: &mut CalcRoi,
    sg_names: &[String],
    roi_tags: &[String],
    spectrogram_manager: &SpectrogramManager,
    metrics: UiMetrics,
) -> bool {
    let mut remove_clicked = false;
    toolbar(ui, |bar_ui| {
        if Button::new("Remove")
            .variant(Variant::look(Emphasis::Outline, Tone::Bad))
            .show(bar_ui)
            .clicked()
        {
            remove_clicked = true;
        }
        bar_ui.label(&calc.label);
        luracs_egui_kit::widgets::CraftSelect::pairs(
            ("calc_sg1", &calc.label),
            &mut calc.sg1,
            sg_names.iter().map(|name| (name.clone(), name.as_str())),
        )
        .a11y_label("Spectrogram 1")
        .show(bar_ui);
        luracs_egui_kit::widgets::CraftSelect::pairs(
            ("calc_r1", &calc.label),
            &mut calc.roi1,
            roi_tags.iter().map(|tag| {
                let alias = spectrogram_manager
                    .roi_registry
                    .get(tag)
                    .map_or(tag.as_str(), |roi| roi.alias.as_str());
                (tag.clone(), alias)
            }),
        )
        .a11y_label("ROI 1")
        .unlisted_label("Select ROI")
        .show(bar_ui);
        luracs_egui_kit::widgets::CraftSelect::pairs(
            ("calc_op", &calc.label),
            &mut calc.op,
            [CalcOp::Add, CalcOp::Sub, CalcOp::Div]
                .into_iter()
                .map(|op| (op, op.label())),
        )
        .a11y_label("Operator")
        .width(metrics.clamp_em(3.5, 48.0, 72.0))
        .show(bar_ui);
        luracs_egui_kit::widgets::CraftSelect::pairs(
            ("calc_sg2", &calc.label),
            &mut calc.sg2,
            sg_names.iter().map(|name| (name.clone(), name.as_str())),
        )
        .a11y_label("Spectrogram 2")
        .show(bar_ui);
        luracs_egui_kit::widgets::CraftSelect::pairs(
            ("calc_r2", &calc.label),
            &mut calc.roi2,
            roi_tags.iter().map(|tag| {
                let alias = spectrogram_manager
                    .roi_registry
                    .get(tag)
                    .map_or(tag.as_str(), |roi| roi.alias.as_str());
                (tag.clone(), alias)
            }),
        )
        .a11y_label("ROI 2")
        .unlisted_label("Select ROI")
        .show(bar_ui);
    });
    remove_clicked
}

fn render_stats_table(
    ui: &mut egui::Ui,
    stats_rows: &[StatsRow],
    next_stats_sort: &mut ColumnSort,
) {
    if stats_rows.is_empty() {
        crate::render_empty_table(ui, "No spectrogram ROI statistics.");
        return;
    }
    let source = StatsSource(stats_rows);
    let out = Table::<(String, String)>::new("Spectrogram ROI Statistics", stats_table_columns())
        .select(SelectMode::None)
        .striped(true)
        .sort(Some(next_stats_sort.clone()))
        .empty("No spectrogram ROI statistics.")
        .show_items(ui, &source, &mut |key, icx| {
            let row_state = icx.row.clone();
            if let Some(row) = stats_rows
                .iter()
                .find(|entry| entry.roi_tag == key.0 && entry.spec_name == key.1)
            {
                ListRow::new(row.roi_alias.clone())
                    .cells(icx.cells())
                    .state(row_state)
                    .cell(COL_SPECTROGRAM, row.spec_name.clone())
                    .cell(COL_LAST, format!("{:.2}", row.last))
                    .cell(COL_MEAN_STD, format!("{:.2} ± {:.2}", row.mean, row.std))
            } else {
                ListRow::new("").cells(icx.cells()).state(row_state)
            }
        });
    for event in out.events {
        if let CollectionEvent::Column(ColumnEvent::Sort {
            key, descending, ..
        }) = event
        {
            *next_stats_sort = ColumnSort::new(key, descending);
        }
    }
}

fn roi_series_fingerprint(series_snapshot: &[(String, Vec<f64>, Color32, f64)]) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;
    let mix = |mut acc: u64, val: u64| -> u64 {
        acc ^= val;
        acc.wrapping_mul(FNV_PRIME)
    };
    let mut hash = mix(FNV_OFFSET, series_snapshot.len() as u64);
    for (name, data, color, dt_secs) in series_snapshot {
        for &byte in name.as_bytes() {
            hash = mix(hash, u64::from(byte));
        }
        hash = mix(hash, u64::from(u32::from_le_bytes(color.to_array())));
        hash = mix(hash, dt_secs.to_bits());
        hash = mix(hash, data.len() as u64);
        hash = mix(hash, data.first().map_or(0, |val| val.to_bits()));
        hash = mix(hash, data.last().map_or(0, |val| val.to_bits()));
    }
    hash
}

fn stats_table_columns() -> Vec<ColumnSpec> {
    vec![
        ColumnSpec::new(COL_ROI, "ROI", ColumnWidth::Content)
            .at_least(48.0)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_SPECTROGRAM, "Spectrogram", ColumnWidth::Content)
            .at_least(72.0)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_LAST, "Last", ColumnWidth::Content)
            .at_least(56.0)
            .numeric()
            .align(ColumnAlign::Start)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_MEAN_STD, "Mean ± Std", ColumnWidth::Content)
            .at_least(88.0)
            .numeric()
            .align(ColumnAlign::Start)
            .sortable()
            .resizable(),
    ]
}

fn usize_to_f64(val: usize) -> f64 {
    f64::from(u32::try_from(val).unwrap_or(u32::MAX))
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;
    use luracs_core::NewSpectrogramRoi;
    use luracs_core::settings::{PathOverrides, Paths};

    use super::*;

    #[test]
    fn spectrogram_rois_plot_and_stats_fit_without_overflow() {
        let dir = std::env::temp_dir().join("luracs_test_sg_rois_fit");
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::with_overrides(
            PathOverrides::new()
                .base(std::path::PathBuf::from(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../.."
                )))
                .config(dir.join("cfg"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.clone()),
        )
        .unwrap();
        let settings = Settings::builder().paths(paths).build().unwrap();
        let mut sg_mgr = SpectrogramManager::new();
        let tag = sg_mgr.add_roi(NewSpectrogramRoi {
            e_region: (600.0_f64, 700.0_f64),
            alias: Some("Cs137_Long_ROI_Name".into()),
            emission: None,
        });
        sg_mgr
            .spectrogram_registry
            .insert("Spectrogram_Alpha_Long".into());

        let mut tab = SpectrogramRoisTab::new(ColorScheme::default());
        let mut counts = HashMap::new();
        counts.insert(tag, vec![10.0_f64, 20.0_f64, 30.0_f64]);
        tab.on_counts_updated("Spectrogram_Alpha_Long", &Arc::new(counts));
        tab.add_calc_roi();

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(800.0, 240.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui,
                 (tab_state, mgr, app_settings): &mut (
                    SpectrogramRoisTab,
                    SpectrogramManager,
                    Settings,
                )| {
                    tab_state.render_impl(ui, mgr, app_settings, None, true);
                },
                (tab, sg_mgr, settings),
            );

        harness.run();

        // Stats pane should be present and within the 800px dock width.
        let stats_node = harness
            .query_by_role_and_label(egui::accesskit::Role::ListItem, "Cs137_Long_ROI_Name")
            .expect("stats pane should render ROI alias");
        let stats_rect = stats_node.rect();
        assert!(
            stats_rect.max.x <= 800.5,
            "stats pane overflowed dock width: {stats_rect:?}"
        );

        // Calc ROI controls must wrap inside the left pane without overflowing into stats.
        let remove_rect = harness.get_by_label("Remove").rect();
        assert!(
            remove_rect.max.x <= stats_rect.min.x + 1.0,
            "Remove button overlapped stats pane: remove={remove_rect:?}, stats={stats_rect:?}"
        );
        for combo in harness.query_all_by_role(egui::accesskit::Role::ComboBox) {
            let rect = combo.rect();
            assert!(
                rect.max.x <= stats_rect.min.x + 1.0,
                "Calc ROI combo overflowed into stats pane: combo={rect:?}, stats={stats_rect:?}"
            );
        }

        // Compact plot gets proportional height >= 90px when dock space allows.
        let compact_h = compute_plot_height(240.0, true);
        assert!(
            compact_h >= 90.0,
            "compact plot height should be >= 90px at 240px dock height, got {compact_h}"
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn spectrogram_rois_tab_calc_rois_and_state() {
        assert_eq!(CalcOp::Add.label(), "+");
        assert_eq!(CalcOp::Sub.label(), "-");
        assert_eq!(CalcOp::Div.label(), "/");

        let mut tab = SpectrogramRoisTab::new(ColorScheme::default());
        tab.add_calc_roi();
        tab.add_calc_roi();
        assert_eq!(tab.calc_rois.len(), 2);
        assert_eq!(
            tab.calc_rois.first().map(|roi| roi.label.as_str()),
            Some("CAL_0")
        );
        assert_eq!(
            tab.calc_rois.get(1).map(|roi| roi.label.as_str()),
            Some("CAL_1")
        );

        let mut counts = HashMap::new();
        counts.insert("ROI_0".to_owned(), vec![1.0_f64, 3.0_f64, 5.0_f64]);
        tab.on_counts_updated("sg0", &Arc::new(counts));
        assert_eq!(
            tab.roi_data.get("ROI_0").and_then(|map| map.get("sg0")),
            Some(&vec![1.0_f64, 3.0_f64, 5.0_f64])
        );

        tab.set_color_scheme(ColorScheme::default());
        tab.on_spectrogram_closed("sg0");
        assert!(
            !tab.roi_data
                .get("ROI_0")
                .is_some_and(|map| map.contains_key("sg0"))
        );
        tab.on_roi_removed("ROI_0");
        assert!(!tab.roi_data.contains_key("ROI_0"));

        assert_eq!(mean_std(&[]), (0.0_f64, 0.0_f64));
        let (mean_val, std_val) = mean_std(&[2.0_f64, 4.0_f64]);
        assert!((mean_val - 3.0_f64).abs() < 1e-12_f64);
        assert!((std_val - 1.0_f64).abs() < 1e-12_f64);
    }

    #[test]
    fn spectrogram_rois_tab_kittest_ui() {
        let dir = std::env::temp_dir().join("luracs_test_sg_rois_ui");
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::with_overrides(
            PathOverrides::new()
                .base(std::path::PathBuf::from(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../.."
                )))
                .config(dir.join("cfg"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.clone()),
        )
        .unwrap();
        let settings = Settings::builder().paths(paths).build().unwrap();
        let sg_mgr = SpectrogramManager::new();

        let tab = SpectrogramRoisTab::new(ColorScheme::default());
        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui,
                 (tab_state, mgr, app_settings): &mut (
                    SpectrogramRoisTab,
                    SpectrogramManager,
                    Settings,
                )| {
                    tab_state.render_impl(ui, mgr, app_settings, None, false);
                },
                (tab, sg_mgr, settings),
            );

        // 1. Empty state
        harness.run();
        assert!(
            harness
                .query_by_label("No spectrogram ROIs defined.")
                .is_some()
        );

        // 2. Add ROI + counts + Calc ROI
        let tag = harness.state_mut().1.add_roi(NewSpectrogramRoi {
            e_region: (50.0_f64, 150.0_f64),
            alias: Some("Cs137".into()),
            emission: None,
        });
        harness
            .state_mut()
            .1
            .spectrogram_registry
            .insert("sg1".into());
        let mut counts = HashMap::new();
        counts.insert(tag, vec![10.0_f64, 20.0_f64, 30.0_f64]);
        {
            let tab_state = &mut harness.state_mut().0;
            tab_state.on_counts_updated("sg1", &Arc::new(counts));
            tab_state.add_calc_roi();
        }
        harness.run();
        assert!(harness.query_by_label("CAL_0").is_some());

        // Remove Calc ROI via "Remove" button
        harness.get_by_label("Remove").click();
        harness.run();
        assert_eq!(harness.state().0.calc_rois.len(), 0);

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn stats_table_columns_are_resizable_content_and_left_aligned() {
        for col in stats_table_columns() {
            assert_eq!(
                col.align,
                ColumnAlign::Start,
                "column {:?} must be left-aligned",
                col.key
            );
            if col.resizable {
                assert!(
                    matches!(col.width, ColumnWidth::Content | ColumnWidth::Fill { .. }),
                    "resizable column {:?} must use Content or Fill width so Craft honors drag-resizing",
                    col.key
                );
            }
        }
    }
}
