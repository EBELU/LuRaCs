//! Spectrogram screen: filled bar chart of latest/selected spectrum, waterfall
//! image, horizontal LUT, time selector, break lines, and ROI bands.

mod dialogs;
mod helpers;
mod plots;
mod rois;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _, ShowContainer as _, Sizing};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::Checkbox;
use craft_ui_widgets::text::TextField;
use eframe::egui;
use eframe::egui_wgpu::RenderState;
use egui_histogram_lut::{GradientPreset, HistogramLutState, HistogramLutWidget, Orientation};
use rsplot::{ItemHandle, Plot1D, PlotInteractionMode, SyncAxes, YAxis};

use luracs_core::settings::Settings;
use luracs_core::spectrogram::WrappedSpectrogramData;
use luracs_core::{AppCommand, SpectrogramManager, SpectrogramRoi};
use luracs_domain::Edge;
use luracs_egui_kit::events::{DataLibraryTab, GuiAction, GuiActionQueue, SpectrogramCommand};
use luracs_egui_kit::layout::{ScrollMode, SizeSpec, Split, UiMetrics, toolbar};
use luracs_egui_kit::theme_egui::ResolvedPlotColorsExt as _;
use luracs_egui_kit::widgets::apply_histogram_y_margins;

use helpers::{epoch_to_local_string, format_dose, format_duration, format_duration_secs};

const MIN_SG_ROI_WIDTH: f64 = 1e-3_f64;

const ROI_GRAB_PX: f32 = 6.0_f32;
const TIME_SELECTOR_GRAB_PX: f32 = 10.0_f32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SgRoiPlot {
    Bar,
    Waterfall,
}

#[derive(Debug, Clone, PartialEq)]
enum SgRoiInteraction {
    Creating {
        current_x: f64,
        plot: SgRoiPlot,
        start_x: f64,
    },
    DraggingEdge {
        current_region: (f64, f64),
        edge: Edge,
        plot: SgRoiPlot,
        tag: String,
    },
    DraggingRegion {
        current_region: (f64, f64),
        grab_x: f64,
        initial_region: (f64, f64),
        plot: SgRoiPlot,
        tag: String,
    },
    Idle,
}

/// Modal form state for creating a new spectrogram energy ROI.
#[derive(Debug, Clone)]
pub struct AddRoiDialogState {
    /// Optional human-readable alias for the ROI.
    pub alias: String,
    /// Upper energy bound text input in keV.
    pub high: String,
    /// Lower energy bound text input in keV.
    pub low: String,
}

/// Modal form state for editing an existing spectrogram ROI's alias and bounds.
#[derive(Debug, Clone)]
pub struct EditRoiDialogState {
    /// Editable display alias.
    pub alias: String,
    /// Validation error shown inline when bounds fail parsing.
    pub error: Option<String>,
    /// Upper energy bound text input in keV.
    pub high: String,
    /// Lower energy bound text input in keV.
    pub low: String,
    /// Unique identifier tag of the ROI being edited.
    pub tag: String,
}

/// Modal form state for exporting a spectrogram slice or accumulated spectrum.
#[derive(Debug, Clone)]
pub struct ExportDialogState {
    /// Source spectrogram database name.
    pub db_name: String,
    /// Optional operator remark stored on the exported spectrum.
    pub remark: String,
    /// `None` exports the accumulated spectrum; `Some((lo, hi))` exports
    /// rows `lo..hi` in reversed-row space (`0` = newest).
    pub row_range: Option<(usize, usize)>,
    /// Target spectrum name in the workspace.
    pub spectrum_name: String,
}

#[derive(Debug, Clone, Copy)]
struct LutFlags {
    auto_level: bool,
    dirty: bool,
    initialized: bool,
}

#[derive(Debug, Clone)]
struct SavedLutState {
    initialized: bool,
    lut_auto: bool,
    lut_state: HistogramLutState,
}

/// Display toggle options for [`SpectrogramScreen`].
#[derive(Debug, Clone, Copy)]
pub struct SpectrogramDisplayOptions {
    /// Whether dashed red break lines are drawn across time gaps.
    pub show_break_lines: bool,
    /// Whether Y-axis timestamp labels include the calendar date (`%m-%d`).
    pub show_date_on_y: bool,
    /// Whether each energy channel in the waterfall is z-scored across the time axis.
    pub z_score_in_time: bool,
}

/// Main spectrogram workspace screen owning the bar plot, waterfall plot,
/// horizontal LUT, time selector, and spectrogram ROI interactions.
pub struct SpectrogramScreen {
    active_lut_spectrogram: Option<String>,
    /// Active "Add ROI" modal state, if open.
    pub add_roi_dialog: Option<AddRoiDialogState>,
    bar_plot: Option<Plot1D>,
    display_options: SpectrogramDisplayOptions,
    /// Active "Edit ROI" modal state, if open.
    pub edit_roi_dialog: Option<EditRoiDialogState>,
    /// Active "Export to Spectrum" modal state, if open.
    pub export_dialog: Option<ExportDialogState>,
    /// Outbound UI actions and core commands queued during rendering.
    pub gui_actions: GuiActionQueue,
    // Cached bar data for `pause_visual` freeze.
    last_bar_heights: Vec<f64>,
    last_bar_plot_fp: Option<u64>,
    #[doc(hidden)]
    pub last_bar_rect: egui::Rect,
    last_bar_x: Vec<f64>,
    last_bar_zoom_key: Option<(String, usize)>,
    #[doc(hidden)]
    pub last_lut_rect: egui::Rect,
    #[doc(hidden)]
    pub last_waterfall_rect: egui::Rect,
    last_zoom_spectrogram: Option<String>,
    lut_flags: LutFlags,
    lut_state: HistogramLutState,
    lut_states: HashMap<String, SavedLutState>,
    /// When `true`, freezes bar and waterfall visuals while acquisition continues.
    pub pause_visual: bool,
    /// Whether the "Clear all ROIs" confirmation modal is currently open.
    pub pending_clear_rois_confirm: bool,
    /// Pending one-shot informational message modal text.
    pub pending_message: Option<String>,
    roi_interaction: SgRoiInteraction,
    /// Tag of the currently selected spectrogram ROI, if any.
    pub selected_roi: Option<String>,
    /// Currently selected spectrogram database name.
    pub selected_spectrogram: Option<String>,
    selector_handles: Option<(ItemHandle, ItemHandle)>,
    /// Reversed-row index range (`0` = newest) selected by the time selector.
    pub selector_range: (f64, f64),
    /// Active "Start New Spectrogram" modal state, if open.
    pub start_dialog: Option<StartDialogState>,
    /// Whether the horizontal time-slice selector band is enabled.
    pub time_selector_enabled: bool,
    waterfall_cache: WaterfallCache,
    waterfall_plot: Option<Plot1D>,
    x_sync: SyncAxes,
}

/// Modal form state for starting a new live spectrogram recording.
#[derive(Debug, Clone)]
pub struct StartDialogState {
    /// Channel rebinning/truncation factor (`1`, `2`, `4`, or `8`).
    pub channel_truncation: usize,
    /// Database file name for the new spectrogram.
    pub db_name: String,
    /// Selected detector name.
    pub device: String,
    /// Connected detector names available to record from.
    pub devices: Vec<String>,
    /// Integration interval per waterfall row in seconds.
    pub interval: f64,
}

#[derive(Debug, Clone, Default)]
struct WaterfallCache {
    area: Option<egui::Vec2>,
    image_key: Option<usize>,
    markers_key: Option<(usize, usize, bool, bool)>,
    padded_rows: Option<usize>,
    z_score_in_time: bool,
}

impl Default for AddRoiDialogState {
    fn default() -> Self {
        Self {
            alias: String::new(),
            high: "720".to_owned(),
            low: "600".to_owned(),
        }
    }
}

impl Deref for SpectrogramScreen {
    type Target = SpectrogramDisplayOptions;

    fn deref(&self) -> &Self::Target {
        &self.display_options
    }
}

impl DerefMut for SpectrogramScreen {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.display_options
    }
}

impl std::fmt::Debug for SpectrogramScreen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpectrogramScreen")
            .field("display_options", &self.display_options)
            .field("lut_flags", &self.lut_flags)
            .field("pause_visual", &self.pause_visual)
            .field("selected_roi", &self.selected_roi)
            .field("selected_spectrogram", &self.selected_spectrogram)
            .field("time_selector_enabled", &self.time_selector_enabled)
            .finish_non_exhaustive()
    }
}

impl EditRoiDialogState {
    fn from_roi(roi: &SpectrogramRoi) -> Self {
        let lo = roi.e_region.0.min(roi.e_region.1);
        let hi = roi.e_region.0.max(roi.e_region.1);
        Self {
            alias: roi.alias.clone(),
            error: None,
            high: format!("{hi:.2}"),
            low: format!("{lo:.2}"),
            tag: roi.tag.clone(),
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
            Self::Idle
            | Self::Creating { .. }
            | Self::DraggingEdge { .. }
            | Self::DraggingRegion { .. } => None,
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
            &mut self.lut_flags.auto_level,
            &mut self.lut_flags.initialized,
            samples,
            0.0_f32,
            max_val,
        )
    }

    fn build_info_text(&self, packet: &WrappedSpectrogramData) -> String {
        let (dose, dose_unit) = format_dose(packet.estimated_dose);
        let start = epoch_to_local_string(packet.start_date);
        let duration = format_duration(packet.duration);

        let total = format!(
            "Database:\n  {}\n\
             Instrument: {}\n\
             Start Date: {}\n\
             Duration: {}\n\
             Estimated Dose: {:.3} {}\n\
             Time Interval: {}s\n\
             Spectrum Concat Factor: {}\n\
             Spectrum Channels: {}",
            packet.db_name,
            packet.instrument,
            start,
            duration,
            dose,
            dose_unit,
            packet.save_interval,
            packet.concat,
            packet.spect_channels,
        );

        if self.time_selector_enabled && !packet.spectrogram.is_empty() {
            let n_rows = packet.spectrogram.len();
            let (lo, hi) = self.normalise_selector(n_rows);
            // Reversed-row space: `0` is newest, `n_rows - 1` is oldest.
            // Half-open `[lo, hi)`: oldest included row is `hi - 1`, newest is `lo`.
            let max_idx = n_rows.saturating_sub(1);
            let oldest_rev = hi.saturating_sub(1).min(max_idx);
            let newest_rev = lo.min(max_idx);
            let start_ts = packet
                .timestamp_deque
                .get(max_idx.saturating_sub(oldest_rev))
                .copied()
                .unwrap_or(0.0_f64);
            let stop_ts = packet
                .timestamp_deque
                .get(max_idx.saturating_sub(newest_rev))
                .copied()
                .unwrap_or(0.0_f64);
            let sel_duration = crate::usize_to_f64(hi.saturating_sub(lo)) * packet.save_interval;
            format!(
                "{total}\n\n= Time Selector =\nDuration: {}\n{} -> {}",
                format_duration_secs(sel_duration),
                epoch_to_local_string(start_ts),
                epoch_to_local_string(stop_ts),
            )
        } else {
            total
        }
    }

    fn handle_roi_keyboard_shortcuts(&mut self, ui: &egui::Ui) {
        let local_modal_open = self.has_open_modal();
        if !ui.is_enabled() || local_modal_open || ui.ctx().egui_wants_keyboard_input() {
            return;
        }
        let (delete_pressed, esc_pressed) = ui.input(|input| {
            (
                input.key_pressed(egui::Key::Delete) || input.key_pressed(egui::Key::Backspace),
                input.key_pressed(egui::Key::Escape),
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
        self.lut_flags.auto_level
    }

    /// Creates a new spectrogram screen with optional GPU-backed bar and waterfall plots.
    #[must_use]
    pub fn new(render_state: Option<&RenderState>) -> Self {
        let (bar_plot, waterfall_plot) = render_state.map_or((None, None), |rs| {
            // Bar plot id 0x2001; waterfall 0x2002. Distinct from the
            // spectrum screen's 0x0 / hash ids, so egui state stays separate.
            let mut bar_plot = Plot1D::new(rs, 0x2001);
            apply_histogram_y_margins(&mut bar_plot);
            bar_plot.set_y_min_pos(Some(0.0_f64));
            bar_plot.set_graph_x_label("");
            bar_plot.set_graph_y_label("", YAxis::Left);
            bar_plot.set_graph_grid(true);
            bar_plot.plot_mut().set_zoom_enabled_axes(false, true);

            let mut waterfall_plot = Plot1D::new(rs, 0x2002);
            waterfall_plot.set_graph_x_label("Energy [keV]");
            waterfall_plot.set_graph_y_label("", YAxis::Left);
            waterfall_plot.set_y_min_pos(Some(0.0_f64));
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
            active_lut_spectrogram: None,
            add_roi_dialog: None,
            bar_plot,
            display_options: SpectrogramDisplayOptions {
                show_break_lines: true,
                show_date_on_y: false,
                z_score_in_time: false,
            },
            edit_roi_dialog: None,
            export_dialog: None,
            gui_actions: GuiActionQueue::new(),
            last_bar_heights: Vec::new(),
            last_bar_plot_fp: None,
            last_bar_rect: egui::Rect::NOTHING,
            last_bar_x: Vec::new(),
            last_bar_zoom_key: None,
            last_lut_rect: egui::Rect::NOTHING,
            last_waterfall_rect: egui::Rect::NOTHING,
            last_zoom_spectrogram: None,
            lut_flags: LutFlags {
                auto_level: true,
                dirty: false,
                initialized: false,
            },
            lut_state,
            lut_states: HashMap::new(),
            pause_visual: false,
            pending_clear_rois_confirm: false,
            pending_message: None,
            roi_interaction: SgRoiInteraction::Idle,
            selected_roi: None,
            selected_spectrogram: None,
            selector_handles: None,
            selector_range: (1.0_f64, 9.0_f64),
            start_dialog: None,
            time_selector_enabled: false,
            waterfall_cache: WaterfallCache::default(),
            waterfall_plot,
            x_sync: SyncAxes::new().with_sync_y(false),
        }
    }

    fn normalise_selector(&self, n_rows: usize) -> (usize, usize) {
        let max_val = crate::usize_to_f64(n_rows);
        let start =
            crate::f64_to_usize_saturating(self.selector_range.0.round().clamp(0.0_f64, max_val));
        let end =
            crate::f64_to_usize_saturating(self.selector_range.1.round().clamp(0.0_f64, max_val));
        let (lo, mut hi) = (start.min(end), start.max(end));
        if hi == lo && n_rows > 0 {
            if hi < n_rows {
                hi = hi.saturating_add(1);
            } else if lo > 0 {
                return (lo.saturating_sub(1), hi);
            }
        }
        (lo, hi)
    }

    fn prune_stale_selections(&mut self, spectrogram_manager: &SpectrogramManager) {
        if self.selected_spectrogram.is_none() {
            self.selected_spectrogram = spectrogram_manager
                .spectrogram_registry
                .iter()
                .next()
                .cloned();
        }
        if let Some(name) = &self.selected_spectrogram
            && !spectrogram_manager.spectrogram_registry.contains(name)
        {
            self.selected_spectrogram = None;
        }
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
            SgRoiInteraction::Idle
            | SgRoiInteraction::Creating { .. }
            | SgRoiInteraction::DraggingEdge { .. }
            | SgRoiInteraction::DraggingRegion { .. } => {}
        }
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
        self.prune_stale_selections(spectrogram_manager);
        self.handle_roi_keyboard_shortcuts(ui);

        let local_modal_open = self.has_open_modal();
        let metrics = UiMetrics::from_ui(ui);
        let sidebar_w = metrics.clamp_em(19.0_f32, 248.0_f32, 320.0_f32);
        let state_cell = std::cell::RefCell::new((&mut *self, &mut commands));

        ui.add_enabled_ui(!local_modal_open, |enabled_ui| {
            Split::horizontal("spectrogram_main_split")
                .resizable(true)
                .pane(
                    SizeSpec::Fixed(sidebar_w),
                    ScrollMode::Vertical,
                    |pane_ui| {
                        let (screen, cmds) = &mut *state_cell.borrow_mut();
                        screen.render_sidebar_pane(
                            spectrogram_manager,
                            spectrogram_data,
                            cmds,
                            devices,
                            pane_ui,
                        );
                    },
                )
                .pane(
                    SizeSpec::Fill { min: 200.0_f32 },
                    ScrollMode::None,
                    |pane_ui| {
                        let (screen, cmds) = &mut *state_cell.borrow_mut();
                        screen.render_plots_and_lut(
                            spectrogram_manager,
                            spectrogram_data,
                            settings,
                            cmds,
                            pane_ui,
                        );
                    },
                )
                .show(enabled_ui);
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
        toolbar(ui, |bar_ui| {
            if Button::new("Start New")
                .variant(Variant::PRIMARY)
                .show(bar_ui)
                .clicked()
            {
                self.start_dialog = Some(StartDialogState::new(devices.to_vec()));
            }
            if Button::new("Unload")
                .variant(Variant::look(Emphasis::Outline, Tone::Bad))
                .show(bar_ui)
                .clicked()
                && let Some(name) = &self.selected_spectrogram
            {
                commands.push(SpectrogramCommand::Close {
                    db_name: name.clone(),
                });
            }
            if Button::new("Load")
                .variant(Variant::SECONDARY)
                .show(bar_ui)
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
            available
                .iter()
                .map(|name| (Some(name.clone()), name.as_str())),
        )
        .a11y_label("Spectrogram")
        .unlisted_label("(none)")
        .width(ui.max_rect().width().max(1.0_f32))
        .show(ui);

        craft_ui_widgets::display::Divider::horizontal().show(ui);

        // Stop / Resume / menu
        toolbar(ui, |bar_ui| {
            let is_paused = spectrogram_manager
                .spectrogram_registry
                .contains(&self.selected_spectrogram.clone().unwrap_or_default())
                && self.is_paused(spectrogram_manager);

            if Button::new("Stop")
                .variant(Variant::SECONDARY)
                .enabled(!is_paused)
                .show(bar_ui)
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
                .show(bar_ui)
                .clicked()
                && let Some(name) = &self.selected_spectrogram
            {
                commands.push(SpectrogramCommand::Resume {
                    db_name: name.clone(),
                });
            }

            self.render_options_menu(commands, bar_ui);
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
            .map_or_default(|packet| self.build_info_text(packet));

        let mut view = text;
        TextField::new("Spectrogram info", Bind::bound(&mut view))
            .mono()
            .lines(6)
            .wraps()
            .read_only(true)
            .sizing(Sizing::FillWidth)
            .show(ui);
    }

    fn render_lut_strip(&mut self, ui: &mut egui::Ui) {
        let metrics = UiMetrics::from_ui(ui);
        let auto_w = metrics.clamp_em(4.5_f32, 58.0_f32, 96.0_f32);
        let screen_cell = std::cell::RefCell::new(&mut *self);
        Split::horizontal("spectrogram_lut_strip")
            .pane(
                SizeSpec::Fill { min: 120.0_f32 },
                ScrollMode::None,
                |lut_ui| {
                    let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(lut_ui.ctx());
                    // Keep enough horizontal inset for centered endpoint tick labels ("0", "1.0")
                    // in both Comfortable and Compact densities without clipping the pane edge.
                    egui::Frame::NONE
                        .inner_margin(egui::Margin::symmetric(
                            crate::f32_to_i8_clamped(tokens.size.pad_sm).max(8),
                            0,
                        ))
                        .show(lut_ui, |inner_ui| {
                            let screen = &mut **screen_cell.borrow_mut();
                            let avail = inner_ui.available_size();
                            let resp = HistogramLutWidget::new("spectrogram_lut_widget")
                                .orientation(Orientation::Horizontal)
                                .size(egui::vec2(avail.x.max(80.0_f32), avail.y.max(60.0_f32)))
                                .show(inner_ui, &mut screen.lut_state);
                            if resp.levels_changed {
                                if !screen.lut_state.is_at_auto_level() {
                                    screen.lut_flags.auto_level = false;
                                }
                                screen.lut_flags.dirty = true;
                            }
                            if resp.levels_drag_stopped {
                                if screen.lut_state.is_at_auto_level() {
                                    screen.lut_flags.auto_level = true;
                                    screen.lut_state.auto_level();
                                    screen.lut_flags.dirty = true;
                                } else {
                                    screen.lut_flags.auto_level = false;
                                }
                            }
                            if resp.gradient_changed {
                                screen.lut_flags.dirty = true;
                            }
                        });
                },
            )
            .pane(SizeSpec::Fixed(auto_w), ScrollMode::None, |auto_ui| {
                let screen = &mut **screen_cell.borrow_mut();
                auto_ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |row_ui| {
                    if Checkbox::new(Bind::bound(&mut screen.lut_flags.auto_level))
                        .label("Auto")
                        .show(row_ui)
                        .value()
                        .is_some()
                        && screen.lut_flags.auto_level
                    {
                        screen.lut_state.auto_level();
                        screen.lut_flags.dirty = true;
                    }
                });
            })
            .show(ui);
    }

    fn render_options_menu(&mut self, commands: &mut Vec<SpectrogramCommand>, ui: &mut egui::Ui) {
        let menu_id = ui.scope_id().with("spectrogram_options_menu_open");
        let mut menu_open = ui.data_mut(|data| data.get_temp::<bool>(menu_id).unwrap_or(false));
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
            .show(ui, |pop_ui, _| {
                craft_ui_widgets::menu::Menu::inline("Spectrogram Options").show(
                    pop_ui,
                    |menu_ui, _| {
                        ran |= self.render_options_menu_items(commands, menu_ui);
                    },
                );
            });
            if ran {
                menu_open = false;
            }
        }
        ui.data_mut(|data| data.insert_temp(menu_id, menu_open));
    }

    fn render_options_menu_items(
        &mut self,
        commands: &mut Vec<SpectrogramCommand>,
        ui: &mut egui::Ui,
    ) -> bool {
        let mut ran = false;
        Checkbox::new(Bind::bound(&mut self.pause_visual))
            .label("Pause Visual Updates")
            .show(ui);
        Checkbox::new(Bind::bound(&mut self.display_options.z_score_in_time))
            .label("Z-Score in Time")
            .show(ui);
        drop(
            Checkbox::new(Bind::bound(&mut self.time_selector_enabled))
                .label("Time Selector")
                .show(ui),
        );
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
        Checkbox::new(Bind::bound(&mut self.display_options.show_break_lines))
            .label("Show Break Lines")
            .show(ui);
        Checkbox::new(Bind::bound(&mut self.display_options.show_date_on_y))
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
        ran
    }

    fn render_plots_and_lut(
        &mut self,
        spectrogram_manager: &SpectrogramManager,
        spectrogram_data: &HashMap<String, Arc<WrappedSpectrogramData>>,
        settings: &Settings,
        commands: &mut Vec<SpectrogramCommand>,
        ui: &mut egui::Ui,
    ) {
        let metrics = UiMetrics::from_ui(ui);
        let lut_h = metrics.clamp_em(7.0_f32, 96.0_f32, 130.0_f32);
        let time_sel_h = metrics.gap.y.mul_add(2.0_f32, metrics.row_h);

        // NOTE: linked X-axis keeps energy pan/zoom locked between
        // the top bar spectrum and the waterfall image below.
        if let (Some(wf), Some(bar)) = (&mut self.waterfall_plot, &mut self.bar_plot) {
            self.x_sync.sync(&mut [wf.plot_mut(), bar.plot_mut()]);
        }
        let time_selector_enabled = self.time_selector_enabled;
        let state_cell = std::cell::RefCell::new((&mut *self, commands));

        let mut right_split = Split::vertical("spectrogram_right_split").pane(
            SizeSpec::Fill { min: 260.0_f32 },
            ScrollMode::None,
            |plots_ui| {
                Split::vertical("spectrogram_plots_split")
                    .resizable(true)
                    .pane(
                        SizeSpec::Fraction {
                            max: Some(220.0_f32),
                            min: 100.0_f32,
                            ratio: 0.25_f32,
                        },
                        ScrollMode::None,
                        |bar_ui| {
                            let (screen, cmds) = &mut *state_cell.borrow_mut();
                            screen.last_bar_rect = bar_ui.max_rect();
                            screen.draw_bar_plot(
                                spectrogram_manager,
                                spectrogram_data,
                                cmds,
                                bar_ui,
                            );
                        },
                    )
                    .pane(
                        SizeSpec::Fill { min: 160.0_f32 },
                        ScrollMode::None,
                        |wf_ui| {
                            let (screen, cmds) = &mut *state_cell.borrow_mut();
                            screen.last_waterfall_rect = wf_ui.max_rect();
                            screen.draw_waterfall_plot(
                                spectrogram_manager,
                                spectrogram_data,
                                settings,
                                cmds,
                                wf_ui,
                            );
                        },
                    )
                    .show(plots_ui);
            },
        );

        if time_selector_enabled {
            right_split =
                right_split.pane(SizeSpec::Fixed(time_sel_h), ScrollMode::None, |sel_ui| {
                    let (screen, _) = &mut *state_cell.borrow_mut();
                    screen.render_time_selector(spectrogram_data, sel_ui);
                });
        }

        right_split
            .pane(SizeSpec::Fixed(lut_h), ScrollMode::None, |lut_ui| {
                let (screen, _) = &mut *state_cell.borrow_mut();
                screen.last_lut_rect = lut_ui.max_rect();
                screen.render_lut_strip(lut_ui);
            })
            .show(ui);
    }

    fn render_sidebar_pane(
        &mut self,
        spectrogram_manager: &SpectrogramManager,
        spectrogram_data: &HashMap<String, Arc<WrappedSpectrogramData>>,
        commands: &mut Vec<SpectrogramCommand>,
        devices: &[String],
        ui: &mut egui::Ui,
    ) {
        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
        let pane_w = ui.max_rect().width();
        let pad = crate::f32_to_i8_clamped(tokens.size.pad_sm);
        egui::Frame::NONE
            .inner_margin(egui::Margin::same(pad))
            .show(ui, |frame_ui| {
                let inner_w = f32::from(pad).mul_add(-2.0_f32, pane_w).max(1.0_f32);
                frame_ui.set_max_width(inner_w);
                self.render_controls(spectrogram_manager, commands, devices, frame_ui);
                frame_ui.add_space(tokens.size.gap_xs);
                craft_ui_widgets::display::Divider::horizontal().show(frame_ui);
                frame_ui.add_space(tokens.size.gap_xs);
                self.render_info_pane(spectrogram_data, frame_ui);
                // Save/restore per-spectrogram LUT state after any selection change in controls.
                self.sync_active_lut_state(spectrogram_manager);
            });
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
        self.lut_flags.auto_level = auto;
        if auto {
            self.lut_state.auto_level();
            self.lut_flags.dirty = true;
        }
    }

    /// Persist the outgoing spectrogram's LUT state and restore (or initialize at
    /// zoom-fit + Auto) the newly selected spectrogram's LUT state.
    fn sync_active_lut_state(&mut self, spectrogram_manager: &SpectrogramManager) {
        self.lut_states
            .retain(|key, _| spectrogram_manager.spectrogram_registry.contains(key));
        if self.active_lut_spectrogram == self.selected_spectrogram {
            return;
        }
        if let Some(prev) = self.active_lut_spectrogram.take()
            && spectrogram_manager.spectrogram_registry.contains(&prev)
        {
            self.lut_states.insert(
                prev,
                SavedLutState {
                    initialized: self.lut_flags.initialized,
                    lut_auto: self.lut_flags.auto_level,
                    lut_state: self.lut_state.clone(),
                },
            );
        }
        if let Some(next) = self.selected_spectrogram.clone() {
            if let Some(saved) = self.lut_states.remove(&next) {
                self.lut_state = saved.lut_state;
                self.lut_flags.auto_level = saved.lut_auto;
                self.lut_flags.initialized = saved.initialized;
            } else {
                let mut lut_state = HistogramLutState::new_with_stops(GradientPreset::Viridis, 4);
                lut_state.auto_level();
                lut_state.auto_range();
                self.lut_state = lut_state;
                self.lut_flags.auto_level = true;
                self.lut_flags.initialized = false;
            }
            self.lut_flags.dirty = true;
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
            channel_truncation: 1,
            db_name: default_name,
            device,
            devices,
            interval: 1.0_f64,
        }
    }
}
