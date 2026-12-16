//! Craft chrome bars (`Menu` top menu bar, `Options` top bar, and `Status` bottom bar) plus
//! status readouts and pills.

use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Id, InnerResponse, Layout, Pos2, Rect, Response,
    Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};
use luracs_ui_theme::tokens_from_ctx;

use crate::widgets::BadgeTone;

/// Crisp Craft chrome bar with hairline edge divider.
#[derive(Clone, Copy, Debug)]
pub struct Bar {
    id: Id,
    kind: BarKind,
}

/// Semantic kind of a Craft [`Bar`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BarKind {
    /// Top menu bar (`max(26.0, body + 12.0)` tall, `surface.chrome`, 1 px bottom hairline divider).
    Menu,
    /// Top options / command bar (`max(36.0, body + 16.0)` tall, `surface.panel`, 1 px bottom hairline divider).
    Options,
    /// Bottom status bar (`24 px` tall, `surface.chrome`, 1 px top hairline divider).
    Status,
}

/// Compact status pill with an optional colored indicator dot and text.
#[derive(Clone, Debug)]
pub struct StatusPill {
    text: String,
    dot: Option<Color32>,
    tone: Option<BadgeTone>,
    clickable: bool,
}

/// Compact label + monospace value readout for [`BarKind::Status`] bars.
#[derive(Clone, Debug)]
pub struct StatusReadout {
    label: String,
    value: String,
}

impl Bar {
    /// Resolves the nominal height in logical points for this bar kind from `tokens`.
    #[must_use]
    pub const fn height(self, tokens: &luracs_ui_theme::Tokens) -> f32 {
        match self.kind {
            BarKind::Menu => {
                let pad = match tokens.density {
                    luracs_ui_theme::Density::Compact => 8.0,
                    luracs_ui_theme::Density::Comfortable => 12.0,
                };
                let scaled = tokens.typography.body + pad;
                if tokens.size.menu_bar_height > scaled {
                    tokens.size.menu_bar_height
                } else {
                    scaled
                }
            }
            BarKind::Options => {
                let scaled = tokens.typography.body + 16.0;
                if tokens.size.bar_height > scaled {
                    tokens.size.bar_height
                } else {
                    scaled
                }
            }
            BarKind::Status => {
                let scaled = tokens.typography.small + 10.0;
                if tokens.size.status_height > scaled {
                    tokens.size.status_height
                } else {
                    scaled
                }
            }
        }
    }

    /// Creates a new chrome bar with the given `id_salt` and [`BarKind`].
    #[must_use]
    pub fn new(id_salt: impl std::hash::Hash + std::fmt::Debug, kind: BarKind) -> Self {
        Self {
            id: Id::unique(id_salt),
            kind,
        }
    }

    /// Renders the bar into `ui` and invokes `add_contents` in a horizontally centered row.
    pub fn show<R>(self, ui: &mut Ui, add_contents: impl FnOnce(&mut Ui) -> R) -> InnerResponse<R> {
        let tokens = tokens_from_ctx(ui.ctx());
        let height = self.height(&tokens);
        let width = ui.available_width().max(1.0);
        let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());

        if ui.is_rect_visible(rect) {
            let bg = match self.kind {
                BarKind::Menu | BarKind::Status => tokens.colors.surface.chrome,
                BarKind::Options => tokens.colors.surface.panel,
            };
            ui.painter().rect_filled(rect, CornerRadius::ZERO, bg);

            let line_rect = match self.kind {
                BarKind::Menu | BarKind::Options => {
                    Rect::from_min_max(Pos2::new(rect.left(), rect.bottom() - 1.0), rect.max)
                }
                BarKind::Status => {
                    Rect::from_min_max(rect.min, Pos2::new(rect.right(), rect.top() + 1.0))
                }
            };
            ui.painter()
                .rect_filled(line_rect, CornerRadius::ZERO, tokens.colors.line.divider);
        }

        let pad_x = tokens.size.pad_md;
        let inner_rect = Rect::from_min_max(
            Pos2::new(rect.left() + pad_x, rect.top() + 1.0),
            Pos2::new(
                (rect.right() - pad_x).max(rect.left() + pad_x),
                rect.bottom() - 1.0,
            ),
        );

        let mut child_ui = ui.new_child(
            UiBuilder::new()
                .id_salt(self.id)
                .max_rect(inner_rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        child_ui.spacing_mut().item_spacing.x = tokens.size.gap_sm;
        let inner = add_contents(&mut child_ui);

        InnerResponse::new(inner, response)
    }
}

impl StatusPill {
    /// Configures whether the pill is clickable with subtle hover/pressed background feedback.
    #[must_use]
    pub const fn clickable(mut self, clickable: bool) -> Self {
        self.clickable = clickable;
        self
    }

    /// Sets an explicit indicator dot color.
    #[must_use]
    pub const fn dot(mut self, color: Color32) -> Self {
        self.dot = Some(color);
        self
    }

    /// Creates a status pill with `text` and no dot.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            dot: None,
            tone: None,
            clickable: false,
        }
    }

    /// Renders the status pill into `ui`.
    pub fn show(self, ui: &mut Ui) -> Response {
        let tokens = tokens_from_ctx(ui.ctx());
        let font = FontId::proportional(tokens.typography.small);

        let enabled = ui.is_enabled();
        let (base_bg, base_fg, default_dot) = self.tone.map_or(
            (Color32::TRANSPARENT, tokens.colors.text.primary, None),
            |tone| {
                let (bg, fg) = tone.colors(&tokens);
                (bg, fg, Some(fg))
            },
        );
        let fg = if enabled {
            base_fg
        } else {
            tokens.colors.text.disabled
        };
        let dot_color = self.dot.or(default_dot).map(|c| {
            if enabled {
                c
            } else {
                tokens.colors.text.disabled
            }
        });

        let galley = ui
            .painter()
            .layout_no_wrap(self.text.clone(), font.clone(), fg);
        let pad_x = if base_bg == Color32::TRANSPARENT && !self.clickable {
            2.0
        } else {
            tokens.size.pad_sm
        };
        let dot_room = if dot_color.is_some() { 11.0 } else { 0.0 };
        let width = 2.0f32.mul_add(pad_x, dot_room + galley.size().x);
        let height = if self.clickable {
            (galley.size().y + 6.0).max(22.0)
        } else {
            (galley.size().y + 4.0).max(18.0)
        };

        let sense = if self.clickable {
            Sense::click()
        } else {
            Sense::hover()
        };
        let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), sense);
        let role = if self.clickable {
            egui::Role::Button
        } else {
            egui::Role::Label
        };
        response.widget_info(|| egui::WidgetInfo::labeled(role, enabled, &self.text));
        if ui.is_rect_visible(rect) {
            let bg = if self.clickable && enabled && response.is_pointer_button_down_on() {
                tokens.colors.state.pressed
            } else if self.clickable && enabled && response.hovered() {
                tokens.colors.state.hover
            } else {
                base_bg
            };
            let cr = CornerRadius::same((height * 0.5).round().clamp(0.0, 255.0) as u8);
            if bg != Color32::TRANSPARENT {
                ui.painter().rect_filled(rect, cr, bg);
            }
            if self.clickable && enabled && response.has_focus() {
                ui.painter().rect_stroke(
                    rect,
                    cr,
                    Stroke::new(1.5, tokens.colors.accent.accent),
                    StrokeKind::Inside,
                );
            }
            let mut text_x = rect.left() + pad_x;
            if let Some(color) = dot_color {
                ui.painter()
                    .circle_filled(Pos2::new(text_x + 3.5, rect.center().y), 3.0, color);
                text_x += dot_room;
            }
            ui.painter().text(
                Pos2::new(text_x, rect.center().y),
                Align2::LEFT_CENTER,
                self.text,
                font,
                fg,
            );
        }

        response
    }

    /// Sets a semantic [`BadgeTone`] for the pill background and dot.
    #[must_use]
    pub const fn tone(mut self, tone: BadgeTone) -> Self {
        self.tone = Some(tone);
        self
    }
}

impl StatusReadout {
    /// Creates a status readout with `label` and monospace `value`.
    #[must_use]
    pub fn new(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
        }
    }

    /// Renders the readout into `ui`.
    pub fn show(self, ui: &mut Ui) -> Response {
        let tokens = tokens_from_ctx(ui.ctx());
        let label_font = FontId::proportional(tokens.typography.small);
        let value_font = FontId::monospace(tokens.typography.small);

        let label_galley = ui.painter().layout_no_wrap(
            self.label.clone(),
            label_font.clone(),
            tokens.colors.text.muted,
        );
        let value_galley = ui.painter().layout_no_wrap(
            self.value.clone(),
            value_font.clone(),
            tokens.colors.text.primary,
        );

        let gap = if self.label.is_empty() {
            0.0
        } else {
            tokens.size.gap_xs
        };
        let width = label_galley.size().x + gap + value_galley.size().x;
        let height = label_galley.size().y.max(value_galley.size().y).max(16.0);
        let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
        response.widget_info(|| {
            let text = if self.label.is_empty() {
                self.value.clone()
            } else {
                format!("{}: {}", self.label, self.value)
            };
            egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), text)
        });

        if ui.is_rect_visible(rect) {
            let cy = rect.center().y;
            if !self.label.is_empty() {
                ui.painter().text(
                    Pos2::new(rect.left(), cy),
                    Align2::LEFT_CENTER,
                    self.label,
                    label_font,
                    tokens.colors.text.muted,
                );
            }
            ui.painter().text(
                Pos2::new(rect.left() + label_galley.size().x + gap, cy),
                Align2::LEFT_CENTER,
                self.value,
                value_font,
                tokens.colors.text.primary,
            );
        }

        response
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};
    use luracs_ui_theme::{Brightness, Scheme, TypeTokens, apply_tokens_to_ctx, resolve_tokens};

    use super::*;

    #[test]
    fn bar_kind_menu_and_options_heights_scale_with_typography() {
        let mut tokens = resolve_tokens(Scheme::Flat, Brightness::MediumDark);
        assert_eq!(Bar::new("m", BarKind::Menu).height(&tokens), 26.0);
        assert_eq!(Bar::new("o", BarKind::Options).height(&tokens), 36.0);

        tokens.typography = TypeTokens::from_base(24.0);
        assert_eq!(Bar::new("m", BarKind::Menu).height(&tokens), 36.0);
        assert_eq!(Bar::new("o", BarKind::Options).height(&tokens), 40.0);
    }

    #[test]
    fn status_pill_clickable_vs_static_role_click_height_and_disabled() {
        #[derive(Default)]
        struct State {
            font_size: f32,
            enabled: bool,
            static_clicked: bool,
            clickable_clicked: bool,
            static_height: f32,
            clickable_height: f32,
        }

        let mut harness = Harness::builder()
            .with_size(egui::vec2(400.0, 120.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    let tokens = resolve_tokens(Scheme::Flat, Brightness::MediumDark);
                    apply_tokens_to_ctx(ui.ctx(), &tokens, st.font_size);
                    egui::CentralPanel::default().show(ui, |ui| {
                        ui.add_enabled_ui(st.enabled, |ui| {
                            ui.horizontal(|ui| {
                                let s = StatusPill::new("Static Pill")
                                    .dot(tokens.colors.status.success)
                                    .show(ui);
                                st.static_height = s.rect.height();
                                if s.clicked() {
                                    st.static_clicked = true;
                                }

                                let c = StatusPill::new("0 dev")
                                    .dot(tokens.colors.text.disabled)
                                    .clickable(true)
                                    .show(ui);
                                st.clickable_height = c.rect.height();
                                if c.clicked() {
                                    st.clickable_clicked = true;
                                }
                            });
                        });
                    });
                },
                State {
                    font_size: 13.5,
                    enabled: true,
                    ..Default::default()
                },
            );

        harness.run();

        // Role::Label vs Role::Button and default heights.
        assert_eq!(
            harness.get_by_label("Static Pill").accesskit_node().role(),
            egui::accesskit::Role::Label
        );
        assert_eq!(
            harness.get_by_label("0 dev").accesskit_node().role(),
            egui::accesskit::Role::Button
        );
        assert!(harness.state().static_height >= 18.0);
        assert!(harness.state().clickable_height >= 22.0);
        assert!(
            harness.state().clickable_height > harness.state().static_height,
            "clickable pill ({}) should be taller than static pill ({})",
            harness.state().clickable_height,
            harness.state().static_height
        );

        // Clicking clickable pill emits click; static pill does not.
        harness.get_by_label("Static Pill").click();
        harness.run();
        assert!(!harness.state().static_clicked);

        harness.get_by_label("0 dev").click();
        harness.run();
        assert!(harness.state().clickable_clicked);

        // Scaling at 24 pt font increases both heights.
        let prev_static_h = harness.state().static_height;
        let prev_clickable_h = harness.state().clickable_height;
        harness.state_mut().font_size = 24.0;
        harness.run();
        assert!(harness.state().static_height > prev_static_h);
        assert!(harness.state().clickable_height > prev_clickable_h);

        // Disabled state marks node disabled and suppresses clicks.
        harness.state_mut().enabled = false;
        harness.state_mut().clickable_clicked = false;
        harness.run();
        assert!(harness.get_by_label("0 dev").accesskit_node().is_disabled());
        harness.get_by_label("0 dev").click();
        harness.run();
        assert!(!harness.state().clickable_clicked);
    }
}
