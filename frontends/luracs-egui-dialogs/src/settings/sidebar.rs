//! Left navigation sidebar renderer for the two-pane Settings window.

use craft_ui_contract::contract::Show as _;
use eframe::egui;

use luracs_core::RunManager;

use super::{AppSettingsSection, SettingsNavSelection, f32_to_i8_clamped, f32_to_u8_clamped};

pub(super) fn render_sidebar_pane(
    ui: &mut egui::Ui,
    pane_rect: egui::Rect,
    tokens: &luracs_egui_kit::theme_egui::Tokens,
    active_nav: &SettingsNavSelection,
    connected: &[String],
    run_manager: &RunManager,
    next_nav: &mut Option<SettingsNavSelection>,
) {
    ui.painter().rect_filled(
        pane_rect,
        egui::CornerRadius::ZERO,
        tokens.colors.surface.chrome,
    );
    ui.painter().line_segment(
        [
            egui::pos2(pane_rect.right(), pane_rect.top()),
            egui::pos2(pane_rect.right(), pane_rect.bottom()),
        ],
        egui::Stroke::new(tokens.shape.stroke_width, tokens.colors.line.divider),
    );
    egui::Frame::NONE
        .inner_margin(egui::Margin::same(f32_to_i8_clamped(tokens.size.pad_sm)))
        .show(ui, |frame_ui| {
            frame_ui.label(
                egui::RichText::new("APPLICATION")
                    .size(tokens.typography.small.max(10.5_f32))
                    .strong()
                    .color(tokens.colors.text.muted),
            );
            frame_ui.add_space(4.0_f32);
            for sec in AppSettingsSection::ALL {
                let is_sel = *active_nav == SettingsNavSelection::App(sec);
                if settings_nav_item(frame_ui, is_sel, sec.label()).clicked() {
                    *next_nav = Some(SettingsNavSelection::App(sec));
                }
            }

            frame_ui.add_space(8.0_f32);
            craft_ui_widgets::display::Divider::horizontal().show(frame_ui);
            frame_ui.add_space(6.0_f32);
            frame_ui.label(
                egui::RichText::new("CONNECTED DETECTORS")
                    .size(tokens.typography.small.max(10.5_f32))
                    .strong()
                    .color(tokens.colors.text.muted),
            );
            frame_ui.add_space(4.0_f32);
            if connected.is_empty() {
                frame_ui
                    .label(egui::RichText::new("None connected").color(tokens.colors.text.muted));
            } else {
                for name in connected {
                    let is_sel = matches!(
                        active_nav,
                        SettingsNavSelection::Detector(sel) if sel == name
                    );
                    let model_suffix = run_manager
                        .get_device(name)
                        .map_or_else(String::new, |dev_info| format!(" ({})", dev_info.model));
                    let label = format!("{name}{model_suffix}");
                    if settings_nav_item(frame_ui, is_sel, &label).clicked() {
                        *next_nav = Some(SettingsNavSelection::Detector(name.clone()));
                    }
                }
            }
        });
}

/// Renders a full-width Craft sidebar navigation row with rounded hover/selection highlight,
/// a 2 px left accent indicator bar when active, focus ring, disabled visuals, and ellipsis
/// truncation with hover tooltip.
fn settings_nav_item(ui: &mut egui::Ui, selected: bool, label: &str) -> egui::Response {
    let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
    let enabled = ui.is_enabled();
    let height = ui
        .spacing()
        .interact_size
        .y
        .max(tokens.typography.body + 10.0_f32);
    let width = ui.available_width().max(1.0_f32);
    let (rect, mut response) =
        ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, selected, label));

    let mut elided = false;
    if ui.is_rect_visible(rect) {
        let cr = egui::CornerRadius::same(f32_to_u8_clamped(tokens.shape.control_radius));
        let bg = if selected {
            tokens.colors.accent.selected
        } else if enabled && response.is_pointer_button_down_on() {
            tokens.colors.state.pressed
        } else if enabled && response.hovered() {
            tokens.colors.state.hover
        } else {
            egui::Color32::TRANSPARENT
        };
        if bg != egui::Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, cr, bg);
        }
        if selected {
            let accent_bar = egui::Rect::from_min_max(
                egui::pos2(rect.left(), rect.top() + 3.0_f32),
                egui::pos2(rect.left() + 2.0_f32, rect.bottom() - 3.0_f32),
            );
            ui.painter().rect_filled(
                accent_bar,
                egui::CornerRadius::ZERO,
                tokens.colors.accent.accent,
            );
        }
        if enabled && response.has_focus() {
            ui.painter().rect_stroke(
                rect,
                cr,
                egui::Stroke::new(1.5_f32, tokens.colors.accent.accent),
                egui::StrokeKind::Inside,
            );
        }
        let fg = if !enabled {
            tokens.colors.text.disabled
        } else if selected || response.hovered() {
            tokens.colors.text.primary
        } else {
            tokens.colors.text.muted
        };
        let text_left = rect.left() + 10.0_f32;
        let avail_w = (rect.right() - 6.0_f32 - text_left).max(1.0_f32);
        let mut job = egui::text::LayoutJob::single_section(
            label.to_owned(),
            egui::TextFormat::simple(egui::FontId::proportional(tokens.typography.body), fg),
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width(avail_w);
        let galley = ui.painter().layout_job(job);
        elided = galley.elided;
        let text_pos = egui::pos2(
            text_left,
            galley.size().y.mul_add(-0.5_f32, rect.center().y),
        );
        ui.painter().galley(text_pos, galley, fg);
    }

    if elided {
        response = response.on_hover_text(label);
    }

    response
}
