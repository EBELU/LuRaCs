//! Craft 2-row top chrome (Row 1: Menu Bar, Row 2: Options & Telemetry Bar) and bottom Craft
//! status bar.

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _, Sizing};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::display::{Badge, Divider};
use craft_ui_widgets::text::TextField;
use eframe::egui;

use crate::gui::widgets::{IconButton, IconId, paint_icon};
use crate::gui::workbench::WorkspacePreset;
use crate::gui::workbench::layouts::preset_name_exists_case_insensitive;
use crate::gui::{MenuAction, MenuBarViewState, draw_menu_items};
use crate::theme_egui::tokens_from_ctx;

/// Actions emitted by [`render_menu_bar`] and [`render_options_bar`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RibbonAction {
    /// Static command ID from `CommandRegistry`.
    Command(&'static str),
    /// Imports a recently opened file path.
    OpenRecentFile(std::path::PathBuf),
    /// Retries connecting to a recently paired Bluetooth detector by name.
    RetryBluetooth(String),
    /// Sets or clears ROI-peak normalization (`View -> Photofraction`).
    SetNormRoi(Option<String>),
    /// Switches the workbench to the preset with the given ID.
    SelectPreset(String),
    /// Saves the current dock layout as a new user preset with the given display name.
    SavePresetAs(String),
    /// Renames an existing user preset.
    RenameUserPreset {
        /// Identifier of the user preset to rename.
        id: String,
        /// Trimmed replacement display name.
        new_name: String,
    },
    /// Deletes a user-created preset by ID.
    DeleteUserPreset(String),
    /// Opens or closes the Connections Hub overlay.
    ToggleConnectionsHub,
    /// Starts or stops acquisition across all connected detectors.
    ToggleAcquisition,
    /// Focuses the Map panel when GPS is connected, or opens the Serial GPS connection tab.
    GpsStatusClicked,
}

/// Persistent UI state for interactive controls inside the options bar (Save As, inline rename,
/// and command palette highlight).
#[derive(Debug, Clone)]
pub struct RibbonState {
    /// Draft name buffer for the `"New Workspace…"` input inside the workspace switcher menu.
    pub save_as_name: String,
    /// ID of the user preset currently being renamed inline, if any.
    pub renaming_preset_id: Option<String>,
    /// Draft name buffer for inline user-preset renaming.
    pub rename_buffer: String,
    /// Requests keyboard focus on the inline rename `TextEdit` on the next frame.
    pub rename_focus_requested: bool,
    /// Mirrors whether the Command Palette overlay is open to highlight the search button.
    pub command_palette_open: bool,
    /// Live shortcut hint for `options.command_palette.open` (or `None` when unbound).
    pub palette_shortcut_label: Option<String>,
}

/// Live instrument telemetry displayed on the left side of the options bar.
#[derive(Debug, Clone, Default)]
pub struct RibbonTelemetry {
    /// Sorted names of currently tracked detectors.
    pub connected_devices: Vec<String>,
    /// Optional explicit lifecycle state for each tracked detector (`(name, state)`).
    ///
    /// When empty, every entry in `connected_devices` is treated as [`luracs_clients::DeviceState::Connected`].
    pub device_states: Vec<(String, luracs_clients::DeviceState)>,
    /// Latest finite count rate (`counts/s`) from the primary connected detector.
    pub cps: Option<f64>,
    /// Latest finite ambient dose equivalent rate (`uSv/h`) from the primary connected detector.
    pub dose_rate_usv_h: Option<f64>,
    /// Whether a GPS receiver is currently connected.
    pub gps_connected: bool,
    /// Latest GPS fix snapshot (from serial, mock, or device GPS), if any.
    pub latest_gps: Option<luracs_clients::GpsData>,
    /// Whether at least one connected detector is actively acquiring data.
    pub acquiring: bool,
}

/// Summary fields rendered in the slim bottom status strip.
#[derive(Debug, Clone, Default)]
pub struct StatusStripInfo {
    /// Primary spectrum name and total counts summary.
    pub spectrum_summary: String,
    /// Calibration status label (`"Calibrated"` or `"Uncalibrated"`).
    pub calibration_status: String,
    /// Display name of the active workspace preset.
    pub active_layout_name: String,
    /// Whether the active workspace preset is locked (SI Mode).
    pub locked: bool,
}

fn draw_workspace_menu_item(ui: &mut egui::Ui, name: &str, selected: bool) -> egui::Response {
    let tokens = tokens_from_ctx(ui.ctx());
    let font = egui::FontId::proportional(tokens.typography.body);
    let fg = if selected {
        tokens.colors.accent.accent
    } else {
        tokens.colors.text.primary
    };
    let pad_x = tokens.size.pad_sm;
    let dot_room = 12.0;
    let width = ui
        .available_width()
        .max(2.0f32.mul_add(pad_x, dot_room + 24.0));
    let max_text_w = (width - 2.0f32.mul_add(pad_x, dot_room)).max(16.0);
    let galley = layout_truncated_singleline(ui.painter(), name, font, fg, max_text_w);
    let height = (galley.size().y + 6.0).max(24.0);

    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, name)
    });

    if ui.is_rect_visible(rect) {
        let bg = if response.is_pointer_button_down_on() {
            tokens.colors.state.pressed
        } else if response.hovered() {
            tokens.colors.state.hover
        } else if selected {
            tokens.colors.accent.selected
        } else {
            egui::Color32::TRANSPARENT
        };
        if bg != egui::Color32::TRANSPARENT {
            let cr = egui::CornerRadius::same(
                tokens.shape.control_radius.round().clamp(0.0, 255.0) as u8,
            );
            ui.painter().rect_filled(rect, cr, bg);
        }
        if selected {
            ui.painter().circle_filled(
                egui::pos2(rect.left() + pad_x + 3.5, rect.center().y),
                3.0,
                tokens.colors.accent.accent,
            );
        }
        let text_pos = egui::pos2(
            rect.left() + pad_x + dot_room,
            galley.size().y.mul_add(-0.5, rect.center().y),
        );
        ui.painter().galley(text_pos, galley, fg);
    }

    response
}

fn draw_workspace_switcher_button(
    ui: &mut egui::Ui,
    active_name: &str,
    compact_icon_only: bool,
    height: f32,
    is_open: bool,
) -> egui::Response {
    let tokens = tokens_from_ctx(ui.ctx());
    let enabled = ui.is_enabled();
    let em = tokens.typography.body;
    let height = height.max(20.0);
    let icon_side = (height * 0.56).clamp(12.0, 20.0);
    let chevron_side = (height * 0.38).clamp(9.0, 14.0);
    let font = egui::FontId::proportional(em);
    let pad_x = tokens.size.pad_sm + 2.0;
    let gap = tokens.size.gap_sm;
    let max_label_w = (em * 14.0).max(180.0);

    let galley = (!compact_icon_only).then(|| {
        layout_truncated_singleline(
            ui.painter(),
            active_name,
            font.clone(),
            tokens.colors.text.primary,
            max_label_w,
        )
    });
    let width = galley.as_ref().map_or_else(
        || 2.0f32.mul_add(pad_x, gap.mul_add(0.5, icon_side) + chevron_side),
        |g| 2.0f32.mul_add(pad_x, icon_side + gap + g.size().x + gap + chevron_side),
    );

    let (rect, mut response) =
        ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, enabled, "Choose a Workspace")
    });

    if ui.is_rect_visible(rect) {
        let hovered = enabled && response.hovered();
        let pressed = enabled && response.is_pointer_button_down_on();
        let (bg, icon_fg, text_fg) = if !enabled {
            (
                egui::Color32::TRANSPARENT,
                tokens.colors.text.disabled,
                tokens.colors.text.disabled,
            )
        } else if pressed {
            (
                tokens.colors.state.pressed,
                tokens.colors.text.primary,
                tokens.colors.text.primary,
            )
        } else if is_open {
            (
                tokens.colors.accent.selected,
                tokens.colors.accent.accent,
                tokens.colors.accent.accent,
            )
        } else if hovered {
            (
                tokens.colors.state.hover,
                tokens.colors.text.primary,
                tokens.colors.text.primary,
            )
        } else {
            (
                egui::Color32::TRANSPARENT,
                tokens.colors.text.muted,
                tokens.colors.text.primary,
            )
        };

        let cr =
            egui::CornerRadius::same(tokens.shape.control_radius.round().clamp(0.0, 255.0) as u8);
        if bg != egui::Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, cr, bg);
        }
        if enabled && response.has_focus() {
            ui.painter().rect_stroke(
                rect,
                cr,
                egui::Stroke::new(1.5, tokens.colors.accent.accent),
                egui::StrokeKind::Inside,
            );
        }

        let icon_box = egui::Rect::from_min_size(
            egui::pos2(
                rect.left() + pad_x,
                icon_side.mul_add(-0.5, rect.center().y),
            ),
            egui::Vec2::splat(icon_side),
        );
        paint_icon(ui.painter(), icon_box, IconId::Layers, icon_fg);

        let chevron_x = galley.map_or_else(
            || gap.mul_add(0.5, icon_box.right()),
            |g| {
                let text_w = g.size().x;
                let text_h = g.size().y;
                let text_pos = egui::pos2(
                    icon_box.right() + gap,
                    text_h.mul_add(-0.5, rect.center().y),
                );
                let paint_galley = layout_truncated_singleline(
                    ui.painter(),
                    active_name,
                    font,
                    text_fg,
                    max_label_w,
                );
                ui.painter().galley(text_pos, paint_galley, text_fg);
                text_pos.x + text_w + gap
            },
        );

        let chevron_box = egui::Rect::from_min_size(
            egui::pos2(chevron_x, chevron_side.mul_add(-0.5, rect.center().y)),
            egui::Vec2::splat(chevron_side),
        );
        paint_icon(ui.painter(), chevron_box, IconId::ChevronDown, icon_fg);
    }

    let tooltip = if compact_icon_only {
        format!("Workspace: {active_name} — Choose a Workspace")
    } else {
        "Choose a Workspace".to_owned()
    };
    response = response.on_hover_text(tooltip);
    response
}

fn has_active_connected_device(telemetry: &RibbonTelemetry) -> bool {
    if telemetry.device_states.is_empty() {
        !telemetry.connected_devices.is_empty()
    } else {
        telemetry
            .device_states
            .iter()
            .any(|(_, st)| *st == luracs_clients::DeviceState::Connected)
    }
}

fn device_badge_tone(telemetry: &RibbonTelemetry) -> Option<Tone> {
    use luracs_clients::DeviceState;

    if telemetry.device_states.is_empty() {
        return (!telemetry.connected_devices.is_empty()).then_some(Tone::Good);
    }

    let mut any_connected = false;
    let mut any_bad = false;
    let mut any_transitional = false;

    for (_, state) in &telemetry.device_states {
        match state {
            DeviceState::Connected => any_connected = true,
            DeviceState::ConnectionLost | DeviceState::ConnectionFailed | DeviceState::Error => {
                any_bad = true;
            }
            DeviceState::Connecting | DeviceState::Stopping | DeviceState::Uninitialized => {
                any_transitional = true;
            }
            DeviceState::Stopped => {}
        }
    }

    if any_connected && any_bad {
        Some(Tone::Warn)
    } else if any_connected {
        Some(Tone::Good)
    } else if any_bad {
        Some(Tone::Bad)
    } else if any_transitional {
        Some(Tone::Warn)
    } else {
        None
    }
}

fn format_device_badge_with_states(
    telemetry: &RibbonTelemetry,
    compact: bool,
) -> (String, String) {
    if telemetry.device_states.is_empty() {
        return format_device_badge(&telemetry.connected_devices, compact);
    }
    let names: Vec<String> = telemetry
        .device_states
        .iter()
        .map(|(n, _)| n.clone())
        .collect();
    let (label, _) = format_device_badge(&names, compact);
    if telemetry.device_states.is_empty() {
        return (
            label,
            "No detectors connected — click to open Connections".to_owned(),
        );
    }
    let summary = telemetry
        .device_states
        .iter()
        .map(|(n, st)| format!("{n} ({st:?})"))
        .collect::<Vec<_>>()
        .join(", ");
    (label, format!("{summary} — click to open Connections"))
}

fn format_device_badge(devices: &[String], compact: bool) -> (String, String) {
    match devices.len() {
        0 => {
            let label = if compact { "0 dev" } else { "No device" };
            (
                label.to_owned(),
                "No detectors connected — click to open Connections".to_owned(),
            )
        }
        1 => {
            let name = &devices[0];
            let label = if compact {
                "1 dev".to_owned()
            } else if name.chars().count() > 16 {
                let truncated: String = name.chars().take(15).collect();
                format!("{truncated}…")
            } else {
                name.clone()
            };
            (label, format!("Connected: {name}"))
        }
        n => {
            let label = if compact {
                format!("{n} dev")
            } else {
                format!("{n} devices")
            };
            (label, format!("Connected: {}", devices.join(", ")))
        }
    }
}

fn format_gps_pill(
    connected: bool,
    latest_gps: Option<&luracs_clients::GpsData>,
    compact: bool,
    disabled_color: egui::Color32,
    warning_color: egui::Color32,
    success_color: egui::Color32,
) -> (String, egui::Color32, String) {
    if !connected && latest_gps.is_none() {
        return (
            "GPS".to_owned(),
            disabled_color,
            "GPS disconnected — click to configure Serial GPS".to_owned(),
        );
    }
    let Some(gps) = latest_gps else {
        return (
            "GPS".to_owned(),
            warning_color,
            "GPS connected — waiting for NMEA data (check baud rate if no data arrives)\nClick to open Map"
                .to_owned(),
        );
    };
    let details = luracs_clients::format_gps(gps);
    if gps.valid
        && let (Some(lat), Some(lon)) = (gps.latitude, gps.longitude)
    {
        let label = if compact {
            "GPS Fix".to_owned()
        } else if gps.satellites > 0 {
            format!("GPS {lat:.4}, {lon:.4} ({} sat)", gps.satellites)
        } else {
            format!("GPS {lat:.4}, {lon:.4}")
        };
        (label, success_color, format!("{details}\nClick to open Map"))
    } else {
        let label = if compact {
            "GPS".to_owned()
        } else if gps.satellites_in_view > 0 {
            format!("GPS (No fix · {} in view)", gps.satellites_in_view)
        } else {
            "GPS (No fix)".to_owned()
        };
        (label, warning_color, format!("{details}\nClick to open Map"))
    }
}

fn format_telemetry_readout(
    telemetry: &RibbonTelemetry,
    compact: bool,
) -> Option<(String, String)> {
    let cps = telemetry.cps.filter(|v| v.is_finite());
    let dr = telemetry.dose_rate_usv_h.filter(|v| v.is_finite());
    match (cps, dr) {
        (Some(c), Some(d)) => {
            let full = format!("{c:.1} CPS · {d:.2} μSv/h");
            let display = if compact {
                format!("{c:.0} CPS")
            } else {
                full.clone()
            };
            Some((display, full))
        }
        (Some(c), None) => {
            let full = format!("{c:.1} CPS");
            let display = if compact {
                format!("{c:.0} CPS")
            } else {
                full.clone()
            };
            Some((display, full))
        }
        (None, Some(d)) => {
            let full = format!("{d:.2} μSv/h");
            Some((full.clone(), full))
        }
        (None, None) => None,
    }
}

fn layout_truncated_singleline(
    painter: &egui::Painter,
    text: &str,
    font: egui::FontId,
    color: egui::Color32,
    max_width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::single_section(
        text.to_owned(),
        egui::TextFormat::simple(font, color),
    );
    job.wrap = egui::text::TextWrapping {
        max_width: max_width.max(1.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    painter.layout_job(job)
}

fn render_bar_strip(
    ui: &mut egui::Ui,
    height: f32,
    border_top: bool,
    border_bottom: bool,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let tokens = tokens_from_ctx(ui.ctx());
    let inner_h = (height - 4.0).max(18.0);
    let frame = egui::Frame::NONE
        .fill(tokens.colors.surface.chrome)
        .inner_margin(egui::Margin::symmetric(tokens.size.pad_sm as i8, 2));
    let resp = frame.show(ui, |ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), inner_h),
            egui::Layout::left_to_right(egui::Align::Center),
            add_contents,
        );
    });
    let rect = resp.response.rect;
    let stroke = egui::Stroke::new(tokens.shape.stroke_width, tokens.colors.line.divider);
    if border_top {
        ui.painter()
            .line_segment([rect.left_top(), rect.right_top()], stroke);
    }
    if border_bottom {
        ui.painter()
            .line_segment([rect.left_bottom(), rect.right_bottom()], stroke);
    }
}

fn vertical_divider(ui: &mut egui::Ui, len: f32) {
    let avail = ui.available_rect_before_wrap();
    let clamped = len.max(1.0).min(avail.height().max(1.0));
    let cy = avail.center().y;
    let mut child_rect = avail;
    child_rect.min.y = 0.5f32.mul_add(-clamped, cy);
    child_rect.max.y = 0.5f32.mul_add(clamped, cy);
    ui.scope_builder(egui::UiBuilder::new().max_rect(child_rect), |ui| {
        Divider::vertical().show(ui);
    });
}

fn render_status_pill(
    ui: &mut egui::Ui,
    label: &str,
    dot: Option<egui::Color32>,
    tone: Option<Tone>,
    clickable: bool,
) -> egui::Response {
    let tokens = tokens_from_ctx(ui.ctx());
    let font = egui::FontId::proportional(tokens.typography.small);
    let fg = match tone {
        Some(Tone::Good) => tokens.colors.status.success,
        Some(Tone::Warn) => tokens.colors.status.warning,
        Some(Tone::Bad) => tokens.colors.status.error,
        Some(Tone::Accent) => tokens.colors.accent.accent,
        _ => tokens.colors.text.primary,
    };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, fg);
    let dot_w = if dot.is_some() || tone.is_some() {
        10.0
    } else {
        0.0
    };
    let pad_x = tokens.size.pad_sm + 2.0;
    let height = (galley.size().y + 8.0).max(24.0);
    let size = egui::vec2(2.0f32.mul_add(pad_x, dot_w + galley.size().x), height);
    let sense = if clickable {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    resp.widget_info(|| {
        egui::WidgetInfo::labeled(
            if clickable {
                egui::Role::Button
            } else {
                egui::Role::Label
            },
            ui.is_enabled(),
            label,
        )
    });
    if ui.is_rect_visible(rect) {
        let cr = egui::CornerRadius::same((height * 0.5).round().clamp(0.0, 255.0) as u8);
        let bg = if clickable && resp.hovered() {
            tokens.colors.state.hover
        } else {
            tokens.colors.surface.button
        };
        ui.painter().rect_filled(rect, cr, bg);
        let mut x = rect.left() + pad_x;
        if let Some(dot_color) = dot.or_else(|| tone.map(|_| fg)) {
            ui.painter()
                .circle_filled(egui::pos2(x + 3.0, rect.center().y), 3.0, dot_color);
            x += dot_w;
        }
        ui.painter().galley(
            egui::pos2(x, galley.size().y.mul_add(-0.5, rect.center().y)),
            galley,
            fg,
        );
    }
    resp
}

fn render_status_readout(ui: &mut egui::Ui, label: &str, value: &str) -> egui::Response {
    let tokens = tokens_from_ctx(ui.ctx());
    let text = if label.is_empty() {
        value.to_owned()
    } else {
        format!("{label}: {value}")
    };
    ui.label(
        egui::RichText::new(text)
            .monospace()
            .size(tokens.typography.small)
            .color(tokens.colors.text.primary),
    )
}

/// Renders Row 1: the Craft desktop Menu Bar (`File`, `View`, `Detector`,
/// `Devices`, `Gamma Tools`, `Tools`, `Options`, `Help`) directly through
/// [`craft_menu::MenuBarUi`], automatically folding overflowing titles into `…`.
pub fn render_menu_bar(ui: &mut egui::Ui, menu_state: &MenuBarViewState) -> Vec<RibbonAction> {
    let mut actions = Vec::new();
    let tokens = tokens_from_ctx(ui.ctx());
    let bar_h = tokens.size.menu_bar_height.max(tokens.typography.body + 10.0);

    let avail_w = ui.available_width();
    let pad_x = tokens.size.pad_sm;
    let frame = egui::Frame::NONE
        .fill(tokens.colors.surface.chrome)
        .inner_margin(egui::Margin::symmetric(pad_x as i8, 2));
    let resp = frame.show(ui, |ui| {
        ui.set_max_width(2.0f32.mul_add(-pad_x, avail_w).max(0.0));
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
/// - Left: live instrument telemetry & acquisition cluster (clickable connected detector
///   status pill, live `CPS` / `μSv/h` readout, `GPS` status pill, and `Start`/`Stop`
///   acquisition `IconButton`).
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
    let popup_min_w = (em * 20.0).max(260.0);
    let rename_edit_w = (em * 10.0).max(120.0);
    let save_edit_w = (em * 13.0).max(160.0);

    let bar_h = tokens.size.bar_height.max(tokens.typography.body + 14.0);
    let ctrl_h = (bar_h - 6.0).max(22.0);

    render_bar_strip(ui, bar_h, false, true, |ui| {
        if compact {
            ui.spacing_mut().item_spacing.x = 4.0;
        }

        // --- Left cluster: Live Instrument Telemetry & Acquisition controls ---
        let has_active_device = has_active_connected_device(telemetry);
        let badge_tone = device_badge_tone(telemetry);
        let (dev_label, dev_tip) = format_device_badge_with_states(telemetry, compact);
        let dev_resp = if let Some(tone) = badge_tone {
            render_status_pill(ui, &dev_label, None, Some(tone), true)
        } else {
            render_status_pill(ui, &dev_label, Some(tokens.colors.text.disabled), None, true)
        };
        if dev_resp.on_hover_text(dev_tip).clicked() {
            actions.push(RibbonAction::ToggleConnectionsHub);
        }

        // Live CPS / μSv/h readout (only when at least one detector is actively Connected)
        if has_active_device
            && let Some((display_text, full_text)) = format_telemetry_readout(telemetry, compact)
        {
            vertical_divider(ui, ctrl_h - 6.0);
            render_status_readout(ui, "", &display_text).on_hover_text(full_text);
        }

        // GPS status indicator pill (clickable: opens Map when connected, Serial GPS setup when offline)
        vertical_divider(ui, ctrl_h - 6.0);
        let (gps_label, gps_color, gps_tip) = format_gps_pill(
            telemetry.gps_connected,
            telemetry.latest_gps.as_ref(),
            compact,
            tokens.colors.text.disabled,
            tokens.colors.status.warning,
            tokens.colors.status.success,
        );
        if render_status_pill(ui, &gps_label, Some(gps_color), None, true)
            .on_hover_text(gps_tip)
            .clicked()
        {
            actions.push(RibbonAction::GpsStatusClicked);
        }

        // Start / Stop acquisition toggle (disabled when no detector is actively Connected)
        vertical_divider(ui, ctrl_h - 6.0);
        let can_toggle_acq = has_active_device || telemetry.acquiring;
        let acq_label = if telemetry.acquiring { "Stop" } else { "Start" };
        let acq_icon = if telemetry.acquiring {
            IconId::Stop
        } else {
            IconId::Play
        };
        let acq_tooltip = if telemetry.acquiring {
            "Stop acquisition on all connected detectors"
        } else if has_active_device {
            "Start acquisition on all connected detectors"
        } else if badge_tone == Some(Tone::Bad) {
            "Detector connection lost — reconnect to start acquisition"
        } else {
            "Connect a detector to start acquisition"
        };
        if IconButton::new(acq_icon)
            .label(acq_label)
            .accent(has_active_device && !telemetry.acquiring)
            .danger(telemetry.acquiring)
            .enabled(can_toggle_acq)
            .size(ctrl_h)
            .tooltip(acq_tooltip)
            .show(ui)
            .clicked()
        {
            actions.push(RibbonAction::ToggleAcquisition);
        }

        // --- Right cluster (PhotoCraft right_end): Search + Workspace Switcher ---
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if compact {
                ui.spacing_mut().item_spacing.x = 4.0;
            }

            if active_locked {
                ribbon_state.clear_popup_drafts();
                if IconButton::new(IconId::Focus)
                    .label("Exit SI Mode…")
                    .size(ctrl_h)
                    .show(ui)
                    .clicked()
                {
                    actions.push(RibbonAction::Command("options.si_mode.toggle"));
                }
                Badge::new("SI Mode")
                    .variant(Variant::look(Emphasis::Soft, Tone::Warn))
                    .show(ui);
            } else {
                let active_preset = presets.iter().find(|p| p.id == active_preset_id);
                let active_name = active_preset.map_or("Workspace", |p| p.name.as_str());
                let active_is_builtin = active_preset.is_some_and(|p| p.built_in);

                let popup_id = ui.make_persistent_id("workspace_switcher_menu");
                let is_open = egui::Popup::is_id_open(ui.ctx(), popup_id);
                let btn_resp =
                    draw_workspace_switcher_button(ui, active_name, compact_ws, ctrl_h, is_open);

                egui::Popup::menu(&btn_resp)
                    .id(popup_id)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .align(egui::RectAlign::BOTTOM_END)
                    .show(|ui| {
                        ui.set_min_width(popup_min_w);
                        ui.spacing_mut().item_spacing.y = 4.0;

                        // 1. Built-in presets
                        for preset in presets.iter().filter(|p| p.built_in && !p.locked) {
                            let selected = preset.id == active_preset_id;
                            if draw_workspace_menu_item(ui, &preset.name, selected).clicked() {
                                if !selected {
                                    actions.push(RibbonAction::SelectPreset(preset.id.clone()));
                                }
                                ui.close();
                            }
                        }

                        // 2. User presets (full-row clickable select + inline Rename / Delete)
                        let user_presets: Vec<&WorkspacePreset> = presets
                            .iter()
                            .filter(|p| !p.built_in && !p.locked)
                            .collect();
                        if !user_presets.is_empty() {
                            Divider::horizontal().show(ui);
                            ui.label(egui::RichText::new("User Workspaces").small().weak());
                            for preset in user_presets {
                                let selected = preset.id == active_preset_id;
                                let is_renaming = ribbon_state.renaming_preset_id.as_deref()
                                    == Some(preset.id.as_str());
                                if is_renaming {
                                    let trimmed = ribbon_state.rename_buffer.trim();
                                    let is_dup = preset_name_exists_case_insensitive(
                                        presets,
                                        trimmed,
                                        Some(&preset.id),
                                    );
                                    let can_apply = !trimmed.is_empty() && !is_dup;
                                    ui.horizontal(|ui| {
                                        let edit = ui
                                            .allocate_ui(
                                                egui::vec2(
                                                    rename_edit_w,
                                                    ui.spacing().interact_size.y,
                                                ),
                                                |ui| {
                                                    TextField::new(
                                                        "New name",
                                                        Bind::bound(&mut ribbon_state.rename_buffer),
                                                    )
                                                    .placeholder("New name…")
                                                    .submits()
                                                    .sizing(Sizing::FillWidth)
                                                    .show(ui)
                                                },
                                            )
                                            .inner;
                                        if ribbon_state.rename_focus_requested {
                                            edit.response.request_focus();
                                            ribbon_state.rename_focus_requested = false;
                                        }
                                        let escape_pressed = edit.escaped
                                            || ((edit.response.has_focus()
                                                || edit.response.lost_focus())
                                                && ui.input_mut(|i| {
                                                    i.consume_key(
                                                        egui::Modifiers::NONE,
                                                        egui::Key::Escape,
                                                    )
                                                }));
                                        if escape_pressed {
                                            ribbon_state.renaming_preset_id = None;
                                            ribbon_state.rename_buffer.clear();
                                            return;
                                        }
                                        let enter_pressed = edit.submitted
                                            || (edit.response.lost_focus()
                                                && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                                        let apply_resp = Button::new("Apply")
                                            .variant(Variant::PRIMARY)
                                            .enabled(can_apply)
                                            .show(ui)
                                            .response
                                            .on_disabled_hover_text(if is_dup {
                                                "A workspace with this name already exists"
                                            } else {
                                                "Enter a workspace name"
                                            });
                                        if apply_resp.clicked() || (enter_pressed && can_apply) {
                                            let new_name =
                                                ribbon_state.rename_buffer.trim().to_owned();
                                            ribbon_state.renaming_preset_id = None;
                                            ribbon_state.rename_buffer.clear();
                                            actions.push(RibbonAction::RenameUserPreset {
                                                id: preset.id.clone(),
                                                new_name,
                                            });
                                            ui.close();
                                        }
                                        if Button::new("Cancel")
                                            .variant(Variant::SECONDARY)
                                            .show(ui)
                                            .clicked()
                                        {
                                            ribbon_state.renaming_preset_id = None;
                                            ribbon_state.rename_buffer.clear();
                                        }
                                    });
                                    if is_dup {
                                        ui.label(
                                            egui::RichText::new("Name already exists")
                                                .small()
                                                .color(tokens.colors.status.warning),
                                        );
                                    }
                                } else {
                                    ui.horizontal(|ui| {
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if Button::new("Delete")
                                                    .variant(Variant::look(
                                                        Emphasis::Soft,
                                                        Tone::Bad,
                                                    ))
                                                    .show(ui)
                                                    .clicked()
                                                {
                                                    if ribbon_state.renaming_preset_id.as_deref()
                                                        == Some(preset.id.as_str())
                                                    {
                                                        ribbon_state.renaming_preset_id = None;
                                                        ribbon_state.rename_buffer.clear();
                                                    }
                                                    actions.push(RibbonAction::DeleteUserPreset(
                                                        preset.id.clone(),
                                                    ));
                                                    ui.close();
                                                }
                                                if Button::new("Rename")
                                                    .variant(Variant::SECONDARY)
                                                    .show(ui)
                                                    .clicked()
                                                {
                                                    ribbon_state.renaming_preset_id =
                                                        Some(preset.id.clone());
                                                    ribbon_state.rename_buffer =
                                                        preset.name.clone();
                                                    ribbon_state.rename_focus_requested = true;
                                                }
                                                ui.with_layout(
                                                    egui::Layout::left_to_right(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        if draw_workspace_menu_item(
                                                            ui,
                                                            &preset.name,
                                                            selected,
                                                        )
                                                        .clicked()
                                                        {
                                                            if !selected {
                                                                actions.push(
                                                                    RibbonAction::SelectPreset(
                                                                        preset.id.clone(),
                                                                    ),
                                                                );
                                                            }
                                                            ui.close();
                                                        }
                                                    },
                                                );
                                            },
                                        );
                                    });
                                }
                            }
                        }

                        // 3. Reset Active Preset
                        Divider::horizontal().show(ui);
                        if Button::new("Reset Active Preset")
                            .variant(Variant::SECONDARY)
                            .enabled(active_is_builtin)
                            .show(ui)
                            .clicked()
                        {
                            actions.push(RibbonAction::Command("workspace.preset.reset"));
                            ui.close();
                        }

                        // 4. New Workspace…
                        Divider::horizontal().show(ui);
                        ui.label(egui::RichText::new("New Workspace…").small().weak());
                        let save_trimmed = ribbon_state.save_as_name.trim();
                        let save_is_dup =
                            preset_name_exists_case_insensitive(presets, save_trimmed, None);
                        let can_save = !save_trimmed.is_empty() && !save_is_dup;
                        ui.horizontal(|ui| {
                            let edit = ui
                                .allocate_ui(
                                    egui::vec2(save_edit_w, ui.spacing().interact_size.y),
                                    |ui| {
                                        TextField::new(
                                            "Workspace name",
                                            Bind::bound(&mut ribbon_state.save_as_name),
                                        )
                                        .placeholder("Workspace name…")
                                        .submits()
                                        .sizing(Sizing::FillWidth)
                                        .show(ui)
                                    },
                                )
                                .inner;
                            let enter_pressed = edit.submitted
                                || (edit.response.lost_focus()
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                            let save_resp = Button::new("Save")
                                .variant(Variant::PRIMARY)
                                .enabled(can_save)
                                .show(ui)
                                .response
                                .on_disabled_hover_text(if save_is_dup {
                                    "A workspace with this name already exists"
                                } else {
                                    "Enter a workspace name"
                                });
                            if save_resp.clicked() || (enter_pressed && can_save) {
                                let name = ribbon_state.save_as_name.trim().to_owned();
                                ribbon_state.save_as_name.clear();
                                actions.push(RibbonAction::SavePresetAs(name));
                                ui.close();
                            }
                        });
                        if save_is_dup {
                            ui.label(
                                egui::RichText::new("Name already exists")
                                    .small()
                                    .color(tokens.colors.status.warning),
                            );
                        }
                    });

                if !egui::Popup::is_id_open(ui.ctx(), popup_id) {
                    ribbon_state.clear_popup_drafts();
                }
            }

            // Search IconButton (to the left of Workspace Switcher)
            let search_tooltip = ribbon_state.palette_shortcut_label.as_deref().map_or_else(
                || "Search commands & panels".to_owned(),
                |chord| format!("Search commands & panels ({chord})"),
            );
            if IconButton::new(IconId::Search)
                .active(ribbon_state.command_palette_open)
                .size(ctrl_h)
                .tooltip(search_tooltip)
                .show(ui)
                .clicked()
            {
                actions.push(RibbonAction::Command("options.command_palette.open"));
            }
        });
    });

    actions
}

/// Renders the slim Craft bottom status bar (`24 px`).
pub fn render_status_strip(ui: &mut egui::Ui, info: &StatusStripInfo) {
    let tokens = tokens_from_ctx(ui.ctx());
    let bar_h = tokens.size.status_height.max(tokens.typography.small + 10.0);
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

impl RibbonState {
    fn clear_popup_drafts(&mut self) {
        self.renaming_preset_id = None;
        self.rename_buffer.clear();
        self.rename_focus_requested = false;
        self.save_as_name.clear();
    }
}

impl Default for RibbonState {
    fn default() -> Self {
        Self {
            save_as_name: String::new(),
            renaming_preset_id: None,
            rename_buffer: String::new(),
            rename_focus_requested: false,
            command_palette_open: false,
            palette_shortcut_label: luracs_core::Keymap::new().effective_label(
                "options.command_palette.open",
                craft_keymap::Platform::current().is_mac(),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};

    use super::*;
    use crate::gui::workbench::LayoutStore;

    #[test]
    fn menu_bar_800x600_font24_overflows_middle_menus_cleanly() {
        struct State {
            store: LayoutStore,
            menu_state: MenuBarViewState,
            ribbon_state: RibbonState,
            telemetry: RibbonTelemetry,
            actions: Vec<RibbonAction>,
        }

        let size = egui::vec2(800.0, 600.0);
        let mut harness = Harness::builder().with_context_setup(crate::app::install_craft_runtime)
            .with_size(size)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    let tokens = crate::theme_egui::tokens_from_ctx(ui.ctx());
                    crate::theme_egui::apply_tokens_to_ctx(ui.ctx(), &tokens, 24.0);
                    egui::Panel::top("menu_bar")
                        .resizable(false)
                        .frame(egui::Frame::NONE)
                        .show(ui, |ui| {
                            st.actions.extend(render_menu_bar(ui, &st.menu_state));
                        });
                    egui::Panel::top("options_bar")
                        .resizable(false)
                        .frame(egui::Frame::NONE)
                        .show(ui, |ui| {
                            let locked = st.store.active_preset().locked;
                            let active_id = st.store.active_preset_id().to_owned();
                            st.actions.extend(render_options_bar(
                                ui,
                                st.store.presets(),
                                &active_id,
                                locked,
                                &st.telemetry,
                                &mut st.ribbon_state,
                            ));
                        });
                    egui::CentralPanel::default().show(ui, |_| {});
                },
                State {
                    store: LayoutStore::default(),
                    menu_state: MenuBarViewState::default(),
                    ribbon_state: RibbonState::default(),
                    telemetry: RibbonTelemetry::default(),
                    actions: Vec::new(),
                },
            );

        harness.run();

        for label in [
            "File",
            "View",
            "Options",
            "Help",
            "0 dev",
            "Start",
            "Search commands & panels (Ctrl+K)",
            "Choose a Workspace",
        ] {
            let rect = harness.get_by_label(label).rect();
            assert!(
                rect.max.x <= size.x + 1.0 && rect.min.x >= -1.0,
                "800x600@24pt control '{label}' ({rect:?}) must remain inside viewport"
            );
        }
        let start_rect = harness.get_by_label("Start").rect();
        let search_rect = harness
            .get_by_label("Search commands & panels (Ctrl+K)")
            .rect();
        let ws_rect = harness.get_by_label("Choose a Workspace").rect();
        assert!(
            start_rect.max.x <= search_rect.min.x + 1.0,
            "Start ({start_rect:?}) must not overlap Search ({search_rect:?})"
        );
        assert!(
            search_rect.max.x <= ws_rect.min.x + 1.0,
            "Search ({search_rect:?}) must not overlap Workspace Switcher ({ws_rect:?})"
        );

        // On a very narrow viewport (320px), craft_menu::MenuBarUi automatically folds
        // overflowing trailing titles into the '…' overflow menu.
        let mut narrow = Harness::builder()
            .with_context_setup(crate::app::install_craft_runtime)
            .with_size(egui::vec2(320.0, 400.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    egui::Panel::top("menu_bar")
                        .resizable(false)
                        .frame(egui::Frame::NONE)
                        .show(ui, |ui| {
                            st.actions.extend(render_menu_bar(ui, &st.menu_state));
                        });
                    egui::CentralPanel::default().show(ui, |_| {});
                },
                State {
                    store: LayoutStore::default(),
                    menu_state: MenuBarViewState::default(),
                    ribbon_state: RibbonState::default(),
                    telemetry: RibbonTelemetry::default(),
                    actions: Vec::new(),
                },
            );
        narrow.run();
        narrow.get_by_label("…").click();
        narrow.run_steps(2);
        assert!(
            narrow.query_by_label("Help").is_some(),
            "narrow craft_menu overflow '…' menu must expose folded Help menu"
        );
    }

    #[test]
    fn options_bar_800x600_font24_with_live_telemetry_and_long_user_preset_no_overlap() {
        struct State {
            store: LayoutStore,
            menu_state: MenuBarViewState,
            ribbon_state: RibbonState,
            telemetry: RibbonTelemetry,
            actions: Vec<RibbonAction>,
        }

        let long_name = "Super Long Gamma Field Survey Configuration 2026";
        let mut store = LayoutStore::default();
        let long_id = store.save_current_as(long_name);
        assert!(store.select_preset(&long_id));

        let size = egui::vec2(800.0, 600.0);
        let mut harness = Harness::builder().with_context_setup(crate::app::install_craft_runtime)
            .with_size(size)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    let tokens = crate::theme_egui::tokens_from_ctx(ui.ctx());
                    crate::theme_egui::apply_tokens_to_ctx(ui.ctx(), &tokens, 24.0);
                    egui::Panel::top("menu_bar")
                        .resizable(false)
                        .frame(egui::Frame::NONE)
                        .show(ui, |ui| {
                            st.actions.extend(render_menu_bar(ui, &st.menu_state));
                        });
                    egui::Panel::top("options_bar")
                        .resizable(false)
                        .frame(egui::Frame::NONE)
                        .show(ui, |ui| {
                            let locked = st.store.active_preset().locked;
                            let active_id = st.store.active_preset_id().to_owned();
                            st.actions.extend(render_options_bar(
                                ui,
                                st.store.presets(),
                                &active_id,
                                locked,
                                &st.telemetry,
                                &mut st.ribbon_state,
                            ));
                        });
                    egui::CentralPanel::default().show(ui, |_| {});
                },
                State {
                    store,
                    menu_state: MenuBarViewState::default(),
                    ribbon_state: RibbonState::default(),
                    telemetry: RibbonTelemetry {
                        connected_devices: vec!["RadiaCode-102".into()],
                        cps: Some(1234.5),
                        dose_rate_usv_h: Some(0.42),
                        gps_connected: true,
                        latest_gps: None,
                        acquiring: false,
                        ..Default::default()
                    },
                    actions: Vec::new(),
                },
            );

        harness.run();

        for label in [
            "1 dev",
            "GPS",
            "Start",
            "Search commands & panels (Ctrl+K)",
            "Choose a Workspace",
        ] {
            let rect = harness.get_by_label(label).rect();
            assert!(
                rect.max.x <= size.x + 1.0 && rect.min.x >= -1.0,
                "800x600@24pt live telemetry control '{label}' ({rect:?}) must remain inside viewport"
            );
        }
        let start_rect = harness.get_by_label("Start").rect();
        let search_rect = harness
            .get_by_label("Search commands & panels (Ctrl+K)")
            .rect();
        let ws_rect = harness.get_by_label("Choose a Workspace").rect();
        assert!(
            start_rect.max.x <= search_rect.min.x + 1.0,
            "Start ({start_rect:?}) must not overlap Search ({search_rect:?}) with live telemetry"
        );
        assert!(
            search_rect.max.x <= ws_rect.min.x + 1.0,
            "Search ({search_rect:?}) must not overlap Workspace Switcher ({ws_rect:?})"
        );

        // Open Workspace Switcher popup at 24 pt and verify long preset name does not collide with Rename/Delete.
        harness.get_by_label("Choose a Workspace").click();
        harness.run();
        let preset_rect = harness.get_by_label(long_name).rect();
        let rename_rect = harness.get_by_label("Rename").rect();
        let delete_rect = harness.get_by_label("Delete").rect();
        assert!(
            preset_rect.max.x <= rename_rect.min.x + 1.0,
            "long preset name ({preset_rect:?}) must not overlap Rename ({rename_rect:?}) at 24 pt"
        );
        assert!(
            rename_rect.max.x <= delete_rect.min.x + 1.0,
            "Rename ({rename_rect:?}) must not overlap Delete ({delete_rect:?}) at 24 pt"
        );
    }

    #[test]
    fn ribbon_locked_si_mode_hides_preset_pills_and_shows_exit_button() {
        struct State {
            store: LayoutStore,
            menu_state: MenuBarViewState,
            ribbon_state: RibbonState,
            telemetry: RibbonTelemetry,
            actions: Vec<RibbonAction>,
        }

        let mut store = LayoutStore::default();
        assert!(store.select_preset("si_mode"));

        let mut harness = Harness::builder().with_context_setup(crate::app::install_craft_runtime)
            .with_size(egui::vec2(1280.0, 800.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    egui::Panel::top("instrument_ribbon")
                        .resizable(false)
                        .show(ui, |ui| {
                            let locked = st.store.active_preset().locked;
                            let active_id = st.store.active_preset_id().to_owned();
                            ui.spacing_mut().item_spacing.y = 0.0;
                            st.actions.extend(render_menu_bar(ui, &st.menu_state));
                            st.actions.extend(render_options_bar(
                                ui,
                                st.store.presets(),
                                &active_id,
                                locked,
                                &st.telemetry,
                                &mut st.ribbon_state,
                            ));
                        });
                    egui::CentralPanel::default().show(ui, |_| {});
                },
                State {
                    store,
                    menu_state: MenuBarViewState {
                        si_mode: true,
                        ..Default::default()
                    },
                    ribbon_state: RibbonState::default(),
                    telemetry: RibbonTelemetry::default(),
                    actions: Vec::new(),
                },
            );

        harness.run();
        assert!(harness.query_by_label("Choose a Workspace").is_none());
        assert!(harness.query_by_label("Analysis").is_none());
        assert!(harness.query_by_label("Survey").is_none());
        assert!(harness.query_by_label("SI Mode").is_some());

        // Start button must be disabled when no detectors are connected.
        assert!(
            harness.get_by_label("Start").accesskit_node().is_disabled(),
            "Start must be disabled when connected_devices is empty"
        );

        harness.get_by_label("Exit SI Mode…").click();
        harness.run();
        assert_eq!(
            harness.state().actions.last(),
            Some(&RibbonAction::Command("options.si_mode.toggle"))
        );
    }

    #[test]
    fn ribbon_preserves_all_menu_commands_switches_presets_and_shows_telemetry() {
        struct State {
            store: LayoutStore,
            menu_state: MenuBarViewState,
            ribbon_state: RibbonState,
            telemetry: RibbonTelemetry,
            actions: Vec<RibbonAction>,
            last_ribbon_rect: egui::Rect,
        }

        for size in [egui::vec2(1280.0, 800.0), egui::vec2(800.0, 600.0)] {
            let mut harness = Harness::builder().with_context_setup(crate::app::install_craft_runtime)
                .with_size(size)
                .with_accessibility_check(false)
                .build_ui_state(
                    |ui, st: &mut State| {
                        let resp =
                            egui::Panel::top("instrument_ribbon")
                                .resizable(false)
                                .show(ui, |ui| {
                                    let locked = st.store.active_preset().locked;
                                    let active_id = st.store.active_preset_id().to_owned();
                                    ui.spacing_mut().item_spacing.y = 0.0;
                                    st.actions.extend(render_menu_bar(ui, &st.menu_state));
                                    st.actions.extend(render_options_bar(
                                        ui,
                                        st.store.presets(),
                                        &active_id,
                                        locked,
                                        &st.telemetry,
                                        &mut st.ribbon_state,
                                    ));
                                });
                        st.last_ribbon_rect = resp.response.rect;
                        egui::CentralPanel::default().show(ui, |_| {});
                    },
                    State {
                        store: LayoutStore::default(),
                        menu_state: MenuBarViewState {
                            recent_connections: vec!["RadiaCode-102".into()],
                            ..Default::default()
                        },
                        ribbon_state: RibbonState::default(),
                        telemetry: RibbonTelemetry {
                            connected_devices: vec!["RadiaCode-102".into()],
                            cps: Some(142.5),
                            dose_rate_usv_h: Some(0.18),
                            gps_connected: true,
                            latest_gps: None,
                            acquiring: false,
                            ..Default::default()
                        },
                        actions: Vec::new(),
                        last_ribbon_rect: egui::Rect::NOTHING,
                    },
                );

            harness.run();

            assert!(
                harness.state().last_ribbon_rect.right() <= size.x + 1.0,
                "ribbon must not overflow viewport width {} (got {})",
                size.x,
                harness.state().last_ribbon_rect.right()
            );

            // Workspace Switcher dropdown selects built-in preset.
            harness.get_by_label("Choose a Workspace").click();
            harness.run();
            harness.get_by_label("Survey").click();
            harness.run();
            assert!(
                harness
                    .state()
                    .actions
                    .contains(&RibbonAction::SelectPreset("survey".into())),
                "selecting Survey in Workspace Switcher must emit SelectPreset(\"survey\")"
            );

            // Command palette Search button & Connections StatusPill & Start/Stop telemetry controls.
            harness
                .get_by_label("Search commands & panels (Ctrl+K)")
                .click();
            harness.run();
            assert!(
                harness
                    .state()
                    .actions
                    .contains(&RibbonAction::Command("options.command_palette.open")),
                "clicking Search button must emit Command(\"options.command_palette.open\")"
            );

            let dev_label = if size.x < 960.0 {
                "1 dev"
            } else {
                "RadiaCode-102"
            };
            harness.get_by_label(dev_label).click();
            harness.run();
            assert!(
                harness
                    .state()
                    .actions
                    .contains(&RibbonAction::ToggleConnectionsHub),
                "clicking device StatusPill must emit ToggleConnectionsHub"
            );

            harness.get_by_label("Start").click();
            harness.run();
            assert!(
                harness
                    .state()
                    .actions
                    .contains(&RibbonAction::ToggleAcquisition),
                "clicking Start must emit ToggleAcquisition"
            );

            // All 8 top-level menus are directly visible in Row 1 (no "LuRaCs" hamburger).
            assert!(
                harness.query_by_label("LuRaCs").is_none(),
                "top menu bar must not hide menus behind a 'LuRaCs' hamburger button"
            );
            for menu_name in [
                "File",
                "View",
                "Detector",
                "Devices",
                "Gamma Tools",
                "Tools",
                "Options",
                "Help",
            ] {
                assert!(
                    harness.query_by_label(menu_name).is_some(),
                    "Menu bar must directly expose {menu_name} at size {size:?}"
                );
            }
            harness.get_by_label("Help").click();
            harness.run_steps(2);
            harness.get_by_label("About").click();
            harness.run_steps(2);
            assert!(
                harness
                    .state()
                    .actions
                    .contains(&RibbonAction::Command("help.about.show")),
                "Menu bar Help -> About must emit RibbonAction::Command(\"help.about.show\")"
            );
        }
    }

    #[test]
    fn ribbon_workspace_switcher_select_save_rename_delete_and_reset() {
        struct State {
            store: LayoutStore,
            menu_state: MenuBarViewState,
            ribbon_state: RibbonState,
            telemetry: RibbonTelemetry,
            actions: Vec<RibbonAction>,
            last_ribbon_rect: egui::Rect,
        }

        let mut store = LayoutStore::default();
        let user_id = store.save_current_as("Field Run");
        let _second_user_id = store.save_current_as("Night Shift");
        assert!(store.select_preset("analysis"));

        let mut harness = Harness::builder().with_context_setup(crate::app::install_craft_runtime)
            .with_size(egui::vec2(800.0, 600.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    let resp =
                        egui::Panel::top("instrument_ribbon")
                            .resizable(false)
                            .show(ui, |ui| {
                                let locked = st.store.active_preset().locked;
                                let active_id = st.store.active_preset_id().to_owned();
                                ui.spacing_mut().item_spacing.y = 0.0;
                                st.actions.extend(render_menu_bar(ui, &st.menu_state));
                                st.actions.extend(render_options_bar(
                                    ui,
                                    st.store.presets(),
                                    &active_id,
                                    locked,
                                    &st.telemetry,
                                    &mut st.ribbon_state,
                                ));
                            });
                    st.last_ribbon_rect = resp.response.rect;
                    egui::CentralPanel::default().show(ui, |_| {});
                },
                State {
                    store,
                    menu_state: MenuBarViewState::default(),
                    ribbon_state: RibbonState::default(),
                    telemetry: RibbonTelemetry {
                        connected_devices: vec!["RadiaCode-102".into()],
                        cps: Some(95.0),
                        dose_rate_usv_h: Some(0.11),
                        gps_connected: false,
                        latest_gps: None,
                        acquiring: false,
                        ..Default::default()
                    },
                    actions: Vec::new(),
                    last_ribbon_rect: egui::Rect::NOTHING,
                },
            );

        harness.run();
        assert!(
            harness.state().last_ribbon_rect.right() <= 801.0,
            "ribbon with many user presets must stay within 800px via Workspace Switcher dropdown"
        );

        // Workspace Switcher dropdown selects user preset cleanly.
        harness.get_by_label("Choose a Workspace").click();
        harness.run();
        harness.get_by_label("Field Run").click();
        harness.run();
        assert!(
            harness
                .state()
                .actions
                .contains(&RibbonAction::SelectPreset(user_id.clone()))
        );

        // Workspace Switcher dropdown: New Workspace… duplicate validation + Save
        harness.get_by_label("Choose a Workspace").click();
        harness.run();
        harness.state_mut().ribbon_state.save_as_name = "survey".into();
        harness.run();
        assert!(
            harness.get_by_label("Save").accesskit_node().is_disabled(),
            "Save must be disabled when name duplicates built-in preset case-insensitively"
        );
        assert!(harness.query_by_label("Name already exists").is_some());

        harness.state_mut().ribbon_state.save_as_name = "Lab Bench".into();
        harness.run();
        harness.get_by_label("Save").click();
        harness.run();
        assert!(
            harness
                .state()
                .actions
                .contains(&RibbonAction::SavePresetAs("Lab Bench".into()))
        );

        // Workspace Switcher dropdown: Reset Active Preset (built-in analysis is active)
        harness.get_by_label("Choose a Workspace").click();
        harness.run();
        harness.get_by_label("Reset Active Preset").click();
        harness.run();
        assert!(
            harness
                .state()
                .actions
                .contains(&RibbonAction::Command("workspace.preset.reset"))
        );

        // Workspace Switcher dropdown: Rename first user preset inline (duplicate check + Escape + Apply)
        harness.get_by_label("Choose a Workspace").click();
        harness.run();
        harness
            .get_all_by_label("Rename")
            .next()
            .expect("Rename button for user preset")
            .click();
        harness.run();
        // Duplicate against sibling user preset disables Apply.
        harness.state_mut().ribbon_state.rename_buffer = "night shift".into();
        harness.run();
        assert!(
            harness.get_by_label("Apply").accesskit_node().is_disabled(),
            "Apply must be disabled when rename duplicates another preset"
        );
        // Escape cancels inline rename cleanly while keeping the popup open.
        harness.key_press(egui::Key::Escape);
        harness.step();
        harness.run();
        assert!(
            harness.state().ribbon_state.renaming_preset_id.is_none(),
            "Escape must cancel inline rename"
        );
        assert_eq!(
            harness.query_all_by_label("Rename").count(),
            2,
            "Escape during inline rename must keep Workspace Switcher popup open"
        );

        // Re-enter Rename and apply a valid unique name.
        harness
            .get_all_by_label("Rename")
            .next()
            .expect("Rename button for user preset")
            .click();
        harness.run();
        harness.state_mut().ribbon_state.rename_buffer = "Field Survey 2".into();
        harness.run();
        harness.get_by_label("Apply").click();
        harness.run();
        assert!(
            harness
                .state()
                .actions
                .contains(&RibbonAction::RenameUserPreset {
                    id: user_id.clone(),
                    new_name: "Field Survey 2".into(),
                })
        );

        // Workspace Switcher dropdown: Delete first user preset
        harness.get_by_label("Choose a Workspace").click();
        harness.run();
        harness
            .get_all_by_label("Delete")
            .next()
            .expect("Delete button for user preset")
            .click();
        harness.run();
        assert!(
            harness
                .state()
                .actions
                .contains(&RibbonAction::DeleteUserPreset(user_id))
        );
    }

    #[test]
    fn status_strip_renders_locked_unlocked_and_multi_spectrum_summary() {
        let mut harness = Harness::builder().with_context_setup(crate::app::install_craft_runtime)
            .with_size(egui::vec2(800.0, 200.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, info: &mut StatusStripInfo| {
                    egui::Panel::bottom("status_strip")
                        .exact_size(26.0)
                        .resizable(false)
                        .show(ui, |ui| {
                            render_status_strip(ui, info);
                        });
                    egui::CentralPanel::default().show(ui, |_| {});
                },
                StatusStripInfo {
                    spectrum_summary: "Cs137 (+2 more) · 12345 cts".into(),
                    calibration_status: "Calibrated".into(),
                    active_layout_name: "Analysis".into(),
                    locked: false,
                },
            );

        harness.run();
        assert!(
            harness
                .query_by_label("Cs137 (+2 more) · 12345 cts")
                .is_some()
        );
        assert!(harness.query_by_label("Calibrated").is_some());
        assert!(harness.query_by_label("Layout: Analysis").is_some());

        harness.state_mut().active_layout_name = "SI Mode".into();
        harness.state_mut().locked = true;
        harness.run();
        assert!(harness.query_by_label("Layout: SI Mode (Locked)").is_some());
    }

    #[test]
    fn ribbon_gps_pill_shows_live_coordinates_and_emits_click_action() {
        struct State {
            store: LayoutStore,
            ribbon_state: RibbonState,
            telemetry: RibbonTelemetry,
            actions: Vec<RibbonAction>,
        }

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(1280.0, 200.0))
            .build_ui_state(
                |ui, st: &mut State| {
                    let active_id = st.store.active_preset_id().to_owned();
                    let active_locked = st.store.active_preset().locked;
                    egui::Panel::top("options_bar")
                        .resizable(false)
                        .frame(egui::Frame::NONE)
                        .show(ui, |ui| {
                            st.actions.extend(render_options_bar(
                                ui,
                                st.store.presets(),
                                &active_id,
                                active_locked,
                                &st.telemetry,
                                &mut st.ribbon_state,
                            ));
                        });
                    egui::CentralPanel::default().show(ui, |_| {});
                },
                State {
                    store: LayoutStore::default(),
                    ribbon_state: RibbonState::default(),
                    telemetry: RibbonTelemetry {
                        gps_connected: true,
                        latest_gps: Some(luracs_clients::GpsData {
                            latitude: Some(59.3293),
                            longitude: Some(18.0686),
                            satellites: 9,
                            valid: true,
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                    actions: Vec::new(),
                },
            );

        harness.run();
        let pill = harness.get_by_label("GPS 59.3293, 18.0686 (9 sat)");
        pill.click();
        harness.run();
        assert!(
            harness
                .state()
                .actions
                .contains(&RibbonAction::GpsStatusClicked),
            "clicking live GPS pill must emit RibbonAction::GpsStatusClicked"
        );
    }

    #[test]
    fn ribbon_connection_lost_disables_start_hides_stale_rates_and_uses_bad_tone() {
        struct State {
            store: LayoutStore,
            ribbon_state: RibbonState,
            telemetry: RibbonTelemetry,
            actions: Vec<RibbonAction>,
        }

        let telemetry = RibbonTelemetry {
            connected_devices: vec!["RadiaCode Zero#RC-410-000400".into()],
            device_states: vec![(
                "RadiaCode Zero#RC-410-000400".into(),
                luracs_clients::DeviceState::ConnectionLost,
            )],
            cps: Some(1.0),
            dose_rate_usv_h: Some(0.0),
            gps_connected: false,
            latest_gps: None,
            acquiring: false,
        };
        assert_eq!(
            device_badge_tone(&telemetry),
            Some(Tone::Bad),
            "ConnectionLost detector must render Tone::Bad (red dot) instead of Tone::Good (green dot)"
        );

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(1280.0, 200.0))
            .build_ui_state(
                |ui, st: &mut State| {
                    let active_id = st.store.active_preset_id().to_owned();
                    let active_locked = st.store.active_preset().locked;
                    egui::Panel::top("options_bar")
                        .resizable(false)
                        .frame(egui::Frame::NONE)
                        .show(ui, |ui| {
                            st.actions.extend(render_options_bar(
                                ui,
                                st.store.presets(),
                                &active_id,
                                active_locked,
                                &st.telemetry,
                                &mut st.ribbon_state,
                            ));
                        });
                    egui::CentralPanel::default().show(ui, |_| {});
                },
                State {
                    store: LayoutStore::default(),
                    ribbon_state: RibbonState::default(),
                    telemetry,
                    actions: Vec::new(),
                },
            );

        harness.run();
        assert!(
            harness.get_by_label("Start").accesskit_node().is_disabled(),
            "Start button must be disabled when the only detector is ConnectionLost"
        );
        assert!(
            harness.query_by_label("1.0 CPS · 0.00 μSv/h").is_none(),
            "top ribbon must not display stale live rates when no detector is Connected"
        );
    }

    #[test]
    fn options_bar_stays_slim_inside_top_panel() {
        struct State {
            store: LayoutStore,
            ribbon_state: RibbonState,
            bar_height: f32,
        }

        let mut harness = Harness::builder()
            .with_context_setup(|ctx| {
                luracs_egui_kit::install_craft_runtime(ctx);
                crate::theme_egui::apply_appearance(
                    ctx,
                    &luracs_core::theme::catppuccin_mocha(),
                    crate::theme_egui::CraftAppearance::default(),
                    14.0,
                );
            })
            .with_size(egui::vec2(1280.0, 400.0))
            .build_ui_state(
                |ui, st: &mut State| {
                    let active_id = st.store.active_preset_id().to_owned();
                    let active_locked = st.store.active_preset().locked;
                    let resp = egui::Panel::top("options_bar")
                        .resizable(false)
                        .frame(egui::Frame::NONE)
                        .show(ui, |ui| {
                            drop(render_options_bar(
                                ui,
                                st.store.presets(),
                                &active_id,
                                active_locked,
                                &RibbonTelemetry::default(),
                                &mut st.ribbon_state,
                            ));
                        });
                    st.bar_height = resp.response.rect.height();
                    egui::CentralPanel::default().show(ui, |_| {});
                },
                State {
                    store: LayoutStore::default(),
                    ribbon_state: RibbonState::default(),
                    bar_height: 0.0,
                },
            );

        harness.run();
        let h = harness.state().bar_height;
        assert!(
            (28.0..=36.0).contains(&h),
            "options_bar inside Panel::top must stay slim (~32px), got {h:.1}px"
        );
    }
}
