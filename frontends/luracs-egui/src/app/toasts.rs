//! Semantic status toast notifications and tone inference.

use eframe::egui;
use luracs_ui_kit::{IconButton, IconId, paint_icon};
use luracs_ui_kit::theme::tokens_from_ctx;

use super::Gui;

/// Transient status notification displayed in the bottom-right toast stack.
#[derive(Debug, Clone)]
pub struct ToastMessage {
    /// Monotonically increasing identifier used as the per-toast `egui` widget ID.
    pub id: u64,
    /// Human-readable notification message.
    pub text: String,
    /// Semantic severity determining the accent stripe color and leading icon.
    pub tone: ToastTone,
    /// Wall-clock deadline after which the toast is automatically pruned.
    pub expires_at: std::time::Instant,
}

/// Semantic severity level for a [`ToastMessage`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToastTone {
    /// Neutral informational status (accent color).
    #[default]
    Info,
    /// Successful completion of an action (green).
    Success,
    /// Non-fatal caution or skipped operation (amber).
    Warning,
    /// Operation failure or invalid state (red).
    Error,
}

/// Infers a semantic [`ToastTone`] from keywords in a status message string.
#[must_use]
pub fn infer_status_toast_tone(msg: &str) -> ToastTone {
    let lower = msg.to_ascii_lowercase();
    if [
        "error", "failed", "fail", "invalid", "cannot", "unable", "corrupt",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
    {
        return ToastTone::Error;
    }
    if [
        "warning",
        "warn",
        "canceled",
        "cancelled",
        "locked",
        "skipped",
        "unavailable",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
    {
        return ToastTone::Warning;
    }
    if [
        "saved",
        "exported",
        "imported",
        "renamed",
        "reset",
        "connected",
        "loaded",
        "created",
        "applied",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
    {
        return ToastTone::Success;
    }
    ToastTone::Info
}

impl Gui {
    pub(super) fn render_toasts(&mut self, ui: &egui::Ui) {
        const MAX_CARD_WIDTH: f32 = 360.0;
        const ICON_SIZE: f32 = 14.0;
        const CLOSE_SIZE: f32 = 20.0;
        const GAP: f32 = 8.0;
        const MARGIN_LEFT: i8 = 11;
        const MARGIN_RIGHT: i8 = 8;
        const MAX_TEXT_WIDTH: f32 = MAX_CARD_WIDTH
            - (MARGIN_LEFT as f32 + MARGIN_RIGHT as f32)
            - ICON_SIZE
            - CLOSE_SIZE
            - GAP
            - GAP;

        let now = std::time::Instant::now();
        self.toasts.retain(|t| t.expires_at > now);
        if self.toasts.is_empty() {
            return;
        }
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));

        let tokens = tokens_from_ctx(ui.ctx());
        let cr =
            egui::CornerRadius::same(tokens.shape.floating_radius.round().clamp(0.0, 255.0) as u8);
        let mut dismissed_ids: Vec<u64> = Vec::new();

        egui::Area::new(ui.make_persistent_id("status_toasts"))
            .order(egui::Order::Tooltip)
            .interactable(true)
            .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-12.0, -34.0))
            .show(ui.ctx(), |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                    for toast in &self.toasts {
                        let (stripe_color, icon) = match toast.tone {
                            ToastTone::Info => (tokens.colors.accent.accent, IconId::Info),
                            ToastTone::Success => (tokens.colors.status.success, IconId::Check),
                            ToastTone::Warning => {
                                (tokens.colors.status.warning, IconId::AlertTriangle)
                            }
                            ToastTone::Error => (tokens.colors.status.error, IconId::XCircle),
                        };

                        let card = egui::Frame::NONE
                            .fill(tokens.colors.surface.panel)
                            .stroke(egui::Stroke::new(
                                tokens.shape.stroke_width,
                                tokens.colors.line.border,
                            ))
                            .corner_radius(cr)
                            .shadow(egui::epaint::Shadow::NONE)
                            .inner_margin(egui::Margin {
                                left: MARGIN_LEFT,
                                right: MARGIN_RIGHT,
                                top: 8,
                                bottom: 8,
                            })
                            .show(ui, |ui| {
                                ui.set_max_width(
                                    MAX_CARD_WIDTH - (MARGIN_LEFT + MARGIN_RIGHT) as f32,
                                );
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = GAP;

                                    ui.push_id(toast.id, |ui| {
                                        if IconButton::new(IconId::Close)
                                            .size(CLOSE_SIZE)
                                            .tooltip("Dismiss")
                                            .show(ui)
                                            .clicked()
                                        {
                                            dismissed_ids.push(toast.id);
                                        }
                                    });

                                    ui.scope(|ui| {
                                        ui.set_max_width(MAX_TEXT_WIDTH);
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(&toast.text)
                                                    .size(tokens.typography.body)
                                                    .color(tokens.colors.text.primary),
                                            )
                                            .wrap(),
                                        );
                                    });

                                    let (icon_rect, _) = ui.allocate_exact_size(
                                        egui::vec2(ICON_SIZE, ICON_SIZE),
                                        egui::Sense::hover(),
                                    );
                                    paint_icon(ui.painter(), icon_rect, icon, stripe_color);
                                });
                            });

                        // Paint left 3 px semantic accent stripe inset inside the card border.
                        let rect = card.response.rect;
                        let stripe_rect = egui::Rect::from_min_max(
                            egui::pos2(rect.left() + 1.0, rect.top() + 3.0),
                            egui::pos2(rect.left() + 4.0, rect.bottom() - 3.0),
                        );
                        ui.painter().rect_filled(stripe_rect, 1.5, stripe_color);
                    }
                });
            });

        if !dismissed_ids.is_empty() {
            self.toasts.retain(|t| !dismissed_ids.contains(&t.id));
        }
    }

    /// Pushes a transient informational status toast (auto-expires after 3.5 s).
    pub fn toast(&mut self, msg: impl Into<String>) {
        self.toast_with_tone(ToastTone::Info, msg);
    }

    /// Pushes a transient status toast with an explicit semantic [`ToastTone`] (auto-expires after 3.5 s).
    pub fn toast_with_tone(&mut self, tone: ToastTone, msg: impl Into<String>) {
        let id = self.next_toast_id;
        self.next_toast_id = self.next_toast_id.wrapping_add(1);
        self.toasts.push(ToastMessage {
            id,
            text: msg.into(),
            tone,
            expires_at: std::time::Instant::now() + std::time::Duration::from_millis(3500),
        });
        // INVARIANT: Cap the visible toast queue to 3 entries (FIFO eviction) so
        // bursts of status events never obscure the lower-right workbench area.
        if self.toasts.len() > 3 {
            let excess = self.toasts.len() - 3;
            self.toasts.drain(..excess);
        }
    }
}
