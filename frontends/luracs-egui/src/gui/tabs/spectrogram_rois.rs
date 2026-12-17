//! Spectrogram ROIs bottom tab displaying per-ROI count-rate strip charts
//! (newest on the right), arithmetic calculated ROIs, and a live statistics panel.

use std::collections::HashMap;
use std::sync::Arc;

use crate::gui::layout::{ScrollMode, SizeSpec, Split, UiMetrics, toolbar};
use crate::gui::widgets::apply_default_y_margins;
use crate::theme_egui::{ResolvedPlotColorsExt, ToEguiColor};
use eframe::egui::{self, Color32};
use eframe::egui_wgpu::RenderState;
use rsplot::core::items::CurveInterpolation;
use rsplot::{Plot1D, YAxis};

use luracs_core::SpectrogramManager;
use luracs_core::settings::Settings;
use luracs_core::theme::ResolvedPlotColors;
use luracs_core::theme::{ColorRotator, ColorScheme};

/// Binary arithmetic operator for combining two spectrogram ROI series.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalcOp {
    /// Element-wise sum (`a + b`).
    Add,
    /// Element-wise difference (`a - b`).
    Sub,
    /// Element-wise ratio (`a / b`, yielding `0.0` when `b == 0.0`).
    Div,
}

/// User-defined calculated ROI combining two spectrogram ROI count series.
#[derive(Debug, Clone)]
pub struct CalcRoi {
    /// Auto-generated display label (e.g., `"CAL_0"`).
    pub label: String,
    /// Source spectrogram name for the left operand.
    pub sg1: String,
    /// ROI tag for the left operand.
    pub roi1: String,
    /// Arithmetic operator applied between the two series.
    pub op: CalcOp,
    /// Source spectrogram name for the right operand.
    pub sg2: String,
    /// ROI tag for the right operand.
    pub roi2: String,
}

/// Bottom tab rendering per-ROI strip charts, calculated ROI plots, and summary
/// statistics (`last`, `mean ± std`) over the configured display window.
pub struct SpectrogramRoisTab {
    plots: HashMap<String, Plot1D>,
    next_plot_id: u64,
    /// `roi_tag -> (spectrogram_name -> counts_series)`
    roi_data: HashMap<String, HashMap<String, Vec<f64>>>,
    colors: HashMap<String, Color32>,
    color_rotator: ColorRotator,
    plot_colors: Option<ResolvedPlotColors>,
    calc_rois: Vec<CalcRoi>,
    calc_roi_counter: usize,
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
        return (0.0, 0.0);
    }
    let n = vals.len() as f64;
    let mean = vals.iter().sum::<f64>() / n;
    let var = vals.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n;
    (mean, var.sqrt())
}

impl CalcOp {
    const fn label(self) -> &'static str {
        match self {
            Self::Add => "+",
            Self::Sub => "-",
            Self::Div => "/",
        }
    }
}

impl SpectrogramRoisTab {
    /// Appends a new calculated ROI slot (`CAL_N`) with default addition operator.
    pub fn add_calc_roi(&mut self) {
        let label = format!("CAL_{}", self.calc_roi_counter);
        self.calc_roi_counter += 1;
        self.calc_rois.push(CalcRoi {
            label,
            sg1: String::new(),
            roi1: String::new(),
            op: CalcOp::Add,
            sg2: String::new(),
            roi2: String::new(),
        });
    }
    fn ensure_color(&mut self, spec_name: &str) -> Color32 {
        if let Some(&c) = self.colors.get(spec_name) {
            return c;
        }
        let c = self.color_rotator.next_color().to_egui();
        self.colors.insert(spec_name.to_string(), c);
        c
    }
    fn ensure_plot<'a>(
        &'a mut self,
        roi_tag: &str,
        alias: &str,
        render_state: &RenderState,
    ) -> &'a mut Plot1D {
        if !self.plots.contains_key(roi_tag) {
            let id = self.next_plot_id;
            self.next_plot_id += 1;
            let mut plot = Plot1D::new(render_state, id);
            apply_default_y_margins(&mut plot);
            plot.set_graph_x_label("Time [s]");
            plot.set_graph_y_label(format!("CPS ({alias})"), YAxis::Left);
            plot.plot_mut().x_inverted = true;
            plot.set_x_min_pos(Some(0.0));
            if let Some(colors) = &self.plot_colors {
                colors.apply_to(&mut plot);
            }
            self.plots.insert(roi_tag.to_string(), plot);
        }
        self.plots.get_mut(roi_tag).unwrap()
    }

    /// Creates a new spectrogram ROIs tab with the given palette scheme.
    pub fn new(scheme: ColorScheme) -> Self {
        Self {
            plots: HashMap::new(),
            next_plot_id: 0x5000,
            roi_data: HashMap::new(),
            colors: HashMap::new(),
            color_rotator: ColorRotator::new(scheme),
            plot_colors: None,
            calc_rois: Vec::new(),
            calc_roi_counter: 0,
        }
    }

    /// Updates the cached per-ROI count series for spectrogram `spec_name`.
    pub fn on_counts_updated(&mut self, spec_name: &str, counts: &Arc<HashMap<String, Vec<f64>>>) {
        self.ensure_color(spec_name);
        for (roi_tag, series) in counts.iter() {
            self.roi_data
                .entry(roi_tag.clone())
                .or_default()
                .insert(spec_name.to_string(), series.clone());
        }
    }

    /// Removes cached data and the strip-chart plot for a deleted ROI.
    pub fn on_roi_removed(&mut self, roi_tag: &str) {
        self.roi_data.remove(roi_tag);
        self.plots.remove(roi_tag);
    }

    /// Removes color assignment and ROI count series for a closed spectrogram.
    pub fn on_spectrogram_closed(&mut self, spec_name: &str) {
        self.colors.remove(spec_name);
        for map in self.roi_data.values_mut() {
            map.remove(spec_name);
        }
    }

    /// Renders the spectrogram ROI strip charts, calculated ROI controls, and
    /// live statistics panel.
    #[allow(dead_code)]
    pub fn render(
        &mut self,
        ui: &mut egui::Ui,
        spectrogram_manager: &SpectrogramManager,
        settings: &Settings,
        render_state: &RenderState,
        compact: bool,
    ) {
        self.render_impl(
            ui,
            spectrogram_manager,
            settings,
            Some(render_state),
            compact,
        );
    }
    pub(crate) fn render_impl(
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
            ui.centered_and_justified(|ui| {
                ui.label("No spectrogram ROIs defined.");
            });
            return;
        }

        let display_len = settings.spectrogram.roi_display_duration_s;

        // Build stats text before mutably borrowing `self.plots`.
        let mut stats_sections = Vec::with_capacity(roi_tags.len());
        for tag in &roi_tags {
            let alias = spectrogram_manager
                .roi_registry
                .get(tag)
                .map_or(tag.as_str(), |r| r.alias.as_str());
            let mut lines = vec![format!("== {alias} ==")];
            if let Some(series_map) = self.roi_data.get(tag) {
                let mut specs: Vec<&String> = series_map.keys().collect();
                specs.sort();
                for spec in specs {
                    let data = &series_map[spec];
                    let dt = spectrogram_manager
                        .get_spectrogram(spec)
                        .map_or(1.0, |s| s.save_interval());
                    let window_vals: Vec<f64> = data
                        .iter()
                        .rev()
                        .enumerate()
                        .take_while(|(i, _)| (*i as f64) * dt <= display_len)
                        .map(|(_, &v)| v)
                        .filter(|v| v.is_finite())
                        .collect();
                    let last = data.last().copied().unwrap_or(0.0);
                    let (mean, std) = mean_std(&window_vals);
                    lines.push(format!("|{spec}| {last:.2}, ({mean:.2} ± {std:.2})"));
                }
            }
            stats_sections.push(lines.join("\n"));
        }
        let stats_text = format!(
            "| Spectrogram | Last Value (mean ± std) |\n{}",
            stats_sections.join("\n\n")
        );

        let avail_h = ui.available_height();
        let plot_h = compute_plot_height(avail_h, compact);
        let metrics = UiMetrics::from_ui(ui);

        Split::horizontal("spectrogram_rois_split")
            .resizable(true)
            .pane(
                SizeSpec::Fraction {
                    ratio: 0.72,
                    min: 320.0,
                    max: None,
                },
                ScrollMode::Vertical,
                |ui| {
                    for tag in &roi_tags {
                        let alias = spectrogram_manager
                            .roi_registry
                            .get(tag)
                            .map_or(tag.as_str(), |r| r.alias.as_str())
                            .to_string();
                        let series_snapshot: Vec<(String, Vec<f64>, Color32, f64)> = self
                            .roi_data
                            .get(tag)
                            .map(|m| {
                                let mut specs: Vec<&String> = m.keys().collect();
                                specs.sort();
                                specs
                                    .into_iter()
                                    .map(|spec| {
                                        let fallback = crate::theme_egui::tokens_from_ctx(ui.ctx())
                                            .colors
                                            .accent
                                            .accent;
                                        let col =
                                            self.colors.get(spec).copied().unwrap_or(fallback);
                                        let dt = spectrogram_manager
                                            .get_spectrogram(spec)
                                            .map_or(1.0, |s| s.save_interval());
                                        (spec.clone(), m[spec].clone(), col, dt)
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();

                        if let Some(rs) = render_state {
                            let plot = self.ensure_plot(tag, &alias, rs);
                            plot.clear();
                            for (spec_name, data, color, dt) in &series_snapshot {
                                if data.is_empty() {
                                    continue;
                                }
                                let n = data.len();
                                let x: Vec<f64> =
                                    (0..n).map(|i| ((n - 1 - i) as f64) * dt).collect();
                                plot.add_curve_with_legend_and_interpolation(
                                    &x,
                                    data,
                                    *color,
                                    spec_name,
                                    CurveInterpolation::Linear,
                                );
                            }

                            ui.allocate_ui(egui::vec2(ui.available_width(), plot_h), |ui| {
                                plot.show(ui);
                            });
                        }
                    }

                    // Calc ROIs (sg1/roi1 <op> sg2/roi2)
                    let mut sg_names: Vec<String> = spectrogram_manager
                        .spectrogram_registry
                        .iter()
                        .cloned()
                        .collect();
                    sg_names.sort();
                    let mut remove_calc_idx: Option<usize> = None;
                    let mut calc_rois = std::mem::take(&mut self.calc_rois);
                    for (idx, calc) in calc_rois.iter_mut().enumerate() {
                        if calc.sg1.is_empty() && !sg_names.is_empty() {
                            calc.sg1 = sg_names[0].clone();
                        }
                        if calc.sg2.is_empty() && !sg_names.is_empty() {
                            calc.sg2 = sg_names[0].clone();
                        }
                        toolbar(ui, |ui| {
                            if ui.button("Remove").clicked() {
                                remove_calc_idx = Some(idx);
                            }
                            ui.label(&calc.label);
                            crate::gui::widgets::CraftSelect::new(("calc_sg1", &calc.label), &calc.sg1)
                                .show(ui, |ui| {
                                    for s in &sg_names {
                                        crate::gui::widgets::CraftSelect::option_value(
                                            ui,
                                            &mut calc.sg1,
                                            s.clone(),
                                            s,
                                        );
                                    }
                                });
                            crate::gui::widgets::CraftSelect::new(
                                ("calc_r1", &calc.label),
                                if calc.roi1.is_empty() {
                                    "Select ROI"
                                } else {
                                    &calc.roi1
                                },
                            )
                            .show(ui, |ui| {
                                for tag in &roi_tags {
                                    let alias = spectrogram_manager
                                        .roi_registry
                                        .get(tag)
                                        .map_or(tag.as_str(), |r| r.alias.as_str());
                                    crate::gui::widgets::CraftSelect::option_value(
                                        ui,
                                        &mut calc.roi1,
                                        tag.clone(),
                                        alias,
                                    );
                                }
                            });
                            crate::gui::widgets::CraftSelect::new(
                                ("calc_op", &calc.label),
                                calc.op.label(),
                            )
                            .width(metrics.clamp_em(3.5, 48.0, 72.0))
                            .show(ui, |ui| {
                                for op in [CalcOp::Add, CalcOp::Sub, CalcOp::Div] {
                                    crate::gui::widgets::CraftSelect::option_value(
                                        ui,
                                        &mut calc.op,
                                        op,
                                        op.label(),
                                    );
                                }
                            });
                            crate::gui::widgets::CraftSelect::new(("calc_sg2", &calc.label), &calc.sg2)
                                .show(ui, |ui| {
                                    for s in &sg_names {
                                        crate::gui::widgets::CraftSelect::option_value(
                                            ui,
                                            &mut calc.sg2,
                                            s.clone(),
                                            s,
                                        );
                                    }
                                });
                            crate::gui::widgets::CraftSelect::new(
                                ("calc_r2", &calc.label),
                                if calc.roi2.is_empty() {
                                    "Select ROI"
                                } else {
                                    &calc.roi2
                                },
                            )
                            .show(ui, |ui| {
                                for tag in &roi_tags {
                                    let alias = spectrogram_manager
                                        .roi_registry
                                        .get(tag)
                                        .map_or(tag.as_str(), |r| r.alias.as_str());
                                    crate::gui::widgets::CraftSelect::option_value(
                                        ui,
                                        &mut calc.roi2,
                                        tag.clone(),
                                        alias,
                                    );
                                }
                            });
                        });

                        let d1 = self
                            .roi_data
                            .get(&calc.roi1)
                            .and_then(|m| m.get(&calc.sg1))
                            .cloned();
                        let d2 = self
                            .roi_data
                            .get(&calc.roi2)
                            .and_then(|m| m.get(&calc.sg2))
                            .cloned();
                        let dt1 = spectrogram_manager
                            .get_spectrogram(&calc.sg1)
                            .map_or(1.0, |s| s.save_interval());
                        let dt2 = spectrogram_manager
                            .get_spectrogram(&calc.sg2)
                            .map_or(1.0, |s| s.save_interval());
                        let dt = dt1.max(dt2);
                        if let Some(rs) = render_state {
                            let calc_key = calc.label.clone();
                            let plot = self.ensure_plot(&calc_key, &calc.label, rs);
                            plot.clear();
                            if let (Some(s1), Some(s2)) = (d1, d2) {
                                let len = s1.len().min(s2.len());
                                if len > 0 {
                                    let y: Vec<f64> = s1[s1.len() - len..]
                                        .iter()
                                        .zip(&s2[s2.len() - len..])
                                        .map(|(&a, &b)| match calc.op {
                                            CalcOp::Add => a + b,
                                            CalcOp::Sub => a - b,
                                            CalcOp::Div => {
                                                if b != 0.0 {
                                                    a / b
                                                } else {
                                                    0.0
                                                }
                                            }
                                        })
                                        .collect();
                                    let x: Vec<f64> =
                                        (0..len).map(|i| ((len - 1 - i) as f64) * dt).collect();
                                    let calc_color = crate::theme_egui::tokens_from_ctx(ui.ctx())
                                        .colors
                                        .accent
                                        .accent;
                                    plot.add_curve_with_legend_and_interpolation(
                                        &x,
                                        &y,
                                        calc_color,
                                        &calc.label,
                                        CurveInterpolation::Linear,
                                    );
                                }
                            }
                            ui.allocate_ui(egui::vec2(ui.available_width(), plot_h), |ui| {
                                plot.show(ui);
                            });
                        }
                    }
                    if let Some(idx) = remove_calc_idx {
                        let removed = calc_rois.remove(idx);
                        self.plots.remove(&removed.label);
                    }
                    self.calc_rois = calc_rois;
                },
            )
            .pane(SizeSpec::Fill { min: 200.0 }, ScrollMode::Vertical, |ui| {
                ui.monospace(stats_text);
            })
            .show(ui);
    }
    /// Applies updated plot theme colors to all active ROI strip charts.
    pub fn retheme(&mut self, colors: &ResolvedPlotColors) {
        for plot in self.plots.values_mut() {
            colors.apply_to(plot);
        }
        self.plot_colors = Some(colors.clone());
    }

    /// Replaces the spectrogram color palette and clears cached color assignments.
    pub fn set_color_scheme(&mut self, scheme: ColorScheme) {
        self.color_rotator = ColorRotator::new(scheme);
        self.colors.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spectrogram_rois_plot_and_stats_fit_without_overflow() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::{NodeT, Queryable};
        use luracs_core::NewSpectrogramRoi;
        use luracs_core::settings::{PathOverrides, Paths};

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
            e_region: (600.0, 700.0),
            alias: Some("Cs137_Long_ROI_Name".into()),
            emission: None,
        });
        sg_mgr
            .spectrogram_registry
            .insert("Spectrogram_Alpha_Long".into());

        let mut tab = SpectrogramRoisTab::new(ColorScheme::default());
        let mut counts = HashMap::new();
        counts.insert(tag, vec![10.0, 20.0, 30.0]);
        tab.on_counts_updated("Spectrogram_Alpha_Long", &Arc::new(counts));
        tab.add_calc_roi();

        let mut harness = Harness::builder().with_context_setup(crate::app::install_craft_runtime)
            .with_size(egui::vec2(800.0, 240.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui,
                 (tab, sg_mgr, settings): &mut (
                    SpectrogramRoisTab,
                    SpectrogramManager,
                    Settings,
                )| {
                    tab.render_impl(ui, sg_mgr, settings, None, true);
                },
                (tab, sg_mgr, settings),
            );

        harness.run();

        // Stats pane should be present and within the 800px dock width.
        let stats_node = harness
            .query_all_by_role(egui::accesskit::Role::Label)
            .find(|n| {
                n.accesskit_node()
                    .value()
                    .is_some_and(|v| v.contains("Cs137_Long_ROI_Name"))
            })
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
    fn test_spectrogram_rois_tab_calc_rois_and_state() {
        assert_eq!(CalcOp::Add.label(), "+");
        assert_eq!(CalcOp::Sub.label(), "-");
        assert_eq!(CalcOp::Div.label(), "/");

        let mut tab = SpectrogramRoisTab::new(ColorScheme::default());
        tab.add_calc_roi();
        tab.add_calc_roi();
        assert_eq!(tab.calc_rois.len(), 2);
        assert_eq!(tab.calc_rois[0].label, "CAL_0");
        assert_eq!(tab.calc_rois[1].label, "CAL_1");

        let mut counts = HashMap::new();
        counts.insert("ROI_0".to_string(), vec![1.0, 3.0, 5.0]);
        tab.on_counts_updated("sg0", &Arc::new(counts));
        assert_eq!(tab.roi_data["ROI_0"]["sg0"], vec![1.0, 3.0, 5.0]);

        tab.set_color_scheme(ColorScheme::default());
        tab.on_spectrogram_closed("sg0");
        assert!(!tab.roi_data["ROI_0"].contains_key("sg0"));
        tab.on_roi_removed("ROI_0");
        assert!(!tab.roi_data.contains_key("ROI_0"));

        assert_eq!(mean_std(&[]), (0.0, 0.0));
        let (m, s) = mean_std(&[2.0, 4.0]);
        assert!((m - 3.0).abs() < 1e-12);
        assert!((s - 1.0).abs() < 1e-12);
    }

    #[test]
    fn test_spectrogram_rois_tab_kittest_ui() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;
        use luracs_core::NewSpectrogramRoi;
        use luracs_core::settings::{PathOverrides, Paths};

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
        let mut harness =
            Harness::builder().with_context_setup(crate::app::install_craft_runtime)
                .with_accessibility_check(false)
                .build_ui_state(
                    |ui,
                     (tab, sg_mgr, settings): &mut (
                        SpectrogramRoisTab,
                        SpectrogramManager,
                        Settings,
                    )| {
                        tab.render_impl(ui, sg_mgr, settings, None, false);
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
            e_region: (50.0, 150.0),
            alias: Some("Cs137".into()),
            emission: None,
        });
        harness
            .state_mut()
            .1
            .spectrogram_registry
            .insert("sg1".into());
        let mut counts = HashMap::new();
        counts.insert(tag, vec![10.0, 20.0, 30.0]);
        {
            let tab = &mut harness.state_mut().0;
            tab.on_counts_updated("sg1", &Arc::new(counts));
            tab.add_calc_roi();
        }
        harness.run();
        assert!(harness.query_by_label("CAL_0").is_some());

        // Remove Calc ROI via "Remove" button
        harness.get_by_label("Remove").click();
        harness.run();
        assert!(harness.state().0.calc_rois.is_empty());

        drop(std::fs::remove_dir_all(&dir));
    }
}
