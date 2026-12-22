//! Semantic status toast notifications and tone inference, rendered via
//! [`craft_ui_widgets::notices::Notice`].

use craft_theme::variant::Tone;
use craft_ui_widgets::contract::{Props as _, Show as _};
use craft_ui_widgets::notices::{Notice, NoticeLayout};
use eframe::egui;

use super::Gui;

/// Transient status notification displayed in the bottom-right toast stack.
#[derive(Debug, Clone)]
pub struct ToastMessage {
    /// Wall-clock deadline after which the toast is automatically pruned.
    pub expires_at: std::time::Instant,
    /// Monotonically increasing identifier used as the per-toast `egui` widget ID.
    pub id: u64,
    /// Human-readable notification message.
    pub text: String,
    /// Semantic severity determining the accent stripe color and leading icon.
    pub tone: ToastTone,
}

/// Semantic severity level for a [`ToastMessage`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToastTone {
    /// Operation failure or invalid state (red).
    Error,
    /// Neutral informational status (accent color).
    #[default]
    Info,
    /// Successful completion of an action (green).
    Success,
    /// Non-fatal caution or skipped operation (amber).
    Warning,
}

impl ToastTone {
    /// Converts this semantic severity level into a [`craft_theme::variant::Tone`].
    #[must_use]
    pub const fn to_craft_tone(self) -> Tone {
        match self {
            Self::Info => Tone::Info,
            Self::Success => Tone::Good,
            Self::Warning => Tone::Warn,
            Self::Error => Tone::Bad,
        }
    }
}

impl Gui {
    pub(super) fn render_toasts(&mut self, ui: &egui::Ui) {
        const MAX_CARD_WIDTH: f32 = 360.0;

        let now = std::time::Instant::now();
        self.toasts.retain(|toast| toast.expires_at > now);
        if self.toasts.is_empty() {
            return;
        }
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));

        let mut dismissed_ids: Vec<u64> = Vec::new();

        egui::Area::new(ui.make_persistent_id("status_toasts"))
            .order(egui::Order::Tooltip)
            .interactable(true)
            .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-12.0, -34.0))
            .show(ui.ctx(), |ui| {
                ui.set_max_width(MAX_CARD_WIDTH);
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                    for toast in &self.toasts {
                        let out = Notice::new(toast.tone.to_craft_tone(), toast.text.clone())
                            .layout(NoticeLayout::Toast)
                            .dismiss()
                            .id_salt(toast.id)
                            .show(ui);
                        if out.dismissed {
                            dismissed_ids.push(toast.id);
                        }
                    }
                });
            });

        if !dismissed_ids.is_empty() {
            self.toasts
                .retain(|toast| !dismissed_ids.contains(&toast.id));
        }
    }

    /// Pushes a transient informational status toast (auto-expires after 3.5 s).
    pub fn toast<M: Into<String>>(&mut self, msg: M) {
        self.toast_with_tone(ToastTone::Info, msg);
    }

    /// Pushes a transient status toast with an explicit semantic [`ToastTone`] (auto-expires after 3.5 s).
    pub fn toast_with_tone<M: Into<String>>(&mut self, tone: ToastTone, msg: M) {
        let id = self.next_toast_id;
        self.next_toast_id = self.next_toast_id.wrapping_add(1);
        let expires_at = std::time::Instant::now()
            .checked_add(std::time::Duration::from_millis(3500))
            .unwrap_or_else(std::time::Instant::now);
        self.toasts.push(ToastMessage {
            expires_at,
            id,
            text: msg.into(),
            tone,
        });
        // INVARIANT: Cap the visible toast queue to 3 entries (FIFO eviction) so
        // bursts of status events never obscure the lower-right workbench area.
        if self.toasts.len() > 3 {
            let excess = self.toasts.len().saturating_sub(3);
            self.toasts.drain(..excess);
        }
    }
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
