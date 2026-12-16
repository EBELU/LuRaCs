//! Craft vertical `ToolRail` (`40 px` wide chrome rail with 18 px vector icons and 2 px left accent bar).

use egui::{CornerRadius, Id, Pos2, Rect, Response, Sense, Ui, Vec2};
use luracs_ui_theme::tokens_from_ctx;

use crate::icons::{IconId, paint_icon};

/// A single item displayed on a [`ToolRail`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RailItem {
    /// Stable identifier returned in [`RailOutput::clicked`] when the item is activated.
    pub id: String,
    /// Vector icon rendered centered inside the rail slot.
    pub icon: IconId,
    /// Accessible name and hover tooltip text for the rail button.
    pub label: String,
    /// Whether this item is currently active (renders selected fill and 2 pt left accent bar).
    pub active: bool,
}

/// Output produced by [`ToolRail::show`].
#[derive(Debug)]
pub struct RailOutput {
    /// `id` of the item clicked during this frame, if any.
    pub clicked: Option<String>,
    /// Overall rail response.
    pub response: Response,
}

/// Vertical Craft chrome rail (`40 px` default width) with top and bottom utility sections.
#[derive(Clone, Debug)]
pub struct ToolRail<'a> {
    id: Id,
    width: f32,
    top_items: &'a [RailItem],
    bottom_items: &'a [RailItem],
}

fn paint_rail_item(
    ui: &Ui,
    id: Id,
    slot: Rect,
    item: &RailItem,
    tokens: &luracs_ui_theme::Tokens,
    overall: &mut Response,
) -> Option<String> {
    let resp = ui
        .interact(slot, id, Sense::click())
        .on_hover_text(&item.label);
    resp.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &item.label)
    });
    let clicked = resp.clicked().then(|| item.id.clone());

    if ui.is_rect_visible(slot) {
        let hovered = resp.hovered();
        let pressed = resp.is_pointer_button_down_on();
        let bg_rect = slot.shrink2(Vec2::new(4.0, 2.0));
        let cr = CornerRadius::same(tokens.shape.control_radius.round().clamp(0.0, 255.0) as u8);

        if pressed {
            ui.painter()
                .rect_filled(bg_rect, cr, tokens.colors.state.pressed);
        } else if hovered {
            ui.painter()
                .rect_filled(bg_rect, cr, tokens.colors.state.hover);
        } else if item.active {
            ui.painter()
                .rect_filled(bg_rect, cr, tokens.colors.accent.selected);
        }

        if item.active {
            let bar = Rect::from_min_max(
                Pos2::new(slot.left(), slot.top() + 6.0),
                Pos2::new(slot.left() + 2.0, slot.bottom() - 6.0),
            );
            ui.painter()
                .rect_filled(bar, CornerRadius::ZERO, tokens.colors.accent.accent);
        }

        let icon_color = if item.active {
            tokens.colors.accent.accent
        } else if hovered {
            tokens.colors.text.primary
        } else {
            tokens.colors.text.muted
        };

        let icon_rect = Rect::from_center_size(slot.center(), Vec2::splat(ToolRail::ICON_SIZE));
        paint_icon(ui.painter(), icon_rect, item.icon, icon_color);
    }

    *overall = overall.union(resp);
    clicked
}

impl RailItem {
    /// Sets whether this item is currently active.
    #[must_use]
    pub const fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    /// Creates an inactive rail item.
    #[must_use]
    pub fn new(id: impl Into<String>, icon: IconId, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            icon,
            label: label.into(),
            active: false,
        }
    }
}

impl<'a> ToolRail<'a> {
    /// Default Craft rail width in logical points.
    pub const DEFAULT_WIDTH: f32 = 40.0;
    /// Default vector icon size inside each rail slot.
    pub const ICON_SIZE: f32 = 18.0;

    /// Creates a new [`ToolRail`] with top and bottom sections.
    #[must_use]
    pub fn new(
        id_salt: impl std::hash::Hash + std::fmt::Debug,
        top_items: &'a [RailItem],
        bottom_items: &'a [RailItem],
    ) -> Self {
        Self {
            id: Id::unique(id_salt),
            width: Self::DEFAULT_WIDTH,
            top_items,
            bottom_items,
        }
    }

    /// Renders the vertical rail into `ui`.
    pub fn show(self, ui: &mut Ui) -> RailOutput {
        let tokens = tokens_from_ctx(ui.ctx());
        let height = ui.available_height().max(1.0);
        let (rail_rect, mut rail_resp) =
            ui.allocate_exact_size(Vec2::new(self.width, height), Sense::hover());

        if ui.is_rect_visible(rail_rect) {
            ui.painter()
                .rect_filled(rail_rect, CornerRadius::ZERO, tokens.colors.surface.chrome);
            let divider = Rect::from_min_max(
                Pos2::new(rail_rect.right() - 1.0, rail_rect.top()),
                rail_rect.max,
            );
            ui.painter()
                .rect_filled(divider, CornerRadius::ZERO, tokens.colors.line.divider);
        }

        let mut clicked = None;
        let slot_h = 36.0;
        let gap = 4.0;
        let top_pad = 6.0;

        let base_id = ui.make_persistent_id(self.id);

        // Top section items.
        let mut y = rail_rect.top() + top_pad;
        for (idx, item) in self.top_items.iter().enumerate() {
            let slot = Rect::from_min_size(
                Pos2::new(rail_rect.left(), y),
                Vec2::new(self.width - 1.0, slot_h),
            );
            y += slot_h + gap;
            if let Some(id) = paint_rail_item(
                ui,
                base_id.with(("top", idx, &item.id)),
                slot,
                item,
                &tokens,
                &mut rail_resp,
            ) {
                clicked = Some(id);
            }
        }

        // INVARIANT: Anchor bottom utility items upward while clamping below `y + gap` so
        // top and bottom rail sections never overlap on short viewports.
        let bottom_total = if self.bottom_items.is_empty() {
            0.0
        } else {
            (self.bottom_items.len() as f32).mul_add(slot_h + gap, -gap) + top_pad
        };
        let mut bottom_y = (rail_rect.bottom() - bottom_total).max(y + gap);
        for (idx, item) in self.bottom_items.iter().enumerate() {
            let slot = Rect::from_min_size(
                Pos2::new(rail_rect.left(), bottom_y),
                Vec2::new(self.width - 1.0, slot_h),
            );
            bottom_y += slot_h + gap;
            if let Some(id) = paint_rail_item(
                ui,
                base_id.with(("bottom", idx, &item.id)),
                slot,
                item,
                &tokens,
                &mut rail_resp,
            ) {
                clicked = Some(id);
            }
        }

        RailOutput {
            clicked,
            response: rail_resp,
        }
    }

    /// Overrides the rail width in logical points (default `40.0`).
    #[must_use]
    pub const fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }
}
