//! Craft top-level desktop shell (`AppShell`) composing optional top `Options` bar,
//! optional left `ToolRail`, central body, and optional bottom `Status` bar.

use std::fmt;

use egui::{Align, CornerRadius, Id, Layout, Pos2, Rect, Ui, UiBuilder, Vec2};
use luracs_ui_theme::tokens_from_ctx;

use crate::bars::{Bar, BarKind};
use crate::rail::{RailItem, ToolRail};

/// Output returned by [`AppShell::show`].
#[derive(Debug)]
pub struct AppShellOutput<R> {
    /// Value returned by the central body closure.
    pub inner: R,
    /// `id` of the [`ToolRail`] item clicked this frame, if any.
    pub rail_clicked: Option<String>,
}

type BarSlotFn<'a> = Box<dyn FnOnce(&mut Ui) + 'a>;

/// Clean Craft desktop shell combining optional top `Bar(Options)`, optional left `ToolRail`,
/// central body (e.g. `DockArea`), and optional bottom `Bar(Status)`.
pub struct AppShell<'a> {
    id: Id,
    rail_width: f32,
    options_bar: Option<BarSlotFn<'a>>,
    status_bar: Option<BarSlotFn<'a>>,
    rail: Option<(&'a [RailItem], &'a [RailItem])>,
}

impl fmt::Debug for AppShell<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppShell")
            .field("id", &self.id)
            .field("rail_width", &self.rail_width)
            .field("has_options_bar", &self.options_bar.is_some())
            .field("has_status_bar", &self.status_bar.is_some())
            .field("has_rail", &self.rail.is_some())
            .finish()
    }
}

impl<'a> AppShell<'a> {
    /// Create a new [`AppShell`] keyed by `id_salt`.
    #[must_use]
    pub fn new(id_salt: impl std::hash::Hash + std::fmt::Debug) -> Self {
        Self {
            id: Id::unique(id_salt),
            rail_width: ToolRail::DEFAULT_WIDTH,
            options_bar: None,
            status_bar: None,
            rail: None,
        }
    }

    /// Override the left [`ToolRail`] width (default `40.0 px`).
    #[must_use]
    pub const fn rail_width(mut self, width: f32) -> Self {
        self.rail_width = width;
        self
    }

    /// Attach a top `36 px` Craft [`BarKind::Options`] bar.
    #[must_use]
    pub fn options_bar(mut self, content: impl FnOnce(&mut Ui) + 'a) -> Self {
        self.options_bar = Some(Box::new(content));
        self
    }

    /// Attach a bottom `24 px` Craft [`BarKind::Status`] bar.
    #[must_use]
    pub fn status_bar(mut self, content: impl FnOnce(&mut Ui) + 'a) -> Self {
        self.status_bar = Some(Box::new(content));
        self
    }

    /// Attach a left vertical [`ToolRail`] with top and bottom sections.
    #[must_use]
    pub const fn tool_rail(
        mut self,
        top_items: &'a [RailItem],
        bottom_items: &'a [RailItem],
    ) -> Self {
        self.rail = Some((top_items, bottom_items));
        self
    }

    /// Render the shell into `ui`, filling `ui.available_rect_before_wrap()`.
    pub fn show<R>(self, ui: &mut Ui, body: impl FnOnce(&mut Ui) -> R) -> AppShellOutput<R> {
        let tokens = tokens_from_ctx(ui.ctx());
        let full_rect = ui.available_rect_before_wrap();
        ui.allocate_rect(full_rect, egui::Sense::hover());

        ui.painter()
            .rect_filled(full_rect, CornerRadius::ZERO, tokens.colors.surface.panel);

        let top_h = if self.options_bar.is_some() {
            tokens.size.bar_height
        } else {
            0.0
        };
        let bottom_h = if self.status_bar.is_some() {
            tokens.size.status_height
        } else {
            0.0
        };
        let left_w = if self.rail.is_some() {
            self.rail_width
        } else {
            0.0
        };

        // 1. Optional top Options bar.
        if let Some(options_fn) = self.options_bar {
            let top_rect = Rect::from_min_size(full_rect.min, Vec2::new(full_rect.width(), top_h));
            let mut top_ui = ui.new_child(
                UiBuilder::new()
                    .id_salt(self.id.with("options_bar"))
                    .max_rect(top_rect)
                    .layout(Layout::top_down(Align::Min)),
            );
            Bar::new(self.id.with("bar_options"), BarKind::Options).show(&mut top_ui, options_fn);
        }

        // Middle band between top and bottom bars.
        let mid_top = full_rect.top() + top_h;
        let mid_bottom = (full_rect.bottom() - bottom_h).max(mid_top);
        let mid_h = (mid_bottom - mid_top).max(0.0);

        // 2. Optional left ToolRail.
        let rail_clicked = if let Some((top_items, bottom_items)) = self.rail {
            let rail_rect =
                Rect::from_min_size(Pos2::new(full_rect.left(), mid_top), Vec2::new(left_w, mid_h));
            let mut rail_ui = ui.new_child(
                UiBuilder::new()
                    .id_salt(self.id.with("tool_rail"))
                    .max_rect(rail_rect)
                    .layout(Layout::top_down(Align::Min)),
            );
            ToolRail::new(self.id.with("rail"), top_items, bottom_items)
                .width(self.rail_width)
                .show(&mut rail_ui)
                .clicked
        } else {
            None
        };

        // 3. Central body region.
        let body_rect = Rect::from_min_max(
            Pos2::new((full_rect.left() + left_w).min(full_rect.right()), mid_top),
            Pos2::new(full_rect.right(), mid_bottom),
        );
        let mut body_ui = ui.new_child(
            UiBuilder::new()
                .id_salt(self.id.with("body"))
                .max_rect(body_rect)
                .layout(Layout::top_down(Align::Min)),
        );
        let inner = body(&mut body_ui);

        // 4. Optional bottom Status bar.
        if let Some(status_fn) = self.status_bar {
            let bottom_rect = Rect::from_min_size(
                Pos2::new(full_rect.left(), mid_bottom),
                Vec2::new(full_rect.width(), bottom_h),
            );
            let mut status_ui = ui.new_child(
                UiBuilder::new()
                    .id_salt(self.id.with("status_bar"))
                    .max_rect(bottom_rect)
                    .layout(Layout::top_down(Align::Min)),
            );
            Bar::new(self.id.with("bar_status"), BarKind::Status).show(&mut status_ui, status_fn);
        }

        AppShellOutput {
            inner,
            rail_clicked,
        }
    }
}
