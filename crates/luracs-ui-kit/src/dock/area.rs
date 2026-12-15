//! `DockArea` renderer and `DockTabViewer` trait for [`DockWorkspace`].

use std::hash::Hash;

use egui::{
    Align, Area, CentralPanel, Color32, CornerRadius, CursorIcon, FontId, Frame, Id, Key, Layout,
    Margin, Modifiers, Order, Pos2, Rect, ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder,
    Vec2, ViewportBuilder, ViewportClass, ViewportId,
};
use luracs_ui_theme::{Tokens, tokens_from_ctx};

use crate::dock::drop::{DropZone, SplitAxis, drop_zone_for_point, paint_drop_overlay};
use crate::dock::workspace::{
    DEFAULT_FLYOUT_WIDTH, DockNode, DockWorkspace, FloatingGroup, LeafId, MAX_FLYOUT_WIDTH,
    MIN_FLYOUT_WIDTH, clamp_fraction,
};
use crate::icons::{IconId, icon_rect_in, paint_icon};
use crate::tabs::{
    CollapseSide, TabContextAction, TabItem, TabStrip, compute_tab_insert_slot,
    paint_tab_insert_bar,
};
use crate::widgets::{Divider, IconButton};

/// Width of the collapsed vertical Craft icon strip in logical points.
pub const COLLAPSED_STRIP_WIDTH: f32 = 36.0;
/// Hit strip width for resizing a Craft flyout overlay in logical points.
const FLYOUT_RESIZE_HIT_WIDTH: f32 = 6.0;

/// Minimum width of a floating dock window in logical points.
const FLOATING_MIN_WIDTH: f32 = 200.0;
/// Minimum height of a floating dock window in logical points.
const FLOATING_MIN_HEIGHT: f32 = 140.0;
/// Edge resize outward overhang beyond the floating window border in logical points.
const RESIZE_OUTER_OVERHANG: f32 = 3.0;
/// Edge resize inward intrusion on left/right/bottom borders in logical points.
const RESIZE_EDGE_INSET: f32 = 4.0;
/// Slim top-edge inward intrusion so the tab strip and grip band interior stay unobstructed.
const RESIZE_TOP_INSET: f32 = 3.0;
/// Corner resize inward horizontal/bottom extent in logical points.
const RESIZE_CORNER_INSET: f32 = 7.0;
/// Top corner resize inward vertical extent so tabs and grip band remain unobstructed.
const RESIZE_TOP_CORNER_V_INSET: f32 = 5.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ResizeEdge {
    Left,
    Right,
    Top,
    Bottom,
    Nw,
    Ne,
    Sw,
    Se,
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

#[derive(Clone, Copy, Debug)]
struct ActiveResize {
    group_id: LeafId,
    edge: ResizeEdge,
    start_pointer: Pos2,
    start_rect: Rect,
}

#[derive(Clone, Copy, Debug, Default)]
struct NativeInitGeom {
    pos: Option<Pos2>,
    size: Vec2,
}

/// Trait implemented by applications to supply tab titles, icons, closability, and body UI.
pub trait DockTabViewer {
    /// Tab key type stored in [`DockWorkspace`].
    type Tab;

    /// Display title shown in the tab strip.
    fn title(&mut self, tab: &Self::Tab) -> String;

    /// Optional vector icon shown before the tab title.
    fn icon(&mut self, tab: &Self::Tab) -> Option<IconId> {
        let _ = tab;
        None
    }

    /// Whether the tab shows a close button and can be closed by the user.
    fn closable(&self, tab: &Self::Tab) -> bool {
        let _ = tab;
        true
    }

    /// Render the active tab's body contents.
    fn ui(&mut self, ui: &mut Ui, tab: &mut Self::Tab);
}

#[derive(Clone)]
enum DragKind<K> {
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

#[derive(Clone, Debug, PartialEq, Eq)]
struct ActiveFlyout<K> {
    side: CollapseSide,
    tab: K,
}

#[derive(Clone)]
struct ActiveDrag<K> {
    source_leaf: LeafId,
    kind: DragKind<K>,
    pointer: Pos2,
}

enum DockAction<K> {
    SelectTab { leaf: LeafId, index: usize },
    FocusLeaf(LeafId),
    CloseTab(K),
    CloseTabs(Vec<K>),
    MoveTab { tab: K, target_leaf: LeafId, zone: DropZone },
    InsertTabAt { tab: K, target_leaf: LeafId, insert_idx: usize },
    DockToEmptyRoot(K),
    TearOff { tab: K, pos: Pos2 },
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
    SetFloatingNative { id: LeafId, native: bool },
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

impl DockArea {
    /// Create a new [`DockArea`] keyed by `id_salt`.
    #[must_use]
    pub fn new(id_salt: impl std::hash::Hash + std::fmt::Debug) -> Self {
        Self {
            id: Id::unique(id_salt),
            locked: false,
            interactive: true,
        }
    }

    /// Enable locked mode (e.g. SI Mode): hides tab strips, disables dragging/closing/splitting,
    /// and renders the active panel body full-bleed.
    #[must_use]
    pub const fn locked(mut self, locked: bool) -> Self {
        self.locked = locked;
        self
    }

    /// Enable or disable splitter and tab drag interaction (e.g. set `false` while a modal is open).
    #[must_use]
    pub const fn interactive(mut self, interactive: bool) -> Self {
        self.interactive = interactive;
        self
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

    /// Render `workspace` into `ui` using `viewer`.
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
            ui.ctx().data(|d| d.get_temp::<ActiveDrag<K>>(drag_state_id))
        };

        let mut active_resize: Option<ActiveResize> = if self.locked || !self.interactive {
            ui.ctx()
                .data_mut(|d| d.remove::<ActiveResize>(resize_state_id));
            None
        } else {
            ui.ctx().data(|d| d.get_temp::<ActiveResize>(resize_state_id))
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
        let left_strip_rect =
            if left_collapsed && main_rect.width() > COLLAPSED_STRIP_WIDTH + 40.0 {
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
        if allow_interact
            && let Some(flyout) = active_flyout.clone()
        {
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
                    let (local_slot, insert_x) =
                        compute_tab_insert_slot(target.strip_rect, &target.tab_rects, drag.pointer.x);
                    let insert_idx = target.visible_start + local_slot;
                    let is_noop = match &drag.kind {
                        DragKind::SingleTab { source_index, .. } => {
                            target.leaf_id == drag.source_leaf
                                && (insert_idx == *source_index
                                    || insert_idx == *source_index + 1)
                        }
                        DragKind::WholeGroup { .. } => target.leaf_id == drag.source_leaf,
                    };
                    if !is_noop {
                        paint_tab_insert_bar(&overlay_painter, target.strip_rect, insert_x, &tokens);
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
                                    if empty_root_center_drop_rect(dock_rect)
                                        .contains(drag.pointer)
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
                ui.ctx()
                    .data_mut(|d| d.insert_temp(drag_state_id, drag));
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

        // Apply deferred structural mutations after rendering.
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
                        if let Some(group) =
                            workspace.floating.iter_mut().find(|g| g.id == id && !g.native)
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
                    } else if let Some(group) =
                        workspace.floating.iter_mut().find(|g| g.id == id && g.native)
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
                            let ids =
                                d.get_temp_mut_or_default::<Vec<LeafId>>(self.id.with("native_init_ids"));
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

struct StripTarget {
    leaf_id: LeafId,
    strip_rect: Rect,
    visible_start: usize,
    tab_rects: Vec<Rect>,
}

struct FloatingTarget {
    layer_id: egui::LayerId,
    full_rect: Rect,
    strip: StripTarget,
}

enum StripLookup<'a> {
    Hit(&'a StripTarget),
    OccludedByFloating,
    Miss,
}

struct RenderCtx<'a, K> {
    dock_id: Id,
    tokens: &'a Tokens,
    focused_leaf: Option<LeafId>,
    allow_chrome: bool,
    allow_interact: bool,
    collapse_left_leaf: Option<LeafId>,
    collapse_right_leaf: Option<LeafId>,
    cancelled_floating_snap: Option<(LeafId, Pos2)>,
    snap_in_app_floating_pos: bool,
    active_drag: &'a mut Option<ActiveDrag<K>>,
    active_resize: &'a mut Option<ActiveResize>,
    actions: &'a mut Vec<DockAction<K>>,
    leaf_rects: &'a mut Vec<(LeafId, Rect)>,
    docked_strips: &'a mut Vec<StripTarget>,
    floating_targets: &'a mut Vec<FloatingTarget>,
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

    render_node(ui, first, first_rect, path.wrapping_mul(2).wrapping_add(1), viewer, rcx);
    render_node(ui, second, second_rect, path.wrapping_mul(2).wrapping_add(2), viewer, rcx);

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
        ui.painter().rect_filled(
            wide,
            CornerRadius::ZERO,
            rcx.tokens.colors.accent.accent,
        );
    } else {
        ui.painter().rect_filled(
            line_rect,
            CornerRadius::ZERO,
            rcx.tokens.colors.line.divider,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn render_collapsed_strip<K, V>(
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
fn render_flyout<K, V>(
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
                Vec2::new((panel_rect.width() - 2.0).max(1.0), (header_h - 1.0).max(1.0)),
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
            let (title_rect, _) = header_ui.allocate_exact_size(
                Vec2::new(title_max_w, header_rect.height()),
                Sense::hover(),
            );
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
            let resize_resp = ui.interact(
                resize_hit_rect,
                area_id.with("resize_edge"),
                Sense::drag(),
            );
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

fn find_tab_mut<'a, K: PartialEq>(node: &'a mut DockNode<K>, target: &K) -> Option<&'a mut K> {
    match node {
        DockNode::Empty => None,
        DockNode::Leaf { tabs, .. } => tabs.iter_mut().find(|t| *t == target),
        DockNode::Split { first, second, .. } => {
            find_tab_mut(first, target).or_else(|| find_tab_mut(second, target))
        }
    }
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
            let active_title = tab_items
                .get(active)
                .map_or("", |item| item.title.as_str());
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

fn render_floating<K, V>(
    ui: &Ui,
    floating: &mut [FloatingGroup<K>],
    viewer: &mut V,
    rcx: &mut RenderCtx<'_, K>,
) where
    K: Clone + PartialEq + Eq + Hash + Send + Sync + 'static,
    V: DockTabViewer<Tab = K>,
{
    let floating_r = rcx
        .tokens
        .shape
        .floating_radius
        .round()
        .clamp(0.0, 255.0) as u8;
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

        // If this group transitioned from native -> in-app (either via action or programmatically),
        // clear the cached native viewport geometry and force a clean position reset so stale
        // `egui::AreaState` from before pop-out never overrides the returned position.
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
                let resized = apply_floating_resize(resize.start_rect, resize.edge, ptr - resize.start_pointer, viewport);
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

fn clamp_floating_into_viewport<K>(group: &mut FloatingGroup<K>, viewport: Rect) {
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

fn render_native_floating_group<K, V>(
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

    // Cache the initial geometry once when entering native mode so `ViewportBuilder::patch()`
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
            if class != ViewportClass::EmbeddedWindow && vui.input(|i| i.viewport().close_requested()) {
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
                // In egui 0.38, `EmbeddedWindow` means egui already wrapped `vui` inside an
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

fn resize_edge_rect(win: Rect, edge: ResizeEdge) -> Rect {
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
            Pos2::new((win.right() - c_in).max(win.left() + c_in), win.top() + top_in),
        ),
        ResizeEdge::Bottom => Rect::from_min_max(
            Pos2::new(win.left() + c_in, win.bottom() - edge_in),
            Pos2::new((win.right() - c_in).max(win.left() + c_in), win.bottom() + out),
        ),
        ResizeEdge::Left => Rect::from_min_max(
            Pos2::new(win.left() - out, win.top() + top_c_v),
            Pos2::new(win.left() + edge_in, (win.bottom() - c_in).max(win.top() + top_c_v)),
        ),
        ResizeEdge::Right => Rect::from_min_max(
            Pos2::new(win.right() - edge_in, win.top() + top_c_v),
            Pos2::new(win.right() + out, (win.bottom() - c_in).max(win.top() + top_c_v)),
        ),
    }
}

fn apply_floating_resize(start: Rect, edge: ResizeEdge, delta: Vec2, viewport: Rect) -> Rect {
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

fn empty_root_center_drop_rect(dock_rect: Rect) -> Rect {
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

fn group_ghost_label(active_title: &str, tab_count: usize) -> String {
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

fn paint_group_drag_ghost(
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

fn find_strip_hit<'a>(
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

fn hash_tab<K: Hash>(tab: &K) -> u64 {
    use std::hash::Hasher;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    tab.hash(&mut hasher);
    hasher.finish()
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
