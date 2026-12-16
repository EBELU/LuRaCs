//! Core Craft UI widgets: `IconButton`, `Segmented`, `Badge`, and `Divider`.

use egui::{
    Align2, Color32, CornerRadius, FontId, Id, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui,
    Vec2,
};
use luracs_ui_theme::tokens_from_ctx;

use crate::icons::{IconId, icon_rect_in, paint_icon};

/// Compact semantic pill badge.
#[derive(Clone, Debug)]
pub struct Badge {
    text: String,
    tone: BadgeTone,
}

/// Semantic tone for [`Badge`] and status indicators.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BadgeTone {
    /// Neutral muted pill using button surface fill and muted text.
    #[default]
    Neutral,
    /// Primary brand accent tint and foreground.
    Accent,
    /// Positive / healthy status tint and foreground.
    Success,
    /// Caution / degraded status tint and foreground.
    Warning,
    /// Error / failure status tint and foreground.
    Error,
}

/// Crisp 1 px hairline divider using `tokens.colors.line.divider`.
#[derive(Clone, Copy, Debug)]
pub struct Divider {
    axis: DividerAxis,
    thickness: f32,
    length: Option<f32>,
}

/// Orientation of a Craft [`Divider`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DividerAxis {
    /// Horizontal hairline spanning the parent's available width.
    Horizontal,
    /// Vertical hairline spanning the explicit length or available height.
    Vertical,
}

/// Flat Craft icon (or icon + label) button with zero raw imgui borders.
#[derive(Clone, Debug)]
pub struct IconButton {
    icon: IconId,
    label: Option<String>,
    active: bool,
    danger: bool,
    accent: bool,
    size: f32,
    tooltip: Option<String>,
    enabled: bool,
}

/// Clean flat Craft segmented pill control for mode / preset selection.
#[derive(Clone, Copy, Debug)]
pub struct Segmented {
    id: Id,
    height: Option<f32>,
}

impl Badge {
    /// Creates a neutral badge with `text`.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            tone: BadgeTone::Neutral,
        }
    }

    /// Renders the badge into `ui`.
    pub fn show(self, ui: &mut Ui) -> Response {
        let tokens = tokens_from_ctx(ui.ctx());
        let font = FontId::proportional(tokens.typography.small);
        let (bg, fg) = self.tone.colors(&tokens);

        let galley = ui
            .painter()
            .layout_no_wrap(self.text.clone(), font.clone(), fg);
        let pad_x = tokens.size.pad_sm + 2.0;
        let height = (galley.size().y + 6.0).max(18.0);
        let size = Vec2::new(2.0f32.mul_add(pad_x, galley.size().x), height);

        let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), &self.text)
        });
        if ui.is_rect_visible(rect) {
            let cr = CornerRadius::same((height * 0.5).round().clamp(0.0, 255.0) as u8);
            ui.painter().rect_filled(rect, cr, bg);
            ui.painter()
                .text(rect.center(), Align2::CENTER_CENTER, self.text, font, fg);
        }
        response
    }

    /// Sets the semantic tone of the badge.
    #[must_use]
    pub const fn tone(mut self, tone: BadgeTone) -> Self {
        self.tone = tone;
        self
    }
}

impl BadgeTone {
    /// Resolves `(background, foreground)` colors from the active Craft tokens.
    #[must_use]
    pub fn colors(self, tokens: &luracs_ui_theme::Tokens) -> (Color32, Color32) {
        match self {
            Self::Neutral => (tokens.colors.surface.button, tokens.colors.text.muted),
            Self::Accent => (
                tokens.colors.accent.accent.gamma_multiply(0.18),
                tokens.colors.accent.accent,
            ),
            Self::Success => (
                tokens.colors.status.success.gamma_multiply(0.18),
                tokens.colors.status.success,
            ),
            Self::Warning => (
                tokens.colors.status.warning.gamma_multiply(0.18),
                tokens.colors.status.warning,
            ),
            Self::Error => (
                tokens.colors.status.error.gamma_multiply(0.18),
                tokens.colors.status.error,
            ),
        }
    }
}

impl Divider {
    /// Creates a horizontal hairline divider.
    #[must_use]
    pub const fn horizontal() -> Self {
        Self {
            axis: DividerAxis::Horizontal,
            thickness: 1.0,
            length: None,
        }
    }

    /// Overrides explicit divider length along its main axis (useful for single-line
    /// vertical dividers inside scrollable or wrapping horizontal rows).
    #[must_use]
    pub const fn length(mut self, length: f32) -> Self {
        self.length = Some(length);
        self
    }

    /// Renders the divider into `ui`.
    pub fn show(self, ui: &mut Ui) -> Response {
        let tokens = tokens_from_ctx(ui.ctx());
        let thickness = self.thickness.max(1.0);
        match self.axis {
            DividerAxis::Horizontal => {
                // INVARIANT: Anchor to the parent's horizontal available range (matching `egui::Separator`)
                // while allocating zero horizontal width so auto-sizing windows never inflate and
                // centered layouts (`ui.vertical_centered`) never overflow past the right edge.
                let avail_x = ui.available_rect_before_wrap().x_range();
                let (rect, response) =
                    ui.allocate_exact_size(Vec2::new(0.0, thickness), Sense::hover());
                let paint_rect = Rect::from_x_y_ranges(avail_x, rect.y_range());
                if ui.is_rect_visible(paint_rect) {
                    ui.painter().rect_filled(
                        paint_rect,
                        CornerRadius::ZERO,
                        tokens.colors.line.divider,
                    );
                }
                response
            }
            DividerAxis::Vertical => {
                let h = self
                    .length
                    .unwrap_or_else(|| ui.available_height())
                    .max(1.0);
                let size = Vec2::new(thickness, h);
                let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
                if ui.is_rect_visible(rect) {
                    ui.painter()
                        .rect_filled(rect, CornerRadius::ZERO, tokens.colors.line.divider);
                }
                response
            }
        }
    }

    /// Overrides line thickness in logical points (default `1.0 px`).
    #[must_use]
    pub const fn thickness(mut self, thickness: f32) -> Self {
        self.thickness = thickness;
        self
    }

    /// Creates a vertical hairline divider.
    #[must_use]
    pub const fn vertical() -> Self {
        Self {
            axis: DividerAxis::Vertical,
            thickness: 1.0,
            length: None,
        }
    }
}

impl IconButton {
    /// Styles the button with primary accent emphasis.
    #[must_use]
    pub const fn accent(mut self, accent: bool) -> Self {
        self.accent = accent;
        self
    }

    /// Marks the button as toggled / active.
    #[must_use]
    pub const fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    /// Styles the button as a destructive / danger action.
    #[must_use]
    pub const fn danger(mut self, danger: bool) -> Self {
        self.danger = danger;
        self
    }

    /// Enables or disables interaction.
    #[must_use]
    pub const fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Attaches an optional text label beside the icon.
    #[must_use]
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Creates a new icon button with default size (`28.0 px`).
    #[must_use]
    pub const fn new(icon: IconId) -> Self {
        Self {
            icon,
            label: None,
            active: false,
            danger: false,
            accent: false,
            size: 28.0,
            tooltip: None,
            enabled: true,
        }
    }

    /// Renders the button into `ui`.
    pub fn show(self, ui: &mut Ui) -> Response {
        let tokens = tokens_from_ctx(ui.ctx());
        let height = self.size.max(18.0);
        let icon_side = (height * 0.56).clamp(12.0, 20.0);
        let font = FontId::proportional(tokens.typography.body);

        let galley = self.label.as_ref().map(|text| {
            ui.painter()
                .layout_no_wrap(text.clone(), font.clone(), tokens.colors.text.primary)
        });

        let pad_x = if galley.is_some() {
            tokens.size.pad_md
        } else {
            0.0
        };
        let gap = if galley.is_some() {
            tokens.size.gap_sm
        } else {
            0.0
        };
        let text_w = galley.as_ref().map_or(0.0, |g| g.size().x);
        let width = if galley.is_some() {
            (2.0f32.mul_add(pad_x, icon_side) + gap + text_w).max(height)
        } else {
            height
        };

        let sense = if self.enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let (rect, mut response) = ui.allocate_exact_size(Vec2::new(width, height), sense);
        if let Some(a11y_label) = self.label.as_deref().or(self.tooltip.as_deref()) {
            response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::Role::Button,
                    ui.is_enabled() && self.enabled,
                    a11y_label,
                )
            });
        }

        if ui.is_rect_visible(rect) {
            let hovered = self.enabled && response.hovered();
            let pressed = self.enabled && response.is_pointer_button_down_on();

            let (bg, fg) = if !self.enabled {
                (Color32::TRANSPARENT, tokens.colors.text.disabled)
            } else if self.danger {
                let bg = if pressed {
                    tokens.colors.status.error
                } else if hovered {
                    tokens.colors.status.error.gamma_multiply(0.22)
                } else if self.active {
                    tokens.colors.status.error.gamma_multiply(0.16)
                } else {
                    Color32::TRANSPARENT
                };
                let fg = if pressed {
                    tokens.colors.text.on_accent
                } else {
                    tokens.colors.status.error
                };
                (bg, fg)
            } else if self.accent {
                let bg = if pressed {
                    tokens.colors.accent.strong
                } else if hovered {
                    tokens.colors.accent.accent.gamma_multiply(0.9)
                } else {
                    tokens.colors.accent.accent
                };
                (bg, tokens.colors.text.on_accent)
            } else if pressed {
                (tokens.colors.state.pressed, tokens.colors.text.primary)
            } else if self.active {
                (tokens.colors.accent.selected, tokens.colors.accent.accent)
            } else if hovered {
                (tokens.colors.state.hover, tokens.colors.text.primary)
            } else {
                (Color32::TRANSPARENT, tokens.colors.text.muted)
            };

            let cr =
                CornerRadius::same(tokens.shape.control_radius.round().clamp(0.0, 255.0) as u8);
            if bg != Color32::TRANSPARENT {
                ui.painter().rect_filled(rect, cr, bg);
            }

            if let Some(label_text) = &self.label {
                let icon_box = Rect::from_min_size(
                    Pos2::new(
                        rect.left() + pad_x,
                        icon_side.mul_add(-0.5, rect.center().y),
                    ),
                    Vec2::splat(icon_side),
                );
                paint_icon(ui.painter(), icon_box, self.icon, fg);

                let text_pos = Pos2::new(icon_box.right() + gap, rect.center().y);
                ui.painter()
                    .text(text_pos, Align2::LEFT_CENTER, label_text, font, fg);
            } else {
                let icon_box = icon_rect_in(rect, icon_side);
                paint_icon(ui.painter(), icon_box, self.icon, fg);
            }
        }

        if let Some(tip) = self.tooltip {
            response = response.on_hover_text(tip);
        }

        response
    }

    /// Sets button height in logical points (and square width when no label is set).
    #[must_use]
    pub const fn size(mut self, size: f32) -> Self {
        self.size = size;
        self
    }

    /// Attaches a hover tooltip.
    #[must_use]
    pub fn tooltip(mut self, tooltip: impl Into<String>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }
}

impl Segmented {
    /// Overrides control height in logical points (defaults to `tokens.size.control_height`).
    #[must_use]
    pub const fn height(mut self, height: f32) -> Self {
        self.height = Some(height);
        self
    }

    /// Creates a new segmented control keyed by `id_salt`.
    #[must_use]
    pub fn new(id_salt: impl std::hash::Hash + std::fmt::Debug) -> Self {
        Self {
            id: Id::unique(id_salt),
            height: None,
        }
    }

    /// Renders the segmented control, mutating `current` when the user clicks an option.
    pub fn show<T: PartialEq + Copy>(
        self,
        ui: &mut Ui,
        current: &mut T,
        items: &[(T, &str)],
    ) -> Response {
        let tokens = tokens_from_ctx(ui.ctx());
        let font = FontId::proportional(tokens.typography.small);
        let pad_x = tokens.size.pad_md;
        let track_pad = 2.0;
        let height = self.height.unwrap_or(tokens.size.control_height).max(20.0);

        let item_widths: Vec<f32> = items
            .iter()
            .map(|(_, label)| {
                let galley = ui.painter().layout_no_wrap(
                    (*label).to_owned(),
                    font.clone(),
                    tokens.colors.text.primary,
                );
                2.0f32.mul_add(pad_x, galley.size().x).max(36.0)
            })
            .collect();

        let total_w: f32 = 2.0f32.mul_add(track_pad, item_widths.iter().sum::<f32>());
        let (track_rect, mut overall_resp) =
            ui.allocate_exact_size(Vec2::new(total_w, height), Sense::hover());

        let track_cr =
            CornerRadius::same(tokens.shape.control_radius.round().clamp(0.0, 255.0) as u8);
        let pill_cr = CornerRadius::same(
            (tokens.shape.control_radius - 1.0)
                .round()
                .clamp(0.0, 255.0) as u8,
        );

        if ui.is_rect_visible(track_rect) {
            ui.painter()
                .rect_filled(track_rect, track_cr, tokens.colors.surface.field);
            ui.painter().rect_stroke(
                track_rect,
                track_cr,
                Stroke::new(tokens.shape.stroke_width, tokens.colors.line.field_edge),
                StrokeKind::Inside,
            );
        }

        let base_id = ui.make_persistent_id(self.id);
        let mut cursor_x = track_rect.left() + track_pad;
        let mut changed = false;
        for (idx, ((val, label), &w)) in items.iter().zip(item_widths.iter()).enumerate() {
            let pill_rect = Rect::from_min_size(
                Pos2::new(cursor_x, track_rect.top() + track_pad),
                Vec2::new(w, 2.0f32.mul_add(-track_pad, height).max(1.0)),
            );
            cursor_x += w;

            let seg_id = base_id.with(idx);
            let resp = ui.interact(pill_rect, seg_id, Sense::click());
            let selected = *current == *val;
            resp.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::Role::RadioButton,
                    ui.is_enabled(),
                    selected,
                    *label,
                )
            });

            if resp.clicked() && !selected {
                *current = *val;
                changed = true;
            }

            if ui.is_rect_visible(pill_rect) {
                let (bg, fg) = if selected {
                    (tokens.colors.accent.accent, tokens.colors.text.on_accent)
                } else if resp.is_pointer_button_down_on() {
                    (tokens.colors.state.pressed, tokens.colors.text.primary)
                } else if resp.hovered() {
                    (tokens.colors.state.hover, tokens.colors.text.primary)
                } else {
                    (Color32::TRANSPARENT, tokens.colors.text.muted)
                };

                if bg != Color32::TRANSPARENT {
                    ui.painter().rect_filled(pill_rect, pill_cr, bg);
                }

                ui.painter().text(
                    pill_rect.center(),
                    Align2::CENTER_CENTER,
                    *label,
                    font.clone(),
                    fg,
                );
            }

            overall_resp = overall_resp.union(resp);
        }

        if changed {
            overall_resp.mark_changed();
        }
        overall_resp
    }
}
