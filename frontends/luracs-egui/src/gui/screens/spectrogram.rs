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
//! - The waterfall renders a 2D colormapped (Viridis) image with non-inverted Y
//!   (newest spectrum pinned at the top, older spectra below), per-spectrogram
//!   LUT state that starts zoom-fitted with `Auto` enabled on first load and
//!   preserves manual zoom/levels/gradient across spectrogram switches, and
//!   local wall-clock Y-axis timestamp ticks (`%H:%M:%S` / `%H:%M:%S\n%m-%d`).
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
use luracs_core::{AppCommand, SpectrogramManager, SpectrogramRoi};
use luracs_domain::Edge;
use luracs_numerics::polyval;

const ROI_GRAB_PX: f32 = 6.0;
const MIN_SG_ROI_WIDTH: f64 = 1e-3;
const TIME_SELECTOR_GRAB_PX: f32 = 10.0;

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

#[derive(Debug, Clone)]
pub struct EditRoiDialogState {
    pub tag: String,
    pub alias: String,
    pub low: String,
    pub high: String,
    pub error: Option<String>,
}

impl EditRoiDialogState {
    fn from_roi(roi: &SpectrogramRoi) -> Self {
        let lo = roi.e_region.0.min(roi.e_region.1);
        let hi = roi.e_region.0.max(roi.e_region.1);
        Self {
            tag: roi.tag.clone(),
            alias: roi.alias.clone(),
            low: format!("{lo:.2}"),
            high: format!("{hi:.2}"),
            error: None,
        }
    }
}

#[derive(Debug, Clone)]
struct SavedLutState {
    lut_state: HistogramLutState,
    lut_auto: bool,
    initialized: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SgRoiPlot {
    Bar,
    Waterfall,
}

#[derive(Debug, Clone, PartialEq)]
enum SgRoiInteraction {
    Idle,
    Creating {
        plot: SgRoiPlot,
        start_x: f64,
        current_x: f64,
    },
    DraggingEdge {
        plot: SgRoiPlot,
        tag: String,
        edge: Edge,
        current_region: (f64, f64),
    },
    DraggingRegion {
        plot: SgRoiPlot,
        tag: String,
        grab_x: f64,
        initial_region: (f64, f64),
        current_region: (f64, f64),
    },
}

impl SgRoiInteraction {
    const fn is_active(&self) -> bool {
        !matches!(self, Self::Idle)
    }
    const fn plot(&self) -> Option<SgRoiPlot> {
        match self {
            Self::Idle => None,
            Self::Creating { plot, .. }
            | Self::DraggingEdge { plot, .. }
            | Self::DraggingRegion { plot, .. } => Some(*plot),
        }
    }
    fn live_override_for(&self, tag: &str) -> Option<(f64, f64)> {
        match self {
            Self::DraggingEdge {
                tag: active_tag,
                current_region,
                ..
            }
            | Self::DraggingRegion {
                tag: active_tag,
                current_region,
                ..
            } if active_tag == tag => Some(*current_region),
            _ => None,
        }
    }
    const fn active_range(&self) -> Option<(f64, f64)> {
        match self {
            Self::Idle => None,
            Self::Creating {
                start_x, current_x, ..
            } => Some((start_x.min(*current_x), start_x.max(*current_x))),
            Self::DraggingEdge { current_region, .. }
            | Self::DraggingRegion { current_region, .. } => Some(*current_region),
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

    // Dialogs & ROI interaction
    pub start_dialog: Option<StartDialogState>,
    pub export_dialog: Option<ExportDialogState>,
    pub add_roi_dialog: Option<AddRoiDialogState>,
    pub edit_roi_dialog: Option<EditRoiDialogState>,
    pub selected_roi: Option<String>,
    roi_interaction: SgRoiInteraction,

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
    lut_initialized: bool,
    lut_dirty: bool,
    active_lut_spectrogram: Option<String>,
    lut_states: HashMap<String, SavedLutState>,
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
        lut_state.auto_level();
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
            edit_roi_dialog: None,
            selected_roi: None,
            roi_interaction: SgRoiInteraction::Idle,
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
            lut_auto: true,
            lut_initialized: false,
            lut_dirty: false,
            active_lut_spectrogram: None,
            lut_states: HashMap::new(),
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
    /// Persist the outgoing spectrogram's LUT state and restore (or initialize at
    /// zoom-fit + Auto) the newly selected spectrogram's LUT state.
    fn sync_active_lut_state(&mut self, spectrogram_manager: &SpectrogramManager) {
        self.lut_states
            .retain(|k, _| spectrogram_manager.spectrogram_registry.contains(k));
        if self.active_lut_spectrogram == self.selected_spectrogram {
            return;
        }
        if let Some(prev) = self.active_lut_spectrogram.take()
            && spectrogram_manager.spectrogram_registry.contains(&prev)
        {
            self.lut_states.insert(
                prev,
                SavedLutState {
                    lut_state: self.lut_state.clone(),
                    lut_auto: self.lut_auto,
                    initialized: self.lut_initialized,
                },
            );
        }
        if let Some(next) = self.selected_spectrogram.clone() {
            if let Some(saved) = self.lut_states.remove(&next) {
                self.lut_state = saved.lut_state;
                self.lut_auto = saved.lut_auto;
                self.lut_initialized = saved.initialized;
            } else {
                let mut lut_state = HistogramLutState::new_with_stops(GradientPreset::Viridis, 4);
                lut_state.auto_level();
                lut_state.auto_range();
                self.lut_state = lut_state;
                self.lut_auto = true;
                self.lut_initialized = false;
            }
            self.lut_dirty = true;
            self.active_lut_spectrogram = Some(next);
        }
    }
    #[cfg(test)]
    fn apply_lut_data(&mut self, samples: &[f64], max_val: f32) -> bool {
        apply_lut_data(
            &mut self.lut_state,
            &mut self.lut_auto,
            &mut self.lut_initialized,
            samples,
            max_val,
        )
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

        // Prune stale ROI selection / dialog / interaction state if an ROI was removed externally.
        if let Some(tag) = &self.selected_roi
            && !spectrogram_manager.roi_registry.contains_key(tag)
        {
            self.selected_roi = None;
        }
        if let Some(dialog) = &self.edit_roi_dialog
            && !spectrogram_manager.roi_registry.contains_key(&dialog.tag)
        {
            self.edit_roi_dialog = None;
        }
        match &self.roi_interaction {
            SgRoiInteraction::DraggingEdge { tag, .. }
            | SgRoiInteraction::DraggingRegion { tag, .. }
                if !spectrogram_manager.roi_registry.contains_key(tag) =>
            {
                self.roi_interaction = SgRoiInteraction::Idle;
            }
            _ => {}
        }

        // Keyboard shortcuts for selected ROI / active drag.
        if !ui.ctx().egui_wants_keyboard_input() {
            let (delete_pressed, esc_pressed) = ui.input(|i| {
                (
                    i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace),
                    i.key_pressed(egui::Key::Escape),
                )
            });
            if delete_pressed && let Some(tag) = self.selected_roi.take() {
                self.gui_actions
                    .push_cmd(AppCommand::RemoveSpectrogramRoi { tag });
            }
            if esc_pressed {
                if self.roi_interaction.is_active() {
                    self.roi_interaction = SgRoiInteraction::Idle;
                } else if self.edit_roi_dialog.is_some() {
                    self.edit_roi_dialog = None;
                } else {
                    self.selected_roi = None;
                }
            }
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

        // Save/restore per-spectrogram LUT state after any selection change in controls.
        self.sync_active_lut_state(spectrogram_manager);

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
                            if !self.lut_state.is_at_auto_level() {
                                self.lut_auto = false;
                            }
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
                    self.draw_bar_plot(spectrogram_manager, spectrogram_data, &mut commands, ui);
                });

            // Waterfall occupies the remaining space of this CentralPanel directly.
            self.draw_waterfall_plot(
                spectrogram_manager,
                spectrogram_data,
                theme_def,
                settings,
                &mut commands,
                ui,
            );
        });

        // ---- Modals ----
        self.render_start_dialog(&mut commands, ui);
        self.render_export_dialog(&mut commands, ui);
        self.render_add_roi_dialog(&mut commands, ui);
        self.render_edit_roi_dialog(ui);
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
        commands: &mut Vec<SpectrogramCommand>,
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

        let (x_origin, _x_scale, x_end) = energy_x_extent(p);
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

        let plot_resp = {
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

            plot.show(ui)
        };

        self.handle_and_draw_rois(
            SgRoiPlot::Bar,
            spectrogram_manager,
            &plot_resp,
            (x_origin, x_end),
            &[],
            commands,
            ui,
        );
    }
    fn draw_waterfall_plot(
        &mut self,
        spectrogram_manager: &SpectrogramManager,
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

        let (x_origin, x_scale, x_end) = energy_x_extent(p);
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

            for (r, spec) in p.spectrogram.iter().enumerate().take(n_rows) {
                let row_offset = r * channels;
                for (c, &val) in spec.iter().enumerate().take(channels) {
                    let v = val as f32;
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
                if apply_lut_data(
                    &mut self.lut_state,
                    &mut self.lut_auto,
                    &mut self.lut_initialized,
                    &samples,
                    max_val,
                ) {
                    ui.ctx().request_repaint();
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
            let y_pos = frac.mul_add(y_span, y_lo_vis);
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
        let mut blocked_y_pixels = Vec::new();
        if self.time_selector_enabled {
            let y0 = rev_to_y(self.selector_range.0.min(self.selector_range.1).clamp(0.0, max_row));
            let y1 = rev_to_y(self.selector_range.0.max(self.selector_range.1).clamp(0.0, max_row));
            let py0 = transform.data_to_pixel(x_origin, y0).y;
            let py1 = transform.data_to_pixel(x_origin, y1).y;
            blocked_y_pixels.push(py0);
            blocked_y_pixels.push(py1);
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

        // Render and interact with SpectrogramROIs directly on the waterfall plot too.
        self.handle_and_draw_rois(
            SgRoiPlot::Waterfall,
            spectrogram_manager,
            &plot_resp,
            (x_origin, x_end),
            &blocked_y_pixels,
            commands,
            ui,
        );
    }
    #[allow(clippy::too_many_arguments)]
    fn handle_and_draw_rois(
        &mut self,
        plot_kind: SgRoiPlot,
        spectrogram_manager: &SpectrogramManager,
        plot_resp: &rsplot::PlotResponse,
        x_bounds: (f64, f64),
        blocked_y_pixels: &[f32],
        commands: &mut Vec<SpectrogramCommand>,
        ui: &egui::Ui,
    ) {
        let transform = &plot_resp.transform;
        let resp = &plot_resp.response;
        let area = transform.area;
        let (x_lim_lo, x_lim_hi) = (x_bounds.0.min(x_bounds.1), x_bounds.0.max(x_bounds.1));
        let clamp_x = |x: f64| x.clamp(x_lim_lo, x_lim_hi);
        let x_to_px = |x: f64| transform.data_to_pixel(x, 0.0).x;
        let px_to_x = |px: f32| transform.pixel_to_data(egui::pos2(px, area.center().y)).0;
        let is_near_blocked_y = |py: f32| {
            blocked_y_pixels
                .iter()
                .any(|&by| (py - by).abs() <= TIME_SELECTOR_GRAB_PX)
        };

        // 1. Continue or finish an active drag started on this plot.
        if self.roi_interaction.plot() == Some(plot_kind) {
            if resp.dragged_by(egui::PointerButton::Primary)
                && let Some(pointer) = resp.interact_pointer_pos()
            {
                let data_x = px_to_x(pointer.x);
                if data_x.is_finite() {
                    let cx = clamp_x(data_x);
                    match &mut self.roi_interaction {
                        SgRoiInteraction::Creating { current_x, .. } => {
                            *current_x = cx;
                        }
                        SgRoiInteraction::DraggingEdge {
                            tag,
                            edge,
                            current_region,
                            ..
                        } => {
                            let next = compute_sg_roi_drag_bounds(
                                *current_region,
                                Some(*edge),
                                0.0,
                                cx,
                                (x_lim_lo, x_lim_hi),
                            );
                            *current_region = next;
                            self.gui_actions.push_cmd(
                                AppCommand::UpdateSpectrogramRoiBounds {
                                    tag: tag.clone(),
                                    e_region: next,
                                    recompute: false,
                                },
                            );
                        }
                        SgRoiInteraction::DraggingRegion {
                            tag,
                            grab_x,
                            initial_region,
                            current_region,
                            ..
                        } => {
                            let next = compute_sg_roi_drag_bounds(
                                *initial_region,
                                None,
                                *grab_x,
                                cx,
                                (x_lim_lo, x_lim_hi),
                            );
                            *current_region = next;
                            self.gui_actions.push_cmd(
                                AppCommand::UpdateSpectrogramRoiBounds {
                                    tag: tag.clone(),
                                    e_region: next,
                                    recompute: false,
                                },
                            );
                        }
                        SgRoiInteraction::Idle => {}
                    }
                }
            }

            if resp.drag_stopped() || !ui.input(|i| i.pointer.primary_down()) {
                match std::mem::replace(&mut self.roi_interaction, SgRoiInteraction::Idle) {
                    SgRoiInteraction::Creating {
                        start_x, current_x, ..
                    } => {
                        let lo = start_x.min(current_x);
                        let hi = start_x.max(current_x);
                        if hi - lo >= MIN_SG_ROI_WIDTH {
                            commands.push(SpectrogramCommand::AddRoi {
                                e_region: (lo, hi),
                                alias: None,
                            });
                        }
                    }
                    SgRoiInteraction::DraggingEdge {
                        tag,
                        current_region,
                        ..
                    }
                    | SgRoiInteraction::DraggingRegion {
                        tag,
                        current_region,
                        ..
                    } => {
                        self.gui_actions
                            .push_cmd(AppCommand::UpdateSpectrogramRoiBounds {
                                tag,
                                e_region: current_region,
                                recompute: true,
                            });
                    }
                    SgRoiInteraction::Idle => {}
                }
            }
        }

        // 2. Hit-test pointer, set cursor, and start new drags / clicks / right-click edits.
        let hover_pos = resp.hover_pos().filter(|p| area.contains(*p));
        let hover_blocked = hover_pos.is_some_and(|p| is_near_blocked_y(p.y));
        let hit = if hover_blocked {
            None
        } else {
            hover_pos.and_then(|p| {
                hit_test_sg_rois(
                    &spectrogram_manager.roi_registry,
                    &self.roi_interaction,
                    &x_to_px,
                    p.x,
                )
            })
        };

        if self.roi_interaction.plot() == Some(plot_kind) {
            match self.roi_interaction {
                SgRoiInteraction::DraggingEdge { .. } => {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                }
                SgRoiInteraction::DraggingRegion { .. } => {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                }
                SgRoiInteraction::Creating { .. } => {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
                }
                SgRoiInteraction::Idle => {}
            }
        } else if !self.roi_interaction.is_active() && !hover_blocked {
            match &hit {
                Some((_, Some(_))) => {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                }
                Some((_, None)) => {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                }
                None => {}
            }
        }

        if resp.drag_started_by(egui::PointerButton::Primary)
            && !self.roi_interaction.is_active()
            && let Some(press_pos) = ui
                .input(|i| i.pointer.press_origin())
                .or_else(|| resp.interact_pointer_pos())
            && area.contains(press_pos)
            && !is_near_blocked_y(press_pos.y)
        {
            if ui.input(|i| i.modifiers.shift) {
                let start_x = px_to_x(press_pos.x);
                if start_x.is_finite() {
                    let sx = clamp_x(start_x);
                    let current_x = resp
                        .interact_pointer_pos()
                        .map(|p| px_to_x(p.x))
                        .filter(|x| x.is_finite())
                        .map_or(sx, clamp_x);
                    self.roi_interaction = SgRoiInteraction::Creating {
                        plot: plot_kind,
                        start_x: sx,
                        current_x,
                    };
                }
            } else {
                let start_hit = hit_test_sg_rois(
                    &spectrogram_manager.roi_registry,
                    &self.roi_interaction,
                    &x_to_px,
                    press_pos.x,
                );
                match start_hit {
                    Some((tag, Some(edge))) => {
                        if let Some(roi) = spectrogram_manager.get_roi(&tag) {
                            let initial = (
                                roi.e_region.0.min(roi.e_region.1),
                                roi.e_region.0.max(roi.e_region.1),
                            );
                            let next = resp
                                .interact_pointer_pos()
                                .map(|p| px_to_x(p.x))
                                .filter(|x| x.is_finite())
                                .map_or(initial, |x| {
                                    compute_sg_roi_drag_bounds(
                                        initial,
                                        Some(edge),
                                        0.0,
                                        clamp_x(x),
                                        (x_lim_lo, x_lim_hi),
                                    )
                                });
                            self.selected_roi = Some(tag.clone());
                            self.roi_interaction = SgRoiInteraction::DraggingEdge {
                                plot: plot_kind,
                                tag: tag.clone(),
                                edge,
                                current_region: next,
                            };
                            if next != initial {
                                self.gui_actions.push_cmd(
                                    AppCommand::UpdateSpectrogramRoiBounds {
                                        tag,
                                        e_region: next,
                                        recompute: false,
                                    },
                                );
                            }
                        }
                    }
                    Some((tag, None)) => {
                        let grab_x = px_to_x(press_pos.x);
                        if grab_x.is_finite()
                            && let Some(roi) = spectrogram_manager.get_roi(&tag)
                        {
                            let gx = clamp_x(grab_x);
                            let initial = (
                                roi.e_region.0.min(roi.e_region.1),
                                roi.e_region.0.max(roi.e_region.1),
                            );
                            let next = resp
                                .interact_pointer_pos()
                                .map(|p| px_to_x(p.x))
                                .filter(|x| x.is_finite())
                                .map_or(initial, |x| {
                                    compute_sg_roi_drag_bounds(
                                        initial,
                                        None,
                                        gx,
                                        clamp_x(x),
                                        (x_lim_lo, x_lim_hi),
                                    )
                                });
                            self.selected_roi = Some(tag.clone());
                            self.roi_interaction = SgRoiInteraction::DraggingRegion {
                                plot: plot_kind,
                                tag: tag.clone(),
                                grab_x: gx,
                                initial_region: initial,
                                current_region: next,
                            };
                            if next != initial {
                                self.gui_actions.push_cmd(
                                    AppCommand::UpdateSpectrogramRoiBounds {
                                        tag,
                                        e_region: next,
                                        recompute: false,
                                    },
                                );
                            }
                        }
                    }
                    None => {}
                }
            }
        }

        if resp.clicked_by(egui::PointerButton::Primary)
            && !self.roi_interaction.is_active()
            && !hover_blocked
        {
            self.selected_roi = hit.as_ref().map(|(tag, _)| tag.clone());
        }

        if resp.secondary_clicked()
            && let Some(pos) = resp.interact_pointer_pos().or(hover_pos)
            && area.contains(pos)
            && let Some((tag, _)) = hit_test_sg_rois(
                &spectrogram_manager.roi_registry,
                &self.roi_interaction,
                &x_to_px,
                pos.x,
            )
            && let Some(roi) = spectrogram_manager.get_roi(&tag)
        {
            self.selected_roi = Some(tag);
            self.edit_roi_dialog = Some(EditRoiDialogState::from_roi(roi));
        }

        // 3. Render ROI vertical bands (with live preview bounds during drag).
        let painter = ui.painter().with_clip_rect(area);
        let active_edge = match &self.roi_interaction {
            SgRoiInteraction::DraggingEdge { tag, edge, .. } => Some((tag.as_str(), *edge)),
            _ => None,
        };
        let hovered_edge = hit
            .as_ref()
            .and_then(|(tag, edge)| edge.map(|e| (tag.as_str(), e)));

        let mut roi_tags: Vec<&String> = spectrogram_manager.roi_registry.keys().collect();
        roi_tags.sort();

        for tag in roi_tags {
            let Some(roi) = spectrogram_manager.roi_registry.get(tag) else {
                continue;
            };
            let (raw_lo, raw_hi) = self
                .roi_interaction
                .live_override_for(tag)
                .unwrap_or(roi.e_region);
            let e_lo = raw_lo.min(raw_hi);
            let e_hi = raw_lo.max(raw_hi);
            let px0 = x_to_px(e_lo);
            let px1 = x_to_px(e_hi);
            let x_min = px0.min(px1);
            let x_max = px0.max(px1);
            if x_max < area.left() - ROI_GRAB_PX || x_min > area.right() + ROI_GRAB_PX {
                continue;
            }

            let is_selected = self.selected_roi.as_deref() == Some(tag.as_str());
            let fill_alpha = match (plot_kind, is_selected) {
                (SgRoiPlot::Bar, true) => 70,
                (SgRoiPlot::Bar, false) => 42,
                (SgRoiPlot::Waterfall, true) => 48,
                (SgRoiPlot::Waterfall, false) => 24,
            };
            let base_rgb = if is_selected {
                Color32::from_rgb(80, 170, 255)
            } else {
                Color32::from_rgb(40, 110, 255)
            };
            let fill_color = Color32::from_rgba_unmultiplied(
                base_rgb.r(),
                base_rgb.g(),
                base_rgb.b(),
                fill_alpha,
            );
            let highlight_color = Color32::from_rgb(100, 220, 255);

            let lo_hl = active_edge == Some((tag.as_str(), Edge::Lower))
                || hovered_edge == Some((tag.as_str(), Edge::Lower));
            let hi_hl = active_edge == Some((tag.as_str(), Edge::Upper))
                || hovered_edge == Some((tag.as_str(), Edge::Upper));

            let lo_stroke = egui::Stroke::new(
                if lo_hl { 3.0 } else { 2.0 },
                if lo_hl { highlight_color } else { base_rgb },
            );
            let hi_stroke = egui::Stroke::new(
                if hi_hl { 3.0 } else { 2.0 },
                if hi_hl { highlight_color } else { base_rgb },
            );

            let rect = egui::Rect::from_min_max(
                egui::pos2(x_min, area.top()),
                egui::pos2(x_max, area.bottom()),
            );
            painter.rect_filled(rect, 0.0, fill_color);
            painter.line_segment(
                [egui::pos2(x_min, area.top()), egui::pos2(x_min, area.bottom())],
                lo_stroke,
            );
            painter.line_segment(
                [egui::pos2(x_max, area.top()), egui::pos2(x_max, area.bottom())],
                hi_stroke,
            );

            if plot_kind == SgRoiPlot::Bar && (x_max - x_min) >= 36.0 {
                let label = if roi.alias.is_empty() {
                    tag.as_str()
                } else {
                    roi.alias.as_str()
                };
                painter.text(
                    egui::pos2(x_min.max(area.left()) + 4.0, area.top() + 4.0),
                    egui::Align2::LEFT_TOP,
                    label,
                    egui::FontId::proportional(11.0),
                    Color32::from_rgb(200, 225, 255),
                );
            }
        }

        // Render live Shift+drag creation preview on BOTH plots so it spans top-to-bottom.
        if let SgRoiInteraction::Creating {
            start_x, current_x, ..
        } = &self.roi_interaction
        {
            let px0 = x_to_px(start_x.min(*current_x));
            let px1 = x_to_px(start_x.max(*current_x));
            let preview_color = Color32::from_rgb(100, 220, 255);
            let band = egui::Rect::from_min_max(
                egui::pos2(px0.min(px1), area.top()),
                egui::pos2(px0.max(px1), area.bottom()),
            );
            painter
                .rect_filled(band, 0.0, preview_color.gamma_multiply(0.22));
            let stroke = egui::Stroke::new(2.0, preview_color);
            painter.line_segment(
                [egui::pos2(band.left(), area.top()), egui::pos2(band.left(), area.bottom())],
                stroke,
            );
            painter.line_segment(
                [egui::pos2(band.right(), area.top()), egui::pos2(band.right(), area.bottom())],
                stroke,
            );
        }

        // Live energy readout badge while creating/resizing/moving an ROI on this plot.
        if self.roi_interaction.plot() == Some(plot_kind)
            && let Some((lo, hi)) = self.roi_interaction.active_range()
        {
            let text = format!("{lo:.1} – {hi:.1} keV");
            let font = egui::FontId::monospace(11.5);
            let galley = painter.layout_no_wrap(text, font, Color32::WHITE);
            let pad = egui::vec2(6.0, 3.0);
            let box_size = galley.size() + pad * 2.0;
            let pos = egui::pos2(area.right() - box_size.x - 8.0, area.top() + 8.0);
            let bg_rect = egui::Rect::from_min_size(pos, box_size);
            painter.rect_filled(bg_rect, 4.0, Color32::from_rgba_unmultiplied(15, 20, 30, 210));
            painter.galley(pos + pad, galley, Color32::WHITE);
        }

        // 4. Hover tooltip when not actively dragging.
        if !self.roi_interaction.is_active()
            && let Some((ref tag, _)) = hit
            && let Some(roi) = spectrogram_manager.get_roi(tag)
        {
            let e_lo = roi.e_region.0.min(roi.e_region.1);
            let e_hi = roi.e_region.0.max(roi.e_region.1);
            let title = if roi.alias.is_empty() {
                tag.as_str()
            } else {
                roi.alias.as_str()
            };
            egui::Tooltip::for_widget(resp).at_pointer().show(|ui| {
                ui.label(format!("{title} ({e_lo:.1} – {e_hi:.1} keV)"));
                if let Some(em) = &roi.emission {
                    let nuclide = em
                        .parent_nuclide
                        .as_ref()
                        .map(|n| n.to_name())
                        .unwrap_or_default();
                    let energy = em
                        .energy_kev
                        .as_ref()
                        .map(|q| format!("{:.1} keV", q.value.mean()))
                        .unwrap_or_default();
                    let line = format!("Nuclide: {nuclide} {energy}").trim().to_string();
                    if !line.is_empty() {
                        ui.label(line);
                    }
                }
                ui.weak("Drag edges to resize • Drag inside to move • Right-click to edit");
            });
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
    fn render_edit_roi_dialog(&mut self, ui: &egui::Ui) {
        let Some(mut dialog) = self.edit_roi_dialog.take() else {
            return;
        };

        let mut open = true;
        let mut apply_requested = false;
        let mut delete_requested = false;
        let mut cancel_requested = false;

        egui::Window::new("Edit Spectrogram ROI")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ui.ctx(), |ui| {
                ui.weak(&dialog.tag);
                egui::Grid::new("sg_edit_roi_grid")
                    .num_columns(2)
                    .spacing([8.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("Alias:");
                        ui.text_edit_singleline(&mut dialog.alias);
                        ui.end_row();

                        ui.label("Low (keV):");
                        ui.text_edit_singleline(&mut dialog.low);
                        ui.end_row();

                        ui.label("High (keV):");
                        ui.text_edit_singleline(&mut dialog.high);
                        ui.end_row();
                    });

                if let Some(err) = &dialog.error {
                    ui.colored_label(Color32::from_rgb(240, 100, 100), err);
                }

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Apply").clicked() {
                        apply_requested = true;
                    }
                    if ui.button("Delete").clicked() {
                        delete_requested = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel_requested = true;
                    }
                });
            });

        if cancel_requested {
            open = false;
        }

        if delete_requested {
            let tag = dialog.tag.clone();
            if self.selected_roi.as_deref() == Some(tag.as_str()) {
                self.selected_roi = None;
            }
            self.gui_actions
                .push_cmd(AppCommand::RemoveSpectrogramRoi { tag });
            open = false;
        } else if apply_requested {
            let low = dialog.low.trim().parse::<f64>();
            let high = dialog.high.trim().parse::<f64>();
            match (low, high) {
                (Ok(l), Ok(h)) if l.is_finite() && h.is_finite() && (h - l).abs() >= MIN_SG_ROI_WIDTH => {
                    self.gui_actions
                        .push_cmd(AppCommand::UpdateSpectrogramRoiBounds {
                            tag: dialog.tag.clone(),
                            e_region: (l.min(h), l.max(h)),
                            recompute: true,
                        });
                    self.gui_actions
                        .push_cmd(AppCommand::UpdateSpectrogramRoiAlias {
                            tag: dialog.tag.clone(),
                            alias: dialog.alias.clone(),
                        });
                    open = false;
                }
                _ => {
                    dialog.error = Some("Enter valid distinct low/high energies (keV).".into());
                }
            }
        }

        if open {
            self.edit_roi_dialog = Some(dialog);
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

/// Refresh histogram samples and level bounds for the active spectrogram.
/// On first load of a spectrogram, starts at zoom-fit + Auto; afterwards
/// preserves manual zoom/levels and only updates levels while `lut_auto` is on.
/// Returns `true` when transitioning from uninitialized to initialized.
fn apply_lut_data(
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

/// Shared calibrated X-axis extent `(x_origin, x_scale, x_end)` for both the
/// bar plot and the waterfall image.
fn energy_x_extent(p: &WrappedSpectrogramData) -> (f64, f64, f64) {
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
fn hit_test_sg_rois(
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
fn compute_sg_roi_drag_bounds(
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
        assert!(screen.lut_auto);
        assert!(!screen.lut_initialized);

        // Per-spectrogram LUT state: first load starts at zoom-fit + Auto,
        // switching away and back preserves custom zoom/levels/Auto state,
        // and unloading resets so a later reload starts fresh.
        let mut mgr = SpectrogramManager::new();
        mgr.spectrogram_registry.insert("sg_a".to_string());
        mgr.spectrogram_registry.insert("sg_b".to_string());

        screen.selected_spectrogram = Some("sg_a".to_string());
        screen.sync_active_lut_state(&mgr);
        assert!(screen.lut_auto);
        assert!(screen.apply_lut_data(&[0.0, 5.0, 20.0], 20.0));
        assert!(screen.lut_auto);
        assert_eq!(screen.lut_state.levels, (0.0, 20.0));
        assert_eq!(screen.lut_state.view_range, (0.0, 20.0));

        // Customize sg_a (manual levels + zoomed histogram view).
        screen.lut_auto = false;
        screen.lut_state.set_levels(2.0, 8.0);
        screen.lut_state.view_range = (1.0, 10.0);

        // Switch to sg_b for the first time -> starts at zoom-fit + Auto.
        screen.selected_spectrogram = Some("sg_b".to_string());
        screen.sync_active_lut_state(&mgr);
        assert!(screen.lut_auto);
        assert!(!screen.lut_initialized);
        assert!(screen.apply_lut_data(&[0.0, 50.0, 100.0], 100.0));
        assert_eq!(screen.lut_state.levels, (0.0, 100.0));
        assert_eq!(screen.lut_state.view_range, (0.0, 100.0));

        // Switch back to sg_a -> preserves custom levels, zoom, and manual Auto=false.
        screen.selected_spectrogram = Some("sg_a".to_string());
        screen.sync_active_lut_state(&mgr);
        assert!(!screen.lut_auto);
        assert!(screen.lut_initialized);
        assert!(!screen.apply_lut_data(&[0.0, 5.0, 20.0], 20.0));
        assert_eq!(screen.lut_state.levels, (2.0, 8.0));
        assert_eq!(screen.lut_state.view_range, (1.0, 10.0));

        // Unload sg_a, switch to sg_b, then reload sg_a -> fresh zoom-fit + Auto.
        mgr.spectrogram_registry.remove("sg_a");
        screen.selected_spectrogram = Some("sg_b".to_string());
        screen.sync_active_lut_state(&mgr);
        assert!(screen.lut_auto);
        assert_eq!(screen.lut_state.levels, (0.0, 100.0));
        mgr.spectrogram_registry.insert("sg_a".to_string());
        screen.selected_spectrogram = Some("sg_a".to_string());
        screen.sync_active_lut_state(&mgr);
        assert!(screen.lut_auto);
        assert!(!screen.lut_initialized);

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

    #[test]
    fn test_sg_roi_hit_test_and_drag_bounds() {
        let mut reg = HashMap::new();
        reg.insert(
            "SG_ROI_0".to_string(),
            SpectrogramRoi {
                tag: "SG_ROI_0".to_string(),
                alias: "Outer".to_string(),
                e_region: (100.0, 400.0),
                movable: true,
                emission: None,
            },
        );
        reg.insert(
            "SG_ROI_1".to_string(),
            SpectrogramRoi {
                tag: "SG_ROI_1".to_string(),
                alias: "Inner".to_string(),
                e_region: (200.0, 260.0),
                movable: true,
                emission: None,
            },
        );
        let x_to_px = |x: f64| x as f32;
        let idle = SgRoiInteraction::Idle;

        // Edge hit takes priority over interior.
        assert_eq!(
            hit_test_sg_rois(&reg, &idle, &x_to_px, 102.0),
            Some(("SG_ROI_0".to_string(), Some(Edge::Lower)))
        );
        assert_eq!(
            hit_test_sg_rois(&reg, &idle, &x_to_px, 258.0),
            Some(("SG_ROI_1".to_string(), Some(Edge::Upper)))
        );
        // Nested interior prefers the narrowest ROI so inner ROI stays selectable.
        assert_eq!(
            hit_test_sg_rois(&reg, &idle, &x_to_px, 230.0),
            Some(("SG_ROI_1".to_string(), None))
        );
        // Outer interior outside inner ROI hits outer.
        assert_eq!(
            hit_test_sg_rois(&reg, &idle, &x_to_px, 150.0),
            Some(("SG_ROI_0".to_string(), None))
        );
        // Outside all ROIs returns None.
        assert_eq!(hit_test_sg_rois(&reg, &idle, &x_to_px, 50.0), None);

        // Edge drag clamps to min width and axis bounds.
        assert_eq!(
            compute_sg_roi_drag_bounds((100.0, 200.0), Some(Edge::Lower), 0.0, 140.0, (0.0, 500.0)),
            (140.0, 200.0)
        );
        assert_eq!(
            compute_sg_roi_drag_bounds((100.0, 200.0), Some(Edge::Upper), 0.0, 900.0, (0.0, 500.0)),
            (100.0, 500.0)
        );
        let collapsed =
            compute_sg_roi_drag_bounds((100.0, 200.0), Some(Edge::Lower), 0.0, 250.0, (0.0, 500.0));
        assert!(collapsed.1 - collapsed.0 >= MIN_SG_ROI_WIDTH - 1e-9);

        // Interior translation preserves width at both lower and upper axis limits.
        assert_eq!(
            compute_sg_roi_drag_bounds((100.0, 200.0), None, 150.0, 200.0, (0.0, 500.0)),
            (150.0, 250.0)
        );
        assert_eq!(
            compute_sg_roi_drag_bounds((100.0, 200.0), None, 150.0, 490.0, (0.0, 500.0)),
            (400.0, 500.0)
        );
        assert_eq!(
            compute_sg_roi_drag_bounds((100.0, 200.0), None, 150.0, 10.0, (0.0, 500.0)),
            (0.0, 100.0)
        );
    }

    #[test]
    fn test_kittest_edit_roi_dialog_apply_and_delete() {
        let dir = std::env::temp_dir().join("luracs_sg_edit_roi_test");
        drop(std::fs::create_dir_all(&dir));
        let settings = make_test_settings(&dir);
        let theme = theme::dark();

        let mut mgr = SpectrogramManager::new();
        mgr.spectrogram_registry.insert("sg_alpha".to_string());
        let tag = mgr.add_roi(luracs_core::NewSpectrogramRoi {
            e_region: (600.0, 720.0),
            alias: Some("Cs-137".into()),
            emission: None,
        });
        let roi = mgr.get_roi(&tag).unwrap().clone();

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

        let mut screen = SpectrogramScreen::new(None);
        screen.edit_roi_dialog = Some(EditRoiDialogState::from_roi(&roi));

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
                    screen,
                    mgr,
                    data: data_map,
                    settings,
                    theme,
                    devices: vec!["Det1".into()],
                    actions: Vec::new(),
                },
            );
        harness.run();
        harness.get_by_label("Apply").click();
        harness.run();
        assert!(harness.state().screen.edit_roi_dialog.is_none());
        assert!(harness.state().actions.iter().any(|a| matches!(
            a,
            GuiAction::Command(cmd) if matches!(
                cmd.as_ref(),
                AppCommand::UpdateSpectrogramRoiBounds {
                    recompute: true,
                    ..
                }
            )
        )));
        assert!(harness.state().actions.iter().any(|a| matches!(
            a,
            GuiAction::Command(cmd) if matches!(
                cmd.as_ref(),
                AppCommand::UpdateSpectrogramRoiAlias { .. }
            )
        )));

        // Reopen and test Delete
        harness.state_mut().actions.clear();
        harness.state_mut().screen.edit_roi_dialog = Some(EditRoiDialogState::from_roi(&roi));
        harness.run();
        harness.get_by_label("Delete").click();
        harness.run();
        assert!(harness.state().screen.edit_roi_dialog.is_none());
        assert!(harness.state().actions.iter().any(|a| matches!(
            a,
            GuiAction::Command(cmd) if matches!(
                cmd.as_ref(),
                AppCommand::RemoveSpectrogramRoi { tag: t } if t == &tag
            )
        )));

        drop(std::fs::remove_dir_all(&dir));
    }
}
