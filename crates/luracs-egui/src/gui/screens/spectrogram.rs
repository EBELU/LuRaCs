//! Spectrogram screen: filled bar chart of latest/selected spectrum, waterfall
//! image, horizontal LUT, time selector, break lines, and ROI bands.
//!
//! Port of `luracs/gui/spectrogram_plot.py` targeting rsplot 0.6.1.
//! Qt signals become per-frame [`GuiAction`] / [`SpectrogramCommand`] items
//! drained by `Gui::collect_gui_actions`.
//!
//! ## Design notes
//!
//! - Both plots share calibrated `Energy [keV]` X coordinates synchronized via
//!   `rsplot::SyncAxes` (X-only); the bar plot draws filled green bars via
//!   `add_histogram_aligned` with `y = 0` bottom-pinned auto-ranging and blue
//!   ROI bands.
//! - The waterfall renders a 2D colormapped (Viridis) image with inverted Y
//!   (newest spectrum at the top, older spectra below), fixed initial LUT
//!   levels `(0, 5)` with manual opt-in `Auto`, and local wall-clock Y-axis
//!   timestamp ticks (`%H:%M:%S` / `%H:%M:%S\n%m-%d`).
//! - The `set_time_selector(False)` Python reset used `spectrogram[0]` (oldest
//!   row); we intentionally fall back to `latest_spectrum`.

use std::collections::HashMap;
use std::sync::Arc;

use crate::gui::events::{DataLibraryTab, GuiAction, GuiActionQueue, SpectrogramCommand};
use crate::theme_egui::ResolvedPlotColorsExt;
use chrono::{DateTime, Local, TimeZone};
use eframe::egui::{self, Color32};
use eframe::egui_wgpu::RenderState;
use egui_histogram_lut::{GradientPreset, HistogramLutState, HistogramLutWidget, Orientation};
use ndarray::Array1;
use rsplot::PlotInteractionMode;
use rsplot::{
    Colormap, HistogramAlign, ImageGeometry, ItemHandle, LineStyle, Marker, Plot1D, SyncAxes, YAxis,
};

use luracs_core::settings::Settings;
use luracs_core::spectrogram::WrappedSpectrogramData;
use luracs_core::theme::ThemeDefinition;
use luracs_core::{AppCommand, SpectrogramManager};
use luracs_numerics::polyval;

#[derive(Debug, Clone)]
pub struct AddRoiDialogState {
    pub low: String,
    pub high: String,
    pub alias: String,
}

impl Default for AddRoiDialogState {
    fn default() -> Self {
        Self {
            low: "600".to_string(),
            high: "720".to_string(),
            alias: String::new(),
        }
    }
}

// ===========================================================================
// Dialog state
// ===========================================================================

pub struct StartDialogState {
    pub devices: Vec<String>,
    pub device: String,
    pub db_name: String,
    pub interval: f64,
    pub channel_truncation: usize,
}

impl StartDialogState {
    fn new(devices: Vec<String>) -> Self {
        let default_name = format!("Spectrogram_{}", Local::now().format("%Y-%m-%dT%H:%M:%S"));
        let device = devices.first().cloned().unwrap_or_default();
        Self {
            devices,
            device,
            db_name: default_name,
            interval: 1.0,
            channel_truncation: 1,
        }
    }
}

pub struct ExportDialogState {
    pub db_name: String,
    pub spectrum_name: String,
    pub remark: String,
    /// `None` → export the accumulated spectrum; `Some((lo, hi))` → export
    /// rows `lo..hi` (reversed-row space, `0` = newest).
    pub row_range: Option<(usize, usize)>,
}

// ===========================================================================
// Screen state
// ===========================================================================

pub struct SpectrogramScreen {
    // Selection / display
    pub selected_spectrogram: Option<String>,
    pub pause_visual: bool,
    pub time_selector_enabled: bool,
    pub show_break_lines: bool,
    pub keep_aspect: bool,
    pub show_date_on_y: bool,
    /// Reversed-row index range selected by the time selector.
    pub selector_range: (f64, f64),

    // Dialogs
    pub start_dialog: Option<StartDialogState>,
    pub export_dialog: Option<ExportDialogState>,
    pub add_roi_dialog: Option<AddRoiDialogState>,
    roi_drag_start_x: Option<f64>,

    // Modals
    pub pending_clear_rois_confirm: bool,
    pub pending_message: Option<String>,

    // Retained plots
    bar_plot: Option<Plot1D>,
    waterfall_plot: Option<Plot1D>,
    x_sync: SyncAxes,

    // Cached bar data for `pause_visual` freeze.
    last_bar_x: Vec<f64>,
    last_bar_heights: Vec<f64>,

    // Waterfall image & marker cache (kept so texture/marker rebuilds only fire
    // when data, LUT, or marker toggles change).
    last_image_key: Option<usize>,
    last_bar_zoom_key: Option<(String, usize)>,
    last_zoom_spectrogram: Option<String>,
    last_markers_key: Option<(usize, bool, bool)>,
    selector_handles: Option<(ItemHandle, ItemHandle)>,
    lut_state: HistogramLutState,
    lut_auto: bool,
    lut_dirty: bool,
    pub gui_actions: GuiActionQueue,
}

impl SpectrogramScreen {
    pub fn new(render_state: Option<&RenderState>) -> Self {
        let (bar_plot, waterfall_plot) = render_state.map_or((None, None), |rs| {
            // Bar plot id 0x2001; waterfall 0x2002. Distinct from the
            // spectrum screen's 0x0 / hash ids, so egui state stays separate.
            let mut bar_plot = Plot1D::new(rs, 0x2001);
            bar_plot.set_y_min_pos(Some(0.0));
            bar_plot.set_graph_x_label("");
            bar_plot.set_graph_y_label("", YAxis::Left);
            bar_plot.set_graph_grid(true);
            bar_plot.plot_mut().set_zoom_enabled_axes(false, true);

            let mut waterfall_plot = Plot1D::new(rs, 0x2002);
            waterfall_plot.set_graph_x_label("Energy [keV]");
            waterfall_plot.set_graph_y_label("", YAxis::Left);
            waterfall_plot.set_y_min_pos(Some(0.0));
            waterfall_plot.set_y_inverted(false);
            waterfall_plot.set_y_tick_count(Some(0));
            waterfall_plot.set_graph_grid(true);
            waterfall_plot.set_show_colorbar(false);

            bar_plot.set_interaction_mode(PlotInteractionMode::Select);
            waterfall_plot.set_interaction_mode(PlotInteractionMode::Select);
            (Some(bar_plot), Some(waterfall_plot))
        });

        let mut lut_state = HistogramLutState::new_with_stops(GradientPreset::Viridis, 4);
        lut_state.set_levels(0.0, 5.0);
        lut_state.auto_range();

        Self {
            selected_spectrogram: None,
            pause_visual: false,
            time_selector_enabled: false,
            show_break_lines: true,
            keep_aspect: false,
            show_date_on_y: false,
            selector_range: (1.0, 9.0),
            start_dialog: None,
            export_dialog: None,
            add_roi_dialog: None,
            roi_drag_start_x: None,
            pending_clear_rois_confirm: false,
            pending_message: None,
            bar_plot,
            waterfall_plot,
            x_sync: SyncAxes::new().with_sync_y(false),
            last_bar_x: Vec::new(),
            last_bar_heights: Vec::new(),
            last_image_key: None,
            last_bar_zoom_key: None,
            last_zoom_spectrogram: None,
            last_markers_key: None,
            selector_handles: None,
            lut_state,
            lut_auto: false,
            lut_dirty: false,
            gui_actions: GuiActionQueue::new(),
        }
    }
    pub fn retheme(&mut self, colors: &luracs_core::theme::ResolvedPlotColors) {
        if let Some(plot) = &mut self.bar_plot {
            colors.apply_to(plot);
        }
        if let Some(plot) = &mut self.waterfall_plot {
            colors.apply_to(plot);
        }
    }
    pub fn render(
        &mut self,
        ui: &mut egui::Ui,
        spectrogram_manager: &SpectrogramManager,
        spectrogram_data: &HashMap<String, Arc<WrappedSpectrogramData>>,
        settings: &Settings,
        theme_def: &ThemeDefinition,
        devices: &[String],
    ) {
        let mut commands = Vec::new();

        // First frame: pick the first available spectrogram.
        if self.selected_spectrogram.is_none() {
            self.selected_spectrogram = spectrogram_manager
                .spectrogram_registry
                .iter()
                .next()
                .cloned();
        }
        // Prune stale selection.
        if let Some(name) = &self.selected_spectrogram
            && !spectrogram_manager.spectrogram_registry.contains(name)
        {
            self.selected_spectrogram = None;
        }

        // ---- Left column: controls + info ----
        egui::Panel::left("spectrogram_controls")
            .resizable(true)
            .default_size(280.0)
            .show(ui, |ui| {
                self.render_controls(spectrogram_manager, &mut commands, devices, ui);
                ui.separator();
                self.render_info_pane(spectrogram_data, ui);
            });

        // ---- Central column: resizable bar plot (1:4) + waterfall + bottom horizontal LUT ----
        egui::CentralPanel::default().show(ui, |ui| {
            // Compact horizontal LUT strip directly below the waterfall (Python: row=1, col=0).
            // Chrome (axis + ticks + gradient + gaps) takes ~68px, so 116px leaves ~40px for the
            // interactive histogram/pan/zoom region.
            egui::Panel::bottom("spectrogram_lut_panel")
                .exact_size(116.0)
                .resizable(false)
                .show(ui, |ui| {
                    ui.horizontal_centered(|ui| {
                        let avail_w = (ui.available_width() - 62.0).max(120.0);
                        let resp = HistogramLutWidget::new("spectrogram_lut_widget")
                            .orientation(Orientation::Horizontal)
                            .size(egui::vec2(avail_w, 108.0))
                            .show(ui, &mut self.lut_state);
                        if resp.levels_changed {
                            self.lut_dirty = true;
                        }
                        if resp.levels_drag_stopped {
                            if self.lut_state.is_at_auto_level() {
                                self.lut_auto = true;
                                self.lut_state.auto_level();
                                self.lut_dirty = true;
                            } else {
                                self.lut_auto = false;
                            }
                        }
                        if resp.gradient_changed {
                            self.lut_dirty = true;
                        }
                        if ui.checkbox(&mut self.lut_auto, "Auto").changed() && self.lut_auto {
                            self.lut_state.auto_level();
                            self.lut_dirty = true;
                        }
                    });
                });

            // Optional time-selector numeric controls (in their own bottom panel so they never overflow).
            if self.time_selector_enabled {
                egui::Panel::bottom("spectrogram_time_selector_panel")
                    .resizable(false)
                    .show(ui, |ui| {
                        self.render_time_selector(spectrogram_data, ui);
                    });
            }

            // Link X axes between waterfall and bar plot (Python: top_spectrum_plot.setXLink(plot)).
            if let (Some(wf), Some(bar)) = (&mut self.waterfall_plot, &mut self.bar_plot) {
                self.x_sync.sync(&mut [wf.plot_mut(), bar.plot_mut()]);
            }

            // Resizable top bar plot (~1:4 split vs waterfall, matching Python's right_splitter).
            let default_bar_h = (ui.available_height() * 0.22).max(80.0);
            egui::Panel::top("spectrogram_bar_panel")
                .resizable(true)
                .default_size(default_bar_h)
                .min_size(70.0)
                .show(ui, |ui| {
                    self.draw_bar_plot(spectrogram_manager, spectrogram_data, ui);
                });

            // Waterfall occupies the remaining space of this CentralPanel directly.
            self.draw_waterfall_plot(spectrogram_data, theme_def, settings, &mut commands, ui);
        });

        // ---- Modals ----
        self.render_start_dialog(&mut commands, ui);
        self.render_export_dialog(&mut commands, ui);
        self.render_add_roi_dialog(&mut commands, ui);
        self.render_confirm_clear_rois(spectrogram_manager, &mut commands, ui);

        for cmd in commands {
            self.gui_actions.push(GuiAction::Spectrogram(cmd));
        }
    }
    fn render_controls(
        &mut self,
        spectrogram_manager: &SpectrogramManager,
        commands: &mut Vec<SpectrogramCommand>,
        devices: &[String],
        ui: &mut egui::Ui,
    ) {
        ui.horizontal(|ui| {
            if ui.button("Start New").clicked() {
                self.start_dialog = Some(StartDialogState::new(devices.to_vec()));
            }
            if ui.button("Unload").clicked()
                && let Some(name) = &self.selected_spectrogram
            {
                commands.push(SpectrogramCommand::Close {
                    db_name: name.clone(),
                });
            }
            if ui.button("Load").clicked() {
                self.gui_actions
                    .push(GuiAction::OpenDataLibrary(Some(DataLibraryTab::Spectrogram)));
            }
        });

        ui.separator();

        // Spectrogram selector
        let available: Vec<String> = spectrogram_manager
            .spectrogram_registry
            .iter()
            .cloned()
            .collect();
        let current_label = self
            .selected_spectrogram
            .clone()
            .unwrap_or_else(|| "(none)".into());
        egui::ComboBox::from_id_salt("spectrogram_selection")
            .selected_text(current_label)
            .width(240.0)
            .show_ui(ui, |ui| {
                for name in &available {
                    let is_sel = self.selected_spectrogram.as_deref() == Some(name.as_str());
                    if ui.selectable_label(is_sel, name).clicked() {
                        self.selected_spectrogram = Some(name.clone());
                    }
                }
            });

        ui.separator();

        // Stop / Resume / menu
        ui.horizontal(|ui| {
            let is_paused = spectrogram_manager
                .spectrogram_registry
                .contains(&self.selected_spectrogram.clone().unwrap_or_default())
                && self.is_paused(spectrogram_manager);

            ui.add_enabled_ui(!is_paused, |ui| {
                if ui.button("Stop").clicked()
                    && let Some(name) = &self.selected_spectrogram
                {
                    commands.push(SpectrogramCommand::Pause {
                        db_name: name.clone(),
                    });
                }
            });
            ui.add_enabled_ui(is_paused, |ui| {
                if ui.button("Resume").clicked()
                    && let Some(name) = &self.selected_spectrogram
                {
                    commands.push(SpectrogramCommand::Resume {
                        db_name: name.clone(),
                    });
                }
            });

            ui.menu_button("…", |ui| {
                ui.checkbox(&mut self.pause_visual, "Pause Visual Updates");
                if ui
                    .checkbox(&mut self.time_selector_enabled, "Time Selector")
                    .changed()
                    && !self.time_selector_enabled
                {
                    // reset selector info text; derived on next frame
                }
                if ui.button("Selection to Spectrum").clicked() {
                    self.begin_export(true);
                }
                if ui.button("Accumulated to Spectrum").clicked() {
                    self.begin_export(false);
                }
                ui.separator();
                ui.checkbox(&mut self.show_break_lines, "Show Break Lines");
                ui.checkbox(&mut self.keep_aspect, "Keep Aspect Ratio");
                ui.checkbox(&mut self.show_date_on_y, "Show Date on Y");
                ui.separator();
                if ui.button("Add ROI").clicked() {
                    self.add_roi_dialog = Some(AddRoiDialogState::default());
                }
                if ui.button("Load ROIs").clicked() {
                    self.gui_actions
                        .push(GuiAction::OpenDataLibrary(Some(DataLibraryTab::Roi)));
                }
                if ui.button("Import ROIs").clicked() {
                    commands.push(SpectrogramCommand::ImportRois);
                }
                if ui.button("Clear ROIs").clicked() {
                    self.pending_clear_rois_confirm = true;
                }
            });
        });
    }
    const fn is_paused(&self, _spectrogram_manager: &SpectrogramManager) -> bool {
        // Pause state isn't stored in the manager's registry (which is just
        // names), so we reflect the local toggle. Replace with a manager
        // lookup once `Spectrogram::paused` is accessible from App.
        false
    }
    fn render_info_pane(
        &self,
        spectrogram_data: &HashMap<String, Arc<WrappedSpectrogramData>>,
        ui: &mut egui::Ui,
    ) {
        let text = self
            .selected_spectrogram
            .as_ref()
            .and_then(|name| spectrogram_data.get(name))
            .map(|p| self.build_info_text(p))
            .unwrap_or_default();

        egui::ScrollArea::vertical()
            .id_salt("spectrogram_info_pane")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut view = text.as_str();
                ui.add(
                    egui::TextEdit::multiline(&mut view)
                        .desired_width(f32::INFINITY)
                        .font(egui::TextStyle::Monospace)
                        .interactive(false),
                );
            });
    }
    fn build_info_text(&self, p: &WrappedSpectrogramData) -> String {
        let (dose, dose_unit) = format_dose(p.estimated_dose);
        let start = epoch_to_local_string(p.start_date);
        let duration = format_duration(p.duration);

        let total = format!(
            "Database:\n  {}\n\
             Instrument: {}\n\
             Start Date: {}\n\
             Duration: {}\n\
             Estimated Dose: {:.3} {}\n\
             Time Interval: {}s\n\
             Spectrum Concat Factor: {}\n\
             Spectrum Channels: {}",
            p.db_name,
            p.instrument,
            start,
            duration,
            dose,
            dose_unit,
            p.save_interval,
            p.concat,
            p.spect_channels,
        );

        if self.time_selector_enabled && !p.spectrogram.is_empty() {
            let n_rows = p.spectrogram.len();
            let (lo, hi) = self.normalise_selector(n_rows);
            // Reversed-row space: `0` is newest, `n_rows - 1` is oldest.
            // Half-open `[lo, hi)`: oldest included row is `hi - 1`, newest is `lo`.
            let oldest_rev = hi.saturating_sub(1).min(n_rows - 1);
            let newest_rev = lo.min(n_rows - 1);
            let start_ts = p
                .timestamp_deque
                .get(n_rows - 1 - oldest_rev)
                .copied()
                .unwrap_or(0.0);
            let stop_ts = p
                .timestamp_deque
                .get(n_rows - 1 - newest_rev)
                .copied()
                .unwrap_or(0.0);
            let duration = hi.saturating_sub(lo) as f64 * p.save_interval;
            format!(
                "{}\n\n= Time Selector =\nDuration: {}\n{} -> {}",
                total,
                format_duration_secs(duration),
                epoch_to_local_string(start_ts),
                epoch_to_local_string(stop_ts),
            )
        } else {
            total
        }
    }
    fn normalise_selector(&self, n_rows: usize) -> (usize, usize) {
        let max = n_rows as f64;
        let a = self.selector_range.0.round().clamp(0.0, max) as usize;
        let b = self.selector_range.1.round().clamp(0.0, max) as usize;
        let (lo, mut hi) = (a.min(b), a.max(b));
        if hi == lo && n_rows > 0 {
            if hi < n_rows {
                hi += 1;
            } else if lo > 0 {
                return (lo - 1, hi);
            }
        }
        (lo, hi)
    }
    fn draw_bar_plot(
        &mut self,
        spectrogram_manager: &SpectrogramManager,
        spectrogram_data: &HashMap<String, Arc<WrappedSpectrogramData>>,
        ui: &mut egui::Ui,
    ) {
        if let Some(plot) = &mut self.bar_plot {
            plot.clear();
        }

        let Some(name) = &self.selected_spectrogram else {
            ui.centered_and_justified(|ui| {
                ui.label("No spectrogram selected — use Start New or Load");
            });
            return;
        };
        let Some(p) = spectrogram_data.get(name) else {
            ui.centered_and_justified(|ui| {
                ui.label("Waiting for data…");
            });
            return;
        };

        let bar_zoom_key = (name.clone(), p.spect_channels);
        let reset_bar_zoom = self.last_bar_zoom_key.as_ref() != Some(&bar_zoom_key);
        if reset_bar_zoom {
            self.last_bar_zoom_key = Some(bar_zoom_key);
        }

        // Derive x (calibrated Energy [keV]) and y (latest spectrum or half-open time-selector sum).
        // Honor `pause_visual` by reusing the frozen bar data unless switching spectrograms.
        if !self.pause_visual || reset_bar_zoom || self.last_bar_heights.is_empty() {
            let heights: Vec<f64> = if self.time_selector_enabled && !p.spectrogram.is_empty() {
                let n_rows = p.spectrogram.len();
                let (lo, hi) = self.normalise_selector(n_rows);
                let mut acc = vec![0.0f64; p.spect_channels];
                for i in lo..hi {
                    let idx = n_rows - 1 - i;
                    if let Some(row) = p.spectrogram.get(idx) {
                        for (j, &v) in row.iter().enumerate().take(p.spect_channels) {
                            acc[j] += v;
                        }
                    }
                }
                acc
            } else {
                p.latest_spectrum
                    .as_ref()
                    .map(|a| a.iter().copied().collect())
                    .unwrap_or_else(|| vec![0.0; p.spect_channels])
            };
            let x_vals: Vec<f64> = energy_axis(p)
                .map(|a| a.to_vec())
                .unwrap_or_else(|| (0..heights.len()).map(|i| i as f64).collect());
            let n = x_vals.len().min(heights.len());
            self.last_bar_x = x_vals[..n].to_vec();
            self.last_bar_heights = heights[..n].to_vec();
        }

        let Some(plot) = &mut self.bar_plot else {
            return;
        };

        plot.set_auto_reset_zoom(false);
        if !self.last_bar_x.is_empty() {
            let bar_color = Color32::from_rgb(0, 180, 0);
            if let Err(e) = plot.add_histogram_aligned(
                &self.last_bar_x,
                &self.last_bar_heights,
                bar_color,
                HistogramAlign::Center,
            ) {
                tracing::warn!("Failed to add bar histogram: {e}");
            }

            let y_max = self
                .last_bar_heights
                .iter()
                .copied()
                .filter(|v| v.is_finite())
                .fold(0.0_f64, f64::max);
            let y_top = (y_max * 1.05).max(1.0);
            if reset_bar_zoom {
                let x_lo = self.last_bar_x.first().copied().unwrap_or(0.0);
                let x_hi = self
                    .last_bar_x
                    .last()
                    .copied()
                    .unwrap_or(x_lo + 1.0)
                    .max(x_lo + 1e-6);
                plot.set_limits(x_lo, x_hi, 0.0, y_top, None);
            } else {
                plot.set_graph_y_limits(0.0, y_top, YAxis::Left);
            }
        }

        let plot_resp = plot.show(ui);
        let transform = &plot_resp.transform;
        let area = transform.area;
        let painter = ui.painter().with_clip_rect(area);
        let fill_color = Color32::from_rgba_unmultiplied(40, 110, 255, 45);
        let border_stroke = egui::Stroke::new(2.0, Color32::from_rgb(40, 110, 255));
        let hover_pos = plot_resp.response.hover_pos();

        // Render SpectrogramROI vertical blue bands on the bar plot (Python: top_spectrum_plot).
        let mut hovered_roi_tooltip: Option<String> = None;
        let mut right_clicked_tag: Option<String> = None;
        let right_clicked_pos = if plot_resp.response.secondary_clicked() {
            plot_resp.response.interact_pointer_pos()
        } else {
            None
        };

        for (tag, roi) in &spectrogram_manager.roi_registry {
            let e_lo = roi.e_region.0.min(roi.e_region.1);
            let e_hi = roi.e_region.0.max(roi.e_region.1);
            let px0 = transform.data_to_pixel(e_lo, 0.0).x;
            let px1 = transform.data_to_pixel(e_hi, 0.0).x;
            let x_min = px0.min(px1);
            let x_max = px0.max(px1);
            if x_max < area.left() || x_min > area.right() {
                continue;
            }
            let rect = egui::Rect::from_min_max(
                egui::pos2(x_min, area.top()),
                egui::pos2(x_max, area.bottom()),
            );
            painter.rect_filled(rect, 0.0, fill_color);
            painter.line_segment(
                [egui::pos2(x_min, area.top()), egui::pos2(x_min, area.bottom())],
                border_stroke,
            );
            painter.line_segment(
                [egui::pos2(x_max, area.top()), egui::pos2(x_max, area.bottom())],
                border_stroke,
            );

            if let Some(pos) = hover_pos
                && rect.contains(pos)
            {
                let title = if roi.alias.is_empty() {
                    tag.as_str()
                } else {
                    roi.alias.as_str()
                };
                let mut tip = format!("{title}\n{e_lo:.1} – {e_hi:.1} keV");
                if let Some(em) = &roi.emission {
                    tip.push_str(&format!("\n{em:?}"));
                }
                hovered_roi_tooltip = Some(tip);
            }
            if let Some(pos) = right_clicked_pos
                && rect.contains(pos)
            {
                right_clicked_tag = Some(tag.clone());
            }
        }

        if let Some(tip) = hovered_roi_tooltip {
            plot_resp.response.on_hover_text(tip);
        }
        if let Some(tag) = right_clicked_tag {
            self.gui_actions
                .push_cmd(AppCommand::RemoveSpectrogramRoi { tag });
        }
    }
    fn draw_waterfall_plot(
        &mut self,
        spectrogram_data: &HashMap<String, Arc<WrappedSpectrogramData>>,
        _theme_def: &ThemeDefinition,
        _settings: &Settings,
        commands: &mut Vec<SpectrogramCommand>,
        ui: &mut egui::Ui,
    ) {
        let Some(name) = &self.selected_spectrogram else {
            if let Some(plot) = &mut self.waterfall_plot {
                plot.clear();
            }
            self.last_image_key = None;
            ui.centered_and_justified(|ui| {
                ui.label("Waterfall");
            });
            return;
        };
        let Some(p) = spectrogram_data.get(name) else {
            if let Some(plot) = &mut self.waterfall_plot {
                plot.clear();
            }
            self.last_image_key = None;
            ui.centered_and_justified(|ui| {
                ui.label("Waiting for data…");
            });
            return;
        };

        let Some(plot) = &mut self.waterfall_plot else {
            return;
        };

        let n_rows = p.spectrogram.len();
        let channels = p.spect_channels;

        if n_rows == 0 || channels == 0 {
            plot.clear();
            self.last_image_key = None;
            plot.show(ui);
            return;
        }

        let x_cal = energy_axis(p);
        let (x_origin, x_scale, x_end) = if let Some(x_axis) = &x_cal
            && x_axis.len() >= 2
        {
            let e0 = x_axis[0];
            let e_last = x_axis[x_axis.len() - 1];
            let step = (e_last - e0) / (x_axis.len() - 1) as f64;
            if step.is_finite() && step > 0.0 {
                (e0 - 0.5 * step, step, e_last + 0.5 * step)
            } else {
                (0.0, 1.0, channels as f64)
            }
        } else {
            (0.0, 1.0, channels as f64)
        };
        let y_len = n_rows.max(256) as f64;
        // Non-inverted Y (`y = y_len` at top, `y = 0` at bottom) so rsplot's pan
        // direction matches the cursor. Reversed-row index `rev` (0 = newest) maps
        // to plot Y via `y_plot = y_len - rev`.
        let rev_to_y = |rev: f64| y_len - rev;
        let y_to_rev = |y: f64| y_len - y;

        // Upload the spectrogram 2D colormapped image when the data or LUT changes.
        // `image.wgsl` places texture row 0 at `origin.1` (bottom) and row `n_rows - 1`
        // at `origin.1 + n_rows` (top), so storing oldest-first at `origin.1 = y_len - n_rows`
        // pins the newest spectrum at the top (`y = y_len`, adjacent to the bar plot).
        let current_key = Arc::as_ptr(p) as usize;
        let data_changed = self.last_image_key != Some(current_key);
        let is_new_spec = self.last_zoom_spectrogram.as_deref() != Some(name.as_str());
        if (!self.pause_visual || is_new_spec) && (data_changed || self.lut_dirty) {
            plot.set_auto_reset_zoom(false);
            plot.clear_images();

            let mut data = vec![0.0f32; n_rows * channels];
            let mut max_val = 0.0f32;

            for r in 0..n_rows {
                let spec = &p.spectrogram[r];
                let count = spec.len().min(channels);
                let row_offset = r * channels;
                for c in 0..count {
                    let v = spec[c] as f32;
                    data[row_offset + c] = v;
                    if v.is_finite() && v > max_val {
                        max_val = v;
                    }
                }
            }

            if data_changed {
                let stride = (data.len() / 8192).max(1);
                let samples: Vec<f64> =
                    data.iter().step_by(stride).map(|&v| f64::from(v)).collect();
                self.lut_state.set_data(&samples, 48, false);
                let vmax = f64::from(max_val).max(5.0);
                self.lut_state.set_level_bounds(Some((0.0, vmax)));
                if self.lut_auto {
                    self.lut_state.set_levels(0.0, vmax);
                }
                if is_new_spec {
                    self.lut_state.auto_range();
                }
            }

            let lut_rgba: Vec<[u8; 4]> = self
                .lut_state
                .get_lookup_table(256)
                .into_iter()
                .map(|c| c.to_array())
                .collect();
            let vmin = self.lut_state.levels.0;
            let vmax = self.lut_state.levels.1.max(vmin + 1e-6);
            let colormap = Colormap::from_colors(&lut_rgba, vmin, vmax)
                .unwrap_or_else(|| Colormap::viridis(vmin, vmax));
            let geometry = ImageGeometry {
                origin: (x_origin, y_len - n_rows as f64),
                scale: (x_scale, 1.0),
                alpha: 1.0,
            };

            if let Err(e) = plot.add_image_with_geometry(
                channels as u32,
                n_rows as u32,
                &data,
                colormap,
                geometry,
            ) {
                tracing::warn!("Failed to add waterfall image: {e}");
            }

            self.last_image_key = Some(current_key);
            self.lut_dirty = false;
        }

        // Sync draggable time-selector markers before checking whether markers need rebuild.
        let max_row = n_rows as f64;
        if self.time_selector_enabled
            && let Some((h1, h2)) = self.selector_handles
        {
            if let Some((_, y1)) = plot.marker_position(h1) {
                self.selector_range.0 = y_to_rev(y1).clamp(0.0, max_row);
            }
            if let Some((_, y2)) = plot.marker_position(h2) {
                self.selector_range.1 = y_to_rev(y2).clamp(0.0, max_row);
            }
        }

        // Rebuild markers only when data/toggles change (freezing data key when `pause_visual`).
        let effective_key = if self.pause_visual {
            self.last_image_key.unwrap_or(current_key)
        } else {
            current_key
        };
        let markers_key = (
            effective_key,
            self.show_break_lines,
            self.time_selector_enabled,
        );
        if self.last_markers_key != Some(markers_key) {
            plot.clear_markers();
            self.selector_handles = None;

            // Break lines (reversed-row indices where a time gap appears) in red dashed 2px.
            if self.show_break_lines && n_rows > 1 {
                let expected_dt = p.save_interval.max(1e-6);
                let mut break_rows: Vec<f64> = Vec::new();
                let mut prev: Option<f64> = None;
                let mut prev_idx: i64 = -1;
                for (i, &t) in p.timestamp_deque.iter().enumerate() {
                    if t <= 0.0 {
                        continue;
                    }
                    if let Some(pt) = prev
                        && (t - pt).abs() > f64::mul_add(expected_dt, 1.5, 1.0)
                    {
                        let row = (n_rows - 1) as f64 - prev_idx as f64;
                        break_rows.push(row.max(0.0));
                    }
                    prev = Some(t);
                    prev_idx = i as i64;
                }
                let break_color = Color32::from_rgba_unmultiplied(255, 0, 0, 180);
                for row in break_rows {
                    let mut m = Marker::hline(rev_to_y(row))
                        .with_line_style(LineStyle::Dashed)
                        .with_line_width(2.0)
                        .with_draggable(false);
                    m.color = break_color;
                    plot.add_marker_data(&m);
                }
            }

            // Draggable time selector horizontal lines on the waterfall plot.
            if self.time_selector_enabled {
                let mut m1 = Marker::hline(rev_to_y(self.selector_range.0.clamp(0.0, max_row)))
                    .with_line_style(LineStyle::Solid)
                    .with_line_width(2.0)
                    .with_draggable(true);
                m1.color = Color32::from_rgb(80, 200, 255);
                let h1 = plot.add_marker_data(&m1);

                let mut m2 = Marker::hline(rev_to_y(self.selector_range.1.clamp(0.0, max_row)))
                    .with_line_style(LineStyle::Solid)
                    .with_line_width(2.0)
                    .with_draggable(true);
                m2.color = Color32::from_rgb(80, 200, 255);
                let h2 = plot.add_marker_data(&m2);
                self.selector_handles = Some((h1, h2));
            }

            self.last_markers_key = Some(markers_key);
        } else if self.time_selector_enabled
            && let Some((h1, h2)) = self.selector_handles
        {
            plot.set_marker_position(
                h1,
                0.0,
                rev_to_y(self.selector_range.0.clamp(0.0, max_row)),
            );
            plot.set_marker_position(
                h2,
                0.0,
                rev_to_y(self.selector_range.1.clamp(0.0, max_row)),
            );
        }

        // Enforce bounds, non-inverted Y (newest row at `y_len` = top), and aspect ratio.
        plot.set_x_min_pos(Some(x_origin));
        plot.set_x_max_pos(Some(x_end));
        plot.set_y_min_pos(Some(0.0));
        plot.set_y_max_pos(Some(y_len));
        plot.set_y_inverted(false);
        plot.set_keep_data_aspect_ratio(self.keep_aspect);

        if is_new_spec {
            plot.set_limits(x_origin, x_end, 0.0, y_len, None);
            self.last_zoom_spectrogram = Some(name.clone());
        }

        let (y_vis_min, y_vis_max) = plot.y_limits(YAxis::Left).unwrap_or((0.0, y_len));
        let plot_resp = plot.show(ui);
        let transform = &plot_resp.transform;
        let resp = &plot_resp.response;
        let area = transform.area;

        // Paint custom local wall-clock Y-axis timestamps (`%H:%M:%S` / `%H:%M:%S\n%m-%d`)
        // and horizontal grid lines in the left gutter.
        let painter = ui.painter();
        let text_color = ui.visuals().text_color();
        let grid_color = text_color.gamma_multiply(0.18);
        let tick_stroke = egui::Stroke::new(1.0, text_color.gamma_multiply(0.5));
        let font = egui::FontId::proportional(10.5);
        let n_ticks = 10usize;
        let y_lo_vis = y_vis_min.min(y_vis_max);
        let y_hi_vis = y_vis_min.max(y_vis_max);
        let y_span = (y_hi_vis - y_lo_vis).max(1e-6);

        for i in 0..n_ticks {
            let frac = i as f64 / (n_ticks - 1) as f64;
            let y_pos = y_lo_vis + frac * y_span;
            let py = transform.data_to_pixel(x_origin, y_pos).y;
            if py < area.top() - 1.0 || py > area.bottom() + 1.0 {
                continue;
            }
            painter
                .with_clip_rect(area)
                .hline(area.x_range(), py, egui::Stroke::new(1.0, grid_color));
            painter.line_segment(
                [egui::pos2(area.left() - 4.0, py), egui::pos2(area.left(), py)],
                tick_stroke,
            );
            let rev_idx = y_to_rev(y_pos).round();
            if rev_idx >= 0.0 && (rev_idx as usize) < n_rows {
                let ts = p
                    .timestamp_deque
                    .get(n_rows - 1 - rev_idx as usize)
                    .copied()
                    .unwrap_or(0.0);
                let label = format_y_timestamp(ts, self.show_date_on_y);
                if !label.is_empty() {
                    painter.text(
                        egui::pos2(area.left() - 6.0, py),
                        egui::Align2::RIGHT_CENTER,
                        label,
                        font.clone(),
                        text_color,
                    );
                }
            }
        }

        // Translucent shaded band between the two time-selector lines (Python: LinearRegionItem).
        if self.time_selector_enabled {
            let y0 = rev_to_y(self.selector_range.0.min(self.selector_range.1).clamp(0.0, max_row));
            let y1 = rev_to_y(self.selector_range.0.max(self.selector_range.1).clamp(0.0, max_row));
            let py0 = transform.data_to_pixel(x_origin, y0).y;
            let py1 = transform.data_to_pixel(x_origin, y1).y;
            let band = egui::Rect::from_min_max(
                egui::pos2(area.left(), py0.min(py1)),
                egui::pos2(area.right(), py0.max(py1)),
            );
            painter.with_clip_rect(area).rect_filled(
                band,
                0.0,
                Color32::from_rgba_unmultiplied(80, 200, 255, 38),
            );
        }

        // Shift+drag on waterfall directly in calibrated keV space to add a SpectrogramROI.
        if self.roi_drag_start_x.is_none()
            && resp.drag_started()
            && ui.input(|i| i.modifiers.shift)
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let x_val = transform.pixel_to_data(pos).0.clamp(x_origin, x_end);
            self.roi_drag_start_x = Some(x_val);
        }

        if let Some(x0) = self.roi_drag_start_x {
            let x1 = resp
                .interact_pointer_pos()
                .map_or(x0, |p| transform.pixel_to_data(p).0.clamp(x_origin, x_end));
            let px0 = transform.data_to_pixel(x0.min(x1), 0.0).x;
            let px1 = transform.data_to_pixel(x0.max(x1), 0.0).x;
            let band = egui::Rect::from_min_max(
                egui::pos2(px0, area.top()),
                egui::pos2(px1, area.bottom()),
            );
            painter.with_clip_rect(area).rect_filled(
                band,
                0.0,
                Color32::from_rgba_unmultiplied(40, 110, 255, 55),
            );

            if !resp.is_pointer_button_down_on() {
                self.roi_drag_start_x = None;
                let e0 = x0.min(x1);
                let e1 = x0.max(x1);
                if (e1 - e0).abs() > 0.0 {
                    commands.push(SpectrogramCommand::AddRoi {
                        e_region: (e0, e1),
                        alias: None,
                    });
                }
            }
        }
    }
    fn render_time_selector(
        &mut self,
        spectrogram_data: &HashMap<String, Arc<WrappedSpectrogramData>>,
        ui: &mut egui::Ui,
    ) {
        let Some(name) = &self.selected_spectrogram else {
            return;
        };
        let Some(p) = spectrogram_data.get(name) else {
            return;
        };
        let n_rows = p.spectrogram.len();
        if n_rows == 0 {
            return;
        }

        // DragValue range matches half-open `[0, n_rows]`.
        ui.horizontal(|ui| {
            ui.label("Time selector:");
            ui.add(
                egui::DragValue::new(&mut self.selector_range.0)
                    .speed(0.2)
                    .range(0.0..=n_rows as f64),
            );
            ui.label("→");
            ui.add(
                egui::DragValue::new(&mut self.selector_range.1)
                    .speed(0.2)
                    .range(0.0..=n_rows as f64),
            );
        });
    }
    fn begin_export(&mut self, use_selection: bool) {
        let Some(name) = self.selected_spectrogram.clone() else {
            self.pending_message = Some("No spectrogram to export".into());
            return;
        };
        let row_range = if use_selection && self.time_selector_enabled {
            Some(self.normalise_selector(usize::MAX))
        } else {
            None
        };
        // `normalise_selector(usize::MAX)` above is a hint; the actual range
        // is normalised against the live packet inside the dialog handler.
        self.export_dialog = Some(ExportDialogState {
            db_name: name.clone(),
            spectrum_name: name,
            remark: String::new(),
            row_range,
        });
    }
    fn render_start_dialog(&mut self, commands: &mut Vec<SpectrogramCommand>, ui: &egui::Ui) {
        let Some(mut dialog) = self.start_dialog.take() else {
            return;
        };
        // App fills the device list when it detects the dialog is open;
        // see the App-side handler for that plumbing.

        let mut open = true;
        let mut accepted = false;
        let mut close_requested = false;

        egui::Window::new("Start Spectrogram")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ui.ctx(), |ui| {
                egui::Grid::new("sg_start_grid")
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label("Instrument:");
                        egui::ComboBox::from_id_salt("sg_start_device")
                            .selected_text(&dialog.device)
                            .show_ui(ui, |ui| {
                                for d in &dialog.devices {
                                    ui.selectable_value(&mut dialog.device, d.clone(), d);
                                }
                            });
                        ui.end_row();

                        ui.label("File name:");
                        ui.text_edit_singleline(&mut dialog.db_name);
                        ui.end_row();

                        ui.label("Interval (s):");
                        ui.add(
                            egui::DragValue::new(&mut dialog.interval)
                                .speed(0.1)
                                .range(0.001..=1_000_000.0),
                        );
                        ui.end_row();

                        ui.label("Channel trunc:");
                        ui.horizontal(|ui| {
                            for &v in &[1usize, 2, 4, 8] {
                                ui.radio_value(&mut dialog.channel_truncation, v, v.to_string());
                            }
                        });
                        ui.end_row();
                    });

                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button("OK").clicked() {
                        accepted = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close_requested = true;
                    }
                });
            });

        if accepted && !dialog.device.is_empty() {
            commands.push(SpectrogramCommand::Start {
                db_name: dialog.db_name.replace(':', "-"),
                device: dialog.device.clone(),
                interval: dialog.interval,
                channel_truncation: dialog.channel_truncation,
            });
            close_requested = true;
        }

        if close_requested {
            open = false;
        }

        if open {
            self.start_dialog = Some(dialog);
        }
    }
    fn render_export_dialog(&mut self, commands: &mut Vec<SpectrogramCommand>, ui: &egui::Ui) {
        let Some(mut dialog) = self.export_dialog.take() else {
            return;
        };
        let mut open = true;
        let mut accepted = false;
        let mut cancel_requested = false;

        egui::Window::new("Export Spectrum from Spectrogram")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ui.ctx(), |ui| {
                egui::Grid::new("sg_export_grid")
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label("Name:");
                        ui.text_edit_singleline(&mut dialog.spectrum_name);
                        ui.end_row();
                        ui.label("Remark:");
                        ui.text_edit_singleline(&mut dialog.remark);
                        ui.end_row();
                    });
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button("OK").clicked() {
                        accepted = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel_requested = true;
                    }
                });
            });

        if cancel_requested {
            open = false;
        }

        if accepted {
            if dialog.spectrum_name.trim().is_empty() {
                self.pending_message = Some("Invalid name".into());
            } else if let Some(range) = dialog.row_range {
                commands.push(SpectrogramCommand::ExportSelection {
                    db_name: dialog.db_name.clone(),
                    spectrum_name: dialog.spectrum_name.clone(),
                    remark: dialog.remark.clone(),
                    row_range: range,
                });
            } else {
                commands.push(SpectrogramCommand::ExportAccumulated {
                    db_name: dialog.db_name.clone(),
                    spectrum_name: dialog.spectrum_name.clone(),
                    remark: dialog.remark.clone(),
                });
            }
            open = false;
        }

        if open {
            self.export_dialog = Some(dialog);
        }
    }
    fn render_add_roi_dialog(&mut self, commands: &mut Vec<SpectrogramCommand>, ui: &egui::Ui) {
        let Some(mut dialog) = self.add_roi_dialog.take() else {
            return;
        };

        let mut open = true;
        let mut accepted = false;
        let mut cancel_requested = false;

        egui::Window::new("Add Spectrogram ROI")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ui.ctx(), |ui| {
                egui::Grid::new("sg_add_roi_grid")
                    .num_columns(2)
                    .spacing([8.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("Low (keV):");
                        ui.text_edit_singleline(&mut dialog.low);
                        ui.end_row();

                        ui.label("High (keV):");
                        ui.text_edit_singleline(&mut dialog.high);
                        ui.end_row();

                        ui.label("Alias (optional):");
                        ui.text_edit_singleline(&mut dialog.alias);
                        ui.end_row();
                    });

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Add").clicked() {
                        accepted = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel_requested = true;
                    }
                });
            });

        if cancel_requested {
            open = false;
        }

        if accepted {
            let low = dialog.low.trim().parse::<f64>();
            let high = dialog.high.trim().parse::<f64>();
            match (low, high) {
                (Ok(l), Ok(h)) if l.is_finite() && h.is_finite() && (h - l).abs() > 0.0 => {
                    let alias = {
                        let t = dialog.alias.trim();
                        if t.is_empty() {
                            None
                        } else {
                            Some(t.to_string())
                        }
                    };
                    commands.push(SpectrogramCommand::AddRoi {
                        e_region: (l.min(h), l.max(h)),
                        alias,
                    });
                    open = false;
                }
                _ => {
                    self.pending_message =
                        Some("Enter valid distinct low/high energies (keV)".into());
                }
            }
        }

        if open {
            self.add_roi_dialog = Some(dialog);
        }
    }
    fn render_confirm_clear_rois(
        &mut self,
        _spectrogram_manager: &SpectrogramManager,
        commands: &mut Vec<SpectrogramCommand>,
        ui: &egui::Ui,
    ) {
        if !self.pending_clear_rois_confirm {
            return;
        }
        let mut decision: Option<bool> = None;
        egui::Window::new("Clear ROIs")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ui.ctx(), |ui| {
                ui.label("Clear all spectrogram ROIs?");
                ui.horizontal(|ui| {
                    if ui.button("Yes").clicked() {
                        decision = Some(true);
                    }
                    if ui.button("No").clicked() {
                        decision = Some(false);
                    }
                });
            });
        match decision {
            Some(true) => {
                commands.push(SpectrogramCommand::ClearRois);
                self.pending_clear_rois_confirm = false;
            }
            Some(false) => self.pending_clear_rois_confirm = false,
            None => {}
        }
    }
}

// ===========================================================================
// Helpers
// ===========================================================================

fn energy_axis(p: &WrappedSpectrogramData) -> Option<Array1<f64>> {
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

fn epoch_to_local_string(ts: f64) -> String {
    Local
        .timestamp_opt(ts as i64, 0)
        .single()
        .map(|dt: DateTime<Local>| dt.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_default()
}

fn format_y_timestamp(ts: f64, show_date: bool) -> String {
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

fn format_duration(seconds: f64) -> String {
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

fn format_duration_secs(seconds: f64) -> String {
    format_duration(seconds)
}

fn format_dose(dose: f64) -> (f64, &'static str) {
    if dose < 5e-1 {
        (dose * 1e3, "nSv")
    } else if dose > 5e2 {
        (dose * 1e-3, "mSv")
    } else {
        (dose, "uSv")
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;
    use luracs_core::settings::{PathOverrides, Paths};
    use luracs_core::spectrogram::SpectrogramState;
    use luracs_core::theme;

    fn make_test_settings(dir: &std::path::Path) -> Settings {
        let paths = Paths::with_overrides(
            PathOverrides::default()
                .config(dir.join("cfg"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.to_path_buf()),
        )
        .unwrap();
        Settings::builder().paths(paths).build().unwrap()
    }

    fn make_sample_data(name: &str) -> Arc<WrappedSpectrogramData> {
        let row0 = Array1::from_vec(vec![1.0, 4.0, 2.0, 0.5]);
        let row1 = Array1::from_vec(vec![2.0, 8.0, 3.0, 1.0]);
        Arc::new(WrappedSpectrogramData {
            db_name: name.to_string(),
            instrument: "MockDet".to_string(),
            calibration_coefficients: vec![100.0, 0.0],
            start_date: 1_700_000_000.0,
            duration: 65.0,
            concat: 1,
            spect_channels: 4,
            save_interval: 1.0,
            latest_spectrum: Some(row1.clone()),
            spectrogram: vec![row0, row1],
            timestamp_deque: vec![1_700_000_000.0, 1_700_000_010.0],
            time_delta: 10.0,
            estimated_dose: 0.25,
            status: SpectrogramState::Active,
            gps_queue: vec![None, None],
            count_rate_queue: vec![10.0, 14.0],
            dose_rate_queue: vec![0.1, 0.15],
        })
    }

    #[test]
    fn test_formatting_and_energy_axis_helpers() {
        assert_eq!(format_duration(0.0), "0");
        assert_eq!(format_duration(65.0), "1:05");
        assert_eq!(format_duration(3665.0), "1:01:05");

        assert_eq!(format_dose(0.25), (250.0, "nSv"));
        assert_eq!(format_dose(10.0), (10.0, "uSv"));
        assert_eq!(format_dose(1000.0), (1.0, "mSv"));

        let data = make_sample_data("sg1");
        let axis = energy_axis(&data).unwrap();
        assert_eq!(axis.as_slice().unwrap(), &[0.0, 100.0, 200.0, 300.0]);
        assert!(!epoch_to_local_string(1_700_000_000.0).is_empty());

        // Y-axis timestamp formatting & LUT defaults
        assert!(format_y_timestamp(0.0, false).is_empty());
        assert!(!format_y_timestamp(1_700_000_000.0, false).contains('\n'));
        assert!(format_y_timestamp(1_700_000_000.0, true).contains('\n'));

        let mut screen = SpectrogramScreen::new(None);
        assert!(!screen.lut_auto);
        assert_eq!(screen.lut_state.levels, (0.0, 5.0));

        // Time selector info text prints older -> newer with half-open duration
        screen.time_selector_enabled = true;
        screen.selector_range = (0.0, 2.0);
        let info = screen.build_info_text(&data);
        let older = epoch_to_local_string(1_700_000_000.0);
        let newer = epoch_to_local_string(1_700_000_010.0);
        assert!(info.contains(&format!("{older} -> {newer}")));
    }

    #[test]
    fn test_kittest_spectrogram_screen_controls_and_dialogs() {
        let dir = std::env::temp_dir().join("luracs_sg_screen_test");
        drop(std::fs::create_dir_all(&dir));
        let settings = make_test_settings(&dir);
        let theme = theme::dark();

        let mut mgr = SpectrogramManager::new();
        mgr.spectrogram_registry.insert("sg_alpha".to_string());
        let mut data_map = HashMap::new();
        data_map.insert("sg_alpha".to_string(), make_sample_data("sg_alpha"));

        struct State {
            screen: SpectrogramScreen,
            mgr: SpectrogramManager,
            data: HashMap<String, Arc<WrappedSpectrogramData>>,
            settings: Settings,
            theme: ThemeDefinition,
            devices: Vec<String>,
            actions: Vec<GuiAction>,
        }

        let mut harness = Harness::builder()
            .with_size(egui::vec2(1000.0, 680.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    st.screen
                        .render(ui, &st.mgr, &st.data, &st.settings, &st.theme, &st.devices);
                    st.actions.extend(st.screen.gui_actions.drain());
                },
                State {
                    screen: SpectrogramScreen::new(None),
                    mgr,
                    data: data_map,
                    settings,
                    theme,
                    devices: vec!["Det1".into()],
                    actions: Vec::new(),
                },
            );
        harness.run();
        assert_eq!(
            harness.state().screen.selected_spectrogram.as_deref(),
            Some("sg_alpha")
        );

        // Start New dialog -> OK -> emits SpectrogramCommand::Start
        harness.get_by_label("Start New").click();
        harness.run();
        assert!(harness.state().screen.start_dialog.is_some());
        harness.get_by_label("OK").click();
        harness.run();
        assert!(matches!(
            harness.state().actions.last(),
            Some(GuiAction::Spectrogram(SpectrogramCommand::Start { .. }))
        ));

        // Load -> OpenDataLibrary(Some(DataLibraryTab::Spectrogram))
        harness.get_by_label("Load").click();
        harness.run();
        assert!(matches!(
            harness.state().actions.last(),
            Some(GuiAction::OpenDataLibrary(Some(
                DataLibraryTab::Spectrogram
            )))
        ));

        // Stop -> SpectrogramCommand::Pause
        harness.get_by_label("Stop").click();
        harness.run();
        assert!(matches!(
            harness.state().actions.last(),
            Some(GuiAction::Spectrogram(SpectrogramCommand::Pause { .. }))
        ));

        // Menu actions: Time Selector + Clear ROIs + Accumulated to Spectrum
        harness.get_by_label("…").click();
        harness.run();
        harness.get_by_label("Time Selector").click();
        harness.run();
        assert!(harness.state().screen.time_selector_enabled);

        if harness.query_by_label("Clear ROIs").is_none() {
            harness.get_by_label("…").click();
            harness.run();
        }
        harness.get_by_label("Clear ROIs").click();
        harness.run();
        assert!(harness.state().screen.pending_clear_rois_confirm);
        harness.get_by_label("Yes").click();
        harness.run();
        assert!(matches!(
            harness.state().actions.last(),
            Some(GuiAction::Spectrogram(SpectrogramCommand::ClearRois))
        ));

        harness.get_by_label("…").click();
        harness.run();
        harness.get_by_label("Accumulated to Spectrum").click();
        harness.run();
        assert!(harness.state().screen.export_dialog.is_some());
        harness.get_by_label("OK").click();
        harness.run();
        assert!(matches!(
            harness.state().actions.last(),
            Some(GuiAction::Spectrogram(
                SpectrogramCommand::ExportAccumulated { .. }
            ))
        ));

        // Unload -> SpectrogramCommand::Close
        harness.get_by_label("Unload").click();
        harness.run();
        assert!(matches!(
            harness.state().actions.last(),
            Some(GuiAction::Spectrogram(SpectrogramCommand::Close { .. }))
        ));

        drop(std::fs::remove_dir_all(&dir));
    }
}
