//! `DockArea` renderer and `DockTabViewer` trait for [`DockWorkspace`].

use std::hash::Hash;

use egui::{
    Align, Area, CornerRadius, CursorIcon, Frame, Id, Layout, Margin, Order, Pos2, Rect, Sense,
    Stroke, Ui, UiBuilder, Vec2,
};
use luracs_ui_theme::{Tokens, tokens_from_ctx};

use crate::dock::drop::{DropZone, SplitAxis, drop_zone_for_point, paint_drop_overlay};
use crate::dock::workspace::{DockNode, DockWorkspace, LeafId, clamp_fraction};
use crate::icons::IconId;
use crate::tabs::{TabItem, TabStrip, compute_tab_insert_slot, paint_tab_insert_bar};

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
struct ActiveTabDrag<K> {
    tab: K,
    source_leaf: LeafId,
    source_index: usize,
    is_sole_tab: bool,
    pointer: Pos2,
}

enum DockAction<K> {
    SelectTab { leaf: LeafId, index: usize },
    FocusLeaf(LeafId),
    CloseTab(K),
    MoveTab { tab: K, target_leaf: LeafId, zone: DropZone },
    InsertTabAt { tab: K, target_leaf: LeafId, insert_idx: usize },
    DockToEmptyRoot(K),
    TearOff { tab: K, pos: Pos2 },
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

    /// Render `workspace` into `ui` using `viewer`.
    pub fn show<K, V>(self, ui: &mut Ui, workspace: &mut DockWorkspace<K>, viewer: &mut V)
    where
        K: Clone + PartialEq + Eq + Hash + Send + Sync + 'static,
        V: DockTabViewer<Tab = K>,
    {
        let tokens = tokens_from_ctx(ui.ctx());
        let dock_rect = ui.available_rect_before_wrap();
        ui.allocate_rect(dock_rect, Sense::hover());

        if matches!(workspace.root, DockNode::Empty) && workspace.floating.is_empty() {
            ui.painter()
                .rect_filled(dock_rect, CornerRadius::ZERO, tokens.colors.surface.canvas);
            return;
        }

        let drag_state_id = self.id.with("active_tab_drag");
        let mut active_drag: Option<ActiveTabDrag<K>> = if self.locked || !self.interactive {
            ui.ctx()
                .data_mut(|d| d.remove::<ActiveTabDrag<K>>(drag_state_id));
            None
        } else {
            ui.ctx().data(|d| d.get_temp::<ActiveTabDrag<K>>(drag_state_id))
        };

        let mut actions: Vec<DockAction<K>> = Vec::new();
        let mut leaf_rects: Vec<(LeafId, Rect)> = Vec::new();
        let mut docked_strips: Vec<StripTarget> = Vec::new();
        let mut floating_targets: Vec<FloatingTarget> = Vec::new();
        let allow_chrome = !self.locked;
        let allow_interact = !self.locked && self.interactive;

        let mut render_ctx = RenderCtx {
            dock_id: self.id,
            tokens: &tokens,
            focused_leaf: workspace.focused_leaf,
            allow_chrome,
            allow_interact,
            active_drag: &mut active_drag,
            actions: &mut actions,
            leaf_rects: &mut leaf_rects,
            docked_strips: &mut docked_strips,
            floating_targets: &mut floating_targets,
        };

        render_node(ui, &mut workspace.root, dock_rect, 0, viewer, &mut render_ctx);

        // Render floating windows when unlocked.
        if allow_chrome {
            render_floating(ui, &mut workspace.floating, viewer, &mut render_ctx);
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
            match find_strip_hit(ui.ctx(), &docked_strips, &floating_targets, drag.pointer) {
                StripLookup::Hit(target) => {
                    let (insert_idx, insert_x) =
                        compute_tab_insert_slot(target.strip_rect, &target.tab_rects, drag.pointer.x);
                    let is_noop = target.leaf_id == drag.source_leaf
                        && (insert_idx == drag.source_index
                            || insert_idx == drag.source_index + 1);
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
                        if dock_rect.contains(drag.pointer) {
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
                                if !(drag.is_sole_tab && leaf_id == drag.source_leaf) {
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
        }

        // Commit or persist drag state.
        if let Some(drag) = active_drag {
            if !primary_down {
                // Pointer released: resolve drop target (unoccluded tab strips take priority).
                match find_strip_hit(ui.ctx(), &docked_strips, &floating_targets, drag.pointer) {
                    StripLookup::Hit(target) => {
                        let (insert_idx, _) = compute_tab_insert_slot(
                            target.strip_rect,
                            &target.tab_rects,
                            drag.pointer.x,
                        );
                        actions.push(DockAction::InsertTabAt {
                            tab: drag.tab,
                            target_leaf: target.leaf_id,
                            insert_idx,
                        });
                    }
                    StripLookup::OccludedByFloating => {
                        // Released over a floating window's body: safe no-op (never drops through
                        // to occluded docked leaves/strips underneath).
                    }
                    StripLookup::Miss => {
                        if matches!(workspace.root, DockNode::Empty)
                            && dock_rect.contains(drag.pointer)
                        {
                            actions.push(DockAction::DockToEmptyRoot(drag.tab));
                        } else if let Some((target_leaf, lrect)) = leaf_rects
                            .iter()
                            .copied()
                            .find(|(_, r)| r.expand(1.0).contains(drag.pointer))
                        {
                            let clamped = drag.pointer.clamp(lrect.min, lrect.max);
                            if let Some(zone) = drop_zone_for_point(lrect, clamped) {
                                actions.push(DockAction::MoveTab {
                                    tab: drag.tab,
                                    target_leaf,
                                    zone,
                                });
                            }
                        } else if !dock_rect.contains(drag.pointer) {
                            actions.push(DockAction::TearOff {
                                tab: drag.tab,
                                pos: drag.pointer,
                            });
                        }
                    }
                }
                ui.ctx()
                    .data_mut(|d| d.remove::<ActiveTabDrag<K>>(drag_state_id));
            } else {
                ui.ctx()
                    .data_mut(|d| d.insert_temp(drag_state_id, drag));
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
            }
        }
    }
}

struct StripTarget {
    leaf_id: LeafId,
    strip_rect: Rect,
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
    active_drag: &'a mut Option<ActiveTabDrag<K>>,
    actions: &'a mut Vec<DockAction<K>>,
    leaf_rects: &'a mut Vec<(LeafId, Rect)>,
    docked_strips: &'a mut Vec<StripTarget>,
    floating_targets: &'a mut Vec<FloatingTarget>,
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
            first,
            second,
        } => {
            *fraction = clamp_fraction(*fraction);
            let (first_rect, second_rect, line_rect, hit_rect) =
                split_rects(rect, *axis, *fraction);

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
                    *fraction = 0.5;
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
        let strip_out = TabStrip::new(rcx.dock_id.with(("tabs", leaf_id)), &tab_items, active)
            .interactive(rcx.allow_interact)
            .focused(rcx.focused_leaf == Some(leaf_id))
            .show(&mut strip_ui);

        rcx.docked_strips.push(StripTarget {
            leaf_id,
            strip_rect: strip_out.strip_rect,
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
        {
            rcx.actions.push(DockAction::CloseTab(tab.clone()));
        }
        if let Some(idx) = strip_out.drag_started
            && let Some(tab) = tabs.get(idx)
        {
            let pos = strip_out
                .drag_pos
                .or_else(|| ui.ctx().pointer_latest_pos())
                .unwrap_or_else(|| strip_rect.center());
            *rcx.active_drag = Some(ActiveTabDrag {
                tab: tab.clone(),
                source_leaf: leaf_id,
                source_index: idx,
                is_sole_tab: tabs.len() == 1,
                pointer: pos,
            });
        }
        if let Some(pos) = strip_out.drag_pos
            && let Some(drag) = rcx.active_drag.as_mut()
            && drag.source_leaf == leaf_id
        {
            drag.pointer = pos;
        }
        if let Some((_, pos)) = strip_out.drag_stopped
            && let Some(drag) = rcx.active_drag.as_mut()
            && drag.source_leaf == leaf_id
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
    floating: &mut [crate::dock::workspace::FloatingGroup<K>],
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

    for group in floating.iter_mut() {
        if group.tabs.is_empty() {
            continue;
        }
        if group.active >= group.tabs.len() {
            group.active = group.tabs.len() - 1;
        }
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

        let mut captured_strip: Option<StripTarget> = None;
        let resp = Area::new(area_id)
            .order(Order::Middle)
            .default_pos(clamped_pos)
            .constrain_to(viewport)
            .movable(rcx.allow_interact)
            .show(ui.ctx(), |ui| {
                frame.show(ui, |ui| {
                    let size = Vec2::new(group.size[0].max(200.0), group.size[1].max(140.0));
                    ui.set_min_size(size);
                    ui.set_max_size(size);
                    let rect = ui.available_rect_before_wrap();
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
                        .top_corner_radius(floating_r)
                        .show(ui);

                    captured_strip = Some(StripTarget {
                        leaf_id: group.id,
                        strip_rect: strip_out.strip_rect,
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
                    {
                        rcx.actions.push(DockAction::CloseTab(tab.clone()));
                    }
                    if let Some(idx) = strip_out.drag_started
                        && let Some(tab) = group.tabs.get(idx)
                    {
                        let pos = strip_out
                            .drag_pos
                            .or_else(|| ui.ctx().pointer_latest_pos())
                            .unwrap_or_else(|| rect.center());
                        *rcx.active_drag = Some(ActiveTabDrag {
                            tab: tab.clone(),
                            source_leaf: group.id,
                            source_index: idx,
                            is_sole_tab: group.tabs.len() == 1,
                            pointer: pos,
                        });
                    }
                    if let Some(pos) = strip_out.drag_pos
                        && let Some(drag) = rcx.active_drag.as_mut()
                        && drag.source_leaf == group.id
                    {
                        drag.pointer = pos;
                    }
                    if let Some((_, pos)) = strip_out.drag_stopped
                        && let Some(drag) = rcx.active_drag.as_mut()
                        && drag.source_leaf == group.id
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
) -> StripLookup<'a> {
    // 1. Check the actual front-most egui layer at `pointer` first so floating z-order and
    //    floating-body occlusion are respected strictly.
    if let Some(top_layer) = ctx.layer_id_at(pointer)
        && let Some(fw) = floating_targets.iter().find(|fw| fw.layer_id == top_layer)
    {
        return if strip_hit_rect(fw.strip.strip_rect).contains(pointer) {
            StripLookup::Hit(&fw.strip)
        } else {
            StripLookup::OccludedByFloating
        };
    }

    // 2. Fallback for freshly spawned floating windows whose Area rect may not yet be indexed
    //    by `layer_id_at`: check floating windows in reverse paint order.
    if let Some(fw) = floating_targets
        .iter()
        .rev()
        .find(|fw| fw.full_rect.contains(pointer))
    {
        return if strip_hit_rect(fw.strip.strip_rect).contains(pointer) {
            StripLookup::Hit(&fw.strip)
        } else {
            StripLookup::OccludedByFloating
        };
    }

    // 3. No floating window covers `pointer`: hit-test docked tab strips.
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
