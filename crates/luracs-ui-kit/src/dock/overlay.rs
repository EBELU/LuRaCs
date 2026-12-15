//! Drag state, strip hit-testing, group drag ghost pills, and drop overlays.

use egui::{Color32, CornerRadius, FontId, Pos2, Rect, Stroke, StrokeKind, Vec2};
use luracs_ui_theme::Tokens;

pub(super) use crate::dock::drop::paint_drop_overlay;
use crate::dock::workspace::LeafId;

#[derive(Clone)]
pub(super) enum DragKind<K> {
    SingleTab {
        tab: K,
        source_index: usize,
        is_sole_tab: bool,
    },
    WholeGroup {
        from_floating: bool,
        grab_offset: Vec2,
        origin_pos: Pos2,
        ghost_label: String,
    },
}

#[derive(Clone)]
pub(super) struct ActiveDrag<K> {
    pub(super) source_leaf: LeafId,
    pub(super) kind: DragKind<K>,
    pub(super) pointer: Pos2,
}

pub(super) struct StripTarget {
    pub(super) leaf_id: LeafId,
    pub(super) strip_rect: Rect,
    pub(super) visible_start: usize,
    pub(super) tab_rects: Vec<Rect>,
}

pub(super) struct FloatingTarget {
    pub(super) layer_id: egui::LayerId,
    pub(super) full_rect: Rect,
    pub(super) strip: StripTarget,
}

pub(super) enum StripLookup<'a> {
    Hit(&'a StripTarget),
    OccludedByFloating,
    Miss,
}

pub(super) fn empty_root_center_drop_rect(dock_rect: Rect) -> Rect {
    let size = Vec2::new(
        (dock_rect.width() * 0.35)
            .clamp(100.0, 180.0)
            .min(dock_rect.width()),
        (dock_rect.height() * 0.35)
            .clamp(80.0, 140.0)
            .min(dock_rect.height()),
    );
    Rect::from_center_size(dock_rect.center(), size)
}

pub(super) fn group_ghost_label(active_title: &str, tab_count: usize) -> String {
    if tab_count > 1 {
        format!("{active_title} (+{})", tab_count - 1)
    } else {
        active_title.to_owned()
    }
}

fn layout_truncated_ghost(
    painter: &egui::Painter,
    label: &str,
    font: &FontId,
    color: Color32,
    max_width: f32,
) -> std::sync::Arc<egui::Galley> {
    let full = painter.layout_no_wrap(label.to_owned(), font.clone(), color);
    if full.size().x <= max_width {
        return full;
    }
    let chars: Vec<char> = label.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let candidate: String = chars[..mid].iter().chain(std::iter::once(&'…')).collect();
        let w = painter.layout_no_wrap(candidate, font.clone(), color).size().x;
        if w <= max_width {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let truncated: String = chars[..lo].iter().chain(std::iter::once(&'…')).collect();
    painter.layout_no_wrap(truncated, font.clone(), color)
}

pub(super) fn paint_group_drag_ghost(
    painter: &egui::Painter,
    viewport: Rect,
    pointer: Pos2,
    label: &str,
    tokens: &Tokens,
) {
    let font = FontId::proportional(tokens.typography.small);
    let galley = layout_truncated_ghost(painter, label, &font, tokens.colors.text.primary, 220.0);
    let pad_x = tokens.size.pad_md;
    let pad_y = 4.0;
    let size = Vec2::new(
        2.0f32.mul_add(pad_x, galley.size().x).max(48.0),
        2.0f32.mul_add(pad_y, galley.size().y).max(22.0),
    );
    let max_x = (viewport.right() - size.x).max(viewport.left());
    let max_y = (viewport.bottom() - size.y).max(viewport.top());
    let origin = Pos2::new(
        (pointer.x + 14.0).clamp(viewport.left(), max_x),
        (pointer.y + 12.0).clamp(viewport.top(), max_y),
    );
    let pill_rect = Rect::from_min_size(origin, size);
    let cr = CornerRadius::same(
        tokens
            .shape
            .control_radius
            .round()
            .clamp(0.0, 255.0) as u8,
    );
    let bg = Color32::from_rgba_unmultiplied(
        tokens.colors.surface.chrome.r(),
        tokens.colors.surface.chrome.g(),
        tokens.colors.surface.chrome.b(),
        235,
    );
    painter.rect_filled(pill_rect, cr, bg);
    painter.rect_stroke(
        pill_rect,
        cr,
        Stroke::new(tokens.shape.stroke_width, tokens.colors.accent.accent),
        StrokeKind::Inside,
    );
    let text_pos = Pos2::new(
        pill_rect.left() + pad_x,
        galley.size().y.mul_add(-0.5, pill_rect.center().y),
    );
    painter.galley(text_pos, galley, tokens.colors.text.primary);
}

fn strip_hit_rect(strip_rect: Rect) -> Rect {
    // Expand downward only (+2 px) so we never cross 1 px upward across a vertical splitter
    // into the upper leaf's body.
    Rect::from_min_max(
        strip_rect.min,
        Pos2::new(strip_rect.max.x, strip_rect.max.y + 2.0),
    )
}

pub(super) fn find_strip_hit<'a>(
    ctx: &egui::Context,
    docked_strips: &'a [StripTarget],
    floating_targets: &'a [FloatingTarget],
    pointer: Pos2,
    ignore_floating: Option<LeafId>,
) -> StripLookup<'a> {
    // 1. Check the actual front-most egui layer at `pointer` first so floating z-order and
    //    floating-body occlusion are respected strictly.
    if let Some(top_layer) = ctx.layer_id_at(pointer)
        && let Some(fw) = floating_targets
            .iter()
            .find(|fw| fw.layer_id == top_layer && ignore_floating != Some(fw.strip.leaf_id))
    {
        return if strip_hit_rect(fw.strip.strip_rect).contains(pointer) {
            StripLookup::Hit(&fw.strip)
        } else {
            StripLookup::OccludedByFloating
        };
    }

    // 2. When the front-most layer is the ignored floating window (or freshly spawned before
    //    `layer_id_at` indexes it), walk egui's live z-order stack from front to back so
    //    overlapping non-ignored floating windows respect dynamic z-order.
    let layer_order: Vec<egui::LayerId> = ctx.memory(|m| m.layer_ids().collect());
    for layer_id in layer_order.into_iter().rev() {
        if let Some(fw) = floating_targets.iter().find(|fw| {
            fw.layer_id == layer_id
                && ignore_floating != Some(fw.strip.leaf_id)
                && fw.full_rect.contains(pointer)
        }) {
            return if strip_hit_rect(fw.strip.strip_rect).contains(pointer) {
                StripLookup::Hit(&fw.strip)
            } else {
                StripLookup::OccludedByFloating
            };
        }
    }

    // 3. Final fallback for floating windows not yet recorded in `areas().order()`.
    if let Some(fw) = floating_targets
        .iter()
        .rev()
        .find(|fw| ignore_floating != Some(fw.strip.leaf_id) && fw.full_rect.contains(pointer))
    {
        return if strip_hit_rect(fw.strip.strip_rect).contains(pointer) {
            StripLookup::Hit(&fw.strip)
        } else {
            StripLookup::OccludedByFloating
        };
    }

    // 4. No other floating window covers `pointer`: hit-test docked tab strips.
    docked_strips
        .iter()
        .find(|s| strip_hit_rect(s.strip_rect).contains(pointer))
        .map_or(StripLookup::Miss, StripLookup::Hit)
}
