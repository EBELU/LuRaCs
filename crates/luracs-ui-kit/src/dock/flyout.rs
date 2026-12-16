//! Collapsed vertical dock strips and transient flyout overlay panes.

use std::hash::Hash;

use egui::{
    Align, Area, CornerRadius, CursorIcon, FontId, Id, Layout, Order, Pos2, Rect, ScrollArea,
    Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};
use luracs_ui_theme::Tokens;

use super::area::{DockAction, DockTabViewer, hash_tab};
use crate::dock::workspace::{
    DEFAULT_FLYOUT_WIDTH, DockNode, DockWorkspace, MAX_FLYOUT_WIDTH, MIN_FLYOUT_WIDTH,
};
use crate::icons::{IconId, icon_rect_in, paint_icon};
use crate::tabs::{CollapseSide, TabStrip};
use crate::widgets::{Divider, IconButton};

/// Hit strip width for resizing a Craft flyout overlay in logical points.
const FLYOUT_RESIZE_HIT_WIDTH: f32 = 6.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ActiveFlyout<K> {
    pub(super) side: CollapseSide,
    pub(super) tab: K,
}

fn find_tab_mut<'a, K: PartialEq>(node: &'a mut DockNode<K>, target: &K) -> Option<&'a mut K> {
    match node {
        DockNode::Empty => None,
        DockNode::Leaf { tabs, .. } => tabs.iter_mut().find(|t| *t == target),
        DockNode::Split { first, second, .. } => {
            find_tab_mut(first, target).or_else(|| find_tab_mut(second, target))
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_collapsed_strip<K, V>(
    ui: &mut Ui,
    dock_id: Id,
    side: CollapseSide,
    strip_rect: Rect,
    tabs: &[K],
    allow_interact: bool,
    tokens: &Tokens,
    viewer: &mut V,
    active_flyout: &mut Option<ActiveFlyout<K>>,
    actions: &mut Vec<DockAction<K>>,
) -> bool
where
    K: Clone + PartialEq + Eq + Hash + Send + Sync + 'static,
    V: DockTabViewer<Tab = K>,
{
    ui.painter()
        .rect_filled(strip_rect, CornerRadius::ZERO, tokens.colors.surface.chrome);
    let inner_border = match side {
        CollapseSide::Left => Rect::from_min_max(
            Pos2::new(strip_rect.right() - 1.0, strip_rect.top()),
            strip_rect.max,
        ),
        CollapseSide::Right => Rect::from_min_max(
            strip_rect.min,
            Pos2::new(strip_rect.left() + 1.0, strip_rect.bottom()),
        ),
    };
    ui.painter()
        .rect_filled(inner_border, CornerRadius::ZERO, tokens.colors.line.border);

    let mut strip_ui = ui.new_child(
        UiBuilder::new()
            .id_salt(dock_id.with(("collapsed_strip", side)))
            .max_rect(strip_rect)
            .layout(Layout::top_down(Align::Center)),
    );
    strip_ui.set_clip_rect(strip_rect);
    strip_ui.spacing_mut().item_spacing = Vec2::new(0.0, 4.0);
    strip_ui.add_space(4.0);

    let (expand_icon, expand_tooltip) = match side {
        CollapseSide::Left => (IconId::ChevronsRight, "Expand left panel"),
        CollapseSide::Right => (IconId::ChevronsLeft, "Expand right panel"),
    };
    if IconButton::new(expand_icon)
        .size(28.0)
        .tooltip(expand_tooltip)
        .enabled(allow_interact)
        .show(&mut strip_ui)
        .clicked()
    {
        actions.push(DockAction::ExpandSide(side));
        if active_flyout.as_ref().is_some_and(|f| f.side == side) {
            *active_flyout = None;
        }
    }

    Divider::horizontal().show(&mut strip_ui);

    let mut toggled = false;
    ScrollArea::vertical()
        .id_salt(dock_id.with(("collapsed_strip_scroll", side)))
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .show(&mut strip_ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(0.0, 4.0);
            for tab in tabs {
                let icon = viewer.icon(tab).unwrap_or(IconId::Layers);
                let title = viewer.title(tab);
                let is_open = active_flyout
                    .as_ref()
                    .is_some_and(|f| f.side == side && &f.tab == tab);
                if IconButton::new(icon)
                    .size(28.0)
                    .active(is_open)
                    .tooltip(title)
                    .enabled(allow_interact)
                    .show(ui)
                    .clicked()
                {
                    toggled = true;
                    if is_open {
                        *active_flyout = None;
                    } else {
                        *active_flyout = Some(ActiveFlyout {
                            side,
                            tab: tab.clone(),
                        });
                    }
                }
            }
        });

    toggled
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_flyout<K, V>(
    ui: &Ui,
    dock_id: Id,
    flyout: &ActiveFlyout<K>,
    dock_rect: Rect,
    strip_rect: Rect,
    occupied_strips_w: f32,
    toggled_this_frame: bool,
    any_popup_was_open: bool,
    tokens: &Tokens,
    workspace: &mut DockWorkspace<K>,
    viewer: &mut V,
    actions: &mut Vec<DockAction<K>>,
) -> bool
where
    K: Clone + PartialEq + Eq + Hash + Send + Sync + 'static,
    V: DockTabViewer<Tab = K>,
{
    let avail = (dock_rect.width() - occupied_strips_w).max(1.0);
    let upper_cap = MAX_FLYOUT_WIDTH.min(avail);
    let min_w = MIN_FLYOUT_WIDTH.min(upper_cap);
    let max_w = (dock_rect.width() * 0.6).clamp(min_w, upper_cap);
    let raw_w = match flyout.side {
        CollapseSide::Left => workspace.flyout_width_left,
        CollapseSide::Right => workspace.flyout_width_right,
    }
    .unwrap_or(DEFAULT_FLYOUT_WIDTH);
    let flyout_w = raw_w.clamp(min_w, max_w);

    let flyout_rect = match flyout.side {
        CollapseSide::Left => Rect::from_min_max(
            Pos2::new(strip_rect.right(), dock_rect.top()),
            Pos2::new(strip_rect.right() + flyout_w, dock_rect.bottom()),
        ),
        CollapseSide::Right => Rect::from_min_max(
            Pos2::new(strip_rect.left() - flyout_w, dock_rect.top()),
            Pos2::new(strip_rect.left(), dock_rect.bottom()),
        ),
    };

    let mut close_flyout = false;
    let mut expand_side = false;
    let mut flyout_resizing = false;
    let area_id = dock_id.with(("flyout", flyout.side));

    // NOTE: Render flyouts on `Order::Foreground` so they overlay docked leaves and in-app
    // floating windows (`Order::Middle`) without shifting layout geometry.
    Area::new(area_id)
        .order(Order::Foreground)
        .fixed_pos(flyout_rect.min)
        .movable(false)
        .interactable(true)
        .show(ui.ctx(), |ui| {
            let size = flyout_rect.size();
            ui.set_min_size(size);
            ui.set_max_size(size);
            let (panel_rect, _) = ui.allocate_exact_size(size, Sense::hover());

            ui.painter()
                .rect_filled(panel_rect, CornerRadius::ZERO, tokens.colors.surface.panel);
            ui.painter().rect_stroke(
                panel_rect,
                CornerRadius::ZERO,
                Stroke::new(tokens.shape.stroke_width, tokens.colors.line.border),
                StrokeKind::Inside,
            );

            let header_h = TabStrip::height_for_tokens(tokens).min(panel_rect.height());
            let header_rect = Rect::from_min_size(
                Pos2::new(panel_rect.left() + 1.0, panel_rect.top() + 1.0),
                Vec2::new(
                    (panel_rect.width() - 2.0).max(1.0),
                    (header_h - 1.0).max(1.0),
                ),
            );
            ui.painter().rect_filled(
                header_rect,
                CornerRadius::ZERO,
                tokens.colors.surface.chrome,
            );
            let header_bottom = Rect::from_min_max(
                Pos2::new(panel_rect.left(), panel_rect.top() + header_h - 1.0),
                Pos2::new(panel_rect.right(), panel_rect.top() + header_h),
            );
            ui.painter().rect_filled(
                header_bottom,
                CornerRadius::ZERO,
                tokens.colors.line.divider,
            );

            // Header title + expand/close buttons.
            let title = viewer.title(&flyout.tab);
            let icon = viewer.icon(&flyout.tab);
            let mut header_ui = ui.new_child(
                UiBuilder::new()
                    .id_salt(area_id.with("header"))
                    .max_rect(header_rect.shrink2(Vec2::new(6.0, 0.0)))
                    .layout(Layout::left_to_right(Align::Center)),
            );
            header_ui.spacing_mut().item_spacing.x = 4.0;
            if let Some(ic) = icon {
                let (ic_rect, _) = header_ui.allocate_exact_size(Vec2::splat(13.0), Sense::hover());
                paint_icon(
                    header_ui.painter(),
                    icon_rect_in(ic_rect, 13.0),
                    ic,
                    tokens.colors.text.primary,
                );
            }
            let title_max_w = (header_ui.available_width() - 52.0).max(16.0);
            let (title_rect, _) = header_ui
                .allocate_exact_size(Vec2::new(title_max_w, header_rect.height()), Sense::hover());
            header_ui.painter().with_clip_rect(title_rect).text(
                Pos2::new(title_rect.left(), title_rect.center().y),
                egui::Align2::LEFT_CENTER,
                &title,
                FontId::proportional(tokens.typography.small),
                tokens.colors.text.primary,
            );

            header_ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                if IconButton::new(IconId::Close)
                    .size(22.0)
                    .tooltip("Close flyout")
                    .show(ui)
                    .clicked()
                {
                    close_flyout = true;
                }
                let expand_icon = match flyout.side {
                    CollapseSide::Left => IconId::ChevronsRight,
                    CollapseSide::Right => IconId::ChevronsLeft,
                };
                if IconButton::new(expand_icon)
                    .size(22.0)
                    .tooltip("Dock panel back")
                    .show(ui)
                    .clicked()
                {
                    expand_side = true;
                    close_flyout = true;
                }
            });

            // Flyout body (inset 4 px on the resize edge so scrollbars never overlap the handle).
            let (body_left, body_right) = match flyout.side {
                CollapseSide::Left => (panel_rect.left() + 1.0, panel_rect.right() - 4.0),
                CollapseSide::Right => (panel_rect.left() + 4.0, panel_rect.right() - 1.0),
            };
            let body_rect = Rect::from_min_max(
                Pos2::new(body_left, panel_rect.top() + header_h),
                Pos2::new(body_right.max(body_left), panel_rect.bottom() - 1.0),
            );
            if body_rect.width() > 1.0
                && body_rect.height() > 1.0
                && let Some(tab_mut) = find_tab_mut(&mut workspace.root, &flyout.tab)
            {
                let mut body_ui = ui.new_child(
                    UiBuilder::new()
                        .id_salt(area_id.with(("body", hash_tab(tab_mut))))
                        .max_rect(body_rect)
                        .layout(Layout::top_down(Align::Min)),
                );
                body_ui.set_clip_rect(body_rect);
                viewer.ui(&mut body_ui, tab_mut);
            }

            // Resizable inner edge (4 px inward + 2 px outward = 6 px hit strip, clear of body scrollbars).
            let resize_hit_rect = match flyout.side {
                CollapseSide::Left => Rect::from_min_max(
                    Pos2::new(panel_rect.right() - 4.0, panel_rect.top()),
                    Pos2::new(panel_rect.right() + 2.0, panel_rect.bottom()),
                ),
                CollapseSide::Right => Rect::from_min_max(
                    Pos2::new(panel_rect.left() - 2.0, panel_rect.top()),
                    Pos2::new(panel_rect.left() + 4.0, panel_rect.bottom()),
                ),
            };
            let resize_resp =
                ui.interact(resize_hit_rect, area_id.with("resize_edge"), Sense::drag());
            if resize_resp.hovered() || resize_resp.dragged() {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                let edge_x = match flyout.side {
                    CollapseSide::Left => panel_rect.right(),
                    CollapseSide::Right => panel_rect.left(),
                };
                let highlight = Rect::from_min_max(
                    Pos2::new(edge_x - 1.0, panel_rect.top()),
                    Pos2::new(edge_x + 1.0, panel_rect.bottom()),
                );
                ui.painter().rect_filled(
                    highlight,
                    CornerRadius::ZERO,
                    tokens.colors.accent.accent,
                );
            }
            if resize_resp.dragged() {
                flyout_resizing = true;
                let dx = resize_resp.drag_delta().x;
                let new_w = match flyout.side {
                    CollapseSide::Left => (flyout_w + dx).clamp(min_w, max_w),
                    CollapseSide::Right => (flyout_w - dx).clamp(min_w, max_w),
                };
                match flyout.side {
                    CollapseSide::Left => workspace.flyout_width_left = Some(new_w),
                    CollapseSide::Right => workspace.flyout_width_right = Some(new_w),
                }
            }
        });

    // INVARIANT: Dismiss flyout on outside click only when no popup/menu was open and the click
    // landed outside both the flyout (including its resize strip) and its owning collapsed strip.
    if !toggled_this_frame
        && !flyout_resizing
        && !close_flyout
        && !any_popup_was_open
        && !egui::Popup::is_any_open(ui.ctx())
        && ui.ctx().input(|i| i.pointer.any_pressed())
        && let Some(ptr) = ui
            .ctx()
            .input(|i| i.pointer.interact_pos().or_else(|| i.pointer.latest_pos()))
        && !flyout_rect
            .expand(FLYOUT_RESIZE_HIT_WIDTH * 0.5)
            .contains(ptr)
        && !strip_rect.contains(ptr)
    {
        close_flyout = true;
    }

    if expand_side {
        actions.push(DockAction::ExpandSide(flyout.side));
    }

    close_flyout
}
