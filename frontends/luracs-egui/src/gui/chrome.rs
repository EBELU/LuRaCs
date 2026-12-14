//! Single gateway for secondary viewports, in-viewport modals, footers, and status strips.
//!
//! Every secondary OS window and every in-viewport modal in `luracs-egui` renders
//! through [`ViewportShell`] and [`ModalShell`] so keyboard dismissal, non-movable
//! geometry, font-scaled sizing, status strips, and wrapping footers stay uniform.

use std::fmt;

use eframe::egui;

use crate::gui::layout::UiMetrics;

/// Baseline body font size (in logical points) at which fixed dialogs are authored.
pub const BASE_FONT_SIZE: f32 = 14.0;

const MAX_FIXED_WIDTH: f32 = 1600.0;
const MAX_FIXED_HEIGHT: f32 = 1000.0;
const MODAL_VIEWPORT_MARGIN: f32 = 48.0;
const MIN_MODAL_WIDTH: f32 = 160.0;
const MIN_MODAL_HEIGHT: f32 = 120.0;
const DEFAULT_MODAL_MAX_WIDTH: f32 = 460.0;
const BACKDROP_ALPHA: u8 = 120;

const fn sanitize_dim(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

fn body_font_size(ui: &egui::Ui) -> f32 {
    ui.style()
        .text_styles
        .get(&egui::TextStyle::Body)
        .map_or(BASE_FONT_SIZE, |font| font.size)
}

/// Sizing and resizability policy for a secondary OS viewport.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WindowPolicy {
    /// Analytical and library viewports that can be resized by the user.
    Resizable { default: [f32; 2], min: [f32; 2] },
    /// Compact utility dialogs with font-scaled fixed inner size.
    Fixed { base_size: [f32; 2] },
}

impl WindowPolicy {
    /// Returns the effective inner size for `font_size` (in logical points).
    ///
    /// For [`Self::Fixed`], scales proportionally above [`BASE_FONT_SIZE`]
    /// (`14.0`) and clamps to `[1.0, 1600.0]` x `[1.0, 1000.0]`.
    /// For [`Self::Resizable`], returns `default` floored by `min`.
    #[must_use]
    pub fn scaled_size(self, font_size: f32) -> [f32; 2] {
        match self {
            Self::Resizable { default, min } => [
                sanitize_dim(default[0]).max(sanitize_dim(min[0])),
                sanitize_dim(default[1]).max(sanitize_dim(min[1])),
            ],
            Self::Fixed { base_size } => {
                let scale = if font_size.is_finite() && font_size > BASE_FONT_SIZE {
                    font_size / BASE_FONT_SIZE
                } else {
                    1.0
                };
                [
                    (sanitize_dim(base_size[0]) * scale).clamp(1.0, MAX_FIXED_WIDTH),
                    (sanitize_dim(base_size[1]) * scale).clamp(1.0, MAX_FIXED_HEIGHT),
                ]
            }
        }
    }
}

/// Severity level for a viewport [`StatusMessage`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusLevel {
    Info,
    Warning,
    Error,
}

/// Optional status message rendered in a viewport's bottom status strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusMessage<'a> {
    pub level: StatusLevel,
    pub text: &'a str,
}

impl<'a> StatusMessage<'a> {
    /// Creates an informational status message.
    #[must_use]
    pub const fn info(text: &'a str) -> Self {
        Self {
            level: StatusLevel::Info,
            text,
        }
    }

    /// Creates a warning status message.
    #[must_use]
    pub const fn warning(text: &'a str) -> Self {
        Self {
            level: StatusLevel::Warning,
            text,
        }
    }

    /// Creates an error status message.
    #[must_use]
    pub const fn error(text: &'a str) -> Self {
        Self {
            level: StatusLevel::Error,
            text,
        }
    }
}

/// Renders a theme-aware, truncating status strip with a full-text hover tooltip.
pub fn render_status_strip(ui: &mut egui::Ui, status: StatusMessage<'_>) {
    if status.text.is_empty() {
        return;
    }
    let tokens = luracs_ui_theme::tokens_from_ctx(ui.ctx());
    let color = match status.level {
        StatusLevel::Info => tokens.colors.status.info,
        StatusLevel::Warning => tokens.colors.status.warning,
        StatusLevel::Error => tokens.colors.status.error,
    };
    let response = ui.add(
        egui::Label::new(egui::RichText::new(status.text).color(color))
            .truncate()
            .sense(egui::Sense::hover()),
    );
    response.on_hover_text(status.text);
}

/// Descriptor for a button rendered in a footer bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FooterButton<'a> {
    pub label: &'a str,
    pub enabled: bool,
    pub id: &'a str,
}

/// Action returned by declarative footer helpers.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FooterAction {
    pub clicked_id: Option<String>,
}

/// Renders declarative left/right [`FooterButton`] slices through [`render_footer_bar`].
#[must_use]
pub fn render_footer_buttons(
    ui: &mut egui::Ui,
    left: &[FooterButton<'_>],
    right: &[FooterButton<'_>],
) -> FooterAction {
    let mut left_clicked = None;
    let mut right_clicked = None;
    render_footer_bar(
        ui,
        |ui| {
            for btn in left {
                if ui
                    .add_enabled(btn.enabled, egui::Button::new(btn.label))
                    .clicked()
                {
                    left_clicked = Some(btn.id.to_owned());
                }
            }
        },
        |ui| {
            for btn in right {
                if ui
                    .add_enabled(btn.enabled, egui::Button::new(btn.label))
                    .clicked()
                {
                    right_clicked = Some(btn.id.to_owned());
                }
            }
        },
    );
    FooterAction {
        clicked_id: left_clicked.or(right_clicked),
    }
}

/// Renders a two-sided footer bar (secondary actions left, `[Cancel/Close | Primary]` right)
/// that wraps onto two rows when `ui.available_width()` is insufficient.
pub fn render_footer_bar(
    ui: &mut egui::Ui,
    left: impl FnOnce(&mut egui::Ui),
    right: impl FnOnce(&mut egui::Ui),
) {
    let metrics = UiMetrics::from_ui(ui);
    let avail_rect = ui.available_rect_before_wrap();
    let avail_w = avail_rect.width().max(0.0);
    let gap_x = metrics.gap.x;
    let gap_y = metrics.gap.y;

    let right_w_id = ui.scope_id().with("luracs_chrome_footer_right_w");
    let cached_right_w: Option<f32> = ui.data(|d| d.get_temp(right_w_id));

    let left_resp = ui.scope_builder(
        egui::UiBuilder::new()
            .id_salt("footer_left")
            .max_rect(avail_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true)),
        left,
    );
    let left_rect = left_resp.response.rect;
    let has_left = left_rect.width() > 0.5 && left_rect.height() > 0.5;
    let left_wrapped = has_left && left_rect.height() > metrics.row_h * 1.6;

    let remaining_w = if has_left {
        (avail_w - left_rect.width() - gap_x).max(0.0)
    } else {
        avail_w
    };

    let same_row = if !has_left {
        true
    } else if left_wrapped {
        false
    } else {
        cached_right_w.map_or(remaining_w >= avail_w * 0.45, |rw| rw <= remaining_w + 0.5)
    };

    let (right_min_x, right_min_y, right_avail_w) = if same_row {
        let min_x = if has_left {
            (left_rect.max.x + gap_x).min(avail_rect.max.x)
        } else {
            avail_rect.min.x
        };
        (min_x, avail_rect.min.y, (avail_rect.max.x - min_x).max(0.0))
    } else {
        (avail_rect.min.x, left_rect.max.y + gap_y, avail_w)
    };

    let aligned_min_x = cached_right_w.map_or(right_min_x, |rw| {
        if rw + 1.0 < right_avail_w {
            (avail_rect.max.x - rw - 1.0).max(right_min_x)
        } else {
            right_min_x
        }
    });

    let right_max_rect = egui::Rect::from_min_max(
        egui::pos2(aligned_min_x, right_min_y),
        egui::pos2(
            avail_rect.max.x,
            avail_rect.max.y.max(right_min_y + metrics.row_h),
        ),
    );

    let right_resp = ui.scope_builder(
        egui::UiBuilder::new()
            .id_salt("footer_right")
            .max_rect(right_max_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true)),
        right,
    );
    let right_rect = right_resp.response.rect;
    let has_right = right_rect.width() > 0.5 && right_rect.height() > 0.5;
    let right_wrapped = has_right && right_rect.height() > metrics.row_h * 1.6;

    if has_right && !ui.is_sizing_pass() {
        if right_wrapped && aligned_min_x > right_min_x {
            // Right wrapped inside a narrowed rect based on a stale cached width;
            // clear the cache so the next frame measures its unwrapped width across
            // the full `right_avail_w`.
            ui.data_mut(|d| d.remove_temp::<f32>(right_w_id));
            ui.ctx().request_repaint();
        } else {
            let measured_w = if right_wrapped && same_row && has_left {
                // Right wrapped inside the cramped remaining width: mark it wider than
                // `remaining_w` so the next frame promotes it to its own row.
                remaining_w + metrics.em(4.0)
            } else if right_wrapped {
                // Right still wrapped across the full available width; cache `right_avail_w`
                // so it stays left-aligned instead of oscillating between narrowed and full widths.
                right_avail_w
            } else {
                right_rect.width()
            };
            let changed = cached_right_w.is_none_or(|prev| (prev - measured_w).abs() > 0.5);
            ui.data_mut(|d| d.insert_temp(right_w_id, measured_w));
            if changed {
                ui.ctx().request_repaint();
            }
        }
    }

    let used_rect = match (has_left, has_right) {
        (true, true) => left_rect.union(right_rect),
        (true, false) => left_rect,
        (false, true) => right_rect,
        (false, false) => egui::Rect::from_min_size(avail_rect.min, egui::Vec2::ZERO),
    };
    ui.advance_cursor_after_rect(used_rect);
}

/// Result returned by [`ViewportShell::show`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ViewportOutcome {
    pub close_requested: bool,
}

/// Single gateway for rendering secondary OS viewports in `luracs-egui`.
pub struct ViewportShell<'a> {
    id: &'a str,
    title: &'a str,
    policy: WindowPolicy,
    status: Option<StatusMessage<'a>>,
    dirty: bool,
    modal_open: bool,
}

impl fmt::Debug for ViewportShell<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ViewportShell")
            .field("id", &self.id)
            .field("title", &self.title)
            .field("policy", &self.policy)
            .field("status", &self.status)
            .field("dirty", &self.dirty)
            .field("modal_open", &self.modal_open)
            .finish()
    }
}

impl<'a> ViewportShell<'a> {
    /// Creates a new secondary viewport shell.
    #[must_use]
    pub const fn new(id: &'a str, title: &'a str, policy: WindowPolicy) -> Self {
        Self {
            id,
            title,
            policy,
            status: None,
            dirty: false,
            modal_open: false,
        }
    }

    /// Sets an optional status message shown above the footer bar.
    #[must_use]
    pub const fn status(mut self, status: Option<StatusMessage<'a>>) -> Self {
        self.status = status;
        self
    }

    /// Marks whether the viewport has unsaved changes that guard `Escape` dismissal.
    #[must_use]
    pub const fn dirty(mut self, dirty: bool) -> Self {
        self.dirty = dirty;
        self
    }

    /// Marks whether an in-viewport modal is currently open (suppressing viewport `Escape`).
    #[must_use]
    pub const fn modal_open(mut self, modal_open: bool) -> Self {
        self.modal_open = modal_open;
        self
    }

    /// Renders the secondary viewport and returns its [`ViewportOutcome`].
    pub fn show(
        self,
        ui: &egui::Ui,
        mut body: impl FnMut(&mut egui::Ui),
        mut footer_left: impl FnMut(&mut egui::Ui),
        mut footer_right: impl FnMut(&mut egui::Ui),
    ) -> ViewportOutcome {
        let viewport_id = egui::ViewportId::from_hash_of(self.id);
        let font_size = body_font_size(ui);
        let scaled = self.policy.scaled_size(font_size);

        let builder = match self.policy {
            WindowPolicy::Resizable { min, .. } => egui::ViewportBuilder::default()
                .with_title(self.title)
                .with_inner_size(scaled)
                .with_min_inner_size(min)
                .with_resizable(true),
            WindowPolicy::Fixed { .. } => egui::ViewportBuilder::default()
                .with_title(self.title)
                .with_inner_size(scaled)
                .with_resizable(false),
        };

        let mut outcome = ViewportOutcome::default();
        let is_fixed = matches!(self.policy, WindowPolicy::Fixed { .. });

        ui.ctx()
            .show_viewport_immediate(viewport_id, builder, |ui, _class| {
                if is_fixed {
                    let size_key = egui::Id::unique(("luracs_chrome_fixed_size", viewport_id));
                    let prev: Option<[f32; 2]> = ui.data(|d| d.get_temp(size_key));
                    if prev.is_some_and(|p| {
                        (p[0] - scaled[0]).abs() > 0.5 || (p[1] - scaled[1]).abs() > 0.5
                    }) {
                        ui.ctx()
                            .send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
                                scaled[0], scaled[1],
                            )));
                    }
                    ui.data_mut(|d| d.insert_temp(size_key, scaled));
                }

                if ui.input(|i| i.viewport().close_requested()) {
                    outcome.close_requested = true;
                }

                egui::Panel::bottom((self.id, "footer_panel"))
                    .resizable(false)
                    .show(ui, |ui| {
                        let metrics = UiMetrics::from_ui(ui);
                        if let Some(status) = self.status {
                            render_status_strip(ui, status);
                            if !status.text.is_empty() {
                                ui.add_space(metrics.gap.y * 0.5);
                            }
                        }
                        render_footer_bar(ui, &mut footer_left, &mut footer_right);
                    });

                egui::CentralPanel::default().show(ui, |ui| {
                    if is_fixed {
                        egui::ScrollArea::both()
                            .id_salt((self.id, "fixed_body_scroll"))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                body(ui);
                            });
                    } else {
                        body(ui);
                    }
                });

                if !self.modal_open
                    && !self.dirty
                    && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
                {
                    outcome.close_requested = true;
                }
            });

        outcome
    }
}

/// Result returned by [`ModalShell::show`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ModalOutcome {
    #[default]
    None,
    Confirmed,
    Cancelled,
}

/// Single gateway for rendering centered, non-movable in-viewport modals.
pub struct ModalShell<'a> {
    id: &'a str,
    title: &'a str,
    max_width: f32,
    destructive: bool,
    primary_label: &'a str,
    cancel_label: Option<&'a str>,
}

impl fmt::Debug for ModalShell<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModalShell")
            .field("id", &self.id)
            .field("title", &self.title)
            .field("max_width", &self.max_width)
            .field("destructive", &self.destructive)
            .field("primary_label", &self.primary_label)
            .field("cancel_label", &self.cancel_label)
            .finish()
    }
}

impl<'a> ModalShell<'a> {
    /// Creates a new modal shell with default `"OK"` / `"Cancel"` buttons.
    #[must_use]
    pub const fn new(id: &'a str, title: &'a str) -> Self {
        Self {
            id,
            title,
            max_width: DEFAULT_MODAL_MAX_WIDTH,
            destructive: false,
            primary_label: "OK",
            cancel_label: Some("Cancel"),
        }
    }

    /// Sets the requested maximum modal width (always clamped to viewport bounds).
    #[must_use]
    pub const fn max_width(mut self, max_width: f32) -> Self {
        self.max_width = max_width;
        self
    }

    /// Marks the modal as destructive, disabling `Enter` confirmation.
    #[must_use]
    pub const fn destructive(mut self, destructive: bool) -> Self {
        self.destructive = destructive;
        self
    }

    /// Sets the primary action button label.
    #[must_use]
    pub const fn primary_label(mut self, label: &'a str) -> Self {
        self.primary_label = label;
        self
    }

    /// Sets the optional cancel button label (`None` hides the cancel button).
    #[must_use]
    pub const fn cancel_label(mut self, label: Option<&'a str>) -> Self {
        self.cancel_label = label;
        self
    }

    /// Renders the modal over a dimmed click-blocking backdrop.
    pub fn show(self, ui: &egui::Ui, body: impl FnOnce(&mut egui::Ui)) -> ModalOutcome {
        self.show_with_footer_left(ui, body, |_| {})
    }

    /// Renders the modal over a dimmed click-blocking backdrop with additional
    /// left-aligned controls in the standardized footer bar.
    pub fn show_with_footer_left(
        self,
        ui: &egui::Ui,
        body: impl FnOnce(&mut egui::Ui),
        footer_left: impl FnOnce(&mut egui::Ui),
    ) -> ModalOutcome {
        let ctx = ui.ctx();
        let viewport_rect = ctx.input(egui::InputState::viewport_rect);
        let metrics = UiMetrics::from_ui(ui);

        // 1. Dimmed click-blocking backdrop covering the entire viewport.
        let mut backdrop_interacted = false;
        let backdrop_resp = egui::Area::new(egui::Id::unique((self.id, "modal_backdrop")))
            .order(egui::Order::Foreground)
            .fixed_pos(viewport_rect.min)
            .interactable(true)
            .show(ctx, |ui| {
                let (rect, response) =
                    ui.allocate_exact_size(viewport_rect.size(), egui::Sense::click_and_drag());
                backdrop_interacted = response.clicked()
                    || response.drag_started()
                    || response.is_pointer_button_down_on();
                ui.painter().rect_filled(
                    rect,
                    0.0,
                    egui::Color32::from_black_alpha(BACKDROP_ALPHA),
                );
            });
        backdrop_interacted |= backdrop_resp.response.clicked()
            || backdrop_resp.response.drag_started()
            || backdrop_resp.response.is_pointer_button_down_on();

        // 2. Centered, non-movable, non-resizable modal window clamped to viewport bounds.
        let max_w = (viewport_rect.width() - MODAL_VIEWPORT_MARGIN)
            .max(MIN_MODAL_WIDTH)
            .min(sanitize_dim(self.max_width).max(MIN_MODAL_WIDTH));
        let max_h = (viewport_rect.height() - MODAL_VIEWPORT_MARGIN).max(MIN_MODAL_HEIGHT);
        let chrome_reserve = metrics.row_h.mul_add(4.0, metrics.gap.y * 3.0);
        let body_max_h = (max_h - chrome_reserve).max(60.0);

        let mut outcome = ModalOutcome::None;
        let tokens = luracs_ui_theme::tokens_from_ctx(ctx);
        let floating_cr = egui::CornerRadius::same(
            tokens.shape.floating_radius.round().clamp(0.0, 255.0) as u8,
        );
        let modal_frame = egui::Frame::NONE
            .fill(tokens.colors.surface.panel)
            .corner_radius(floating_cr)
            .stroke(egui::Stroke::new(
                tokens.shape.stroke_width,
                tokens.colors.line.border,
            ))
            .shadow(egui::epaint::Shadow::NONE)
            .inner_margin(egui::Margin::same(14));

        let window_resp = egui::Window::new(self.title)
            .id(egui::Id::unique((self.id, "modal_window")))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .frame(modal_frame)
            .movable(false)
            .resizable(false)
            .collapsible(false)
            .max_width(max_w)
            .max_height(max_h)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt((self.id, "modal_body_scroll"))
                    .max_height(body_max_h)
                    .show(ui, body);

                ui.add_space(metrics.gap.y);
                luracs_ui_kit::Divider::horizontal().show(ui);
                ui.add_space(metrics.gap.y * 0.5);

                render_footer_bar(ui, footer_left, |ui| {
                    if let Some(cancel) = self.cancel_label {
                        let cancel_button = egui::Button::new(
                            egui::RichText::new(cancel).color(tokens.colors.text.primary),
                        )
                        .fill(tokens.colors.surface.button);
                        if ui.add(cancel_button).clicked() {
                            outcome = ModalOutcome::Cancelled;
                        }
                    }

                    let primary_button = if self.destructive {
                        egui::Button::new(
                            egui::RichText::new(self.primary_label)
                                .color(tokens.colors.text.on_accent),
                        )
                        .fill(tokens.colors.status.error)
                    } else {
                        egui::Button::new(
                            egui::RichText::new(self.primary_label)
                                .color(tokens.colors.text.on_accent),
                        )
                        .fill(tokens.colors.accent.accent)
                    };
                    if ui.add(primary_button).clicked() {
                        outcome = ModalOutcome::Confirmed;
                    }
                });
            });

        // Clicking an interactable Area in the same Order promotes it above the Window;
        // keep the modal window above the backdrop whenever the backdrop is interacted with
        // or currently sits on top.
        if let Some(resp) = window_resp
            && (backdrop_interacted || ctx.top_layer_id() == Some(backdrop_resp.response.layer_id))
        {
            ctx.move_to_top(resp.response.layer_id);
        }

        // 3. Keyboard shortcuts: Escape always cancels; Enter confirms only non-destructive modals.
        if outcome == ModalOutcome::None
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            outcome = ModalOutcome::Cancelled;
        }

        if outcome == ModalOutcome::None
            && !self.destructive
            && !ctx.egui_wants_keyboard_input()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
        {
            outcome = ModalOutcome::Confirmed;
        }

        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    #[test]
    fn modal_shell_escape_cancels_and_enter_confirms_non_destructive() {
        let mut harness = Harness::builder()
            .with_size(egui::vec2(640.0, 480.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, outcome: &mut ModalOutcome| {
                    let res = ModalShell::new("test_modal", "Confirm Action")
                        .primary_label("Apply")
                        .cancel_label(Some("Cancel"))
                        .show(ui, |ui| {
                            ui.label("Proceed with action?");
                        });
                    if res != ModalOutcome::None {
                        *outcome = res;
                    }
                },
                ModalOutcome::None,
            );

        harness.run();
        assert_eq!(*harness.state(), ModalOutcome::None);

        harness.key_press(egui::Key::Escape);
        harness.step();
        assert_eq!(*harness.state(), ModalOutcome::Cancelled);

        *harness.state_mut() = ModalOutcome::None;
        harness.key_press(egui::Key::Enter);
        harness.step();
        assert_eq!(*harness.state(), ModalOutcome::Confirmed);
    }

    #[test]
    fn modal_shell_destructive_ignores_enter() {
        let mut harness = Harness::builder()
            .with_size(egui::vec2(640.0, 480.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, outcome: &mut ModalOutcome| {
                    let res = ModalShell::new("test_destructive_modal", "Delete Item")
                        .destructive(true)
                        .primary_label("Delete")
                        .cancel_label(Some("Cancel"))
                        .show(ui, |ui| {
                            ui.label("This cannot be undone.");
                        });
                    if res != ModalOutcome::None {
                        *outcome = res;
                    }
                },
                ModalOutcome::None,
            );

        harness.run();
        assert_eq!(*harness.state(), ModalOutcome::None);

        harness.key_press(egui::Key::Enter);
        harness.step();
        assert_eq!(
            *harness.state(),
            ModalOutcome::None,
            "destructive modal must ignore Enter"
        );

        harness.get_by_label("Delete").click();
        harness.step();
        assert_eq!(
            *harness.state(),
            ModalOutcome::Confirmed,
            "explicit Delete click must still confirm"
        );
    }

    #[test]
    fn viewport_shell_escape_respects_modal_open_and_dirty() {
        struct State {
            modal_open: bool,
            dirty: bool,
            outcome: ViewportOutcome,
        }

        let mut harness = Harness::builder()
            .with_size(egui::vec2(640.0, 480.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, state: &mut State| {
                    let res = ViewportShell::new(
                        "test_viewport",
                        "Test Viewport",
                        WindowPolicy::Fixed {
                            base_size: [400.0, 260.0],
                        },
                    )
                    .modal_open(state.modal_open)
                    .dirty(state.dirty)
                    .show(
                        ui,
                        |ui| {
                            ui.label("Body");
                        },
                        |_| {},
                        |ui| {
                            drop(ui.button("Close"));
                        },
                    );
                    if res.close_requested {
                        state.outcome.close_requested = true;
                    }
                },
                State {
                    modal_open: true,
                    dirty: false,
                    outcome: ViewportOutcome::default(),
                },
            );

        harness.run();
        harness.key_press(egui::Key::Escape);
        harness.step();
        assert!(
            !harness.state().outcome.close_requested,
            "Escape must not close viewport while modal_open is true"
        );

        harness.state_mut().modal_open = false;
        harness.state_mut().dirty = true;
        harness.key_press(egui::Key::Escape);
        harness.step();
        assert!(
            !harness.state().outcome.close_requested,
            "Escape must not close viewport while dirty is true"
        );

        harness.state_mut().dirty = false;
        harness.key_press(egui::Key::Escape);
        harness.step();
        assert!(
            harness.state().outcome.close_requested,
            "Escape must close viewport when modal_open is false and dirty is false"
        );
    }

    #[test]
    fn fixed_policy_scales_with_font_size() {
        let policy = WindowPolicy::Fixed {
            base_size: [400.0, 200.0],
        };

        let at_base = policy.scaled_size(14.0);
        assert!((at_base[0] - 400.0).abs() < 1e-3, "got {at_base:?}");
        assert!((at_base[1] - 200.0).abs() < 1e-3, "got {at_base:?}");

        let at_24 = policy.scaled_size(24.0);
        let expected_w = 400.0 * (24.0 / 14.0);
        let expected_h = 200.0 * (24.0 / 14.0);
        assert!(
            (at_24[0] - expected_w).abs() < 1e-3,
            "expected {expected_w}, got {at_24:?}"
        );
        assert!(
            (at_24[1] - expected_h).abs() < 1e-3,
            "expected {expected_h}, got {at_24:?}"
        );

        let at_huge = policy.scaled_size(200.0);
        assert!(
            at_huge[0] <= 1600.0 && at_huge[1] <= 1000.0,
            "got {at_huge:?}"
        );
    }

    #[test]
    fn footer_bar_wraps_without_clipping_on_narrow_width() {
        struct Bounds {
            container: egui::Rect,
            left_btn: egui::Rect,
            cancel_btn: egui::Rect,
            apply_btn: egui::Rect,
        }

        let mut harness = Harness::builder()
            .with_size(egui::vec2(220.0, 140.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, bounds: &mut Bounds| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        bounds.container = ui.available_rect_before_wrap();
                        render_footer_bar(
                            ui,
                            |ui| {
                                bounds.left_btn = ui.button("Reset Defaults").rect;
                            },
                            |ui| {
                                bounds.cancel_btn = ui.button("Cancel").rect;
                                bounds.apply_btn = ui.button("Apply").rect;
                            },
                        );
                    });
                },
                Bounds {
                    container: egui::Rect::NOTHING,
                    left_btn: egui::Rect::NOTHING,
                    cancel_btn: egui::Rect::NOTHING,
                    apply_btn: egui::Rect::NOTHING,
                },
            );

        harness.run();
        let b = harness.state();
        for (name, rect) in [
            ("left", b.left_btn),
            ("cancel", b.cancel_btn),
            ("apply", b.apply_btn),
        ] {
            assert!(
                rect.width() > 0.0 && rect.height() > 0.0,
                "{name} button has empty rect: {rect:?}"
            );
            assert!(
                rect.min.x >= b.container.min.x - 1.0 && rect.max.x <= b.container.max.x + 1.0,
                "{name} button {rect:?} overflowed container horizontal bounds {:?}",
                b.container
            );
        }
        assert!(
            !b.left_btn.intersects(b.cancel_btn),
            "left button {:?} must not intersect cancel button {:?}",
            b.left_btn,
            b.cancel_btn
        );
        assert!(
            !b.left_btn.intersects(b.apply_btn),
            "left button {:?} must not intersect apply button {:?}",
            b.left_btn,
            b.apply_btn
        );
    }

    #[test]
    fn modal_shell_backdrop_click_keeps_modal_buttons_clickable() {
        let mut harness = Harness::builder()
            .with_size(egui::vec2(640.0, 480.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, outcome: &mut ModalOutcome| {
                    let res = ModalShell::new("test_backdrop_modal", "Backdrop Guard")
                        .primary_label("Confirm")
                        .cancel_label(Some("Cancel"))
                        .show(ui, |ui| {
                            ui.label("Click outside then confirm.");
                        });
                    if res != ModalOutcome::None {
                        *outcome = res;
                    }
                },
                ModalOutcome::None,
            );

        harness.run();
        assert_eq!(*harness.state(), ModalOutcome::None);

        // Click on the dimmed backdrop corner outside the centered modal.
        let corner = egui::pos2(10.0, 10.0);
        harness.event(egui::Event::PointerMoved(corner));
        harness.event(egui::Event::PointerButton {
            pos: corner,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        harness.event(egui::Event::PointerButton {
            pos: corner,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        harness.run();
        assert_eq!(*harness.state(), ModalOutcome::None);

        // Modal button must remain on top of the backdrop and clickable.
        harness.get_by_label("Confirm").click();
        harness.step();
        assert_eq!(
            *harness.state(),
            ModalOutcome::Confirmed,
            "modal button must remain clickable after clicking the backdrop"
        );
    }

    #[test]
    fn viewport_shell_escape_yields_to_inner_body_consumer() {
        struct State {
            popup_open: bool,
            close_requested: bool,
        }

        let mut harness = Harness::builder()
            .with_size(egui::vec2(640.0, 480.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, state: &mut State| {
                    let res = ViewportShell::new(
                        "test_escape_order",
                        "Escape Order",
                        WindowPolicy::Resizable {
                            default: [600.0, 400.0],
                            min: [400.0, 300.0],
                        },
                    )
                    .show(
                        ui,
                        |ui| {
                            ui.label("Body");
                            if state.popup_open
                                && ui.input_mut(|i| {
                                    i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                                })
                            {
                                state.popup_open = false;
                            }
                        },
                        |_| {},
                        |ui| {
                            drop(ui.button("Close"));
                        },
                    );
                    if res.close_requested {
                        state.close_requested = true;
                    }
                },
                State {
                    popup_open: true,
                    close_requested: false,
                },
            );

        harness.run();

        // First Escape is consumed by the inner body popup, not the viewport shell.
        harness.key_press(egui::Key::Escape);
        harness.step();
        assert!(
            !harness.state().popup_open,
            "inner popup should consume Escape"
        );
        assert!(
            !harness.state().close_requested,
            "viewport must not close when body already consumed Escape"
        );

        // Second Escape is not consumed by body, so the viewport shell closes.
        harness.key_press(egui::Key::Escape);
        harness.step();
        assert!(
            harness.state().close_requested,
            "viewport should close on Escape once inner body no longer consumes it"
        );
    }

    #[test]
    fn footer_bar_unwraps_when_right_content_widens() {
        struct State {
            wide_labels: bool,
            container: egui::Rect,
            cancel_btn: egui::Rect,
            confirm_btn: egui::Rect,
        }

        let mut harness = Harness::builder()
            .with_size(egui::vec2(480.0, 140.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, state: &mut State| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        state.container = ui.available_rect_before_wrap();
                        let (cancel_lbl, confirm_lbl) = if state.wide_labels {
                            ("Cancel Changes", "Confirm Action")
                        } else {
                            ("No", "OK")
                        };
                        render_footer_bar(
                            ui,
                            |_| {},
                            |ui| {
                                state.cancel_btn = ui.button(cancel_lbl).rect;
                                state.confirm_btn = ui.button(confirm_lbl).rect;
                            },
                        );
                    });
                },
                State {
                    wide_labels: false,
                    container: egui::Rect::NOTHING,
                    cancel_btn: egui::Rect::NOTHING,
                    confirm_btn: egui::Rect::NOTHING,
                },
            );

        // Converge cache on narrow labels first.
        harness.run();

        // Widen the right-side labels and verify they recover onto a single row.
        harness.state_mut().wide_labels = true;
        harness.run();

        let s = harness.state();
        assert!(
            (s.cancel_btn.center().y - s.confirm_btn.center().y).abs() < 2.0,
            "widened right-side footer buttons remained wrapped across rows: cancel={:?}, confirm={:?}",
            s.cancel_btn,
            s.confirm_btn
        );
        assert!(
            s.cancel_btn.min.x >= s.container.min.x - 1.0
                && s.confirm_btn.max.x <= s.container.max.x + 1.0,
            "widened buttons overflowed container {:?}",
            s.container
        );
    }
}
