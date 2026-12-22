//! Spectrogram screen: filled bar chart of latest/selected spectrum, waterfall
//! image, horizontal LUT, time selector, break lines, and ROI bands.

mod dialogs;
mod helpers;
mod plots;
mod rois;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::Arc;

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _, ShowContainer as _, Sizing};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::Checkbox;
use craft_ui_widgets::text::TextField;
use luracs_egui_kit::events::{DataLibraryTab, GuiAction, GuiActionQueue, SpectrogramCommand};
use luracs_egui_kit::layout::{ScrollMode, SizeSpec, Split, UiMetrics, toolbar};
use luracs_egui_kit::widgets::apply_histogram_y_margins;
use luracs_egui_kit::theme_egui::ResolvedPlotColorsExt;
use eframe::egui;
use eframe::egui_wgpu::RenderState;
use egui_histogram_lut::{GradientPreset, HistogramLutState, HistogramLutWidget, Orientation};
use rsplot::{ItemHandle, Plot1D, PlotInteractionMode, SyncAxes, YAxis};

use luracs_core::settings::Settings;
use luracs_core::spectrogram::WrappedSpectrogramData;
use luracs_core::{AppCommand, SpectrogramManager, SpectrogramRoi};
use luracs_domain::Edge;

use helpers::{epoch_to_local_string, format_dose, format_duration, format_duration_secs};

const MIN_SG_ROI_WIDTH: f64 = 1e-3;

const ROI_GRAB_PX: f32 = 6.0;
const TIME_SELECTOR_GRAB_PX: f32 = 10.0;

/// Modal form state for creating a new spectrogram energy ROI.
#[derive(Debug, Clone)]
pub struct AddRoiDialogState {
    /// Lower energy bound text input in keV.
    pub low: String,
    /// Upper energy bound text input in keV.
    pub high: String,
    /// Optional human-readable alias for the ROI.
    pub alias: String,
}

/// Modal form state for editing an existing spectrogram ROI's alias and bounds.
#[derive(Debug, Clone)]
pub struct EditRoiDialogState {
    /// Unique identifier tag of the ROI being edited.
    pub tag: String,
    /// Editable display alias.
    pub alias: String,
    /// Lower energy bound text input in keV.
    pub low: String,
    /// Upper energy bound text input in keV.
    pub high: String,
    /// Validation error shown inline when bounds fail parsing.
    pub error: Option<String>,
}

/// Modal form state for exporting a spectrogram slice or accumulated spectrum.
pub struct ExportDialogState {
    /// Source spectrogram database name.
    pub db_name: String,
    /// Target spectrum name in the workspace.
    pub spectrum_name: String,
    /// Optional operator remark stored on the exported spectrum.
    pub remark: String,
    /// `None` exports the accumulated spectrum; `Some((lo, hi))` exports
    /// rows `lo..hi` in reversed-row space (`0` = newest).
    pub row_range: Option<(usize, usize)>,
}

#[derive(Debug, Clone)]
struct SavedLutState {
    lut_state: HistogramLutState,
    lut_auto: bool,
    initialized: bool,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SgRoiPlot {
    Bar,
    Waterfall,
}

/// Main spectrogram workspace screen owning the bar plot, waterfall plot,
/// horizontal LUT, time selector, and spectrogram ROI interactions.
pub struct SpectrogramScreen {
    /// Currently selected spectrogram database name.
    pub selected_spectrogram: Option<String>,
    /// When `true`, freezes bar and waterfall visuals while acquisition continues.
    pub pause_visual: bool,
    /// Whether the horizontal time-slice selector band is enabled.
    pub time_selector_enabled: bool,
    /// Whether dashed red break lines are drawn across time gaps.
    pub show_break_lines: bool,
    /// Whether Y-axis timestamp labels include the calendar date (`%m-%d`).
    pub show_date_on_y: bool,
    /// Whether each energy channel in the waterfall is z-scored across the time axis.
    pub z_score_in_time: bool,
    /// Reversed-row index range (`0` = newest) selected by the time selector.
    pub selector_range: (f64, f64),

    /// Active "Start New Spectrogram" modal state, if open.
    pub start_dialog: Option<StartDialogState>,
    /// Active "Export to Spectrum" modal state, if open.
    pub export_dialog: Option<ExportDialogState>,
    /// Active "Add ROI" modal state, if open.
    pub add_roi_dialog: Option<AddRoiDialogState>,
    /// Active "Edit ROI" modal state, if open.
    pub edit_roi_dialog: Option<EditRoiDialogState>,
    /// Tag of the currently selected spectrogram ROI, if any.
    pub selected_roi: Option<String>,
    roi_interaction: SgRoiInteraction,

    /// Whether the "Clear all ROIs" confirmation modal is currently open.
    pub pending_clear_rois_confirm: bool,
    /// Pending one-shot informational message modal text.
    pub pending_message: Option<String>,

    bar_plot: Option<Plot1D>,
    waterfall_plot: Option<Plot1D>,
    x_sync: SyncAxes,

    // Cached bar data for `pause_visual` freeze.
    last_bar_x: Vec<f64>,
    last_bar_heights: Vec<f64>,

    // Waterfall image & marker cache (rebuilt only when data, padding, LUT, or toggles change).
    last_image_key: Option<usize>,
    last_padded_rows: Option<usize>,
    last_z_score_in_time: bool,
    last_waterfall_area: Option<egui::Vec2>,
    last_bar_zoom_key: Option<(String, usize)>,
    last_zoom_spectrogram: Option<String>,
    last_markers_key: Option<(usize, usize, bool, bool)>,
    selector_handles: Option<(ItemHandle, ItemHandle)>,
    lut_state: HistogramLutState,
    lut_auto: bool,
    lut_initialized: bool,
    lut_dirty: bool,
    active_lut_spectrogram: Option<String>,
    lut_states: HashMap<String, SavedLutState>,
    /// Outbound UI actions and core commands queued during rendering.
    pub gui_actions: GuiActionQueue,
    #[doc(hidden)]
    pub last_bar_rect: egui::Rect,
    #[doc(hidden)]
    pub last_waterfall_rect: egui::Rect,
    #[doc(hidden)]
    pub last_lut_rect: egui::Rect,
}

/// Modal form state for starting a new live spectrogram recording.
pub struct StartDialogState {
    /// Connected detector names available to record from.
    pub devices: Vec<String>,
    /// Selected detector name.
    pub device: String,
    /// Database file name for the new spectrogram.
    pub db_name: String,
    /// Integration interval per waterfall row in seconds.
    pub interval: f64,
    /// Channel rebinning/truncation factor (`1`, `2`, `4`, or `8`).
    pub channel_truncation: usize,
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

impl SgRoiInteraction {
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

    const fn is_active(&self) -> bool {
        !matches!(self, Self::Idle)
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
    const fn plot(&self) -> Option<SgRoiPlot> {
        match self {
            Self::Idle => None,
            Self::Creating { plot, .. }
            | Self::DraggingEdge { plot, .. }
            | Self::DraggingRegion { plot, .. } => Some(*plot),
        }
    }
}

impl SpectrogramScreen {
    #[cfg(test)]
    fn apply_lut_data(&mut self, samples: &[f64], max_val: f32) -> bool {
        helpers::apply_lut_data(
            &mut self.lut_state,
            &mut self.lut_auto,
            &mut self.lut_initialized,
            samples,
            0.0,
            max_val,
        )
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

    /// Returns `true` if any spectrogram dialog or confirmation modal is open.
    #[must_use]
    pub const fn has_open_modal(&self) -> bool {
        self.start_dialog.is_some()
            || self.export_dialog.is_some()
            || self.add_roi_dialog.is_some()
            || self.edit_roi_dialog.is_some()
            || self.pending_clear_rois_confirm
            || self.pending_message.is_some()
    }
    fn is_paused(&self, spectrogram_manager: &SpectrogramManager) -> bool {
        self.selected_spectrogram
            .as_deref()
            .and_then(|name| spectrogram_manager.get_spectrogram(name))
            .is_some_and(|sp| sp.paused)
    }

    /// Returns `true` if automatic LUT level scaling is enabled.
    #[must_use]
    pub const fn lut_auto(&self) -> bool {
        self.lut_auto
    }

    /// Creates a new spectrogram screen with optional GPU-backed bar and waterfall plots.
    pub fn new(render_state: Option<&RenderState>) -> Self {
        let (bar_plot, waterfall_plot) = render_state.map_or((None, None), |rs| {
            // Bar plot id 0x2001; waterfall 0x2002. Distinct from the
            // spectrum screen's 0x0 / hash ids, so egui state stays separate.
            let mut bar_plot = Plot1D::new(rs, 0x2001);
            apply_histogram_y_margins(&mut bar_plot);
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
            waterfall_plot.set_graph_grid(false);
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
            show_date_on_y: false,
            z_score_in_time: false,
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
            last_padded_rows: None,
            last_z_score_in_time: false,
            last_waterfall_area: None,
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
            last_bar_rect: egui::Rect::NOTHING,
            last_waterfall_rect: egui::Rect::NOTHING,
            last_lut_rect: egui::Rect::NOTHING,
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
    /// Renders the spectrogram sidebar, linked bar and waterfall plots, LUT
    /// strip, and any active modal dialogs.
    pub fn render(
        &mut self,
        ui: &mut egui::Ui,
        spectrogram_manager: &SpectrogramManager,
        spectrogram_data: &HashMap<String, Arc<WrappedSpectrogramData>>,
        settings: &Settings,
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
        let local_modal_open = self.has_open_modal();
        if ui.is_enabled() && !local_modal_open && !ui.ctx().egui_wants_keyboard_input() {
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
                } else {
                    self.selected_roi = None;
                }
            }
        }

        let metrics = UiMetrics::from_ui(ui);
        let sidebar_w = metrics.clamp_em(19.0, 248.0, 320.0);
        let lut_h = metrics.clamp_em(7.0, 96.0, 130.0);
        let auto_w = metrics.clamp_em(4.5, 58.0, 96.0);
        let time_sel_h = metrics.gap.y.mul_add(2.0, metrics.row_h);
        let state_cell = std::cell::RefCell::new((&mut *self, &mut commands));

        ui.add_enabled_ui(!local_modal_open, |ui| {
            Split::horizontal("spectrogram_main_split")
                .resizable(true)
                .pane(SizeSpec::Fixed(sidebar_w), ScrollMode::Vertical, |ui| {
                    let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
                    let pane_w = ui.max_rect().width();
                    let pad = tokens.size.pad_sm as i8;
                    egui::Frame::NONE
                        .inner_margin(egui::Margin::same(pad))
                        .show(ui, |ui| {
                            let inner_w = f32::from(pad).mul_add(-2.0, pane_w).max(1.0);
                            ui.set_max_width(inner_w);
                            let (screen, cmds) = &mut *state_cell.borrow_mut();
                            screen.render_controls(spectrogram_manager, cmds, devices, ui);
                            ui.add_space(tokens.size.gap_xs);
                            craft_ui_widgets::display::Divider::horizontal().show(ui);
                            ui.add_space(tokens.size.gap_xs);
                            screen.render_info_pane(spectrogram_data, ui);
                            // Save/restore per-spectrogram LUT state after any selection change in controls.
                            screen.sync_active_lut_state(spectrogram_manager);
                        });
                })
                .pane(SizeSpec::Fill { min: 200.0 }, ScrollMode::None, |ui| {
                    let time_selector_enabled = {
                        let (screen, _) = &mut *state_cell.borrow_mut();
                        // NOTE: linked X-axis keeps energy pan/zoom locked between
                        // the top bar spectrum and the waterfall image below.
                        if let (Some(wf), Some(bar)) =
                            (&mut screen.waterfall_plot, &mut screen.bar_plot)
                        {
                            screen.x_sync.sync(&mut [wf.plot_mut(), bar.plot_mut()]);
                        }
                        screen.time_selector_enabled
                    };

                    let mut right_split = Split::vertical("spectrogram_right_split").pane(
                        SizeSpec::Fill { min: 260.0 },
                        ScrollMode::None,
                        |ui| {
                            Split::vertical("spectrogram_plots_split")
                                .resizable(true)
                                .pane(
                                    SizeSpec::Fraction {
                                        ratio: 0.25,
                                        min: 100.0,
                                        max: Some(220.0),
                                    },
                                    ScrollMode::None,
                                    |ui| {
                                        let (screen, cmds) = &mut *state_cell.borrow_mut();
                                        screen.last_bar_rect = ui.max_rect();
                                        screen.draw_bar_plot(
                                            spectrogram_manager,
                                            spectrogram_data,
                                            cmds,
                                            ui,
                                        );
                                    },
                                )
                                .pane(SizeSpec::Fill { min: 160.0 }, ScrollMode::None, |ui| {
                                    let (screen, cmds) = &mut *state_cell.borrow_mut();
                                    screen.last_waterfall_rect = ui.max_rect();
                                    screen.draw_waterfall_plot(
                                        spectrogram_manager,
                                        spectrogram_data,
                                        settings,
                                        cmds,
                                        ui,
                                    );
                                })
                                .show(ui);
                        },
                    );

                    if time_selector_enabled {
                        right_split =
                            right_split.pane(SizeSpec::Fixed(time_sel_h), ScrollMode::None, |ui| {
                                let (screen, _) = &mut *state_cell.borrow_mut();
                                screen.render_time_selector(spectrogram_data, ui);
                            });
                    }

                    right_split
                        .pane(SizeSpec::Fixed(lut_h), ScrollMode::None, |ui| {
                            state_cell.borrow_mut().0.last_lut_rect = ui.max_rect();
                            Split::horizontal("spectrogram_lut_strip")
                                .pane(SizeSpec::Fill { min: 120.0 }, ScrollMode::None, |ui| {
                                    let tokens =
                                        luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
                                    // Keep enough horizontal inset for centered endpoint tick labels ("0", "1.0")
                                    // in both Comfortable and Compact densities without clipping the pane edge.
                                    egui::Frame::NONE
                                        .inner_margin(egui::Margin::symmetric(
                                            (tokens.size.pad_sm as i8).max(8),
                                            0,
                                        ))
                                        .show(ui, |ui| {
                                            let (screen, _) = &mut *state_cell.borrow_mut();
                                            let avail = ui.available_size();
                                            let resp = HistogramLutWidget::new(
                                                "spectrogram_lut_widget",
                                            )
                                            .orientation(Orientation::Horizontal)
                                            .size(egui::vec2(avail.x.max(80.0), avail.y.max(60.0)))
                                            .show(ui, &mut screen.lut_state);
                                            if resp.levels_changed {
                                                if !screen.lut_state.is_at_auto_level() {
                                                    screen.lut_auto = false;
                                                }
                                                screen.lut_dirty = true;
                                            }
                                            if resp.levels_drag_stopped {
                                                if screen.lut_state.is_at_auto_level() {
                                                    screen.lut_auto = true;
                                                    screen.lut_state.auto_level();
                                                    screen.lut_dirty = true;
                                                } else {
                                                    screen.lut_auto = false;
                                                }
                                            }
                                            if resp.gradient_changed {
                                                screen.lut_dirty = true;
                                            }
                                        });
                                })
                                .pane(SizeSpec::Fixed(auto_w), ScrollMode::None, |ui| {
                                    let (screen, _) = &mut *state_cell.borrow_mut();
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if Checkbox::new(Bind::bound(&mut screen.lut_auto))
                                                .label("Auto")
                                                .show(ui)
                                                .value()
                                                .is_some()
                                                && screen.lut_auto
                                            {
                                                screen.lut_state.auto_level();
                                                screen.lut_dirty = true;
                                            }
                                        },
                                    );
                                })
                                .show(ui);
                        })
                        .show(ui);
                })
                .show(ui);
        });

        self.render_start_dialog(&mut commands, ui);
        self.render_export_dialog(&mut commands, ui);
        self.render_add_roi_dialog(&mut commands, ui);
        self.render_edit_roi_dialog(ui);
        self.render_confirm_clear_rois(spectrogram_manager, &mut commands, ui);
        self.render_pending_message(ui);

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
        toolbar(ui, |ui| {
            if Button::new("Start New")
                .variant(Variant::PRIMARY)
                .show(ui)
                .clicked()
            {
                self.start_dialog = Some(StartDialogState::new(devices.to_vec()));
            }
            if Button::new("Unload")
                .variant(Variant::look(Emphasis::Soft, Tone::Bad))
                .show(ui)
                .clicked()
                && let Some(name) = &self.selected_spectrogram
            {
                commands.push(SpectrogramCommand::Close {
                    db_name: name.clone(),
                });
            }
            if Button::new("Load")
                .variant(Variant::SECONDARY)
                .show(ui)
                .clicked()
            {
                self.gui_actions.push(GuiAction::OpenDataLibrary(Some(
                    DataLibraryTab::Spectrogram,
                )));
            }
        });

        craft_ui_widgets::display::Divider::horizontal().show(ui);

        // Spectrogram selector
        let available: Vec<String> = spectrogram_manager
            .spectrogram_registry
            .iter()
            .cloned()
            .collect();
        luracs_egui_kit::widgets::CraftSelect::pairs(
            "spectrogram_selection",
            &mut self.selected_spectrogram,
            available.iter().map(|name| (Some(name.clone()), name.as_str())),
        )
        .a11y_label("Spectrogram")
        .unlisted_label("(none)")
        .width(ui.max_rect().width().max(1.0))
        .show(ui);

        craft_ui_widgets::display::Divider::horizontal().show(ui);

        // Stop / Resume / menu
        toolbar(ui, |ui| {
            let is_paused = spectrogram_manager
                .spectrogram_registry
                .contains(&self.selected_spectrogram.clone().unwrap_or_default())
                && self.is_paused(spectrogram_manager);

            if Button::new("Stop")
                .variant(Variant::SECONDARY)
                .enabled(!is_paused)
                .show(ui)
                .clicked()
                && let Some(name) = &self.selected_spectrogram
            {
                commands.push(SpectrogramCommand::Pause {
                    db_name: name.clone(),
                });
            }
            if Button::new("Resume")
                .variant(Variant::SECONDARY)
                .enabled(is_paused)
                .show(ui)
                .clicked()
                && let Some(name) = &self.selected_spectrogram
            {
                commands.push(SpectrogramCommand::Resume {
                    db_name: name.clone(),
                });
            }

            let menu_id = ui.scope_id().with("spectrogram_options_menu_open");
            let mut menu_open = ui.data_mut(|d| d.get_temp::<bool>(menu_id).unwrap_or(false));
            let anchor = craft_ui_widgets::buttons::IconButton::new(
                luracs_egui_kit::widgets::IconId::MoreHorizontal.spec(),
            )
            .label("…")
            .variant(Variant::SECONDARY)
            .show(ui);
            if anchor.clicked() {
                menu_open = !menu_open;
            }
            if menu_open {
                let mut ran = false;
                craft_ui_widgets::popover::Popover::new(
                    "Spectrogram Options",
                    Bind::bound(&mut menu_open),
                )
                .opened_by(&anchor.response)
                .show(ui, |ui, _| {
                    craft_ui_widgets::menu::Menu::inline("Spectrogram Options").show(
                        ui,
                        |ui, _| {
                            Checkbox::new(Bind::bound(&mut self.pause_visual))
                                .label("Pause Visual Updates")
                                .show(ui);
                            Checkbox::new(Bind::bound(&mut self.z_score_in_time))
                                .label("Z-Score in Time")
                                .show(ui);
                            if Checkbox::new(Bind::bound(&mut self.time_selector_enabled))
                                .label("Time Selector")
                                .show(ui)
                                .value()
                                .is_some()
                                && !self.time_selector_enabled
                            {
                                // reset selector info text; derived on next frame
                            }
                            if craft_ui_widgets::menu::MenuItem::new("Selection to Spectrum")
                                .show(ui)
                                .ran
                            {
                                self.begin_export(true);
                                ran = true;
                            }
                            if craft_ui_widgets::menu::MenuItem::new("Accumulated to Spectrum")
                                .show(ui)
                                .ran
                            {
                                self.begin_export(false);
                                ran = true;
                            }
                            craft_ui_widgets::display::Divider::horizontal().show(ui);
                            Checkbox::new(Bind::bound(&mut self.show_break_lines))
                                .label("Show Break Lines")
                                .show(ui);
                            Checkbox::new(Bind::bound(&mut self.show_date_on_y))
                                .label("Show Date on Y")
                                .show(ui);
                            craft_ui_widgets::display::Divider::horizontal().show(ui);
                            if craft_ui_widgets::menu::MenuItem::new("Add ROI")
                                .show(ui)
                                .ran
                            {
                                self.add_roi_dialog = Some(AddRoiDialogState::default());
                                ran = true;
                            }
                            if craft_ui_widgets::menu::MenuItem::new("Load ROIs")
                                .show(ui)
                                .ran
                            {
                                self.gui_actions
                                    .push(GuiAction::OpenDataLibrary(Some(DataLibraryTab::Roi)));
                                ran = true;
                            }
                            if craft_ui_widgets::menu::MenuItem::new("Import ROIs")
                                .show(ui)
                                .ran
                            {
                                commands.push(SpectrogramCommand::ImportRois);
                                ran = true;
                            }
                            if craft_ui_widgets::menu::MenuItem::new("Clear ROIs")
                                .show(ui)
                                .ran
                            {
                                self.pending_clear_rois_confirm = true;
                                ran = true;
                            }
                        },
                    );
                });
                if ran {
                    menu_open = false;
                }
            }
            ui.data_mut(|d| d.insert_temp(menu_id, menu_open));
        });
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

        let mut view = text;
        TextField::new("Spectrogram info", Bind::bound(&mut view))
            .mono()
            .lines(6)
            .wraps()
            .read_only(true)
            .sizing(Sizing::FillWidth)
            .show(ui);
    }
    /// Applies updated plot theme colors to the bar and waterfall plots.
    pub fn retheme(&mut self, colors: &luracs_core::theme::ResolvedPlotColors) {
        if let Some(plot) = &mut self.bar_plot {
            colors.apply_to(plot);
        }
        if let Some(plot) = &mut self.waterfall_plot {
            colors.apply_to(plot);
        }
    }

    /// Enables or disables automatic LUT level scaling and triggers a texture
    /// refresh when enabled.
    pub fn set_lut_auto(&mut self, auto: bool) {
        self.lut_auto = auto;
        if auto {
            self.lut_state.auto_level();
            self.lut_dirty = true;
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
}

impl StartDialogState {
    fn new(devices: Vec<String>) -> Self {
        let default_name = format!(
            "Spectrogram_{}",
            luracs_domain::datetime::now().strftime("%Y-%m-%dT%H:%M:%S")
        );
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
