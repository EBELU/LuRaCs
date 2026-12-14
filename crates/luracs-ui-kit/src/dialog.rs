//! Craft modal floating dialog (`CraftDialog`) with dimmed backdrop, vector close button,
//! scrollable body, hairline dividers, footer bar, and Escape/Enter handling.

use egui::{
    Align, Align2, Area, Color32, Context, CornerRadius, FontId, Frame, Id, Key, Layout, Margin,
    Modifiers, Order, Pos2, Rect, ScrollArea, Sense, Stroke, Ui, Vec2,
};
use luracs_ui_theme::tokens_from_ctx;

use crate::icons::IconId;
use crate::widgets::{Divider, IconButton};

/// Output returned by [`CraftDialog::show`].
#[derive(Debug)]
pub struct CraftDialogOutput<R> {
    /// Body return value when the dialog is open.
    pub inner: Option<R>,
    /// `true` if the user closed the dialog this frame (close button, backdrop, or Escape).
    pub closed: bool,
    /// `true` if the user pressed Enter while `confirm_on_enter` was enabled.
    pub confirmed: bool,
}

/// Floating Craft modal dialog with rounded corners (`tokens.shape.floating_radius`) and 1 px border.
#[derive(Clone, Debug)]
pub struct CraftDialog {
    id: Id,
    title: String,
    default_size: Vec2,
    min_size: Vec2,
    max_size: Vec2,
    closable: bool,
    close_on_backdrop: bool,
    close_on_escape: bool,
    confirm_on_enter: bool,
    auto_height: bool,
}

impl CraftDialog {
    /// Create a new modal dialog keyed by `id_salt` with `title`.
    #[must_use]
    pub fn new(
        id_salt: impl std::hash::Hash + std::fmt::Debug,
        title: impl Into<String>,
    ) -> Self {
        Self {
            id: Id::unique(id_salt),
            title: title.into(),
            default_size: Vec2::new(480.0, 340.0),
            min_size: Vec2::new(280.0, 160.0),
            max_size: Vec2::new(920.0, 720.0),
            closable: true,
            close_on_backdrop: true,
            close_on_escape: true,
            confirm_on_enter: false,
            auto_height: false,
        }
    }

    /// Set the preferred dialog dimensions.
    #[must_use]
    pub const fn default_size(mut self, size: Vec2) -> Self {
        self.default_size = size;
        self
    }

    /// Set minimum dialog dimensions.
    #[must_use]
    pub const fn min_size(mut self, size: Vec2) -> Self {
        self.min_size = size;
        self
    }

    /// Set maximum dialog dimensions.
    #[must_use]
    pub const fn max_size(mut self, size: Vec2) -> Self {
        self.max_size = size;
        self
    }

    /// Show or hide the header close button (default `true`).
    #[must_use]
    pub const fn closable(mut self, closable: bool) -> Self {
        self.closable = closable;
        self
    }

    /// Enable or disable closing when clicking the dimmed backdrop (default `true`).
    #[must_use]
    pub const fn close_on_backdrop(mut self, enabled: bool) -> Self {
        self.close_on_backdrop = enabled;
        self
    }

    /// Enable or disable closing on Escape (default `true`).
    #[must_use]
    pub const fn close_on_escape(mut self, enabled: bool) -> Self {
        self.close_on_escape = enabled;
        self
    }

    /// Enable or disable reporting `confirmed = true` on Enter (default `false`).
    #[must_use]
    pub const fn confirm_on_enter(mut self, enabled: bool) -> Self {
        self.confirm_on_enter = enabled;
        self
    }

    /// Size the dialog height to fit its body and wrapping footer up to `max_size.y`
    /// (default `false`, which uses a fixed `default_size` box).
    #[must_use]
    pub const fn auto_height(mut self, enabled: bool) -> Self {
        self.auto_height = enabled;
        self
    }

    /// Render the dialog into `ctx` when `*open` is `true`.
    pub fn show<R>(
        self,
        ctx: &Context,
        open: &mut bool,
        body: impl FnOnce(&mut Ui) -> R,
        footer: impl FnOnce(&mut Ui),
    ) -> CraftDialogOutput<R> {
        if !*open {
            return CraftDialogOutput {
                inner: None,
                closed: false,
                confirmed: false,
            };
        }

        let tokens = tokens_from_ctx(ctx);
        let screen = ctx.content_rect();
        // Snapshot keyboard focus before rendering body so a TextEdit/DragValue that
        // surrenders focus on Enter during `body(ui)` cannot accidentally confirm the dialog
        // on the same frame.
        let had_keyboard_focus_before_body = ctx.egui_wants_keyboard_input();
        let mut closed = false;
        let mut confirmed = false;

        // Dimmed backdrop absorbing clicks and drags behind the dialog.
        let backdrop_color = Color32::from_black_alpha(120);
        let mut backdrop_interacted = false;
        let backdrop_resp = Area::new(self.id.with("backdrop"))
            .order(Order::Foreground)
            .fixed_pos(screen.min)
            .interactable(true)
            .show(ctx, |ui| {
                let (rect, resp) =
                    ui.allocate_exact_size(screen.size(), Sense::click_and_drag());
                backdrop_interacted = resp.clicked()
                    || resp.drag_started()
                    || resp.is_pointer_button_down_on();
                ui.painter()
                    .rect_filled(rect, CornerRadius::ZERO, backdrop_color);
                if self.closable && self.close_on_backdrop && resp.clicked() {
                    closed = true;
                }
            });
        backdrop_interacted |= backdrop_resp.response.clicked()
            || backdrop_resp.response.drag_started()
            || backdrop_resp.response.is_pointer_button_down_on();

        // Compute centered floating size clamped to viewport.
        let avail = (screen.size() - Vec2::splat(32.0)).max(Vec2::splat(160.0));
        let max_w = self.max_size.x.min(avail.x);
        let max_h = self.max_size.y.min(avail.y);
        let dialog_w = self.default_size.x.clamp(self.min_size.x.min(max_w), max_w);
        let dialog_h = self.default_size.y.clamp(self.min_size.y.min(max_h), max_h);

        let cr = CornerRadius::same(tokens.shape.floating_radius.round().clamp(0.0, 255.0) as u8);
        let frame = Frame::NONE
            .fill(tokens.colors.surface.panel)
            .stroke(Stroke::new(
                tokens.shape.stroke_width,
                tokens.colors.line.border,
            ))
            .shadow(egui::epaint::Shadow::NONE)
            .corner_radius(cr)
            .inner_margin(Margin::ZERO);

        let header_h = (tokens.typography.heading + 20.0).max(40.0);
        let mut inner_result = None;

        let dialog_resp = Area::new(self.id)
            .order(Order::Foreground)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                frame.show(ui, |ui| {
                    if self.auto_height {
                        ui.set_width(dialog_w);
                        ui.set_max_height(max_h);
                    } else {
                        let size = Vec2::new(dialog_w, dialog_h);
                        ui.set_min_size(size);
                        ui.set_max_size(size);
                    }
                    ui.spacing_mut().item_spacing = Vec2::ZERO;

                    // Flat Craft header bar with title and optional close IconButton.
                    let (header_rect, header_resp) =
                        ui.allocate_exact_size(Vec2::new(dialog_w, header_h), Sense::hover());
                    header_resp.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::Label,
                            ui.is_enabled(),
                            &self.title,
                        )
                    });
                    if ui.is_rect_visible(header_rect) {
                        let title_left = header_rect.left() + 14.0;
                        let title_right = if self.closable {
                            header_rect.right() - 40.0
                        } else {
                            header_rect.right() - 14.0
                        };
                        let avail_title_w = (title_right - title_left).max(1.0);
                        let mut job = egui::text::LayoutJob::single_section(
                            self.title.clone(),
                            egui::TextFormat::simple(
                                FontId::proportional(tokens.typography.heading),
                                tokens.colors.text.primary,
                            ),
                        );
                        job.wrap = egui::text::TextWrapping::truncate_at_width(avail_title_w);
                        let galley = ui.painter().layout_job(job);
                        let text_pos = Pos2::new(
                            title_left,
                            galley.size().y.mul_add(-0.5, header_rect.center().y),
                        );
                        ui.painter().galley(text_pos, galley, tokens.colors.text.primary);
                    }
                    if self.closable {
                        let btn_rect = Rect::from_center_size(
                            Pos2::new(header_rect.right() - 20.0, header_rect.center().y),
                            Vec2::splat(24.0),
                        );
                        let mut btn_ui = ui.new_child(egui::UiBuilder::new().max_rect(btn_rect));
                        if IconButton::new(IconId::Close)
                            .size(24.0)
                            .tooltip("Close")
                            .show(&mut btn_ui)
                            .clicked()
                        {
                            closed = true;
                        }
                    }

                    Divider::horizontal().show(ui);

                    // Scrollable body.
                    if self.auto_height {
                        let footer_reserve = tokens.typography.body.mul_add(2.5, 36.0).max(56.0);
                        let body_max_h = (max_h - header_h - footer_reserve - 2.0).max(0.0);
                        ScrollArea::vertical()
                            .id_salt(self.id.with("body_scroll"))
                            .max_height(body_max_h)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                Frame::NONE
                                    .inner_margin(Margin::same(14))
                                    .show(ui, |ui| {
                                        ui.set_width((dialog_w - 28.0).max(40.0));
                                        ui.spacing_mut().item_spacing =
                                            Vec2::splat(tokens.size.gap_md);
                                        inner_result = Some(body(ui));
                                    });
                            });

                        Divider::horizontal().show(ui);

                        // Wrapping Craft footer bar.
                        Frame::NONE
                            .inner_margin(Margin::symmetric(14, 10))
                            .show(ui, |ui| {
                                ui.set_width((dialog_w - 28.0).max(40.0));
                                ui.spacing_mut().item_spacing = Vec2::splat(tokens.size.gap_md);
                                footer(ui);
                            });
                    } else {
                        let footer_h = (tokens.typography.body + 32.0).max(46.0);
                        let body_h = (dialog_h - header_h - footer_h - 2.0).max(0.0);
                        ui.allocate_ui_with_layout(
                            Vec2::new(dialog_w, body_h),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ScrollArea::vertical()
                                    .id_salt(self.id.with("body_scroll"))
                                    .max_height(body_h)
                                    .show(ui, |ui| {
                                        Frame::NONE
                                            .inner_margin(Margin::same(14))
                                            .show(ui, |ui| {
                                                ui.set_width((dialog_w - 28.0).max(40.0));
                                                ui.spacing_mut().item_spacing =
                                                    Vec2::splat(tokens.size.gap_md);
                                                inner_result = Some(body(ui));
                                            });
                                    });
                            },
                        );

                        Divider::horizontal().show(ui);

                        // Fixed-height right-aligned footer bar.
                        ui.allocate_ui_with_layout(
                            Vec2::new(dialog_w, footer_h),
                            Layout::right_to_left(Align::Center),
                            |ui| {
                                Frame::NONE
                                    .inner_margin(Margin::symmetric(14, 8))
                                    .show(ui, |ui| {
                                        ui.spacing_mut().item_spacing.x = tokens.size.gap_md;
                                        footer(ui);
                                    });
                            },
                        );
                    }
                });
            });

        // Clicking or dragging an interactable backdrop Area in Order::Foreground promotes it
        // above the dialog Area; restore the dialog layer on top whenever that happens.
        if backdrop_interacted || ctx.top_layer_id() == Some(backdrop_resp.response.layer_id) {
            ctx.move_to_top(dialog_resp.response.layer_id);
        }

        // Keyboard shortcuts evaluated after body/footer so inner popups/inputs take priority.
        if !closed
            && self.closable
            && self.close_on_escape
            && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
        {
            closed = true;
        }
        if !closed
            && self.confirm_on_enter
            && !had_keyboard_focus_before_body
            && !ctx.egui_wants_keyboard_input()
            && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter))
        {
            confirmed = true;
        }

        if closed {
            *open = false;
        }

        CraftDialogOutput {
            inner: inner_result,
            closed,
            confirmed,
        }
    }
}
