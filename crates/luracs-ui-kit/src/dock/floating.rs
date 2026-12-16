//! Floating dock windows, native OS viewport pop-outs, and 8-way resize handles.

use std::hash::Hash;

use egui::{
    Align, Area, CentralPanel, CornerRadius, CursorIcon, Frame, Layout, Margin, Order, Pos2, Rect,
    Sense, Stroke, Ui, UiBuilder, Vec2, ViewportBuilder, ViewportClass, ViewportId,
};

use super::area::{DockAction, DockTabViewer, RenderCtx, hash_tab};
use super::overlay::{ActiveDrag, DragKind, FloatingTarget, StripTarget, group_ghost_label};
use crate::dock::workspace::{FloatingGroup, LeafId};
use crate::tabs::{TabContextAction, TabItem, TabStrip};

/// Minimum height of a floating dock window in logical points.
const FLOATING_MIN_HEIGHT: f32 = 140.0;

/// Minimum width of a floating dock window in logical points.
const FLOATING_MIN_WIDTH: f32 = 200.0;
/// Corner resize inward horizontal/bottom extent in logical points.
const RESIZE_CORNER_INSET: f32 = 7.0;
/// Edge resize inward intrusion on left/right/bottom borders in logical points.
const RESIZE_EDGE_INSET: f32 = 4.0;
/// Edge resize outward overhang beyond the floating window border in logical points.
const RESIZE_OUTER_OVERHANG: f32 = 3.0;
/// Top corner resize inward vertical extent so tabs and grip band remain unobstructed.
const RESIZE_TOP_CORNER_V_INSET: f32 = 5.0;
/// Slim top-edge inward intrusion so the tab strip and grip band interior stay unobstructed.
const RESIZE_TOP_INSET: f32 = 3.0;

#[derive(Clone, Copy, Debug)]
pub(super) struct ActiveResize {
    pub(super) group_id: LeafId,
    pub(super) edge: ResizeEdge,
    pub(super) start_pointer: Pos2,
    pub(super) start_rect: Rect,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct NativeInitGeom {
    pub(super) pos: Option<Pos2>,
    pub(super) size: Vec2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum ResizeEdge {
    Left,
    Right,
    Top,
    Bottom,
    Nw,
    Ne,
    Sw,
    Se,
}

pub(super) fn apply_floating_resize(
    start: Rect,
    edge: ResizeEdge,
    delta: Vec2,
    viewport: Rect,
) -> Rect {
    let mut left = start.left();
    let mut right = start.right();
    let mut top = start.top();
    let mut bottom = start.bottom();

    match edge {
        ResizeEdge::Left | ResizeEdge::Nw | ResizeEdge::Sw => {
            let max_left = right - FLOATING_MIN_WIDTH;
            let min_left = viewport.left().min(max_left);
            left = (start.left() + delta.x).clamp(min_left, max_left);
        }
        ResizeEdge::Right | ResizeEdge::Ne | ResizeEdge::Se => {
            let min_right = left + FLOATING_MIN_WIDTH;
            let max_right = viewport.right().max(min_right);
            right = (start.right() + delta.x).clamp(min_right, max_right);
        }
        ResizeEdge::Top | ResizeEdge::Bottom => {}
    }

    match edge {
        ResizeEdge::Top | ResizeEdge::Nw | ResizeEdge::Ne => {
            let max_top = bottom - FLOATING_MIN_HEIGHT;
            let min_top = viewport.top().min(max_top);
            top = (start.top() + delta.y).clamp(min_top, max_top);
        }
        ResizeEdge::Bottom | ResizeEdge::Sw | ResizeEdge::Se => {
            let min_bottom = top + FLOATING_MIN_HEIGHT;
            let max_bottom = viewport.bottom().max(min_bottom);
            bottom = (start.bottom() + delta.y).clamp(min_bottom, max_bottom);
        }
        ResizeEdge::Left | ResizeEdge::Right => {}
    }

    Rect::from_min_max(Pos2::new(left, top), Pos2::new(right, bottom))
}

pub(super) fn clamp_floating_into_viewport<K>(group: &mut FloatingGroup<K>, viewport: Rect) {
    let max_w = viewport.width().max(FLOATING_MIN_WIDTH);
    let max_h = viewport.height().max(FLOATING_MIN_HEIGHT);
    let clamped_w = if group.size[0].is_finite() {
        group.size[0].clamp(FLOATING_MIN_WIDTH, max_w)
    } else {
        380.0_f32.clamp(FLOATING_MIN_WIDTH, max_w)
    };
    let clamped_h = if group.size[1].is_finite() {
        group.size[1].clamp(FLOATING_MIN_HEIGHT, max_h)
    } else {
        280.0_f32.clamp(FLOATING_MIN_HEIGHT, max_h)
    };
    group.size = [clamped_w, clamped_h];

    let max_x = (viewport.right() - clamped_w).max(viewport.left());
    let max_y = (viewport.bottom() - clamped_h).max(viewport.top());
    let raw_x = if group.pos[0].is_finite() {
        group.pos[0]
    } else {
        viewport.left() + 24.0
    };
    let raw_y = if group.pos[1].is_finite() {
        group.pos[1]
    } else {
        viewport.top() + 24.0
    };
    group.pos = [
        raw_x.clamp(viewport.left(), max_x),
        raw_y.clamp(viewport.top(), max_y),
    ];
}

pub(super) fn render_floating<K, V>(
    ui: &Ui,
    floating: &mut [FloatingGroup<K>],
    viewer: &mut V,
    rcx: &mut RenderCtx<'_, K>,
) where
    K: Clone + PartialEq + Eq + Hash + Send + Sync + 'static,
    V: DockTabViewer<Tab = K>,
{
    let floating_r = rcx.tokens.shape.floating_radius.round().clamp(0.0, 255.0) as u8;
    let cr = CornerRadius::same(floating_r);
    let viewport = ui.ctx().content_rect();
    let min_x = viewport.left();
    let max_x = (viewport.right() - 80.0).max(min_x);
    let min_y = viewport.top();
    let max_y = (viewport.bottom() - 40.0).max(min_y);

    let parent_enabled = ui.is_enabled() && rcx.allow_interact;

    for group in floating.iter_mut() {
        if group.tabs.is_empty() {
            continue;
        }
        if group.active >= group.tabs.len() {
            group.active = group.tabs.len() - 1;
        }
        if group.native {
            render_native_floating_group(ui, group, viewer, rcx, parent_enabled);
            continue;
        }

        // INVARIANT: When a group transitions from native -> in-app, clear cached native viewport
        // geometry and force a clean position reset so stale `egui::AreaState` from before pop-out
        // never overrides the returned position.
        let init_geom_key = rcx.dock_id.with(("native_init_geom", group.id));
        let return_pos_key = rcx.dock_id.with(("return_in_app_pos", group.id));
        let returned_from_native: Option<Pos2> = ui.ctx().data_mut(|d| {
            let had_native_geom = d.remove_temp::<NativeInitGeom>(init_geom_key).is_some();
            let queued_snap = d.remove_temp::<Pos2>(return_pos_key);
            if let Some(pos) = queued_snap {
                Some(pos)
            } else if had_native_geom {
                clamp_floating_into_viewport(group, viewport);
                Some(Pos2::new(group.pos[0], group.pos[1]))
            } else {
                None
            }
        });

        let clamped_pos = Pos2::new(
            group.pos[0].clamp(min_x, max_x),
            group.pos[1].clamp(min_y, max_y),
        );
        let area_id = rcx.dock_id.with(("floating", group.id));
        let frame = Frame::NONE
            .fill(rcx.tokens.colors.surface.panel)
            .stroke(Stroke::new(
                rcx.tokens.shape.stroke_width,
                rcx.tokens.colors.line.border,
            ))
            .corner_radius(cr)
            .inner_margin(Margin::ZERO);

        let is_grip_dragging = if let Some(drag) = rcx.active_drag.as_mut()
            && drag.source_leaf == group.id
            && let DragKind::WholeGroup {
                from_floating: true,
                grab_offset,
                ..
            } = drag.kind
        {
            if let Some(ptr) = ui.ctx().pointer_latest_pos() {
                drag.pointer = ptr;
            }
            let moved = Pos2::new(
                (drag.pointer.x - grab_offset.x).clamp(min_x, max_x),
                (drag.pointer.y - grab_offset.y).clamp(min_y, max_y),
            );
            group.pos = [moved.x, moved.y];
            Some(moved)
        } else {
            None
        };

        let is_resizing_pos = if let Some(resize) = *rcx.active_resize
            && resize.group_id == group.id
        {
            ui.ctx().set_cursor_icon(resize.edge.cursor());
            if let Some(ptr) = ui.ctx().pointer_latest_pos() {
                let resized = apply_floating_resize(
                    resize.start_rect,
                    resize.edge,
                    ptr - resize.start_pointer,
                    viewport,
                );
                group.pos = [resized.left(), resized.top()];
                group.size = [resized.width(), resized.height()];
                Some(resized.min)
            } else {
                Some(Pos2::new(group.pos[0], group.pos[1]))
            }
        } else {
            None
        };

        let snap_pos = rcx
            .cancelled_floating_snap
            .filter(|(id, _)| *id == group.id)
            .map(|(_, pos)| Pos2::new(pos.x.clamp(min_x, max_x), pos.y.clamp(min_y, max_y)));
        let forced_pos = is_grip_dragging
            .or(is_resizing_pos)
            .or(snap_pos)
            .or(returned_from_native)
            .or_else(|| rcx.snap_in_app_floating_pos.then_some(clamped_pos));

        let mut captured_strip: Option<StripTarget> = None;
        // NOTE: In-app floating windows live on `Order::Middle`, beneath transient flyout panes
        // and modal dialogs on `Order::Foreground`.
        let mut area = Area::new(area_id)
            .order(Order::Middle)
            .constrain_to(viewport)
            .movable(rcx.allow_interact && is_grip_dragging.is_none() && is_resizing_pos.is_none());
        area = if let Some(pos) = forced_pos {
            area.current_pos(pos)
        } else {
            area.default_pos(clamped_pos)
        };
        let max_w = viewport.width().max(FLOATING_MIN_WIDTH);
        let max_h = viewport.height().max(FLOATING_MIN_HEIGHT);
        let resp = area.show(ui.ctx(), |ui| {
            frame.show(ui, |ui| {
                let size = Vec2::new(
                    group.size[0].clamp(FLOATING_MIN_WIDTH, max_w),
                    group.size[1].clamp(FLOATING_MIN_HEIGHT, max_h),
                );
                ui.set_min_size(size);
                ui.set_max_size(size);
                let rect = ui.available_rect_before_wrap();
                let win_rect = Rect::from_min_size(rect.min, size);
                let tab_items: Vec<TabItem> = group
                    .tabs
                    .iter()
                    .map(|t| {
                        TabItem::new(viewer.title(t))
                            .icon(viewer.icon(t))
                            .closable(viewer.closable(t))
                    })
                    .collect();
                let strip_out = TabStrip::new(area_id.with("tabs"), &tab_items, group.active)
                    .interactive(rcx.allow_interact)
                    .focused(rcx.focused_leaf == Some(group.id))
                    .floating(true)
                    .native_window(false)
                    .context_menu(rcx.allow_interact)
                    .top_corner_radius(floating_r)
                    .show(ui);

                captured_strip = Some(StripTarget {
                    leaf_id: group.id,
                    strip_rect: strip_out.strip_rect,
                    visible_start: strip_out.visible_start,
                    tab_rects: strip_out.tab_rects,
                });

                if let Some(idx) = strip_out.selected {
                    rcx.actions.push(DockAction::SelectTab {
                        leaf: group.id,
                        index: idx,
                    });
                }
                if let Some(idx) = strip_out.closed
                    && let Some(tab) = group.tabs.get(idx)
                    && viewer.closable(tab)
                {
                    rcx.actions.push(DockAction::CloseTab(tab.clone()));
                }
                if let Some(ctx_act) = strip_out.context_action {
                    match ctx_act {
                        TabContextAction::CloseTab(idx) => {
                            if let Some(tab) = group.tabs.get(idx)
                                && viewer.closable(tab)
                            {
                                rcx.actions.push(DockAction::CloseTab(tab.clone()));
                            }
                        }
                        TabContextAction::CloseOtherTabs(keep_idx) => {
                            let to_close: Vec<K> = group
                                .tabs
                                .iter()
                                .enumerate()
                                .filter(|(i, t)| *i != keep_idx && viewer.closable(t))
                                .map(|(_, t)| t.clone())
                                .collect();
                            if !to_close.is_empty() {
                                rcx.actions.push(DockAction::CloseTabs(to_close));
                            }
                        }
                        TabContextAction::CloseAllTabs => {
                            let to_close: Vec<K> = group
                                .tabs
                                .iter()
                                .filter(|t| viewer.closable(t))
                                .cloned()
                                .collect();
                            if !to_close.is_empty() {
                                rcx.actions.push(DockAction::CloseTabs(to_close));
                            }
                        }
                        TabContextAction::RedockGroup => {
                            rcx.actions.push(DockAction::RedockFloatingGroup(group.id));
                        }
                        TabContextAction::PopOutNative => {
                            rcx.actions.push(DockAction::SetFloatingNative {
                                id: group.id,
                                native: true,
                            });
                        }
                        TabContextAction::ReturnInApp => {
                            rcx.actions.push(DockAction::SetFloatingNative {
                                id: group.id,
                                native: false,
                            });
                        }
                        TabContextAction::FloatTab(_) | TabContextAction::FloatGroup => {}
                    }
                }
                if let Some(idx) = strip_out.drag_started
                    && let Some(tab) = group.tabs.get(idx)
                {
                    let pos = strip_out
                        .drag_pos
                        .or_else(|| ui.ctx().pointer_latest_pos())
                        .unwrap_or_else(|| rect.center());
                    *rcx.active_drag = Some(ActiveDrag {
                        source_leaf: group.id,
                        kind: DragKind::SingleTab {
                            tab: tab.clone(),
                            source_index: idx,
                            is_sole_tab: group.tabs.len() == 1,
                        },
                        pointer: pos,
                    });
                }
                if let Some(pos) = strip_out.drag_pos
                    && let Some(drag) = rcx.active_drag.as_mut()
                    && drag.source_leaf == group.id
                    && matches!(drag.kind, DragKind::SingleTab { .. })
                {
                    drag.pointer = pos;
                }
                if let Some((_, pos)) = strip_out.drag_stopped
                    && let Some(drag) = rcx.active_drag.as_mut()
                    && drag.source_leaf == group.id
                    && matches!(drag.kind, DragKind::SingleTab { .. })
                {
                    drag.pointer = pos;
                }

                if strip_out.grip_double_clicked {
                    if rcx
                        .active_drag
                        .as_ref()
                        .is_some_and(|d| d.source_leaf == group.id)
                    {
                        *rcx.active_drag = None;
                    }
                    rcx.actions.push(DockAction::RedockFloatingGroup(group.id));
                } else if strip_out.grip_drag_started {
                    let pos = strip_out
                        .grip_drag_pos
                        .or_else(|| ui.ctx().pointer_latest_pos())
                        .unwrap_or_else(|| rect.center());
                    let active_title = tab_items
                        .get(group.active)
                        .map_or("", |item| item.title.as_str());
                    *rcx.active_drag = Some(ActiveDrag {
                        source_leaf: group.id,
                        kind: DragKind::WholeGroup {
                            from_floating: true,
                            grab_offset: pos - rect.min,
                            origin_pos: rect.min,
                            ghost_label: group_ghost_label(active_title, tab_items.len()),
                        },
                        pointer: pos,
                    });
                }
                if let Some(pos) = strip_out.grip_drag_pos
                    && let Some(drag) = rcx.active_drag.as_mut()
                    && drag.source_leaf == group.id
                    && matches!(drag.kind, DragKind::WholeGroup { .. })
                {
                    drag.pointer = pos;
                }
                if strip_out.grip_drag_stopped
                    && let Some(pos) = strip_out
                        .grip_drag_pos
                        .or_else(|| ui.ctx().pointer_latest_pos())
                    && let Some(drag) = rcx.active_drag.as_mut()
                    && drag.source_leaf == group.id
                    && matches!(drag.kind, DragKind::WholeGroup { .. })
                {
                    drag.pointer = pos;
                }

                let body_rect = ui.available_rect_before_wrap();
                if body_rect.width() > 1.0 && body_rect.height() > 1.0 {
                    if rcx.allow_interact
                        && ui.ctx().input(|i| {
                            i.pointer.primary_pressed()
                                && i.pointer
                                    .interact_pos()
                                    .is_some_and(|p| body_rect.contains(p))
                        })
                    {
                        rcx.actions.push(DockAction::FocusLeaf(group.id));
                    }
                    if let Some(tab) = group.tabs.get_mut(group.active) {
                        let mut body_ui = ui.new_child(
                            UiBuilder::new()
                                .id_salt(("body", area_id, hash_tab(tab)))
                                .max_rect(body_rect)
                                .layout(Layout::top_down(Align::Min)),
                        );
                        body_ui.set_clip_rect(body_rect);
                        viewer.ui(&mut body_ui, tab);
                    }
                }

                // 8-way edge/corner resize hit zones around the floating window perimeter.
                if rcx.allow_interact && rcx.active_drag.is_none() {
                    for edge in ResizeEdge::ALL {
                        let edge_rect = resize_edge_rect(win_rect, edge);
                        let edge_resp =
                            ui.interact(edge_rect, area_id.with(("resize", edge)), Sense::drag());
                        if edge_resp.hovered() || edge_resp.dragged() {
                            ui.ctx().set_cursor_icon(edge.cursor());
                        }
                        if edge_resp.drag_started() && rcx.active_resize.is_none() {
                            let start_pointer = edge_resp
                                .interact_pointer_pos()
                                .or_else(|| ui.ctx().pointer_latest_pos())
                                .unwrap_or_else(|| edge_rect.center());
                            *rcx.active_resize = Some(ActiveResize {
                                group_id: group.id,
                                edge,
                                start_pointer,
                                start_rect: win_rect,
                            });
                        }
                    }
                }
            });
        });

        if let Some(strip) = captured_strip {
            rcx.floating_targets.push(FloatingTarget {
                layer_id: resp.response.layer_id,
                full_rect: resp.response.rect,
                strip,
            });
        }

        group.pos = [
            resp.response.rect.left().clamp(min_x, max_x),
            resp.response.rect.top().clamp(min_y, max_y),
        ];
    }
}

pub(super) fn render_native_floating_group<K, V>(
    ui: &Ui,
    group: &mut FloatingGroup<K>,
    viewer: &mut V,
    rcx: &mut RenderCtx<'_, K>,
    parent_enabled: bool,
) where
    K: Clone + PartialEq + Eq + Hash + Send + Sync + 'static,
    V: DockTabViewer<Tab = K>,
{
    let viewport_id = ViewportId::from_hash_of((rcx.dock_id, "native_float", group.id));
    let tab_items: Vec<TabItem> = group
        .tabs
        .iter()
        .map(|t| {
            TabItem::new(viewer.title(t))
                .icon(viewer.icon(t))
                .closable(viewer.closable(t))
        })
        .collect();
    let active_title = tab_items
        .get(group.active)
        .map_or_else(|| "Floating Panel".to_owned(), |t| t.title.clone());

    // INVARIANT: Cache initial geometry once when entering native mode so `ViewportBuilder::patch()`
    // never emits spurious `OuterPosition`/`InnerSize` commands back to the OS WM every frame.
    let init_geom_key = rcx.dock_id.with(("native_init_geom", group.id));
    let native_init_ids_key = rcx.dock_id.with("native_init_ids");
    let init_geom = ui.ctx().data_mut(|d| {
        let ids = d.get_temp_mut_or_default::<Vec<LeafId>>(native_init_ids_key);
        if !ids.contains(&group.id) {
            ids.push(group.id);
        }
        *d.get_temp_mut_or_insert_with(init_geom_key, || {
            let size = Vec2::new(
                group.size[0].max(FLOATING_MIN_WIDTH),
                group.size[1].max(FLOATING_MIN_HEIGHT),
            );
            let pos = if group.pos[0].is_finite() && group.pos[1].is_finite() {
                Some(Pos2::new(group.pos[0], group.pos[1]))
            } else {
                None
            };
            NativeInitGeom { pos, size }
        })
    });

    let mut builder = ViewportBuilder::default()
        .with_title(active_title)
        .with_inner_size(init_geom.size)
        .with_min_inner_size(Vec2::new(FLOATING_MIN_WIDTH, FLOATING_MIN_HEIGHT));
    if let Some(pos) = init_geom.pos {
        builder = builder.with_position(pos);
    }

    let dock_id = rcx.dock_id;
    let tokens = rcx.tokens;
    let focused_leaf = rcx.focused_leaf;
    let actions = &mut *rcx.actions;
    let root_ctx = ui.ctx().clone();

    ui.ctx()
        .show_viewport_immediate(viewport_id, builder, |vui, class| {
            if class != ViewportClass::EmbeddedWindow
                && vui.input(|i| i.viewport().close_requested())
            {
                actions.push(DockAction::RedockFloatingGroup(group.id));
                root_ctx.request_repaint();
            }

            let mut render_contents = |inner_ui: &mut Ui, top_corner_radius: u8| {
                inner_ui.spacing_mut().item_spacing.y = 0.0;

                let strip_out = TabStrip::new(
                    dock_id.with(("native_tabs", group.id)),
                    &tab_items,
                    group.active,
                )
                .interactive(parent_enabled)
                .focused(focused_leaf == Some(group.id))
                .floating(true)
                .native_window(true)
                .show_grip(true)
                .context_menu(parent_enabled)
                .top_corner_radius(top_corner_radius)
                .show(inner_ui);

                if let Some(idx) = strip_out.selected {
                    actions.push(DockAction::SelectTab {
                        leaf: group.id,
                        index: idx,
                    });
                }
                if let Some(idx) = strip_out.closed
                    && let Some(tab) = group.tabs.get(idx)
                    && viewer.closable(tab)
                {
                    actions.push(DockAction::CloseTab(tab.clone()));
                }
                if let Some(ctx_act) = strip_out.context_action {
                    match ctx_act {
                        TabContextAction::CloseTab(idx) => {
                            if let Some(tab) = group.tabs.get(idx)
                                && viewer.closable(tab)
                            {
                                actions.push(DockAction::CloseTab(tab.clone()));
                            }
                        }
                        TabContextAction::CloseOtherTabs(keep_idx) => {
                            let to_close: Vec<K> = group
                                .tabs
                                .iter()
                                .enumerate()
                                .filter(|(i, t)| *i != keep_idx && viewer.closable(t))
                                .map(|(_, t)| t.clone())
                                .collect();
                            if !to_close.is_empty() {
                                actions.push(DockAction::CloseTabs(to_close));
                            }
                        }
                        TabContextAction::CloseAllTabs => {
                            let to_close: Vec<K> = group
                                .tabs
                                .iter()
                                .filter(|t| viewer.closable(t))
                                .cloned()
                                .collect();
                            if !to_close.is_empty() {
                                actions.push(DockAction::CloseTabs(to_close));
                            }
                        }
                        TabContextAction::RedockGroup => {
                            actions.push(DockAction::RedockFloatingGroup(group.id));
                        }
                        TabContextAction::PopOutNative => {
                            actions.push(DockAction::SetFloatingNative {
                                id: group.id,
                                native: true,
                            });
                        }
                        TabContextAction::ReturnInApp => {
                            actions.push(DockAction::SetFloatingNative {
                                id: group.id,
                                native: false,
                            });
                        }
                        TabContextAction::FloatTab(_) | TabContextAction::FloatGroup => {}
                    }
                }
                if strip_out.grip_double_clicked {
                    actions.push(DockAction::RedockFloatingGroup(group.id));
                }

                crate::widgets::Divider::horizontal().show(inner_ui);

                let body_rect = inner_ui.available_rect_before_wrap();
                if body_rect.width() > 1.0 && body_rect.height() > 1.0 {
                    if parent_enabled
                        && inner_ui.ctx().input(|i| {
                            i.pointer.primary_pressed()
                                && i.pointer
                                    .interact_pos()
                                    .is_some_and(|p| body_rect.contains(p))
                        })
                    {
                        actions.push(DockAction::FocusLeaf(group.id));
                    }
                    if let Some(tab) = group.tabs.get_mut(group.active) {
                        let mut body_ui = inner_ui.new_child(
                            UiBuilder::new()
                                .id_salt(("native_body", viewport_id, hash_tab(tab)))
                                .max_rect(body_rect)
                                .layout(Layout::top_down(Align::Min)),
                        );
                        body_ui.set_clip_rect(body_rect);
                        if !parent_enabled {
                            body_ui.disable();
                        }
                        viewer.ui(&mut body_ui, tab);
                    }
                }
            };

            if class == ViewportClass::EmbeddedWindow {
                // NOTE: In `egui` 0.38, `EmbeddedWindow` means `egui` already wrapped `vui` inside an
                // embedded `egui::Window` on the parent viewport; render directly into `vui`.
                // Do not inspect `close_requested()` here because in embedded mode it mirrors
                // the root viewport's close request rather than a secondary OS window close.
                Frame::NONE
                    .fill(tokens.colors.surface.panel)
                    .inner_margin(Margin::ZERO)
                    .show(vui, |inner_ui| {
                        render_contents(inner_ui, 0);
                    });
            } else {
                let (is_minimized, inner_rect, outer_rect) = vui.input(|i| {
                    let vp = i.viewport();
                    (vp.minimized == Some(true), vp.inner_rect, vp.outer_rect)
                });
                if !is_minimized {
                    if let Some(ir) = inner_rect
                        && ir.width().is_finite()
                        && ir.height().is_finite()
                        && ir.width() >= FLOATING_MIN_WIDTH
                        && ir.height() >= FLOATING_MIN_HEIGHT
                    {
                        group.size = [ir.width(), ir.height()];
                    }
                    if let Some(or) = outer_rect
                        && or.left().is_finite()
                        && or.top().is_finite()
                    {
                        group.pos = [or.left(), or.top()];
                    }
                }

                CentralPanel::default()
                    .frame(
                        Frame::NONE
                            .fill(tokens.colors.surface.panel)
                            .inner_margin(Margin::ZERO),
                    )
                    .show(vui, |panel_ui| {
                        render_contents(panel_ui, 0);
                    });
            }
        });
}

pub(super) fn resize_edge_rect(win: Rect, edge: ResizeEdge) -> Rect {
    let out = RESIZE_OUTER_OVERHANG;
    let edge_in = RESIZE_EDGE_INSET;
    let top_in = RESIZE_TOP_INSET;
    let c_in = RESIZE_CORNER_INSET;
    let top_c_v = RESIZE_TOP_CORNER_V_INSET;
    match edge {
        ResizeEdge::Nw => Rect::from_min_max(
            Pos2::new(win.left() - out, win.top() - out),
            Pos2::new(win.left() + c_in, win.top() + top_c_v),
        ),
        ResizeEdge::Ne => Rect::from_min_max(
            Pos2::new(win.right() - c_in, win.top() - out),
            Pos2::new(win.right() + out, win.top() + top_c_v),
        ),
        ResizeEdge::Sw => Rect::from_min_max(
            Pos2::new(win.left() - out, win.bottom() - c_in),
            Pos2::new(win.left() + c_in, win.bottom() + out),
        ),
        ResizeEdge::Se => Rect::from_min_max(
            Pos2::new(win.right() - c_in, win.bottom() - c_in),
            Pos2::new(win.right() + out, win.bottom() + out),
        ),
        ResizeEdge::Top => Rect::from_min_max(
            Pos2::new(win.left() + c_in, win.top() - out),
            Pos2::new(
                (win.right() - c_in).max(win.left() + c_in),
                win.top() + top_in,
            ),
        ),
        ResizeEdge::Bottom => Rect::from_min_max(
            Pos2::new(win.left() + c_in, win.bottom() - edge_in),
            Pos2::new(
                (win.right() - c_in).max(win.left() + c_in),
                win.bottom() + out,
            ),
        ),
        ResizeEdge::Left => Rect::from_min_max(
            Pos2::new(win.left() - out, win.top() + top_c_v),
            Pos2::new(
                win.left() + edge_in,
                (win.bottom() - c_in).max(win.top() + top_c_v),
            ),
        ),
        ResizeEdge::Right => Rect::from_min_max(
            Pos2::new(win.right() - edge_in, win.top() + top_c_v),
            Pos2::new(
                win.right() + out,
                (win.bottom() - c_in).max(win.top() + top_c_v),
            ),
        ),
    }
}

impl ResizeEdge {
    const ALL: [Self; 8] = [
        Self::Nw,
        Self::Ne,
        Self::Sw,
        Self::Se,
        Self::Left,
        Self::Right,
        Self::Top,
        Self::Bottom,
    ];

    const fn cursor(self) -> CursorIcon {
        match self {
            Self::Left | Self::Right => CursorIcon::ResizeHorizontal,
            Self::Top | Self::Bottom => CursorIcon::ResizeVertical,
            Self::Nw | Self::Se => CursorIcon::ResizeNwSe,
            Self::Ne | Self::Sw => CursorIcon::ResizeNeSw,
        }
    }
}
