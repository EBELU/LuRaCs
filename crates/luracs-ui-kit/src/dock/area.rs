//! `DockArea` renderer and `DockTabViewer` trait for [`DockWorkspace`].

use std::hash::Hash;

use egui::{
    Align, CornerRadius, CursorIcon, Id, Key, Layout, Modifiers, Order, Pos2, Rect, Sense, Ui,
    UiBuilder, Vec2,
};
use luracs_ui_theme::{Tokens, tokens_from_ctx};

use super::floating::{
    ActiveResize, NativeInitGeom, clamp_floating_into_viewport, render_floating,
};
use super::flyout::{ActiveFlyout, render_collapsed_strip, render_flyout};
use super::overlay::{
    ActiveDrag, DragKind, FloatingTarget, StripLookup, StripTarget, empty_root_center_drop_rect,
    find_strip_hit, group_ghost_label, paint_group_drag_ghost,
};
use crate::dock::drop::{DropZone, SplitAxis, drop_zone_for_point, paint_drop_overlay};
use crate::dock::workspace::{DockNode, DockWorkspace, LeafId, clamp_fraction};
use crate::icons::IconId;
use crate::tabs::{
    CollapseSide, TabContextAction, TabItem, TabStrip, compute_tab_insert_slot,
    paint_tab_insert_bar,
};

/// Width of the collapsed vertical Craft icon strip in logical points.
pub const COLLAPSED_STRIP_WIDTH: f32 = 36.0;

pub(super) enum DockAction<K> {
    SelectTab {
        leaf: LeafId,
        index: usize,
    },
    FocusLeaf(LeafId),
    CloseTab(K),
    CloseTabs(Vec<K>),
    MoveTab {
        tab: K,
        target_leaf: LeafId,
        zone: DropZone,
    },
    InsertTabAt {
        tab: K,
        target_leaf: LeafId,
        insert_idx: usize,
    },
    DockToEmptyRoot(K),
    TearOff {
        tab: K,
        pos: Pos2,
    },
    MoveGroup {
        source_leaf: LeafId,
        target_leaf: LeafId,
        zone: DropZone,
    },
    InsertGroupAt {
        source_leaf: LeafId,
        target_leaf: LeafId,
        insert_idx: usize,
    },
    DockGroupToEmptyRoot(LeafId),
    FloatGroup {
        source_leaf: LeafId,
        pos: [f32; 2],
        size: [f32; 2],
    },
    RedockFloatingGroup(LeafId),
    SetFloatingNative {
        id: LeafId,
        native: bool,
    },
    CollapseSide(CollapseSide),
    ExpandSide(CollapseSide),
}

/// Native Craft docking area renderer.
#[derive(Clone, Copy, Debug)]
pub struct DockArea {
    id: Id,
    locked: bool,
    interactive: bool,
}

/// Trait implemented by applications to supply tab titles, icons, closability, and body UI.
pub trait DockTabViewer {
    /// Tab key type stored in [`DockWorkspace`].
    type Tab;

    /// Returns whether the tab shows a close button and can be closed by the user.
    fn closable(&self, tab: &Self::Tab) -> bool {
        let _ = tab;
        true
    }

    /// Returns an optional vector icon shown before the tab title.
    fn icon(&mut self, tab: &Self::Tab) -> Option<IconId> {
        let _ = tab;
        None
    }

    /// Returns the display title shown in the tab strip.
    fn title(&mut self, tab: &Self::Tab) -> String;

    /// Renders the active tab's body contents.
    fn ui(&mut self, ui: &mut Ui, tab: &mut Self::Tab);
}

pub(super) struct RenderCtx<'a, K> {
    pub(super) dock_id: Id,
    pub(super) tokens: &'a Tokens,
    pub(super) focused_leaf: Option<LeafId>,
    pub(super) allow_chrome: bool,
    pub(super) allow_interact: bool,
    pub(super) collapse_left_leaf: Option<LeafId>,
    pub(super) collapse_right_leaf: Option<LeafId>,
    pub(super) cancelled_floating_snap: Option<(LeafId, Pos2)>,
    pub(super) snap_in_app_floating_pos: bool,
    pub(super) active_drag: &'a mut Option<ActiveDrag<K>>,
    pub(super) active_resize: &'a mut Option<ActiveResize>,
    pub(super) actions: &'a mut Vec<DockAction<K>>,
    pub(super) leaf_rects: &'a mut Vec<(LeafId, Rect)>,
    pub(super) docked_strips: &'a mut Vec<StripTarget>,
    pub(super) floating_targets: &'a mut Vec<FloatingTarget>,
}

pub(super) fn hash_tab<K: Hash>(tab: &K) -> u64 {
    use std::hash::Hasher;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    tab.hash(&mut hasher);
    hasher.finish()
}

fn render_leaf<K, V>(
    ui: &mut Ui,
    leaf_id: LeafId,
    tabs: &mut [K],
    active: usize,
    rect: Rect,
    viewer: &mut V,
    rcx: &mut RenderCtx<'_, K>,
) where
    K: Clone + PartialEq + Eq + Hash + Send + Sync + 'static,
    V: DockTabViewer<Tab = K>,
{
    // 0 px square docked panel surface.
    ui.painter()
        .rect_filled(rect, CornerRadius::ZERO, rcx.tokens.colors.surface.panel);

    let body_rect = if rcx.allow_chrome {
        let strip_h = TabStrip::height_for_tokens(rcx.tokens).min(rect.height());
        let strip_rect = Rect::from_min_size(rect.min, Vec2::new(rect.width(), strip_h));

        let tab_items: Vec<TabItem> = tabs
            .iter()
            .map(|t| {
                TabItem::new(viewer.title(t))
                    .icon(viewer.icon(t))
                    .closable(viewer.closable(t))
            })
            .collect();

        let mut strip_ui = ui.new_child(
            UiBuilder::new()
                .id_salt(rcx.dock_id.with(("strip", leaf_id)))
                .max_rect(strip_rect)
                .layout(Layout::top_down(Align::Min)),
        );
        let collapse_side = if rcx.collapse_left_leaf == Some(leaf_id) {
            Some(CollapseSide::Left)
        } else if rcx.collapse_right_leaf == Some(leaf_id) {
            Some(CollapseSide::Right)
        } else {
            None
        };
        let strip_out = TabStrip::new(rcx.dock_id.with(("tabs", leaf_id)), &tab_items, active)
            .interactive(rcx.allow_interact)
            .focused(rcx.focused_leaf == Some(leaf_id))
            .floating(false)
            .collapse_side(collapse_side)
            .context_menu(rcx.allow_interact)
            .show(&mut strip_ui);

        if strip_out.collapse_clicked
            && let Some(side) = collapse_side
        {
            rcx.actions.push(DockAction::CollapseSide(side));
        }

        rcx.docked_strips.push(StripTarget {
            leaf_id,
            strip_rect: strip_out.strip_rect,
            visible_start: strip_out.visible_start,
            tab_rects: strip_out.tab_rects,
        });

        if let Some(idx) = strip_out.selected {
            rcx.actions.push(DockAction::SelectTab {
                leaf: leaf_id,
                index: idx,
            });
        }
        if let Some(idx) = strip_out.closed
            && let Some(tab) = tabs.get(idx)
            && viewer.closable(tab)
        {
            rcx.actions.push(DockAction::CloseTab(tab.clone()));
        }
        if let Some(ctx_act) = strip_out.context_action {
            match ctx_act {
                TabContextAction::CloseTab(idx) => {
                    if let Some(tab) = tabs.get(idx)
                        && viewer.closable(tab)
                    {
                        rcx.actions.push(DockAction::CloseTab(tab.clone()));
                    }
                }
                TabContextAction::CloseOtherTabs(keep_idx) => {
                    let to_close: Vec<K> = tabs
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
                    let to_close: Vec<K> = tabs
                        .iter()
                        .filter(|t| viewer.closable(t))
                        .cloned()
                        .collect();
                    if !to_close.is_empty() {
                        rcx.actions.push(DockAction::CloseTabs(to_close));
                    }
                }
                TabContextAction::FloatTab(idx) => {
                    if let Some(tab) = tabs.get(idx) {
                        rcx.actions.push(DockAction::TearOff {
                            tab: tab.clone(),
                            pos: Pos2::new(rect.left() + 24.0, rect.top() + 24.0),
                        });
                    }
                }
                TabContextAction::FloatGroup => {
                    rcx.actions.push(DockAction::FloatGroup {
                        source_leaf: leaf_id,
                        pos: [rect.left() + 24.0, rect.top() + 24.0],
                        size: [
                            rect.width().clamp(280.0, 520.0),
                            rect.height().clamp(200.0, 400.0),
                        ],
                    });
                }
                TabContextAction::RedockGroup
                | TabContextAction::PopOutNative
                | TabContextAction::ReturnInApp => {}
            }
        }
        if let Some(idx) = strip_out.drag_started
            && let Some(tab) = tabs.get(idx)
        {
            let pos = strip_out
                .drag_pos
                .or_else(|| ui.ctx().pointer_latest_pos())
                .unwrap_or_else(|| strip_rect.center());
            *rcx.active_drag = Some(ActiveDrag {
                source_leaf: leaf_id,
                kind: DragKind::SingleTab {
                    tab: tab.clone(),
                    source_index: idx,
                    is_sole_tab: tabs.len() == 1,
                },
                pointer: pos,
            });
        }
        if let Some(pos) = strip_out.drag_pos
            && let Some(drag) = rcx.active_drag.as_mut()
            && drag.source_leaf == leaf_id
            && matches!(drag.kind, DragKind::SingleTab { .. })
        {
            drag.pointer = pos;
        }
        if let Some((_, pos)) = strip_out.drag_stopped
            && let Some(drag) = rcx.active_drag.as_mut()
            && drag.source_leaf == leaf_id
            && matches!(drag.kind, DragKind::SingleTab { .. })
        {
            drag.pointer = pos;
        }

        if strip_out.grip_double_clicked {
            if rcx
                .active_drag
                .as_ref()
                .is_some_and(|d| d.source_leaf == leaf_id)
            {
                *rcx.active_drag = None;
            }
            rcx.actions.push(DockAction::FloatGroup {
                source_leaf: leaf_id,
                pos: [rect.left() + 24.0, rect.top() + 24.0],
                size: [
                    rect.width().clamp(280.0, 520.0),
                    rect.height().clamp(200.0, 400.0),
                ],
            });
        } else if strip_out.grip_drag_started {
            let pos = strip_out
                .grip_drag_pos
                .or_else(|| ui.ctx().pointer_latest_pos())
                .unwrap_or_else(|| strip_rect.center());
            let active_title = tab_items.get(active).map_or("", |item| item.title.as_str());
            *rcx.active_drag = Some(ActiveDrag {
                source_leaf: leaf_id,
                kind: DragKind::WholeGroup {
                    from_floating: false,
                    grab_offset: Vec2::ZERO,
                    origin_pos: Pos2::ZERO,
                    ghost_label: group_ghost_label(active_title, tab_items.len()),
                },
                pointer: pos,
            });
        }
        if let Some(pos) = strip_out.grip_drag_pos
            && let Some(drag) = rcx.active_drag.as_mut()
            && drag.source_leaf == leaf_id
            && matches!(drag.kind, DragKind::WholeGroup { .. })
        {
            drag.pointer = pos;
        }
        if strip_out.grip_drag_stopped
            && let Some(pos) = strip_out
                .grip_drag_pos
                .or_else(|| ui.ctx().pointer_latest_pos())
            && let Some(drag) = rcx.active_drag.as_mut()
            && drag.source_leaf == leaf_id
            && matches!(drag.kind, DragKind::WholeGroup { .. })
        {
            drag.pointer = pos;
        }

        Rect::from_min_max(Pos2::new(rect.left(), rect.top() + strip_h), rect.max)
    } else {
        // Locked mode (SI Mode): full-bleed active panel body, zero tab chrome.
        rect
    };

    if body_rect.width() > 1.0
        && body_rect.height() > 1.0
        && let Some(tab) = tabs.get_mut(active)
    {
        let mut body_ui = ui.new_child(
            UiBuilder::new()
                .id_salt(rcx.dock_id.with(("body", leaf_id, hash_tab(tab))))
                .max_rect(body_rect)
                .layout(Layout::top_down(Align::Min)),
        );
        body_ui.set_clip_rect(body_rect);
        viewer.ui(&mut body_ui, tab);
    }
}

fn render_node<K, V>(
    ui: &mut Ui,
    node: &mut DockNode<K>,
    rect: Rect,
    path: u64,
    viewer: &mut V,
    rcx: &mut RenderCtx<'_, K>,
) where
    K: Clone + PartialEq + Eq + Hash + Send + Sync + 'static,
    V: DockTabViewer<Tab = K>,
{
    match node {
        DockNode::Empty => {
            ui.painter()
                .rect_filled(rect, CornerRadius::ZERO, rcx.tokens.colors.surface.canvas);
        }
        DockNode::Leaf { id, tabs, active } => {
            if tabs.is_empty() {
                return;
            }
            if *active >= tabs.len() {
                *active = tabs.len() - 1;
            }
            rcx.leaf_rects.push((*id, rect));
            render_leaf(ui, *id, tabs, *active, rect, viewer, rcx);
        }
        DockNode::Split {
            axis,
            fraction,
            default_fraction,
            first,
            second,
        } => {
            render_split_children(
                ui,
                *axis,
                fraction,
                *default_fraction,
                first,
                second,
                rect,
                path,
                viewer,
                rcx,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_split_children<K, V>(
    ui: &mut Ui,
    axis: SplitAxis,
    fraction: &mut f32,
    default_fraction: Option<f32>,
    first: &mut DockNode<K>,
    second: &mut DockNode<K>,
    rect: Rect,
    path: u64,
    viewer: &mut V,
    rcx: &mut RenderCtx<'_, K>,
) where
    K: Clone + PartialEq + Eq + Hash + Send + Sync + 'static,
    V: DockTabViewer<Tab = K>,
{
    *fraction = clamp_fraction(*fraction);
    let (first_rect, second_rect, line_rect, hit_rect) = split_rects(rect, axis, *fraction);

    render_node(
        ui,
        first,
        first_rect,
        path.wrapping_mul(2).wrapping_add(1),
        viewer,
        rcx,
    );
    render_node(
        ui,
        second,
        second_rect,
        path.wrapping_mul(2).wrapping_add(2),
        viewer,
        rcx,
    );

    // Paint 1 px hairline splitter; widen to 2 px accent on hover/drag.
    let splitter_id = rcx.dock_id.with(("splitter", path));
    let sense = if rcx.allow_interact {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    let resp = ui.interact(hit_rect, splitter_id, sense);

    if rcx.allow_interact {
        if resp.hovered() || resp.dragged() {
            let cursor = match axis {
                SplitAxis::Horizontal => CursorIcon::ResizeHorizontal,
                SplitAxis::Vertical => CursorIcon::ResizeVertical,
            };
            ui.ctx().set_cursor_icon(cursor);
        }

        if resp.double_clicked() {
            *fraction = default_fraction.map(clamp_fraction).unwrap_or(0.5);
        } else if resp.dragged() {
            let delta = resp.drag_delta();
            let span = match axis {
                SplitAxis::Horizontal => rect.width(),
                SplitAxis::Vertical => rect.height(),
            };
            if span > 1.0 {
                let d = match axis {
                    SplitAxis::Horizontal => delta.x,
                    SplitAxis::Vertical => delta.y,
                };
                *fraction = clamp_fraction(*fraction + d / span);
            }
        }
    }

    let active_highlight = rcx.allow_interact && (resp.hovered() || resp.dragged());
    if active_highlight {
        let wide = match axis {
            SplitAxis::Horizontal => Rect::from_min_max(
                Pos2::new(line_rect.left() - 0.5, line_rect.top()),
                Pos2::new(line_rect.right() + 0.5, line_rect.bottom()),
            ),
            SplitAxis::Vertical => Rect::from_min_max(
                Pos2::new(line_rect.left(), line_rect.top() - 0.5),
                Pos2::new(line_rect.right(), line_rect.bottom() + 0.5),
            ),
        };
        ui.painter()
            .rect_filled(wide, CornerRadius::ZERO, rcx.tokens.colors.accent.accent);
    } else {
        ui.painter().rect_filled(
            line_rect,
            CornerRadius::ZERO,
            rcx.tokens.colors.line.divider,
        );
    }
}

fn render_visible_root<K, V>(
    ui: &mut Ui,
    root: &mut DockNode<K>,
    rect: Rect,
    left_collapsed: bool,
    right_collapsed: bool,
    viewer: &mut V,
    rcx: &mut RenderCtx<'_, K>,
) where
    K: Clone + PartialEq + Eq + Hash + Send + Sync + 'static,
    V: DockTabViewer<Tab = K>,
{
    if !left_collapsed && !right_collapsed {
        render_node(ui, root, rect, 0, viewer, rcx);
        return;
    }

    if let DockNode::Split {
        axis: SplitAxis::Horizontal,
        fraction,
        default_fraction,
        first,
        second,
    } = root
    {
        match (left_collapsed, right_collapsed) {
            (true, false) => {
                if let DockNode::Split {
                    axis: SplitAxis::Horizontal,
                    second: mid,
                    ..
                } = first.as_mut()
                {
                    render_split_children(
                        ui,
                        SplitAxis::Horizontal,
                        fraction,
                        *default_fraction,
                        mid,
                        second,
                        rect,
                        0,
                        viewer,
                        rcx,
                    );
                } else {
                    render_node(ui, second, rect, 2, viewer, rcx);
                }
            }
            (false, true) => {
                if let DockNode::Split {
                    axis: SplitAxis::Horizontal,
                    first: mid,
                    ..
                } = second.as_mut()
                {
                    render_split_children(
                        ui,
                        SplitAxis::Horizontal,
                        fraction,
                        *default_fraction,
                        first,
                        mid,
                        rect,
                        0,
                        viewer,
                        rcx,
                    );
                } else {
                    render_node(ui, first, rect, 1, viewer, rcx);
                }
            }
            (true, true) => match (first.as_mut(), second.as_mut()) {
                (
                    DockNode::Split {
                        axis: SplitAxis::Horizontal,
                        second: mid_left,
                        ..
                    },
                    DockNode::Split {
                        axis: SplitAxis::Horizontal,
                        first: mid_right,
                        ..
                    },
                ) => {
                    render_split_children(
                        ui,
                        SplitAxis::Horizontal,
                        fraction,
                        *default_fraction,
                        mid_left,
                        mid_right,
                        rect,
                        0,
                        viewer,
                        rcx,
                    );
                }
                (
                    DockNode::Split {
                        axis: SplitAxis::Horizontal,
                        second: mid,
                        ..
                    },
                    _,
                ) => {
                    render_node(ui, mid, rect, 4, viewer, rcx);
                }
                (
                    _,
                    DockNode::Split {
                        axis: SplitAxis::Horizontal,
                        first: mid,
                        ..
                    },
                ) => {
                    render_node(ui, mid, rect, 5, viewer, rcx);
                }
                _ => {
                    render_node(ui, first, rect, 1, viewer, rcx);
                }
            },
            (false, false) => unreachable!(),
        }
    } else {
        render_node(ui, root, rect, 0, viewer, rcx);
    }
}

/// Compute `(first_rect, second_rect, hairline_rect, hit_rect)` for a binary split.
fn split_rects(rect: Rect, axis: SplitAxis, fraction: f32) -> (Rect, Rect, Rect, Rect) {
    let hit_half = 3.0; // 6 px total invisible hit target.
    match axis {
        SplitAxis::Horizontal => {
            let split_x = rect.width().mul_add(fraction, rect.left()).round();
            let first = Rect::from_min_max(rect.min, Pos2::new(split_x, rect.bottom()));
            let second = Rect::from_min_max(Pos2::new(split_x + 1.0, rect.top()), rect.max);
            let line = Rect::from_min_max(
                Pos2::new(split_x, rect.top()),
                Pos2::new(split_x + 1.0, rect.bottom()),
            );
            let hit = Rect::from_min_max(
                Pos2::new(split_x - hit_half, rect.top()),
                Pos2::new(split_x + 1.0 + hit_half, rect.bottom()),
            );
            (first, second, line, hit)
        }
        SplitAxis::Vertical => {
            let split_y = rect.height().mul_add(fraction, rect.top()).round();
            let first = Rect::from_min_max(rect.min, Pos2::new(rect.right(), split_y));
            let second = Rect::from_min_max(Pos2::new(rect.left(), split_y + 1.0), rect.max);
            let line = Rect::from_min_max(
                Pos2::new(rect.left(), split_y),
                Pos2::new(rect.right(), split_y + 1.0),
            );
            let hit = Rect::from_min_max(
                Pos2::new(rect.left(), split_y - hit_half),
                Pos2::new(rect.right(), split_y + 1.0 + hit_half),
            );
            (first, second, line, hit)
        }
    }
}

impl DockArea {
    #[cfg(test)]
    pub(crate) fn cached_native_init_geom(
        ctx: &egui::Context,
        id_salt: impl Hash + std::fmt::Debug,
        leaf_id: LeafId,
    ) -> Option<(Option<Pos2>, Vec2)> {
        let dock_id = Id::unique(id_salt);
        ctx.data(|d| {
            d.get_temp::<NativeInitGeom>(dock_id.with(("native_init_geom", leaf_id)))
                .map(|g| (g.pos, g.size))
        })
    }

    /// Clears all transient `egui` state (`ActiveDrag`, `ActiveResize`, `ActiveFlyout`,
    /// cached `NativeInitGeom`, and pending `return_in_app_pos`) for the dock identified
    /// by `id_salt`.
    ///
    /// Call this whenever the active [`DockWorkspace`] is replaced (preset switch,
    /// reset, layout import, or SI Mode transition) so stale drag/resize gestures or
    /// cached native viewport positions never bleed into the newly loaded workspace.
    pub fn clear_transient_state<K: 'static>(
        ctx: &egui::Context,
        id_salt: impl Hash + std::fmt::Debug,
    ) {
        let dock_id = Id::unique(id_salt);
        let drag_state_id = dock_id.with("active_tab_drag");
        let resize_state_id = dock_id.with("active_floating_resize");
        let flyout_state_id = dock_id.with("active_flyout");
        let native_init_ids_key = dock_id.with("native_init_ids");
        let snap_in_app_key = dock_id.with("snap_in_app_floating_pos");
        ctx.data_mut(|d| {
            d.remove::<ActiveDrag<K>>(drag_state_id);
            d.remove::<ActiveResize>(resize_state_id);
            d.remove::<ActiveFlyout<K>>(flyout_state_id);
            if let Some(ids) = d.remove_temp::<Vec<LeafId>>(native_init_ids_key) {
                for leaf_id in ids {
                    d.remove::<NativeInitGeom>(dock_id.with(("native_init_geom", leaf_id)));
                    d.remove::<Pos2>(dock_id.with(("return_in_app_pos", leaf_id)));
                }
            }
            // Force one-shot `current_pos` on in-app floating groups on the next frame so
            // stale `egui::AreaState` from a previous preset with the same `LeafId` never wins.
            d.insert_temp(snap_in_app_key, true);
        });
    }

    /// Enables or disables splitter and tab drag interaction (e.g. set `false` while a modal is open).
    #[must_use]
    pub const fn interactive(mut self, interactive: bool) -> Self {
        self.interactive = interactive;
        self
    }

    /// Enables locked mode (e.g. SI Mode): hides tab strips, disables dragging/closing/splitting,
    /// and renders the active panel body full-bleed.
    #[must_use]
    pub const fn locked(mut self, locked: bool) -> Self {
        self.locked = locked;
        self
    }

    /// Creates a new [`DockArea`] keyed by `id_salt`.
    #[must_use]
    pub fn new(id_salt: impl std::hash::Hash + std::fmt::Debug) -> Self {
        Self {
            id: Id::unique(id_salt),
            locked: false,
            interactive: true,
        }
    }

    /// Renders `workspace` into `ui` using `viewer`.
    pub fn show<K, V>(self, ui: &mut Ui, workspace: &mut DockWorkspace<K>, viewer: &mut V)
    where
        K: Clone + PartialEq + Eq + Hash + Send + Sync + 'static,
        V: DockTabViewer<Tab = K>,
    {
        let tokens = tokens_from_ctx(ui.ctx());
        let dock_rect = ui.available_rect_before_wrap();
        ui.allocate_rect(dock_rect, Sense::hover());

        let drag_state_id = self.id.with("active_tab_drag");
        let resize_state_id = self.id.with("active_floating_resize");
        let flyout_state_id = self.id.with("active_flyout");
        if matches!(workspace.root, DockNode::Empty) && workspace.floating.is_empty() {
            ui.ctx().data_mut(|d| {
                d.remove::<ActiveDrag<K>>(drag_state_id);
                d.remove::<ActiveResize>(resize_state_id);
                d.remove::<ActiveFlyout<K>>(flyout_state_id);
            });
            ui.painter()
                .rect_filled(dock_rect, CornerRadius::ZERO, tokens.colors.surface.canvas);
            return;
        }

        let mut active_drag: Option<ActiveDrag<K>> = if self.locked || !self.interactive {
            ui.ctx()
                .data_mut(|d| d.remove::<ActiveDrag<K>>(drag_state_id));
            None
        } else {
            ui.ctx()
                .data(|d| d.get_temp::<ActiveDrag<K>>(drag_state_id))
        };

        let mut active_resize: Option<ActiveResize> = if self.locked || !self.interactive {
            ui.ctx()
                .data_mut(|d| d.remove::<ActiveResize>(resize_state_id));
            None
        } else {
            ui.ctx()
                .data(|d| d.get_temp::<ActiveResize>(resize_state_id))
        };

        let mut active_flyout: Option<ActiveFlyout<K>> = if self.locked || !self.interactive {
            ui.ctx()
                .data_mut(|d| d.remove::<ActiveFlyout<K>>(flyout_state_id));
            None
        } else {
            ui.ctx()
                .data(|d| d.get_temp::<ActiveFlyout<K>>(flyout_state_id))
        };

        // Discard stale drag/resize if the source leaf/group was removed or popped out to native mid-gesture.
        if active_drag.as_ref().is_some_and(|d| {
            !workspace.contains_group(d.source_leaf)
                || workspace
                    .floating
                    .iter()
                    .any(|g| g.id == d.source_leaf && g.native)
        }) {
            active_drag = None;
            ui.ctx()
                .data_mut(|d| d.remove::<ActiveDrag<K>>(drag_state_id));
        }
        if active_resize.as_ref().is_some_and(|r| {
            !workspace
                .floating
                .iter()
                .any(|g| g.id == r.group_id && !g.tabs.is_empty() && !g.native)
        }) {
            active_resize = None;
            ui.ctx()
                .data_mut(|d| d.remove::<ActiveResize>(resize_state_id));
        }

        // Escape cancels any active drag or resize immediately and restores floating origin geometry.
        let mut cancelled_floating_snap: Option<(LeafId, Pos2)> = None;
        let mut drag_or_resize_cancelled = false;
        if (active_drag.is_some() || active_resize.is_some())
            && ui.ctx().input(|i| i.key_pressed(Key::Escape))
        {
            drag_or_resize_cancelled = true;
            if let Some(cancelled) = active_drag.take()
                && let DragKind::WholeGroup {
                    from_floating: true,
                    origin_pos,
                    ..
                } = cancelled.kind
            {
                if let Some(group) = workspace
                    .floating
                    .iter_mut()
                    .find(|g| g.id == cancelled.source_leaf)
                {
                    group.pos = [origin_pos.x, origin_pos.y];
                }
                cancelled_floating_snap = Some((cancelled.source_leaf, origin_pos));
            }
            if let Some(cancelled_resize) = active_resize.take() {
                if let Some(group) = workspace
                    .floating
                    .iter_mut()
                    .find(|g| g.id == cancelled_resize.group_id)
                {
                    group.pos = [
                        cancelled_resize.start_rect.left(),
                        cancelled_resize.start_rect.top(),
                    ];
                    group.size = [
                        cancelled_resize.start_rect.width(),
                        cancelled_resize.start_rect.height(),
                    ];
                }
                cancelled_floating_snap =
                    Some((cancelled_resize.group_id, cancelled_resize.start_rect.min));
            }
            ui.ctx().data_mut(|d| {
                d.remove::<ActiveDrag<K>>(drag_state_id);
                d.remove::<ActiveResize>(resize_state_id);
            });
        }

        let mut actions: Vec<DockAction<K>> = Vec::new();
        let mut leaf_rects: Vec<(LeafId, Rect)> = Vec::new();
        let mut docked_strips: Vec<StripTarget> = Vec::new();
        let mut floating_targets: Vec<FloatingTarget> = Vec::new();
        let allow_chrome = !self.locked;
        let allow_interact = !self.locked && self.interactive;

        let has_distinct_center = workspace.has_distinct_center();
        let left_collapsed =
            allow_chrome && workspace.collapsed_left && workspace.has_collapsible_left();
        let right_collapsed = allow_chrome
            && workspace.collapsed_right
            && workspace.has_collapsible_right()
            && (!left_collapsed || has_distinct_center);

        // Validate active flyout against current collapsed state & tabs.
        if let Some(ref flyout) = active_flyout {
            let valid = match flyout.side {
                CollapseSide::Left => {
                    left_collapsed
                        && workspace
                            .collect_tabs_in_left_branch()
                            .iter()
                            .any(|(_, _, t)| *t == &flyout.tab)
                }
                CollapseSide::Right => {
                    right_collapsed
                        && workspace
                            .collect_tabs_in_right_branch()
                            .iter()
                            .any(|(_, _, t)| *t == &flyout.tab)
                }
            };
            if !valid {
                active_flyout = None;
            }
        }

        let mut main_rect = dock_rect;
        let left_strip_rect = if left_collapsed && main_rect.width() > COLLAPSED_STRIP_WIDTH + 40.0
        {
            let r = Rect::from_min_max(
                main_rect.min,
                Pos2::new(main_rect.left() + COLLAPSED_STRIP_WIDTH, main_rect.bottom()),
            );
            main_rect.min.x = r.right();
            Some(r)
        } else {
            None
        };
        let right_strip_rect =
            if right_collapsed && main_rect.width() > COLLAPSED_STRIP_WIDTH + 40.0 {
                let r = Rect::from_min_max(
                    Pos2::new(main_rect.right() - COLLAPSED_STRIP_WIDTH, main_rect.top()),
                    main_rect.max,
                );
                main_rect.max.x = r.left();
                Some(r)
            } else {
                None
            };

        let collapse_left_leaf = if allow_chrome
            && left_strip_rect.is_none()
            && (right_strip_rect.is_none() || has_distinct_center)
        {
            workspace.top_leaf_in_left_branch()
        } else {
            None
        };
        let collapse_right_leaf = if allow_chrome
            && right_strip_rect.is_none()
            && (left_strip_rect.is_none() || has_distinct_center)
        {
            workspace.top_leaf_in_right_branch()
        } else {
            None
        };

        let snap_in_app_floating_pos = ui
            .ctx()
            .data_mut(|d| d.remove_temp::<bool>(self.id.with("snap_in_app_floating_pos")))
            .unwrap_or(false);

        // Prune any stale `NativeInitGeom` entries whose floating group was closed/removed.
        let native_init_ids_key = self.id.with("native_init_ids");
        ui.ctx().data_mut(|d| {
            if let Some(mut ids) = d.get_temp::<Vec<LeafId>>(native_init_ids_key) {
                let mut changed = false;
                ids.retain(|leaf_id| {
                    let still_floating = workspace.floating.iter().any(|g| g.id == *leaf_id);
                    if !still_floating {
                        d.remove::<NativeInitGeom>(self.id.with(("native_init_geom", *leaf_id)));
                        d.remove::<Pos2>(self.id.with(("return_in_app_pos", *leaf_id)));
                        changed = true;
                    }
                    still_floating
                });
                if changed {
                    if ids.is_empty() {
                        d.remove::<Vec<LeafId>>(native_init_ids_key);
                    } else {
                        d.insert_temp(native_init_ids_key, ids);
                    }
                }
            }
        });

        let mut render_ctx = RenderCtx {
            dock_id: self.id,
            tokens: &tokens,
            focused_leaf: workspace.focused_leaf,
            allow_chrome,
            allow_interact,
            collapse_left_leaf,
            collapse_right_leaf,
            cancelled_floating_snap,
            snap_in_app_floating_pos,
            active_drag: &mut active_drag,
            active_resize: &mut active_resize,
            actions: &mut actions,
            leaf_rects: &mut leaf_rects,
            docked_strips: &mut docked_strips,
            floating_targets: &mut floating_targets,
        };

        render_visible_root(
            ui,
            &mut workspace.root,
            main_rect,
            left_strip_rect.is_some(),
            right_strip_rect.is_some(),
            viewer,
            &mut render_ctx,
        );

        // Render floating windows when unlocked.
        if allow_chrome {
            render_floating(ui, &mut workspace.floating, viewer, &mut render_ctx);
        }

        // Render collapsed vertical Craft icon strip(s).
        let mut flyout_toggled_this_frame = false;
        if let Some(strip_rect) = left_strip_rect {
            let tabs: Vec<K> = workspace
                .collect_tabs_in_left_branch()
                .into_iter()
                .map(|(_, _, t)| t.clone())
                .collect();
            if render_collapsed_strip(
                ui,
                self.id,
                CollapseSide::Left,
                strip_rect,
                &tabs,
                allow_interact,
                &tokens,
                viewer,
                &mut active_flyout,
                &mut actions,
            ) {
                flyout_toggled_this_frame = true;
            }
        }
        if let Some(strip_rect) = right_strip_rect {
            let tabs: Vec<K> = workspace
                .collect_tabs_in_right_branch()
                .into_iter()
                .map(|(_, _, t)| t.clone())
                .collect();
            if render_collapsed_strip(
                ui,
                self.id,
                CollapseSide::Right,
                strip_rect,
                &tabs,
                allow_interact,
                &tokens,
                viewer,
                &mut active_flyout,
                &mut actions,
            ) {
                flyout_toggled_this_frame = true;
            }
        }

        // Render active Craft Flyout overlay when a collapsed strip icon is toggled open.
        let occupied_strips_w = left_strip_rect.map_or(0.0, |r| r.width())
            + right_strip_rect.map_or(0.0, |r| r.width());
        if allow_interact && let Some(flyout) = active_flyout.clone() {
            let strip_rect = match flyout.side {
                CollapseSide::Left => left_strip_rect,
                CollapseSide::Right => right_strip_rect,
            };
            if let Some(strip_rect) = strip_rect {
                let any_popup_was_open = egui::Popup::is_any_open(ui.ctx());
                let mut close_flyout = render_flyout(
                    ui,
                    self.id,
                    &flyout,
                    dock_rect,
                    strip_rect,
                    occupied_strips_w,
                    flyout_toggled_this_frame,
                    any_popup_was_open,
                    &tokens,
                    workspace,
                    viewer,
                    &mut actions,
                );
                if !close_flyout
                    && !drag_or_resize_cancelled
                    && !any_popup_was_open
                    && !egui::Popup::is_any_open(ui.ctx())
                    && !ui.ctx().egui_wants_keyboard_input()
                    && ui
                        .ctx()
                        .input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
                {
                    close_flyout = true;
                }
                if close_flyout {
                    active_flyout = None;
                }
            } else {
                active_flyout = None;
            }
        }

        // Persist or clear flyout state.
        if let Some(flyout) = active_flyout {
            ui.ctx()
                .data_mut(|d| d.insert_temp(flyout_state_id, flyout));
        } else {
            ui.ctx()
                .data_mut(|d| d.remove::<ActiveFlyout<K>>(flyout_state_id));
        }

        let primary_down = ui.ctx().input(|i| i.pointer.primary_down());

        // Paint tab-strip insertion bar OR translucent 5-zone drop overlay while pointer is held
        // (skip on the release frame to avoid a 1-frame flash).
        if let Some(drag) = &active_drag
            && primary_down
        {
            let overlay_painter = ui.ctx().layer_painter(egui::LayerId::new(
                Order::Foreground,
                self.id.with("drop_overlay"),
            ));
            let ignore_floating = match &drag.kind {
                DragKind::WholeGroup {
                    from_floating: true,
                    ..
                } => Some(drag.source_leaf),
                _ => None,
            };
            match find_strip_hit(
                ui.ctx(),
                &docked_strips,
                &floating_targets,
                drag.pointer,
                ignore_floating,
            ) {
                StripLookup::Hit(target) => {
                    let (local_slot, insert_x) = compute_tab_insert_slot(
                        target.strip_rect,
                        &target.tab_rects,
                        drag.pointer.x,
                    );
                    let insert_idx = target.visible_start + local_slot;
                    let is_noop = match &drag.kind {
                        DragKind::SingleTab { source_index, .. } => {
                            target.leaf_id == drag.source_leaf
                                && (insert_idx == *source_index || insert_idx == *source_index + 1)
                        }
                        DragKind::WholeGroup { .. } => target.leaf_id == drag.source_leaf,
                    };
                    if !is_noop {
                        paint_tab_insert_bar(
                            &overlay_painter,
                            target.strip_rect,
                            insert_x,
                            &tokens,
                        );
                    }
                }
                StripLookup::OccludedByFloating => {
                    // Pointer is over a floating window's body; do not paint drop overlays for
                    // occluded docked leaves underneath.
                }
                StripLookup::Miss => {
                    if matches!(workspace.root, DockNode::Empty) {
                        if matches!(
                            drag.kind,
                            DragKind::WholeGroup {
                                from_floating: true,
                                ..
                            }
                        ) {
                            let center_zone = empty_root_center_drop_rect(dock_rect);
                            if center_zone.contains(drag.pointer) {
                                paint_drop_overlay(
                                    &overlay_painter,
                                    dock_rect,
                                    Some(DropZone::Center),
                                    &tokens,
                                );
                            } else if dock_rect.contains(drag.pointer) {
                                paint_drop_overlay(&overlay_painter, dock_rect, None, &tokens);
                            }
                        } else if dock_rect.contains(drag.pointer) {
                            paint_drop_overlay(
                                &overlay_painter,
                                dock_rect,
                                Some(DropZone::Center),
                                &tokens,
                            );
                        }
                    } else {
                        for &(leaf_id, lrect) in &leaf_rects {
                            if lrect.expand(1.0).contains(drag.pointer) {
                                let skip_self = match &drag.kind {
                                    DragKind::SingleTab { is_sole_tab, .. } => {
                                        *is_sole_tab && leaf_id == drag.source_leaf
                                    }
                                    DragKind::WholeGroup { .. } => leaf_id == drag.source_leaf,
                                };
                                if !skip_self {
                                    let clamped = drag.pointer.clamp(lrect.min, lrect.max);
                                    let zone = drop_zone_for_point(lrect, clamped);
                                    paint_drop_overlay(&overlay_painter, lrect, zone, &tokens);
                                }
                                break;
                            }
                        }
                    }
                }
            }

            if let DragKind::WholeGroup {
                from_floating: false,
                ghost_label,
                ..
            } = &drag.kind
            {
                paint_group_drag_ghost(
                    &overlay_painter,
                    ui.ctx().content_rect(),
                    drag.pointer,
                    ghost_label,
                    &tokens,
                );
            }
        }

        // Commit or persist drag state.
        if let Some(drag) = active_drag {
            if !primary_down {
                let ignore_floating = match &drag.kind {
                    DragKind::WholeGroup {
                        from_floating: true,
                        ..
                    } => Some(drag.source_leaf),
                    _ => None,
                };
                // Pointer released: resolve drop target (unoccluded tab strips take priority).
                match find_strip_hit(
                    ui.ctx(),
                    &docked_strips,
                    &floating_targets,
                    drag.pointer,
                    ignore_floating,
                ) {
                    StripLookup::Hit(target) => {
                        let (local_slot, _) = compute_tab_insert_slot(
                            target.strip_rect,
                            &target.tab_rects,
                            drag.pointer.x,
                        );
                        let insert_idx = target.visible_start + local_slot;
                        match drag.kind {
                            DragKind::SingleTab { tab, .. } => {
                                actions.push(DockAction::InsertTabAt {
                                    tab,
                                    target_leaf: target.leaf_id,
                                    insert_idx,
                                });
                            }
                            DragKind::WholeGroup { .. } => {
                                if target.leaf_id != drag.source_leaf {
                                    actions.push(DockAction::InsertGroupAt {
                                        source_leaf: drag.source_leaf,
                                        target_leaf: target.leaf_id,
                                        insert_idx,
                                    });
                                }
                            }
                        }
                    }
                    StripLookup::OccludedByFloating => {
                        // Released over a floating window's body: safe no-op (never drops through
                        // to occluded docked leaves/strips underneath).
                    }
                    StripLookup::Miss => {
                        if matches!(workspace.root, DockNode::Empty) {
                            match drag.kind {
                                DragKind::SingleTab { tab, .. } => {
                                    if dock_rect.contains(drag.pointer) {
                                        actions.push(DockAction::DockToEmptyRoot(tab));
                                    }
                                }
                                DragKind::WholeGroup {
                                    from_floating: true,
                                    ..
                                } => {
                                    if empty_root_center_drop_rect(dock_rect).contains(drag.pointer)
                                    {
                                        actions.push(DockAction::DockGroupToEmptyRoot(
                                            drag.source_leaf,
                                        ));
                                    }
                                }
                                DragKind::WholeGroup {
                                    from_floating: false,
                                    ..
                                } => {
                                    if dock_rect.contains(drag.pointer) {
                                        actions.push(DockAction::DockGroupToEmptyRoot(
                                            drag.source_leaf,
                                        ));
                                    }
                                }
                            }
                        } else if let Some((target_leaf, lrect)) = leaf_rects
                            .iter()
                            .copied()
                            .find(|(_, r)| r.expand(1.0).contains(drag.pointer))
                        {
                            let clamped = drag.pointer.clamp(lrect.min, lrect.max);
                            if let Some(zone) = drop_zone_for_point(lrect, clamped) {
                                match drag.kind {
                                    DragKind::SingleTab { tab, .. } => {
                                        actions.push(DockAction::MoveTab {
                                            tab,
                                            target_leaf,
                                            zone,
                                        });
                                    }
                                    DragKind::WholeGroup { .. } => {
                                        if target_leaf != drag.source_leaf {
                                            actions.push(DockAction::MoveGroup {
                                                source_leaf: drag.source_leaf,
                                                target_leaf,
                                                zone,
                                            });
                                        }
                                    }
                                }
                            }
                        } else if !dock_rect.contains(drag.pointer) {
                            match drag.kind {
                                DragKind::SingleTab { tab, .. } => {
                                    actions.push(DockAction::TearOff {
                                        tab,
                                        pos: drag.pointer,
                                    });
                                }
                                DragKind::WholeGroup {
                                    from_floating: false,
                                    ..
                                } => {
                                    actions.push(DockAction::FloatGroup {
                                        source_leaf: drag.source_leaf,
                                        pos: [drag.pointer.x, drag.pointer.y],
                                        size: [380.0, 280.0],
                                    });
                                }
                                DragKind::WholeGroup {
                                    from_floating: true,
                                    ..
                                } => {
                                    // Already floating at its moved position; keep it there.
                                }
                            }
                        }
                    }
                }
                ui.ctx()
                    .data_mut(|d| d.remove::<ActiveDrag<K>>(drag_state_id));
            } else {
                ui.ctx().data_mut(|d| d.insert_temp(drag_state_id, drag));
            }
        }

        // Commit or persist floating resize state.
        if let Some(resize) = active_resize {
            if !primary_down {
                ui.ctx()
                    .data_mut(|d| d.remove::<ActiveResize>(resize_state_id));
            } else {
                ui.ctx()
                    .data_mut(|d| d.insert_temp(resize_state_id, resize));
            }
        }

        // INVARIANT: Apply deferred structural mutations after rendering so split/close/float
        // actions never invalidate rects or `LeafId`s mid-frame.
        for action in actions {
            match action {
                DockAction::SelectTab { leaf, index } => {
                    let _ = workspace.set_active_tab(leaf, index);
                }
                DockAction::FocusLeaf(leaf) => {
                    workspace.focused_leaf = Some(leaf);
                }
                DockAction::CloseTab(tab) => {
                    let _ = workspace.remove_tab(&tab);
                }
                DockAction::CloseTabs(tabs) => {
                    for tab in tabs {
                        let _ = workspace.remove_tab(&tab);
                    }
                }
                DockAction::MoveTab {
                    tab,
                    target_leaf,
                    zone,
                } => {
                    let _ = workspace.move_tab(tab, target_leaf, zone);
                }
                DockAction::InsertTabAt {
                    tab,
                    target_leaf,
                    insert_idx,
                } => {
                    let _ = workspace.insert_tab_at(tab, target_leaf, insert_idx);
                }
                DockAction::DockToEmptyRoot(tab) => {
                    let _ = workspace.dock_to_empty_root(tab);
                }
                DockAction::TearOff { tab, pos } => {
                    let _ = workspace.tear_off_tab(tab, [pos.x, pos.y], [380.0, 280.0]);
                }
                DockAction::MoveGroup {
                    source_leaf,
                    target_leaf,
                    zone,
                } => {
                    let _ = workspace.move_group(source_leaf, target_leaf, zone);
                }
                DockAction::InsertGroupAt {
                    source_leaf,
                    target_leaf,
                    insert_idx,
                } => {
                    let _ = workspace.insert_group_at(source_leaf, target_leaf, insert_idx);
                }
                DockAction::DockGroupToEmptyRoot(source_leaf) => {
                    let _ = workspace.dock_group_to_empty_root(source_leaf);
                }
                DockAction::FloatGroup {
                    source_leaf,
                    pos,
                    size,
                } => {
                    let _ = workspace.float_group(source_leaf, pos, size);
                }
                DockAction::RedockFloatingGroup(floating_id) => {
                    ui.ctx().data_mut(|d| {
                        d.remove::<NativeInitGeom>(self.id.with(("native_init_geom", floating_id)));
                        d.remove::<Pos2>(self.id.with(("return_in_app_pos", floating_id)));
                        d.get_temp_mut_or_default::<Vec<LeafId>>(self.id.with("native_init_ids"))
                            .retain(|id| *id != floating_id);
                    });
                    let _ = workspace.redock_floating_group(floating_id);
                }
                DockAction::SetFloatingNative { id, native } => {
                    let main_inner_min = ui.ctx().input(|i| i.viewport().inner_rect.map(|r| r.min));
                    let viewport = ui.ctx().content_rect();
                    if native {
                        if let Some(group) = workspace
                            .floating
                            .iter_mut()
                            .find(|g| g.id == id && !g.native)
                        {
                            if let Some(origin) = main_inner_min
                                && origin.x.is_finite()
                                && origin.y.is_finite()
                                && group.pos[0].is_finite()
                                && group.pos[1].is_finite()
                            {
                                group.pos = [origin.x + group.pos[0], origin.y + group.pos[1]];
                            }
                            ui.ctx().data_mut(|d| {
                                d.remove::<Pos2>(self.id.with(("return_in_app_pos", id)));
                            });
                            let _ = workspace.set_floating_native(id, true);
                        }
                    } else if let Some(group) = workspace
                        .floating
                        .iter_mut()
                        .find(|g| g.id == id && g.native)
                    {
                        if let Some(origin) = main_inner_min
                            && origin.x.is_finite()
                            && origin.y.is_finite()
                            && group.pos[0].is_finite()
                            && group.pos[1].is_finite()
                        {
                            group.pos = [group.pos[0] - origin.x, group.pos[1] - origin.y];
                        }
                        clamp_floating_into_viewport(group, viewport);
                        let snap = Pos2::new(group.pos[0], group.pos[1]);
                        ui.ctx().data_mut(|d| {
                            let ids = d.get_temp_mut_or_default::<Vec<LeafId>>(
                                self.id.with("native_init_ids"),
                            );
                            if !ids.contains(&id) {
                                ids.push(id);
                            }
                            d.remove::<NativeInitGeom>(self.id.with(("native_init_geom", id)));
                            d.insert_temp(self.id.with(("return_in_app_pos", id)), snap);
                        });
                        let _ = workspace.set_floating_native(id, false);
                    }
                }
                DockAction::CollapseSide(side) => match side {
                    CollapseSide::Left => workspace.set_collapsed_left(true),
                    CollapseSide::Right => workspace.set_collapsed_right(true),
                },
                DockAction::ExpandSide(side) => match side {
                    CollapseSide::Left => workspace.set_collapsed_left(false),
                    CollapseSide::Right => workspace.set_collapsed_right(false),
                },
            }
        }
    }
}
