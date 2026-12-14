//! Craft collapsible inspector sections (`Section` and `SectionStack`).
//!
//! Uses custom-painted vector chevrons (`ChevronRight`/`ChevronDown`) and crisp 1 px hairline rules
//! instead of default `egui::CollapsingHeader` triangles.

use egui::{Align2, CornerRadius, FontId, Id, Pos2, Rect, Response, Sense, Ui, Vec2};
use luracs_ui_theme::tokens_from_ctx;

use crate::icons::{IconId, paint_icon};

/// Output returned by [`Section::show`].
#[derive(Debug)]
pub struct SectionResponse<R> {
    /// Header click response.
    pub header_response: Response,
    /// Whether the section is currently expanded.
    pub open: bool,
    /// Inner body output when expanded.
    pub body_returned: Option<R>,
}

/// Craft collapsible inspector section with vector chevron, uppercase header, and hairline rule.
#[derive(Clone, Debug)]
pub struct Section {
    id: Id,
    title: String,
    default_open: bool,
    show_divider: bool,
}

impl Section {
    /// Create a collapsible section keyed by `id_salt` with display `title`.
    #[must_use]
    pub fn new(
        id_salt: impl std::hash::Hash + std::fmt::Debug,
        title: impl Into<String>,
    ) -> Self {
        Self {
            id: Id::unique(id_salt),
            title: title.into(),
            default_open: true,
            show_divider: true,
        }
    }

    /// Set whether the section starts expanded on first frame (default `true`).
    #[must_use]
    pub const fn default_open(mut self, open: bool) -> Self {
        self.default_open = open;
        self
    }

    /// Control whether a 1 px hairline divider is painted above the header (default `true`).
    #[must_use]
    pub const fn divider(mut self, show: bool) -> Self {
        self.show_divider = show;
        self
    }

    /// Render the section into `ui`.
    pub fn show<R>(
        self,
        ui: &mut Ui,
        add_body: impl FnOnce(&mut Ui) -> R,
    ) -> SectionResponse<R> {
        let tokens = tokens_from_ctx(ui.ctx());
        let state_id = ui.make_persistent_id(self.id).with("craft_section_open");
        let mut open = ui
            .ctx()
            .data_mut(|d| d.get_temp::<bool>(state_id).unwrap_or(self.default_open));

        let width = ui.available_width().max(1.0);
        if self.show_divider {
            let (line_rect, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), Sense::hover());
            if ui.is_rect_visible(line_rect) {
                ui.painter().rect_filled(
                    line_rect,
                    CornerRadius::ZERO,
                    tokens.colors.line.divider,
                );
            }
        }

        let header_h = 26.0f32.max(tokens.typography.small + 10.0);
        let (header_rect, header_response) =
            ui.allocate_exact_size(Vec2::new(width, header_h), Sense::click());
        header_response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &self.title)
        });

        if header_response.clicked() {
            open = !open;
            ui.ctx().data_mut(|d| d.insert_temp(state_id, open));
        }

        if ui.is_rect_visible(header_rect) {
            if header_response.is_pointer_button_down_on() {
                ui.painter().rect_filled(
                    header_rect,
                    CornerRadius::ZERO,
                    tokens.colors.state.pressed,
                );
            } else if header_response.hovered() {
                ui.painter().rect_filled(
                    header_rect,
                    CornerRadius::ZERO,
                    tokens.colors.state.hover,
                );
            }

            let chevron = if open {
                IconId::ChevronDown
            } else {
                IconId::ChevronRight
            };
            let chevron_rect = Rect::from_center_size(
                Pos2::new(header_rect.left() + 12.0, header_rect.center().y),
                Vec2::splat(12.0),
            );
            let fg = if header_response.hovered() || open {
                tokens.colors.text.primary
            } else {
                tokens.colors.text.muted
            };
            paint_icon(ui.painter(), chevron_rect, chevron, fg);

            let label = self.title.to_uppercase();
            let font = FontId::proportional((tokens.typography.small).max(10.5));
            ui.painter().text(
                Pos2::new(header_rect.left() + 24.0, header_rect.center().y),
                Align2::LEFT_CENTER,
                label,
                font,
                fg,
            );
        }

        let body_returned = if open {
            let pad_x = tokens.size.pad_md;
            let pad_y = tokens.size.pad_sm;
            let res = egui::Frame::NONE
                .inner_margin(egui::Margin {
                    left: pad_x as i8,
                    right: pad_x as i8,
                    top: pad_y as i8,
                    bottom: (pad_y + 2.0) as i8,
                })
                .show(ui, add_body);
            Some(res.inner)
        } else {
            None
        };

        SectionResponse {
            header_response,
            open,
            body_returned,
        }
    }
}

/// Vertical container for a stack of Craft [`Section`]s with consistent spacing.
#[derive(Clone, Copy, Debug)]
pub struct SectionStack {
    id: Id,
}

impl SectionStack {
    /// Create a new [`SectionStack`] keyed by `id_salt`.
    #[must_use]
    pub fn new(id_salt: impl std::hash::Hash + std::fmt::Debug) -> Self {
        Self {
            id: Id::unique(id_salt),
        }
    }

    /// Render the stack container into `ui`.
    pub fn show<R>(self, ui: &mut Ui, add_sections: impl FnOnce(&mut Ui) -> R) -> R {
        ui.push_id(self.id, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            add_sections(ui)
        })
        .inner
    }
}
