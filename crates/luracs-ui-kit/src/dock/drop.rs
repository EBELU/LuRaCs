//! Split axis, 5-zone drop targets, hit testing, and translucent drop preview painting.

use egui::{Color32, CornerRadius, Painter, Pos2, Rect, Stroke, StrokeKind, Vec2};
use luracs_ui_theme::Tokens;
use serde::{Deserialize, Serialize};

/// Orientation of a binary split inside [`super::DockNode::Split`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SplitAxis {
    /// Side-by-side (`first` on left, `second` on right).
    Horizontal,
    /// Stacked (`first` on top, `second` on bottom).
    Vertical,
}

/// 5-zone drop target within a dock leaf.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DropZone {
    /// Merge as a tab inside the target leaf.
    Center,
    /// Split target leaf horizontally, placing dragged tab on the left.
    Left,
    /// Split target leaf horizontally, placing dragged tab on the right.
    Right,
    /// Split target leaf vertically, placing dragged tab on top.
    Top,
    /// Split target leaf vertically, placing dragged tab on bottom.
    Bottom,
}

/// Determine which [`DropZone`] of `rect` contains `pos`, or `None` if outside `rect`.
#[must_use]
pub fn drop_zone_for_point(rect: Rect, pos: Pos2) -> Option<DropZone> {
    if !rect.contains(pos) || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return None;
    }

    let nx = (pos.x - rect.left()) / rect.width();
    let ny = (pos.y - rect.top()) / rect.height();
    let edge = 0.25;

    let dl = nx;
    let dr = 1.0 - nx;
    let dt = ny;
    let db = 1.0 - ny;
    let min_edge = dl.min(dr).min(dt).min(db);

    if min_edge >= edge {
        Some(DropZone::Center)
    } else if (min_edge - dl).abs() < f32::EPSILON {
        Some(DropZone::Left)
    } else if (min_edge - dr).abs() < f32::EPSILON {
        Some(DropZone::Right)
    } else if (min_edge - dt).abs() < f32::EPSILON {
        Some(DropZone::Top)
    } else {
        Some(DropZone::Bottom)
    }
}

/// Compute the translucent preview [`Rect`] for a [`DropZone`] inside `rect`.
#[must_use]
pub fn drop_preview_rect(rect: Rect, zone: DropZone) -> Rect {
    let mid_x = rect.center().x;
    let mid_y = rect.center().y;
    match zone {
        DropZone::Center => rect.shrink(2.0),
        DropZone::Left => Rect::from_min_max(rect.min, Pos2::new(mid_x, rect.bottom())),
        DropZone::Right => Rect::from_min_max(Pos2::new(mid_x, rect.top()), rect.max),
        DropZone::Top => Rect::from_min_max(rect.min, Pos2::new(rect.right(), mid_y)),
        DropZone::Bottom => Rect::from_min_max(Pos2::new(rect.left(), mid_y), rect.max),
    }
}

/// Paint a translucent Craft drop preview and 5-zone compass over `rect`.
pub fn paint_drop_overlay(
    painter: &Painter,
    rect: Rect,
    hovered_zone: Option<DropZone>,
    tokens: &Tokens,
) {
    let accent = tokens.colors.accent.accent;

    if let Some(zone) = hovered_zone {
        let preview = drop_preview_rect(rect, zone);
        let fill = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 44);
        painter.rect_filled(preview, CornerRadius::ZERO, fill);
        painter.rect_stroke(
            preview,
            CornerRadius::ZERO,
            Stroke::new(2.0, accent),
            StrokeKind::Inside,
        );
    }

    // Compact 5-zone compass in the center of the hovered leaf.
    let c = rect.center();
    let cell = 20.0;
    let gap = 4.0;
    let step = cell + gap;
    let zones = [
        (DropZone::Center, c),
        (DropZone::Left, Pos2::new(c.x - step, c.y)),
        (DropZone::Right, Pos2::new(c.x + step, c.y)),
        (DropZone::Top, Pos2::new(c.x, c.y - step)),
        (DropZone::Bottom, Pos2::new(c.x, c.y + step)),
    ];

    for (zone, center) in zones {
        let cell_rect = Rect::from_center_size(center, Vec2::splat(cell));
        let active = hovered_zone == Some(zone);
        let bg = if active {
            accent
        } else {
            Color32::from_rgba_unmultiplied(
                tokens.colors.surface.chrome.r(),
                tokens.colors.surface.chrome.g(),
                tokens.colors.surface.chrome.b(),
                220,
            )
        };
        let border = if active {
            tokens.colors.text.on_accent
        } else {
            tokens.colors.line.border
        };
        painter.rect_filled(cell_rect, CornerRadius::same(3), bg);
        painter.rect_stroke(
            cell_rect,
            CornerRadius::same(3),
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );
    }
}
