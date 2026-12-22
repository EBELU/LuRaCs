//! Single gateway for secondary viewports, in-viewport modals, footers, and status strips.
//!
//! Every secondary OS window and every in-viewport modal in `luracs-egui` renders
//! through [`ViewportShell`] and [`ModalShell`] so keyboard dismissal, non-movable
//! geometry, font-scaled sizing, status strips, and wrapping footers stay uniform.

use std::fmt;

use eframe::egui;

use crate::layout::UiMetrics;

/// Baseline body font size (in logical points) at which fixed dialogs are authored.
pub const BASE_FONT_SIZE: f32 = 14.0;

/// Canonical viewport ID for the Settings OS viewport.
pub const SETTINGS_VIEWPORT_ID: &str = "settings_window";

/// Canonical viewport ID for the Deconvolution OS viewport.
pub const DECONVOLUTION_VIEWPORT_ID: &str = "deconvolution_window";
const DEFAULT_MODAL_MAX_WIDTH: f32 = 460.0;
const MAX_FIXED_HEIGHT: f32 = 1000.0;

const MAX_FIXED_WIDTH: f32 = 1600.0;
const MIN_MODAL_WIDTH: f32 = 160.0;
const MODAL_VIEWPORT_MARGIN: f32 = 48.0;

#[derive(Clone, Copy)]
struct FooterRightLayout {
    aligned_min_x: f32,
    has_left: bool,
    max_rect: egui::Rect,
    remaining_w: f32,
    right_avail_w: f32,
    right_min_x: f32,
    same_row: bool,
}

/// Result returned by [`ModalShell::show`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ModalOutcome {
    /// User clicked Cancel, closed the dialog, or pressed `Escape`.
    Cancelled,
    /// User clicked the primary button or pressed `Enter` (non-destructive modals).
    Confirmed,
    /// Modal remains open with no user decision this frame.
    #[default]
    None,
}

/// Single gateway for rendering centered, non-movable in-viewport modals.
pub struct ModalShell<'shell> {
    cancel_label: Option<&'shell str>,
    destructive: bool,
    id: &'shell str,
    max_width: f32,
    primary_label: &'shell str,
    title: &'shell str,
}

/// Severity level for a viewport [`StatusMessage`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusLevel {
    /// Error or failure message.
    Error,
    /// Informational status text.
    Info,
    /// Non-fatal caution or validation notice.
    Warning,
}

/// Optional status message rendered in a viewport's bottom status strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusMessage<'shell> {
    /// Semantic severity determining text color.
    pub level: StatusLevel,
    /// Message text rendered with truncation and full-text hover tooltip.
    pub text: &'shell str,
}

/// Result returned by [`ViewportShell::show`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ViewportOutcome {
    /// `true` when the OS close button was clicked or `Escape` dismissed a clean, modal-free viewport.
    pub close_requested: bool,
}

/// Single gateway for rendering secondary OS viewports in `luracs-egui`.
pub struct ViewportShell<'shell> {
    dirty: bool,
    id: &'shell str,
    modal_open: bool,
    policy: WindowPolicy,
    status: Option<StatusMessage<'shell>>,
    title: &'shell str,
}

/// Sizing and resizability policy for a secondary OS viewport.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WindowPolicy {
    /// Compact utility dialogs with font-scaled fixed inner size.
    Fixed {
        /// Base inner `[width, height]` in logical points authored at [`BASE_FONT_SIZE`].
        base_size: [f32; 2],
    },
    /// Analytical and library viewports that can be resized by the user.
    Resizable {
        /// Initial inner `[width, height]` in logical points.
        default: [f32; 2],
        /// Minimum allowed inner `[width, height]` in logical points.
        min: [f32; 2],
    },
}

impl<'shell> ModalShell<'shell> {
    /// Sets the optional cancel button label (`None` hides the cancel button).
    #[must_use]
    pub const fn cancel_label(mut self, label: Option<&'shell str>) -> Self {
        self.cancel_label = label;
        self
    }

    /// Marks the modal as destructive, disabling `Enter` confirmation.
    #[must_use]
    pub const fn destructive(mut self, destructive: bool) -> Self {
        self.destructive = destructive;
        self
    }

    /// Sets the requested maximum modal width (always clamped to viewport bounds).
    #[must_use]
    pub const fn max_width(mut self, max_width: f32) -> Self {
        self.max_width = max_width;
        self
    }

    /// Creates a new modal shell with default `"OK"` / `"Cancel"` buttons.
    #[must_use]
    pub const fn new(id: &'shell str, title: &'shell str) -> Self {
        Self {
            cancel_label: Some("Cancel"),
            destructive: false,
            id,
            max_width: DEFAULT_MODAL_MAX_WIDTH,
            primary_label: "OK",
            title,
        }
    }

    /// Sets the primary action button label.
    #[must_use]
    pub const fn primary_label(mut self, label: &'shell str) -> Self {
        self.primary_label = label;
        self
    }

    /// Renders the modal over a dimmed click-blocking backdrop via `craft-ui-panels::dialog::Dialog`.
    pub fn show<B: FnMut(&mut egui::Ui)>(self, ui: &mut egui::Ui, body: B) -> ModalOutcome {
        self.show_inner::<B, fn(&mut egui::Ui)>(ui, body, None)
    }

    fn show_inner<B, F>(
        self,
        ui: &mut egui::Ui,
        mut body: B,
        footer_left: Option<F>,
    ) -> ModalOutcome
    where
        B: FnMut(&mut egui::Ui),
        F: FnMut(&mut egui::Ui),
    {
        use craft_ui_contract::contract::{Bind, Props as _, ShowContainer as _};
        use craft_ui_contract::runtime::focus::Initial;
        use craft_ui_contract::runtime::overlay::CloseReason;
        use craft_ui_panels::dialog::Dialog;
        use craft_ui_panels::sections::{DialogRole, FooterButton};

        let viewport_rect = ui.ctx().input(egui::InputState::viewport_rect);
        let max_w = (viewport_rect.width() - MODAL_VIEWPORT_MARGIN)
            .max(MIN_MODAL_WIDTH)
            .min(sanitize_dim(self.max_width).max(MIN_MODAL_WIDTH));

        let mut buttons = Vec::with_capacity(2);
        let cancel_idx = self.cancel_label.map(|cancel| {
            let idx = buttons.len();
            buttons.push(FooterButton::new(cancel.to_owned(), DialogRole::Cancel));
            idx
        });
        let primary_idx = buttons.len();
        let primary_role = if self.destructive {
            DialogRole::Destructive
        } else {
            DialogRole::Accept
        };
        buttons.push(FooterButton::new(
            self.primary_label.to_owned(),
            primary_role,
        ));

        let mut open = true;
        let mut dialog = Dialog::new(self.title.to_owned())
            .id_salt(self.id)
            .opened(Bind::bound(&mut open))
            .overlay(|overlay| overlay.movable(false))
            .buttons(buttons)
            .close_on_enter(!self.destructive)
            .initial_focus(if self.destructive {
                Initial::Keep
            } else {
                Initial::Default
            });

        let body_size_id = egui::Id::unique((self.id, "modal_body_measured_size"));
        let footer_size_id = egui::Id::unique((self.id, "modal_footer_measured_size"));

        if let Some(mut footer_left) = footer_left {
            let mut footer_measure_pass: u8 = 0;
            dialog = dialog.footer(move |footer_ui, _cx| {
                measure_or_paint_modal_slot(
                    footer_ui,
                    footer_size_id,
                    "modal_footer_measure",
                    "modal_footer_paint",
                    &mut footer_measure_pass,
                    &mut footer_left,
                );
            });
        }

        let mut body_measure_pass: u8 = 0;
        let shown = dialog.show(ui, |body_ui, _cx| {
            body_ui.set_max_width(max_w);
            measure_or_paint_modal_slot(
                body_ui,
                body_size_id,
                "modal_body_measure",
                "modal_body_paint",
                &mut body_measure_pass,
                &mut body,
            );
        });

        let output = shown.output;
        let outcome = if output.picked == Some(primary_idx) {
            ModalOutcome::Confirmed
        } else if cancel_idx.is_some() && output.picked == cancel_idx {
            ModalOutcome::Cancelled
        } else {
            match output.closed {
                Some(CloseReason::Enter) if !self.destructive => ModalOutcome::Confirmed,
                Some(_) => ModalOutcome::Cancelled,
                None => ModalOutcome::None,
            }
        };

        if outcome != ModalOutcome::None {
            ui.ctx().data_mut(|data| {
                data.remove_temp::<egui::Vec2>(body_size_id);
                data.remove_temp::<egui::Vec2>(footer_size_id);
            });
        }

        outcome
    }

    /// Renders the modal over a dimmed click-blocking backdrop with additional
    /// left-aligned controls in the standardized footer bar.
    pub fn show_with_footer_left<B: FnMut(&mut egui::Ui), F: FnMut(&mut egui::Ui)>(
        self,
        ui: &mut egui::Ui,
        body: B,
        footer_left: F,
    ) -> ModalOutcome {
        self.show_inner(ui, body, Some(footer_left))
    }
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

impl<'shell> StatusMessage<'shell> {
    /// Creates an error status message.
    #[must_use]
    pub const fn error(text: &'shell str) -> Self {
        Self {
            level: StatusLevel::Error,
            text,
        }
    }

    /// Creates an informational status message.
    #[must_use]
    pub const fn info(text: &'shell str) -> Self {
        Self {
            level: StatusLevel::Info,
            text,
        }
    }

    /// Creates a warning status message.
    #[must_use]
    pub const fn warning(text: &'shell str) -> Self {
        Self {
            level: StatusLevel::Warning,
            text,
        }
    }
}

impl<'shell> ViewportShell<'shell> {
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

    /// Creates a new secondary viewport shell.
    #[must_use]
    pub const fn new(id: &'shell str, title: &'shell str, policy: WindowPolicy) -> Self {
        Self {
            dirty: false,
            id,
            modal_open: false,
            policy,
            status: None,
            title,
        }
    }

    /// Renders the secondary viewport and returns its [`ViewportOutcome`].
    pub fn show<B: FnMut(&mut egui::Ui), L: FnMut(&mut egui::Ui), R: FnMut(&mut egui::Ui)>(
        self,
        ui: &egui::Ui,
        mut body: B,
        mut footer_left: L,
        mut footer_right: R,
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
            .show_viewport_immediate(viewport_id, builder, |vp_ui, _class| {
                if is_fixed {
                    let size_key = egui::Id::unique(("luracs_chrome_fixed_size", viewport_id));
                    let prev: Option<[f32; 2]> = vp_ui.data(|data| data.get_temp(size_key));
                    if prev.is_some_and(|prev_size| {
                        (prev_size[0] - scaled[0]).abs() > 0.5
                            || (prev_size[1] - scaled[1]).abs() > 0.5
                    }) {
                        vp_ui
                            .ctx()
                            .send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
                                scaled[0], scaled[1],
                            )));
                    }
                    vp_ui.data_mut(|data| data.insert_temp(size_key, scaled));
                }

                if vp_ui.input(|input| input.viewport().close_requested()) {
                    outcome.close_requested = true;
                }

                egui::Panel::bottom((self.id, "footer_panel"))
                    .resizable(false)
                    .show(vp_ui, |panel_ui| {
                        let metrics = UiMetrics::from_ui(panel_ui);
                        if let Some(status) = self.status {
                            render_status_strip(panel_ui, status);
                            if !status.text.is_empty() {
                                panel_ui.add_space(metrics.gap.y * 0.5);
                            }
                        }
                        render_footer_bar(panel_ui, &mut footer_left, &mut footer_right);
                    });

                egui::CentralPanel::default().show(vp_ui, |panel_ui| {
                    if is_fixed {
                        egui::ScrollArea::both()
                            .id_salt((self.id, "fixed_body_scroll"))
                            .auto_shrink([false, false])
                            .show(panel_ui, |scroll_ui| {
                                body(scroll_ui);
                            });
                    } else {
                        body(panel_ui);
                    }
                });

                // INVARIANT: Only dismiss on `Escape` when no child modal is open
                // and no unsaved changes exist; otherwise the modal or dirty-guard owns Escape.
                if !self.modal_open && !self.dirty && consume_escape(vp_ui.ctx()) {
                    outcome.close_requested = true;
                }
            });

        outcome
    }

    /// Sets an optional status message shown above the footer bar.
    #[must_use]
    pub const fn status(mut self, status: Option<StatusMessage<'shell>>) -> Self {
        self.status = status;
        self
    }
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

fn body_font_size(ui: &egui::Ui) -> f32 {
    ui.style()
        .text_styles
        .get(&egui::TextStyle::Body)
        .map_or(BASE_FONT_SIZE, |font| font.size)
}

fn compute_footer_right_layout(
    avail_rect: egui::Rect,
    left_rect: egui::Rect,
    has_left: bool,
    metrics: UiMetrics,
    cached_right_w: Option<f32>,
) -> FooterRightLayout {
    let avail_w = avail_rect.width().max(0.0);
    let gap_x = metrics.gap.x;
    let gap_y = metrics.gap.y;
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

    let max_rect = egui::Rect::from_min_max(
        egui::pos2(aligned_min_x, right_min_y),
        egui::pos2(
            avail_rect.max.x,
            avail_rect.max.y.max(right_min_y + metrics.row_h),
        ),
    );

    FooterRightLayout {
        aligned_min_x,
        has_left,
        max_rect,
        remaining_w,
        right_avail_w,
        right_min_x,
        same_row,
    }
}

/// Consumes a non-repeating `Escape` key press once per pass, bridging both raw `egui`
/// input and `craft-ui-contract`'s input filter.
#[must_use]
pub fn consume_escape(ctx: &egui::Context) -> bool {
    if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        return true;
    }
    if craft_ui_contract::runtime::keys::escape_places(ctx).is_empty() {
        return false;
    }
    let pass_nr = ctx.cumulative_pass_nr();
    let id = egui::Id::unique("luracs_chrome_escape_consumed_pass");
    let already_consumed = ctx.data(|data| data.get_temp::<u64>(id) == Some(pass_nr));
    if already_consumed {
        return false;
    }
    ctx.data_mut(|data| data.insert_temp(id, pass_nr));
    true
}

fn measure_or_paint_modal_slot<F: FnMut(&mut egui::Ui)>(
    ui: &mut egui::Ui,
    size_id: egui::Id,
    measure_salt: &'static str,
    paint_salt: &'static str,
    measure_pass: &mut u8,
    content: &mut F,
) {
    if craft_ui_contract::runtime::measure::active(ui.ctx()) {
        if let Some(cached) = ui.ctx().data(|data| data.get_temp::<egui::Vec2>(size_id)) {
            ui.allocate_exact_size(cached, egui::Sense::hover());
        } else {
            let pass = *measure_pass;
            *measure_pass = measure_pass.wrapping_add(1);
            ui.push_id((measure_salt, pass), |slot_ui| {
                content(slot_ui);
            });
        }
    } else {
        let resp = ui.push_id(paint_salt, |slot_ui| {
            content(slot_ui);
        });
        let measured = resp.response.rect.size();
        let prev: Option<egui::Vec2> = ui.ctx().data(|data| data.get_temp(size_id));
        if prev.is_none_or(|prev_size| {
            (prev_size.x - measured.x).hypot(prev_size.y - measured.y) > 0.5
        }) {
            ui.ctx()
                .data_mut(|data| data.insert_temp(size_id, measured));
            ui.ctx().request_repaint();
        }
    }
}

/// Renders a two-sided footer bar (secondary actions left, `[Cancel/Close | Primary]` right)
/// that wraps onto two rows when `ui.available_width()` is insufficient.
pub fn render_footer_bar<L: FnOnce(&mut egui::Ui), R: FnOnce(&mut egui::Ui)>(
    ui: &mut egui::Ui,
    left: L,
    right: R,
) {
    let metrics = UiMetrics::from_ui(ui);
    let avail_rect = ui.available_rect_before_wrap();

    let right_w_id = ui.scope_id().with("luracs_chrome_footer_right_w");
    let cached_right_w: Option<f32> = ui.data(|data| data.get_temp(right_w_id));

    let left_resp = ui.scope_builder(
        egui::UiBuilder::new()
            .id_salt("footer_left")
            .max_rect(avail_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true)),
        left,
    );
    let left_rect = left_resp.response.rect;
    let has_left = left_rect.width() > 0.5 && left_rect.height() > 0.5;
    let right_layout =
        compute_footer_right_layout(avail_rect, left_rect, has_left, metrics, cached_right_w);

    let right_resp = ui.scope_builder(
        egui::UiBuilder::new()
            .id_salt("footer_right")
            .max_rect(right_layout.max_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true)),
        right,
    );
    let right_rect = right_resp.response.rect;
    let has_right = right_rect.width() > 0.5 && right_rect.height() > 0.5;

    if has_right && !ui.is_sizing_pass() {
        update_footer_right_width_cache(
            ui,
            right_w_id,
            cached_right_w,
            right_layout,
            right_rect,
            metrics,
        );
    }

    let used_rect = match (has_left, has_right) {
        (true, true) => left_rect.union(right_rect),
        (true, false) => left_rect,
        (false, true) => right_rect,
        (false, false) => egui::Rect::from_min_size(avail_rect.min, egui::Vec2::ZERO),
    };
    ui.advance_cursor_after_rect(used_rect);
}

/// Renders a theme-aware, truncating status strip with a full-text hover tooltip.
pub fn render_status_strip(ui: &mut egui::Ui, status: StatusMessage<'_>) {
    if status.text.is_empty() {
        return;
    }
    let tokens = crate::theme_egui::tokens_from_ctx(ui.ctx());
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

const fn sanitize_dim(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

fn update_footer_right_width_cache(
    ui: &egui::Ui,
    right_w_id: egui::Id,
    cached_right_w: Option<f32>,
    layout: FooterRightLayout,
    right_rect: egui::Rect,
    metrics: UiMetrics,
) {
    let right_wrapped = right_rect.height() > metrics.row_h * 1.6;
    if right_wrapped && layout.aligned_min_x > layout.right_min_x {
        // Right wrapped inside a narrowed rect based on a stale cached width;
        // clear the cache so the next frame measures its unwrapped width across
        // the full `right_avail_w`.
        ui.data_mut(|data| data.remove_temp::<f32>(right_w_id));
        ui.ctx().request_repaint();
        return;
    }

    let measured_w = if right_wrapped && layout.same_row && layout.has_left {
        // Right wrapped inside the cramped remaining width: mark it wider than
        // `remaining_w` so the next frame promotes it to its own row.
        layout.remaining_w + metrics.em(4.0)
    } else if right_wrapped {
        // Right still wrapped across the full available width; cache `right_avail_w`
        // so it stays left-aligned instead of oscillating between narrowed and full widths.
        layout.right_avail_w
    } else {
        right_rect.width()
    };
    let changed = cached_right_w.is_none_or(|prev| (prev - measured_w).abs() > 0.5);
    ui.data_mut(|data| data.insert_temp(right_w_id, measured_w));
    if changed {
        ui.ctx().request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_theme::Variant;
    use craft_ui_contract::contract::{Props as _, Show as _};
    use craft_ui_widgets::buttons::Button;
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT as _, Queryable as _};

    #[test]
    fn disabled_craft_button_ignores_clicks() {
        struct State {
            clicks: usize,
            enabled: bool,
        }

        let mut harness = Harness::builder()
            .with_context_setup(crate::install_craft_runtime)
            .with_size(egui::vec2(320.0, 120.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, state: &mut State| {
                    egui::CentralPanel::default().show(ui, |panel_ui| {
                        if Button::new("Apply")
                            .variant(Variant::PRIMARY)
                            .enabled(state.enabled)
                            .show(panel_ui)
                            .clicked()
                        {
                            state.clicks = state.clicks.saturating_add(1);
                        }
                    });
                },
                State {
                    clicks: 0,
                    enabled: false,
                },
            );

        harness.run();
        assert!(
            harness.get_by_label("Apply").accesskit_node().is_disabled(),
            "disabled Craft button must report disabled in AccessKit"
        );
        let center = harness.get_by_label("Apply").rect().center();
        harness.event(egui::Event::PointerMoved(center));
        harness.event(egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        harness.event(egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        harness.run();
        assert_eq!(
            harness.state().clicks,
            0,
            "disabled Craft button must ignore pointer clicks"
        );

        harness.state_mut().enabled = true;
        harness.run();
        harness.get_by_label("Apply").click();
        harness.run();
        assert_eq!(
            harness.state().clicks,
            1,
            "enabled Craft button must fire clicks"
        );
    }

    #[test]
    fn fixed_policy_scales_with_font_size() {
        let policy = WindowPolicy::Fixed {
            base_size: [400.0, 200.0],
        };

        let at_base = policy.scaled_size(14.0);
        assert!((at_base[0] - 400.0).abs() < 1.0e-3_f32, "got {at_base:?}");
        assert!((at_base[1] - 200.0).abs() < 1.0e-3_f32, "got {at_base:?}");

        let at_24 = policy.scaled_size(24.0);
        let expected_w = 400.0 * (24.0 / 14.0);
        let expected_h = 200.0 * (24.0 / 14.0);
        assert!(
            (at_24[0] - expected_w).abs() < 1.0e-3_f32,
            "expected {expected_w}, got {at_24:?}"
        );
        assert!(
            (at_24[1] - expected_h).abs() < 1.0e-3_f32,
            "expected {expected_h}, got {at_24:?}"
        );

        let at_huge = policy.scaled_size(200.0);
        assert!(
            at_huge[0] <= 1600.0 && at_huge[1] <= 1000.0,
            "got {at_huge:?}"
        );
    }

    #[test]
    fn footer_bar_unwraps_when_right_content_widens() {
        struct State {
            cancel_btn: egui::Rect,
            confirm_btn: egui::Rect,
            container: egui::Rect,
            wide_labels: bool,
        }

        let mut harness = Harness::builder()
            .with_context_setup(crate::install_craft_runtime)
            .with_size(egui::vec2(480.0, 140.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, state: &mut State| {
                    egui::CentralPanel::default().show(ui, |panel_ui| {
                        state.container = panel_ui.available_rect_before_wrap();
                        let (cancel_lbl, confirm_lbl) = if state.wide_labels {
                            ("Cancel Changes", "Confirm Action")
                        } else {
                            ("No", "OK")
                        };
                        render_footer_bar(
                            panel_ui,
                            |_| {},
                            |footer_ui| {
                                state.cancel_btn = Button::new(cancel_lbl)
                                    .variant(Variant::SECONDARY)
                                    .show(footer_ui)
                                    .response
                                    .rect;
                                state.confirm_btn = Button::new(confirm_lbl)
                                    .variant(Variant::PRIMARY)
                                    .show(footer_ui)
                                    .response
                                    .rect;
                            },
                        );
                    });
                },
                State {
                    cancel_btn: egui::Rect::NOTHING,
                    confirm_btn: egui::Rect::NOTHING,
                    container: egui::Rect::NOTHING,
                    wide_labels: false,
                },
            );

        // Converge cache on narrow labels first.
        harness.run();

        // Widen the right-side labels and verify they recover onto a single row.
        harness.state_mut().wide_labels = true;
        harness.run();

        let state = harness.state();
        assert!(
            (state.cancel_btn.center().y - state.confirm_btn.center().y).abs() < 2.0,
            "widened right-side footer buttons remained wrapped across rows: cancel={:?}, confirm={:?}",
            state.cancel_btn,
            state.confirm_btn
        );
        assert!(
            state.cancel_btn.min.x >= state.container.min.x - 1.0
                && state.confirm_btn.max.x <= state.container.max.x + 1.0,
            "widened buttons overflowed container {:?}",
            state.container
        );
    }

    #[test]
    fn footer_bar_wraps_without_clipping_on_narrow_width() {
        struct Bounds {
            apply_btn: egui::Rect,
            cancel_btn: egui::Rect,
            container: egui::Rect,
            left_btn: egui::Rect,
        }

        let mut harness = Harness::builder()
            .with_context_setup(crate::install_craft_runtime)
            .with_size(egui::vec2(220.0, 140.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, bounds: &mut Bounds| {
                    egui::CentralPanel::default().show(ui, |panel_ui| {
                        bounds.container = panel_ui.available_rect_before_wrap();
                        render_footer_bar(
                            panel_ui,
                            |left_ui| {
                                bounds.left_btn = Button::new("Reset Defaults")
                                    .variant(Variant::SECONDARY)
                                    .show(left_ui)
                                    .response
                                    .rect;
                            },
                            |right_ui| {
                                bounds.cancel_btn = Button::new("Cancel")
                                    .variant(Variant::SECONDARY)
                                    .show(right_ui)
                                    .response
                                    .rect;
                                bounds.apply_btn = Button::new("Apply")
                                    .variant(Variant::PRIMARY)
                                    .show(right_ui)
                                    .response
                                    .rect;
                            },
                        );
                    });
                },
                Bounds {
                    apply_btn: egui::Rect::NOTHING,
                    cancel_btn: egui::Rect::NOTHING,
                    container: egui::Rect::NOTHING,
                    left_btn: egui::Rect::NOTHING,
                },
            );

        harness.run();
        let bounds = harness.state();
        for (name, rect) in [
            ("left", bounds.left_btn),
            ("cancel", bounds.cancel_btn),
            ("apply", bounds.apply_btn),
        ] {
            assert!(
                rect.width() > 0.0 && rect.height() > 0.0,
                "{name} button has empty rect: {rect:?}"
            );
            assert!(
                rect.min.x >= bounds.container.min.x - 1.0
                    && rect.max.x <= bounds.container.max.x + 1.0,
                "{name} button {rect:?} overflowed container horizontal bounds {:?}",
                bounds.container
            );
        }
        assert!(
            !bounds.left_btn.intersects(bounds.cancel_btn),
            "left button {:?} must not intersect cancel button {:?}",
            bounds.left_btn,
            bounds.cancel_btn
        );
        assert!(
            !bounds.left_btn.intersects(bounds.apply_btn),
            "left button {:?} must not intersect apply button {:?}",
            bounds.left_btn,
            bounds.apply_btn
        );
    }

    #[test]
    fn modal_shell_backdrop_click_keeps_modal_buttons_clickable() {
        let mut harness = Harness::builder()
            .with_context_setup(crate::install_craft_runtime)
            .with_size(egui::vec2(640.0, 480.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, outcome: &mut ModalOutcome| {
                    let res = ModalShell::new("test_backdrop_modal", "Backdrop Guard")
                        .primary_label("Confirm")
                        .cancel_label(Some("Cancel"))
                        .show(ui, |body_ui| {
                            body_ui.label("Click outside then confirm.");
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
    fn modal_shell_destructive_ignores_enter() {
        let mut harness = Harness::builder()
            .with_context_setup(crate::install_craft_runtime)
            .with_size(egui::vec2(640.0, 480.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, outcome: &mut ModalOutcome| {
                    let res = ModalShell::new("test_destructive_modal", "Delete Item")
                        .destructive(true)
                        .primary_label("Delete")
                        .cancel_label(Some("Cancel"))
                        .show(ui, |body_ui| {
                            body_ui.label("This cannot be undone.");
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
    fn modal_shell_escape_cancels_and_enter_confirms_non_destructive() {
        let mut harness = Harness::builder()
            .with_context_setup(crate::install_craft_runtime)
            .with_size(egui::vec2(640.0, 480.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, outcome: &mut ModalOutcome| {
                    let res = ModalShell::new("test_modal", "Confirm Action")
                        .primary_label("Apply")
                        .cancel_label(Some("Cancel"))
                        .show(ui, |body_ui| {
                            body_ui.label("Proceed with action?");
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
    fn status_messages_render_all_levels() {
        let mut harness = Harness::builder()
            .with_context_setup(crate::install_craft_runtime)
            .with_size(egui::vec2(320.0, 120.0))
            .with_accessibility_check(false)
            .build_ui(|ui| {
                render_status_strip(ui, StatusMessage::info("Ready"));
                render_status_strip(ui, StatusMessage::warning("Caution"));
                render_status_strip(ui, StatusMessage::error("Failed"));
            });
        harness.run();
        assert!(harness.query_by_label("Ready").is_some());
        assert!(harness.query_by_label("Caution").is_some());
        assert!(harness.query_by_label("Failed").is_some());
    }

    #[test]
    fn viewport_shell_escape_respects_modal_open_and_dirty() {
        struct State {
            dirty: bool,
            modal_open: bool,
            outcome: ViewportOutcome,
        }

        let mut harness = Harness::builder()
            .with_context_setup(crate::install_craft_runtime)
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
                        |body_ui| {
                            body_ui.label("Body");
                        },
                        |_| {},
                        |footer_ui| {
                            drop(
                                Button::new("Close")
                                    .variant(Variant::SECONDARY)
                                    .show(footer_ui),
                            );
                        },
                    );
                    if res.close_requested {
                        state.outcome.close_requested = true;
                    }
                },
                State {
                    dirty: false,
                    modal_open: true,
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
    fn viewport_shell_escape_yields_to_inner_body_consumer() {
        struct State {
            close_requested: bool,
            popup_open: bool,
        }

        let mut harness = Harness::builder()
            .with_context_setup(crate::install_craft_runtime)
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
                        |body_ui| {
                            body_ui.label("Body");
                            if state.popup_open && consume_escape(body_ui.ctx()) {
                                state.popup_open = false;
                            }
                        },
                        |_| {},
                        |footer_ui| {
                            drop(
                                Button::new("Close")
                                    .variant(Variant::SECONDARY)
                                    .show(footer_ui),
                            );
                        },
                    );
                    if res.close_requested {
                        state.close_requested = true;
                    }
                },
                State {
                    close_requested: false,
                    popup_open: true,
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
}
