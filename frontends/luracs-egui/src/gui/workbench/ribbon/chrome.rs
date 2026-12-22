//! Shared chrome primitives and text/numeric helpers for the workbench ribbon and status strip.

use craft_theme::variant::Tone;
use craft_ui_contract::contract::Show as _;
use craft_ui_widgets::display::Divider;
use eframe::egui;

use crate::theme_egui::tokens_from_ctx;

pub(super) fn f32_to_i8_clamped(val: f32) -> i8 {
    if val.is_nan() {
        return 0_i8;
    }
    let clamped = val.round().clamp(-128.0_f32, 127.0_f32);
    if clamped <= -128.0_f32 {
        return i8::MIN;
    }
    let negative = clamped < 0.0_f32;
    let mag = clamped.abs();
    let mut out = 0_i8;
    for bit in (0_u8..7_u8).rev() {
        let candidate = out | (1_i8 << bit);
        if f32::from(candidate) <= mag {
            out = candidate;
        }
    }
    if negative { out.saturating_neg() } else { out }
}

pub(super) fn f32_to_u8_clamped(val: f32) -> u8 {
    let clamped = val.round().clamp(0.0_f32, 255.0_f32);
    let mut out = 0_u8;
    for bit in (0_u8..8_u8).rev() {
        let candidate = out | (1_u8 << bit);
        if f32::from(candidate) <= clamped {
            out = candidate;
        }
    }
    out
}

pub(super) fn layout_truncated_singleline(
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

pub(super) fn render_bar_strip(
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
        .inner_margin(egui::Margin::symmetric(
            f32_to_i8_clamped(tokens.size.pad_sm),
            2,
        ));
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

pub(super) fn render_status_pill(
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
    let size = egui::vec2(2.0_f32.mul_add(pad_x, dot_w + galley.size().x), height);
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
        let cr = egui::CornerRadius::same(f32_to_u8_clamped(height * 0.5));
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

pub(super) fn render_status_readout(ui: &mut egui::Ui, label: &str, value: &str) -> egui::Response {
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

pub(super) fn vertical_divider(ui: &mut egui::Ui, len: f32) {
    let avail = ui.available_rect_before_wrap();
    let clamped = len.max(1.0).min(avail.height().max(1.0));
    let cy = avail.center().y;
    let mut child_rect = avail;
    child_rect.min.y = 0.5_f32.mul_add(-clamped, cy);
    child_rect.max.y = 0.5_f32.mul_add(clamped, cy);
    ui.scope_builder(egui::UiBuilder::new().max_rect(child_rect), |ui| {
        Divider::vertical().show(ui);
    });
}
