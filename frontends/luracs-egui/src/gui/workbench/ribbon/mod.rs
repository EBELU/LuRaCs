//! Craft 2-row top chrome (Row 1: Menu Bar, Row 2: Options & Telemetry Bar) and bottom Craft
//! status bar.

mod chrome;
mod telemetry;
mod workspace_switcher;

#[cfg(test)]
mod tests;

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Props as _, Show as _};
use craft_ui_widgets::display::Badge;
use eframe::egui;

use self::chrome::{
    f32_to_i8_clamped, render_bar_strip, render_status_pill, render_status_readout,
    vertical_divider,
};
use self::telemetry::render_telemetry_cluster;
use self::workspace_switcher::render_workspace_switcher;
use crate::gui::widgets::{IconButton, IconId};
use crate::gui::workbench::WorkspacePreset;
use crate::gui::{MenuAction, MenuBarViewState, draw_menu_items};
use crate::theme_egui::tokens_from_ctx;

/// Actions emitted by [`render_menu_bar`] and [`render_options_bar`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RibbonAction {
    /// Static command ID from `CommandRegistry`.
    Command(&'static str),
    /// Deletes a user-created preset by ID.
    DeleteUserPreset(String),
    /// Focuses the Map panel when GPS is connected, or opens the Serial GPS connection tab.
    GpsStatusClicked,
    /// Imports a recently opened file path.
    OpenRecentFile(std::path::PathBuf),
    /// Renames an existing user preset.
    RenameUserPreset {
        /// Identifier of the user preset to rename.
        id: String,
        /// Trimmed replacement display name.
        new_name: String,
    },
    /// Retries connecting to a recently paired Bluetooth detector by name.
    RetryBluetooth(String),
    /// Saves the current dock layout as a new user preset with the given display name.
    SavePresetAs(String),
    /// Switches the workbench to the preset with the given ID.
    SelectPreset(String),
    /// Sets or clears ROI-peak normalization (`View -> Photofraction`).
    SetNormRoi(Option<String>),
    /// Opens or closes the Connections Hub overlay.
    ToggleConnectionsHub,
}

/// Persistent UI state for interactive controls inside the options bar (Save As, inline rename,
/// and command palette highlight).
#[derive(Debug, Clone)]
pub struct RibbonState {
    /// Mirrors whether the Command Palette overlay is open to highlight the search button.
    pub command_palette_open: bool,
    /// Live shortcut hint for `options.command_palette.open` (or `None` when unbound).
    pub palette_shortcut_label: Option<String>,
    /// Draft name buffer for inline user-preset renaming.
    pub rename_buffer: String,
    /// Requests keyboard focus on the inline rename `TextEdit` on the next frame.
    pub rename_focus_requested: bool,
    /// ID of the user preset currently being renamed inline, if any.
    pub renaming_preset_id: Option<String>,
    /// Draft name buffer for the `"New Workspace…"` input inside the workspace switcher menu.
    pub save_as_name: String,
}

/// Live instrument telemetry displayed on the left side of the options bar.
#[derive(Debug, Clone, Default)]
pub struct RibbonTelemetry {
    /// Whether at least one connected detector is actively acquiring data.
    pub acquiring: bool,
    /// Sorted names of currently tracked detectors.
    pub connected_devices: Vec<String>,
    /// Latest finite count rate (`counts/s`) from the primary connected detector.
    pub cps: Option<f64>,
    /// Optional explicit lifecycle state for each tracked detector (`(name, state)`).
    ///
    /// When empty, every entry in `connected_devices` is treated as [`luracs_clients::DeviceState::Connected`].
    pub device_states: Vec<(String, luracs_clients::DeviceState)>,
    /// Latest finite ambient dose equivalent rate (`uSv/h`) from the primary connected detector.
    pub dose_rate_usv_h: Option<f64>,
    /// Whether a GPS receiver is currently connected.
    pub gps_connected: bool,
    /// Latest GPS fix snapshot (from serial, mock, or device GPS), if any.
    pub latest_gps: Option<luracs_clients::GpsData>,
}

/// Summary fields rendered in the slim bottom status strip.
#[derive(Debug, Clone, Default)]
pub struct StatusStripInfo {
    /// Display name of the active workspace preset.
    pub active_layout_name: String,
    /// Calibration status label (`"Calibrated"` or `"Uncalibrated"`).
    pub calibration_status: String,
    /// Whether the active workspace preset is locked (SI Mode).
    pub locked: bool,
    /// Primary spectrum name and total counts summary.
    pub spectrum_summary: String,
}

impl RibbonState {
    pub(super) fn clear_popup_drafts(&mut self) {
        self.renaming_preset_id = None;
        self.rename_buffer.clear();
        self.rename_focus_requested = false;
        self.save_as_name.clear();
    }
}

impl Default for RibbonState {
    fn default() -> Self {
        Self {
            command_palette_open: false,
            palette_shortcut_label: luracs_core::Keymap::new().effective_label(
                "options.command_palette.open",
                craft_keymap::Platform::current().is_mac(),
            ),
            rename_buffer: String::new(),
            rename_focus_requested: false,
            renaming_preset_id: None,
            save_as_name: String::new(),
        }
    }
}

/// Renders Row 1: the Craft desktop Menu Bar (`File`, `View`, `Detector`,
/// `Devices`, `Gamma Tools`, `Tools`, `Options`, `Help`) directly through
/// [`craft_menu::MenuBarUi`], automatically folding overflowing titles into `…`.
pub fn render_menu_bar(ui: &mut egui::Ui, menu_state: &MenuBarViewState) -> Vec<RibbonAction> {
    let mut actions = Vec::new();
    let tokens = tokens_from_ctx(ui.ctx());
    let bar_h = tokens
        .size
        .menu_bar_height
        .max(tokens.typography.body + 10.0);

    let avail_w = ui.available_width();
    let pad_x = tokens.size.pad_sm;
    let frame = egui::Frame::NONE
        .fill(tokens.colors.surface.chrome)
        .inner_margin(egui::Margin::symmetric(f32_to_i8_clamped(pad_x), 2));
    let resp = frame.show(ui, |ui| {
        ui.set_max_width(2.0_f32.mul_add(-pad_x, avail_w).max(0.0));
        ui.set_min_height((bar_h - 4.0).max(18.0));
        for cmd in draw_menu_items(ui, menu_state) {
            let action = match cmd {
                MenuAction::Command(id) => RibbonAction::Command(id),
                MenuAction::OpenRecentFile(path) => RibbonAction::OpenRecentFile(path),
                MenuAction::RetryBluetooth(name) => RibbonAction::RetryBluetooth(name),
                MenuAction::SetNormRoi(tag) => RibbonAction::SetNormRoi(tag),
            };
            actions.push(action);
        }
    });
    let rect = resp.response.rect;
    let stroke = egui::Stroke::new(tokens.shape.stroke_width, tokens.colors.line.divider);
    ui.painter()
        .line_segment([rect.left_bottom(), rect.right_bottom()], stroke);

    actions
}

/// Renders Row 2: the slim Craft Options & Instrument Telemetry Bar:
/// - Left: live instrument telemetry cluster (clickable connected detector status pill,
///   live `CPS` / `μSv/h` readout, and `GPS` status pill).
/// - Right: trailing `Search` `IconButton` + `Workspace Switcher` dropdown
///   (or `SI Mode` warning badge + `Exit SI Mode…` button when locked).
pub fn render_options_bar(
    ui: &mut egui::Ui,
    presets: &[WorkspacePreset],
    active_preset_id: &str,
    active_locked: bool,
    telemetry: &RibbonTelemetry,
    ribbon_state: &mut RibbonState,
) -> Vec<RibbonAction> {
    let mut actions = Vec::new();
    let tokens = tokens_from_ctx(ui.ctx());
    let total_width = ui.available_width();
    let em = tokens.typography.body;
    let compact = total_width < 960.0 || em >= 18.0;
    let compact_ws = total_width < 700.0 || (em >= 18.0 && total_width < 960.0);

    let bar_h = tokens.size.bar_height.max(tokens.typography.body + 14.0);
    let ctrl_h = (bar_h - 6.0).max(22.0);

    render_bar_strip(ui, bar_h, false, true, |bar_ui| {
        if compact {
            bar_ui.spacing_mut().item_spacing.x = 4.0;
        }

        render_telemetry_cluster(bar_ui, telemetry, compact, ctrl_h, &mut actions);

        bar_ui.with_layout(
            egui::Layout::right_to_left(egui::Align::Center),
            |right_ui| {
                if compact {
                    right_ui.spacing_mut().item_spacing.x = 4.0;
                }

                if active_locked {
                    ribbon_state.clear_popup_drafts();
                    if IconButton::new(IconId::Focus)
                        .label("Exit SI Mode…")
                        .size(ctrl_h)
                        .show(right_ui)
                        .clicked()
                    {
                        actions.push(RibbonAction::Command("options.si_mode.toggle"));
                    }
                    Badge::new("SI Mode")
                        .variant(Variant::look(Emphasis::Soft, Tone::Warn))
                        .show(right_ui);
                } else {
                    render_workspace_switcher(
                        right_ui,
                        presets,
                        active_preset_id,
                        compact_ws,
                        ctrl_h,
                        ribbon_state,
                        &mut actions,
                    );
                }

                let search_tooltip = ribbon_state.palette_shortcut_label.as_deref().map_or_else(
                    || "Search commands & panels".to_owned(),
                    |chord| format!("Search commands & panels ({chord})"),
                );
                if IconButton::new(IconId::Search)
                    .active(ribbon_state.command_palette_open)
                    .size(ctrl_h)
                    .tooltip(search_tooltip)
                    .show(right_ui)
                    .clicked()
                {
                    actions.push(RibbonAction::Command("options.command_palette.open"));
                }
            },
        );
    });

    actions
}

/// Renders the slim Craft bottom status bar (`24 px`).
pub fn render_status_strip(ui: &mut egui::Ui, info: &StatusStripInfo) {
    let tokens = tokens_from_ctx(ui.ctx());
    let bar_h = tokens
        .size
        .status_height
        .max(tokens.typography.small + 10.0);
    render_bar_strip(ui, bar_h, true, false, |ui| {
        render_status_readout(ui, "", &info.spectrum_summary);
        vertical_divider(ui, bar_h - 8.0);
        render_status_pill(ui, &info.calibration_status, None, None, false);

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let layout_value = if info.locked {
                format!("{} (Locked)", info.active_layout_name)
            } else {
                info.active_layout_name.clone()
            };
            render_status_readout(ui, "Layout", &layout_value);
        });
    });
}
