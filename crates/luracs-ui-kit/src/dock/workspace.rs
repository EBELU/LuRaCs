//! Serializable binary split tree ([`DockNode`]) and workspace state ([`DockWorkspace`]).
//!
//! Enforces tree structural invariants: split fractions clamped to
//! `[MIN_SPLIT_FRACTION, MAX_SPLIT_FRACTION]`, empty leaves pruned and single-child splits
//! collapsed, active tab indices clamped to valid bounds, and monotonic [`LeafId`] allocation.

use std::hash::{Hash, Hasher};

use serde::{Deserialize, Serialize};

use crate::dock::drop::{DropZone, SplitAxis};

/// Default Craft flyout overlay width in logical points.
pub const DEFAULT_FLYOUT_WIDTH: f32 = 300.0;
/// Maximum allowed Craft flyout overlay width in logical points.
pub const MAX_FLYOUT_WIDTH: f32 = 560.0;
/// Maximum allowed split fraction.
pub const MAX_SPLIT_FRACTION: f32 = 0.88;
/// Minimum allowed Craft flyout overlay width in logical points.
pub const MIN_FLYOUT_WIDTH: f32 = 220.0;

/// Minimum allowed split fraction.
pub const MIN_SPLIT_FRACTION: f32 = 0.12;

/// Binary split tree node representing a docked layout.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum DockNode<K> {
    /// Empty workspace with no open panels.
    #[default]
    Empty,
    /// Tabbed leaf container.
    Leaf {
        /// Unique identifier for this leaf within its [`DockWorkspace`].
        id: LeafId,
        /// Ordered tabs hosted in this leaf (non-empty after pruning).
        tabs: Vec<K>,
        /// Zero-based index of the currently active tab in `tabs`.
        active: usize,
    },
    /// Binary split between two child nodes.
    Split {
        /// Orientation of the split (`Horizontal` side-by-side or `Vertical` stacked).
        axis: SplitAxis,
        /// Clamped proportion `[MIN_SPLIT_FRACTION, MAX_SPLIT_FRACTION]` allocated to `first`.
        fraction: f32,
        /// Initial/factory split fraction restored when the user double-clicks the splitter.
        /// `None` in older serialized `layouts.json` files falls back to `0.5`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default_fraction: Option<f32>,
        /// Leading child node (left for horizontal splits, top for vertical splits).
        first: Box<Self>,
        /// Trailing child node (right for horizontal splits, bottom for vertical splits).
        second: Box<Self>,
    },
}

/// Serializable docking workspace owning a binary split tree and optional floating groups.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DockWorkspace<K> {
    /// Root node of the docked binary split tree.
    pub root: DockNode<K>,
    /// Currently focused docked leaf or floating group, if any.
    pub focused_leaf: Option<LeafId>,
    /// Monotonic counter used to allocate the next unique [`LeafId`].
    pub next_leaf_id: u64,
    /// Detached floating tab groups (rendered either in-app or in native OS viewports).
    #[serde(default = "Vec::new")]
    pub floating: Vec<FloatingGroup<K>>,
    /// Whether the collapsible outer-left column is currently collapsed into an icon strip.
    #[serde(default)]
    pub collapsed_left: bool,
    /// Whether the collapsible outer-right column is currently collapsed into an icon strip.
    #[serde(default)]
    pub collapsed_right: bool,
    /// User-resized width (`pt`) for the left flyout overlay, or `None` for [`DEFAULT_FLYOUT_WIDTH`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flyout_width_left: Option<f32>,
    /// User-resized width (`pt`) for the right flyout overlay, or `None` for [`DEFAULT_FLYOUT_WIDTH`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flyout_width_right: Option<f32>,
}

/// A detached floating tab group torn off from the docked tree.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FloatingGroup<K> {
    /// Unique identifier for this floating group within its [`DockWorkspace`].
    pub id: LeafId,
    /// Ordered tabs hosted in this floating group.
    pub tabs: Vec<K>,
    /// Zero-based index of the currently active tab in `tabs`.
    pub active: usize,
    /// Top-left position `[x, y]` in logical points (viewport-relative when in-app, screen-relative when native).
    pub pos: [f32; 2],
    /// Window dimensions `[width, height]` in logical points.
    pub size: [f32; 2],
    /// Whether this floating group is rendered in a native OS window (`true`)
    /// rather than an in-app floating area (`false`).
    #[serde(default)]
    pub native: bool,
}

struct Fnv1aHasher(u64);

/// Unique identifier for a docked leaf or floating tab group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LeafId(pub u64);

fn active_tab_of_leaf<K>(node: &DockNode<K>, target: LeafId) -> Option<&K> {
    match node {
        DockNode::Empty => None,
        DockNode::Leaf { id, tabs, active } => {
            if *id == target {
                tabs.get(*active).or_else(|| tabs.first())
            } else {
                None
            }
        }
        DockNode::Split { first, second, .. } => {
            active_tab_of_leaf(first, target).or_else(|| active_tab_of_leaf(second, target))
        }
    }
}

fn append_tabs_to_leaf<K: PartialEq>(
    node: &mut DockNode<K>,
    target: LeafId,
    new_tabs: Vec<K>,
) -> bool {
    let last_idx = new_tabs.len().saturating_sub(1);
    append_tabs_to_leaf_with_active(node, target, new_tabs, last_idx)
}

fn append_tabs_to_leaf_with_active<K: PartialEq>(
    node: &mut DockNode<K>,
    target: LeafId,
    new_tabs: Vec<K>,
    preferred_active: usize,
) -> bool {
    match node {
        DockNode::Empty => false,
        DockNode::Leaf { id, tabs, active } => {
            if *id != target {
                return false;
            }
            let clamped_pref = preferred_active.min(new_tabs.len().saturating_sub(1));
            let mut chosen_active = None;
            for (i, t) in new_tabs.into_iter().enumerate() {
                let final_idx = tabs
                    .iter()
                    .position(|existing| existing == &t)
                    .unwrap_or_else(|| {
                        tabs.push(t);
                        tabs.len() - 1
                    });
                if i == clamped_pref {
                    chosen_active = Some(final_idx);
                }
            }
            if let Some(idx) = chosen_active {
                *active = idx;
            }
            true
        }
        DockNode::Split { first, second, .. } => {
            if contains_leaf(first, target) {
                append_tabs_to_leaf_with_active(first, target, new_tabs, preferred_active)
            } else {
                append_tabs_to_leaf_with_active(second, target, new_tabs, preferred_active)
            }
        }
    }
}

fn backfill_default_fractions_in<K>(node: &mut DockNode<K>, reference: &DockNode<K>) {
    if let (
        DockNode::Split {
            axis,
            default_fraction,
            first,
            second,
            ..
        },
        DockNode::Split {
            axis: ref_axis,
            fraction: ref_fraction,
            default_fraction: ref_default,
            first: ref_first,
            second: ref_second,
        },
    ) = (node, reference)
        && *axis == *ref_axis
    {
        if default_fraction.is_none() {
            *default_fraction = Some(clamp_fraction(ref_default.unwrap_or(*ref_fraction)));
        }
        backfill_default_fractions_in(first, ref_first);
        backfill_default_fractions_in(second, ref_second);
    }
}

/// Clamps a split fraction to `[MIN_SPLIT_FRACTION, MAX_SPLIT_FRACTION]`, falling back to `0.5`
/// for non-finite inputs.
#[must_use]
pub const fn clamp_fraction(fraction: f32) -> f32 {
    if fraction.is_finite() {
        fraction.clamp(MIN_SPLIT_FRACTION, MAX_SPLIT_FRACTION)
    } else {
        0.5
    }
}

fn collect_indexed_tabs<'a, K>(node: &'a DockNode<K>, out: &mut Vec<(LeafId, usize, &'a K)>) {
    match node {
        DockNode::Empty => {}
        DockNode::Leaf { id, tabs, .. } => {
            for (idx, tab) in tabs.iter().enumerate() {
                out.push((*id, idx, tab));
            }
        }
        DockNode::Split { first, second, .. } => {
            collect_indexed_tabs(first, out);
            collect_indexed_tabs(second, out);
        }
    }
}

fn collect_tabs<'a, K>(node: &'a DockNode<K>, out: &mut Vec<&'a K>) {
    match node {
        DockNode::Empty => {}
        DockNode::Leaf { tabs, .. } => out.extend(tabs.iter()),
        DockNode::Split { first, second, .. } => {
            collect_tabs(first, out);
            collect_tabs(second, out);
        }
    }
}

fn contains_leaf<K>(node: &DockNode<K>, target: LeafId) -> bool {
    match node {
        DockNode::Empty => false,
        DockNode::Leaf { id, .. } => *id == target,
        DockNode::Split { first, second, .. } => {
            contains_leaf(first, target) || contains_leaf(second, target)
        }
    }
}

fn contains_tab_in<K: PartialEq>(node: &DockNode<K>, tab: &K) -> bool {
    match node {
        DockNode::Empty => false,
        DockNode::Leaf { tabs, .. } => tabs.iter().any(|t| t == tab),
        DockNode::Split { first, second, .. } => {
            contains_tab_in(first, tab) || contains_tab_in(second, tab)
        }
    }
}

fn find_leaf_mut<K>(node: &mut DockNode<K>, target: LeafId) -> Option<(&mut Vec<K>, &mut usize)> {
    match node {
        DockNode::Empty => None,
        DockNode::Leaf { id, tabs, active } => (*id == target).then_some((tabs, active)),
        DockNode::Split { first, second, .. } => {
            find_leaf_mut(first, target).or_else(|| find_leaf_mut(second, target))
        }
    }
}

fn find_leaf_with_any_in<K: PartialEq>(node: &DockNode<K>, candidates: &[K]) -> Option<LeafId> {
    match node {
        DockNode::Empty => None,
        DockNode::Leaf { id, tabs, .. } => {
            if tabs.iter().any(|t| candidates.contains(t)) {
                Some(*id)
            } else {
                None
            }
        }
        DockNode::Split { first, second, .. } => find_leaf_with_any_in(first, candidates)
            .or_else(|| find_leaf_with_any_in(second, candidates)),
    }
}

fn first_leaf_id_in<K>(node: &DockNode<K>) -> Option<LeafId> {
    match node {
        DockNode::Empty => None,
        DockNode::Leaf { id, .. } => Some(*id),
        DockNode::Split { first, second, .. } => {
            first_leaf_id_in(first).or_else(|| first_leaf_id_in(second))
        }
    }
}

fn focus_existing_in<K: PartialEq>(node: &mut DockNode<K>, tab: &K) -> Option<LeafId> {
    match node {
        DockNode::Empty => None,
        DockNode::Leaf { id, tabs, active } => tabs.iter().position(|t| t == tab).map(|idx| {
            *active = idx;
            *id
        }),
        DockNode::Split { first, second, .. } => {
            focus_existing_in(first, tab).or_else(|| focus_existing_in(second, tab))
        }
    }
}

fn has_any_tab<K>(node: &DockNode<K>) -> bool {
    match node {
        DockNode::Empty => false,
        DockNode::Leaf { tabs, .. } => !tabs.is_empty(),
        DockNode::Split { first, second, .. } => has_any_tab(first) || has_any_tab(second),
    }
}

fn hash_node<K: Hash>(node: &DockNode<K>, h: &mut Fnv1aHasher) {
    match node {
        DockNode::Empty => 0u8.hash(h),
        DockNode::Leaf { id, tabs, active } => {
            1u8.hash(h);
            id.hash(h);
            active.hash(h);
            tabs.len().hash(h);
            for t in tabs {
                t.hash(h);
            }
        }
        DockNode::Split {
            axis,
            fraction,
            first,
            second,
            ..
        } => {
            2u8.hash(h);
            axis.hash(h);
            // Quantize fraction to 1/10000 so float noise doesn't cause spurious dirty saves.
            ((*fraction * 10_000.0).round() as i32).hash(h);
            hash_node(first, h);
            hash_node(second, h);
        }
    }
}

fn is_active_tab_in<K: PartialEq>(node: &DockNode<K>, tab: &K) -> bool {
    match node {
        DockNode::Empty => false,
        DockNode::Leaf { tabs, active, .. } => tabs.get(*active).is_some_and(|t| t == tab),
        DockNode::Split { first, second, .. } => {
            is_active_tab_in(first, tab) || is_active_tab_in(second, tab)
        }
    }
}

fn is_collapsible_side_node<K>(node: &DockNode<K>, is_narrow: bool) -> bool {
    match node {
        DockNode::Leaf { tabs, .. } => !tabs.is_empty(),
        DockNode::Split {
            axis: SplitAxis::Vertical,
            ..
        } => is_narrow && has_any_tab(node),
        _ => false,
    }
}

fn is_sole_tab_of_leaf<K: PartialEq>(node: &DockNode<K>, target: LeafId, tab: &K) -> bool {
    match node {
        DockNode::Empty => false,
        DockNode::Leaf { id, tabs, .. } => *id == target && tabs.len() == 1 && &tabs[0] == tab,
        DockNode::Split { first, second, .. } => {
            is_sole_tab_of_leaf(first, target, tab) || is_sole_tab_of_leaf(second, target, tab)
        }
    }
}

fn leaf_contains_tab<K: PartialEq>(node: &DockNode<K>, target: LeafId, tab: &K) -> bool {
    match node {
        DockNode::Empty => false,
        DockNode::Leaf { id, tabs, .. } => *id == target && tabs.iter().any(|t| t == tab),
        DockNode::Split { first, second, .. } => {
            leaf_contains_tab(first, target, tab) || leaf_contains_tab(second, target, tab)
        }
    }
}

fn leaf_non_empty<K>(node: &DockNode<K>, target: LeafId) -> bool {
    match node {
        DockNode::Empty => false,
        DockNode::Leaf { id, tabs, .. } => *id == target && !tabs.is_empty(),
        DockNode::Split { first, second, .. } => {
            leaf_non_empty(first, target) || leaf_non_empty(second, target)
        }
    }
}

fn left_branch<K>(root: &DockNode<K>) -> Option<(&DockNode<K>, bool)> {
    match root {
        DockNode::Split {
            axis: SplitAxis::Horizontal,
            fraction,
            first,
            ..
        } => match first.as_ref() {
            DockNode::Split {
                axis: SplitAxis::Horizontal,
                fraction: inner_fraction,
                first: outer_left,
                ..
            } => Some((outer_left.as_ref(), *inner_fraction <= 0.45)),
            other => Some((other, *fraction <= 0.45)),
        },
        _ => None,
    }
}

fn max_leaf_id_in<K>(node: &DockNode<K>) -> u64 {
    match node {
        DockNode::Empty => 0,
        DockNode::Leaf { id, .. } => id.0,
        DockNode::Split { first, second, .. } => max_leaf_id_in(first).max(max_leaf_id_in(second)),
    }
}

// INVARIANT: Prune empty leaves bottom-up and collapse single-child splits so no reachable
// `DockNode::Split` ever holds an `Empty` child and no `DockNode::Leaf` ever holds zero tabs.
fn prune_node<K>(node: &mut DockNode<K>) {
    match node {
        DockNode::Empty => {}
        DockNode::Leaf { tabs, .. } => {
            if tabs.is_empty() {
                *node = DockNode::Empty;
            }
        }
        DockNode::Split { first, second, .. } => {
            prune_node(first);
            prune_node(second);
            let first_empty = matches!(**first, DockNode::Empty);
            let second_empty = matches!(**second, DockNode::Empty);
            if first_empty && second_empty {
                *node = DockNode::Empty;
            } else if first_empty {
                let replacement = std::mem::replace(second.as_mut(), DockNode::Empty);
                *node = replacement;
            } else if second_empty {
                let replacement = std::mem::replace(first.as_mut(), DockNode::Empty);
                *node = replacement;
            }
        }
    }
}

fn remove_tab_in<K: PartialEq>(node: &mut DockNode<K>, tab: &K) -> bool {
    match node {
        DockNode::Empty => false,
        DockNode::Leaf { tabs, active, .. } => {
            tabs.iter().position(|t| t == tab).is_some_and(|idx| {
                tabs.remove(idx);
                if *active >= tabs.len() && !tabs.is_empty() {
                    *active = tabs.len() - 1;
                }
                true
            })
        }
        DockNode::Split { first, second, .. } => {
            remove_tab_in(first, tab) || remove_tab_in(second, tab)
        }
    }
}

fn right_branch<K>(root: &DockNode<K>) -> Option<(&DockNode<K>, bool)> {
    match root {
        DockNode::Split {
            axis: SplitAxis::Horizontal,
            fraction,
            second,
            ..
        } => match second.as_ref() {
            DockNode::Split {
                axis: SplitAxis::Horizontal,
                fraction: inner_fraction,
                second: outer_right,
                ..
            } => Some((outer_right.as_ref(), *inner_fraction >= 0.55)),
            other => Some((other, *fraction >= 0.55)),
        },
        _ => None,
    }
}

const fn sanitize_floating_geometry(pos: [f32; 2], size: [f32; 2]) -> ([f32; 2], [f32; 2]) {
    let clean_pos = [
        if pos[0].is_finite() { pos[0] } else { 0.0 },
        if pos[1].is_finite() { pos[1] } else { 0.0 },
    ];
    let clean_size = [
        if size[0].is_finite() {
            size[0].max(120.0)
        } else {
            380.0
        },
        if size[1].is_finite() {
            size[1].max(120.0)
        } else {
            280.0
        },
    ];
    (clean_pos, clean_size)
}

const fn sanitize_flyout_width(width: Option<f32>) -> Option<f32> {
    match width {
        Some(w) if w.is_finite() => Some(w.clamp(MIN_FLYOUT_WIDTH, MAX_FLYOUT_WIDTH)),
        _ => None,
    }
}

// INVARIANT: Clamp active tab indices to `tabs.len() - 1` and normalize all split fractions
// to `[MIN_SPLIT_FRACTION, MAX_SPLIT_FRACTION]` before pruning or rendering.
fn sanitize_node<K>(node: &mut DockNode<K>) {
    match node {
        DockNode::Empty => {}
        DockNode::Leaf { tabs, active, .. } => {
            if !tabs.is_empty() && *active >= tabs.len() {
                *active = tabs.len() - 1;
            }
        }
        DockNode::Split {
            fraction,
            default_fraction,
            first,
            second,
            ..
        } => {
            *fraction = clamp_fraction(*fraction);
            *default_fraction = default_fraction.map(clamp_fraction);
            sanitize_node(first);
            sanitize_node(second);
        }
    }
}

fn set_active_in<K>(node: &mut DockNode<K>, target: LeafId, index: usize) -> bool {
    match node {
        DockNode::Empty => false,
        DockNode::Leaf { id, tabs, active } => {
            if *id == target && index < tabs.len() {
                *active = index;
                true
            } else {
                false
            }
        }
        DockNode::Split { first, second, .. } => {
            set_active_in(first, target, index) || set_active_in(second, target, index)
        }
    }
}

fn snapshot_default_fractions_in<K>(node: &mut DockNode<K>) {
    if let DockNode::Split {
        fraction,
        default_fraction,
        first,
        second,
        ..
    } = node
    {
        *default_fraction = Some(clamp_fraction(*fraction));
        snapshot_default_fractions_in(first);
        snapshot_default_fractions_in(second);
    }
}

fn split_node<K>(
    node: &mut DockNode<K>,
    target: LeafId,
    axis: SplitAxis,
    fraction: f32,
    new_first: bool,
    new_leaf: DockNode<K>,
) -> bool {
    match node {
        DockNode::Empty => false,
        DockNode::Leaf { id, .. } => {
            if *id != target {
                return false;
            }
            let existing = std::mem::replace(node, DockNode::Empty);
            let (first, second) = if new_first {
                (Box::new(new_leaf), Box::new(existing))
            } else {
                (Box::new(existing), Box::new(new_leaf))
            };
            *node = DockNode::Split {
                axis,
                fraction,
                default_fraction: Some(fraction),
                first,
                second,
            };
            true
        }
        DockNode::Split { first, second, .. } => {
            if contains_leaf(first, target) {
                split_node(first, target, axis, fraction, new_first, new_leaf)
            } else {
                split_node(second, target, axis, fraction, new_first, new_leaf)
            }
        }
    }
}

fn take_leaf_in<K>(node: &mut DockNode<K>, target: LeafId) -> Option<(Vec<K>, usize)> {
    match node {
        DockNode::Empty => None,
        DockNode::Leaf { id, tabs, active } => {
            if *id == target {
                let taken_tabs = std::mem::take(tabs);
                let taken_active = *active;
                *node = DockNode::Empty;
                Some((taken_tabs, taken_active))
            } else {
                None
            }
        }
        DockNode::Split { first, second, .. } => {
            take_leaf_in(first, target).or_else(|| take_leaf_in(second, target))
        }
    }
}

impl<K> DockWorkspace<K> {
    const fn alloc_leaf_id(&mut self) -> LeafId {
        let id = LeafId(self.next_leaf_id);
        self.next_leaf_id = self.next_leaf_id.saturating_add(1);
        id
    }

    /// Fills missing `default_fraction` values on matching splits from `reference`
    /// (for migrating older serialized workspaces without clobbering current ratios).
    pub fn backfill_default_fractions_from(&mut self, reference: &Self) {
        backfill_default_fractions_in(&mut self.root, &reference.root);
    }

    /// Collects `(leaf_id, tab_index, &tab)` for every tab in the collapsible left side branch.
    #[must_use]
    pub fn collect_tabs_in_left_branch(&self) -> Vec<(LeafId, usize, &K)> {
        let mut out = Vec::new();
        if let Some((node, is_narrow)) = left_branch(&self.root)
            && is_collapsible_side_node(node, is_narrow)
        {
            collect_indexed_tabs(node, &mut out);
        }
        out
    }

    /// Collects `(leaf_id, tab_index, &tab)` for every tab in the collapsible right side branch.
    #[must_use]
    pub fn collect_tabs_in_right_branch(&self) -> Vec<(LeafId, usize, &K)> {
        let mut out = Vec::new();
        if let Some((node, is_narrow)) = right_branch(&self.root)
            && is_collapsible_side_node(node, is_narrow)
        {
            collect_indexed_tabs(node, &mut out);
        }
        out
    }

    /// Returns `true` if `id` exists as a docked leaf or floating group in this workspace.
    #[must_use]
    pub fn contains_group(&self, id: LeafId) -> bool {
        contains_leaf(&self.root, id) || self.floating.iter().any(|g| g.id == id)
    }

    /// Returns the first leaf id in the docked tree, if any.
    #[must_use]
    pub fn first_leaf_id(&self) -> Option<LeafId> {
        first_leaf_id_in(&self.root)
    }

    fn first_visible_leaf_id(&self) -> Option<LeafId> {
        let left_c = self.collapsed_left && self.has_collapsible_left();
        let right_c = self.collapsed_right
            && self.has_collapsible_right()
            && (!left_c || self.has_distinct_center());
        if !left_c && !right_c {
            return self.first_leaf_id();
        }
        if let DockNode::Split {
            axis: SplitAxis::Horizontal,
            first,
            second,
            ..
        } = &self.root
        {
            match (left_c, right_c) {
                (true, false) => match first.as_ref() {
                    DockNode::Split {
                        axis: SplitAxis::Horizontal,
                        second: mid,
                        ..
                    } => first_leaf_id_in(mid).or_else(|| first_leaf_id_in(second)),
                    _ => first_leaf_id_in(second),
                },
                (false, true) => match second.as_ref() {
                    DockNode::Split {
                        axis: SplitAxis::Horizontal,
                        first: mid,
                        ..
                    } => first_leaf_id_in(first).or_else(|| first_leaf_id_in(mid)),
                    _ => first_leaf_id_in(first),
                },
                (true, true) => match (first.as_ref(), second.as_ref()) {
                    (
                        DockNode::Split {
                            axis: SplitAxis::Horizontal,
                            second: mid_l,
                            ..
                        },
                        DockNode::Split {
                            axis: SplitAxis::Horizontal,
                            first: mid_r,
                            ..
                        },
                    ) => first_leaf_id_in(mid_l).or_else(|| first_leaf_id_in(mid_r)),
                    (
                        DockNode::Split {
                            axis: SplitAxis::Horizontal,
                            second: mid,
                            ..
                        },
                        _,
                    )
                    | (
                        _,
                        DockNode::Split {
                            axis: SplitAxis::Horizontal,
                            first: mid,
                            ..
                        },
                    ) => first_leaf_id_in(mid),
                    _ => first_leaf_id_in(first),
                },
                (false, false) => self.first_leaf_id(),
            }
        } else {
            self.first_leaf_id()
        }
    }

    fn floating_active_tab(&self, leaf_id: LeafId) -> Option<&K> {
        self.floating
            .iter()
            .find(|g| g.id == leaf_id)
            .and_then(|g| g.tabs.get(g.active).or_else(|| g.tabs.first()))
    }

    /// Returns the active tab of the currently focused leaf (falling back to the first docked leaf,
    /// or the first floating group when `root` is empty).
    #[must_use]
    pub fn focused_tab(&self) -> Option<&K> {
        if let Some(leaf_id) = self.focused_leaf
            && let Some(tab) = active_tab_of_leaf(&self.root, leaf_id)
                .or_else(|| self.floating_active_tab(leaf_id))
        {
            return Some(tab);
        }
        if let Some(first) = self.first_leaf_id() {
            return active_tab_of_leaf(&self.root, first);
        }
        self.floating
            .first()
            .and_then(|g| g.tabs.get(g.active).or_else(|| g.tabs.first()))
    }

    /// Returns `true` when the workspace has an outer left side column that can be collapsed into
    /// a compact vertical Craft icon strip.
    #[must_use]
    pub fn has_collapsible_left(&self) -> bool {
        left_branch(&self.root)
            .is_some_and(|(node, is_narrow)| is_collapsible_side_node(node, is_narrow))
    }

    /// Returns `true` when the workspace has an outer right side column that can be collapsed into
    /// a compact vertical Craft icon strip.
    #[must_use]
    pub fn has_collapsible_right(&self) -> bool {
        right_branch(&self.root)
            .is_some_and(|(node, is_narrow)| is_collapsible_side_node(node, is_narrow))
    }

    /// Returns `true` when the root horizontal split contains at least three horizontal columns
    /// (allowing both outer left and outer right columns to collapse while leaving a center area).
    #[must_use]
    pub fn has_distinct_center(&self) -> bool {
        match &self.root {
            DockNode::Split {
                axis: SplitAxis::Horizontal,
                first,
                second,
                ..
            } => {
                matches!(
                    first.as_ref(),
                    DockNode::Split {
                        axis: SplitAxis::Horizontal,
                        ..
                    }
                ) || matches!(
                    second.as_ref(),
                    DockNode::Split {
                        axis: SplitAxis::Horizontal,
                        ..
                    }
                )
            }
            _ => false,
        }
    }

    /// Returns all open tabs across docked leaves and floating groups.
    #[must_use]
    pub fn iter_tabs(&self) -> Vec<&K> {
        let mut out = Vec::new();
        collect_tabs(&self.root, &mut out);
        for group in &self.floating {
            out.extend(group.tabs.iter());
        }
        out
    }

    pub(crate) fn leaf_in_left_branch(&self, leaf: LeafId) -> bool {
        left_branch(&self.root).is_some_and(|(node, is_narrow)| {
            is_collapsible_side_node(node, is_narrow) && contains_leaf(node, leaf)
        })
    }

    pub(crate) fn leaf_in_right_branch(&self, leaf: LeafId) -> bool {
        right_branch(&self.root).is_some_and(|(node, is_narrow)| {
            is_collapsible_side_node(node, is_narrow) && contains_leaf(node, leaf)
        })
    }

    /// Creates an empty [`DockWorkspace`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            root: DockNode::Empty,
            focused_leaf: None,
            next_leaf_id: 1,
            floating: Vec::new(),
            collapsed_left: false,
            collapsed_right: false,
            flyout_width_left: None,
            flyout_width_right: None,
        }
    }

    /// Creates a workspace initialized with a single root leaf containing `tabs`.
    ///
    /// # Examples
    ///
    /// ```
    /// use luracs_ui_kit::{DockWorkspace, DropZone};
    ///
    /// let mut ws = DockWorkspace::new_leaf(vec!["Spectrum", "Log"]);
    /// let root_leaf = ws.first_leaf_id().unwrap();
    /// let right_leaf = ws.split_leaf(root_leaf, DropZone::Right, 0.7, vec!["Inspector"]).unwrap();
    ///
    /// assert_eq!(ws.iter_tabs().len(), 3);
    /// assert_eq!(ws.focused_leaf, Some(right_leaf));
    /// ```
    #[must_use]
    pub fn new_leaf(tabs: Vec<K>) -> Self {
        if tabs.is_empty() {
            return Self::new();
        }
        let id = LeafId(1);
        Self {
            root: DockNode::Leaf {
                id,
                tabs,
                active: 0,
            },
            focused_leaf: Some(id),
            next_leaf_id: 2,
            floating: Vec::new(),
            collapsed_left: false,
            collapsed_right: false,
            flyout_width_left: None,
            flyout_width_right: None,
        }
    }

    fn repair_collapsed(&mut self) {
        if self.collapsed_left && !self.has_collapsible_left() {
            self.collapsed_left = false;
        }
        if self.collapsed_right && !self.has_collapsible_right() {
            self.collapsed_right = false;
        }
        if self.collapsed_left && self.collapsed_right && !self.has_distinct_center() {
            self.collapsed_right = false;
        }
    }

    fn repair_focus(&mut self) {
        if let Some(id) = self.focused_leaf
            && (contains_leaf(&self.root, id) || self.floating.iter().any(|g| g.id == id))
        {
            return;
        }
        self.focused_leaf = self
            .first_leaf_id()
            .or_else(|| self.floating.first().map(|g| g.id));
    }

    /// Sanitizes deserialized or externally-mutated workspace state.
    ///
    /// Enforces all structural invariants:
    /// - Clamps non-finite or out-of-range split fractions to `[MIN_SPLIT_FRACTION, MAX_SPLIT_FRACTION]`.
    /// - Prunes empty leaves and collapses single-child splits.
    /// - Prunes empty floating groups and clamps non-finite/too-small floating `pos`/`size` (`>= 120.0`).
    /// - Advances `next_leaf_id` strictly above the maximum existing `LeafId` across `root` and `floating`.
    /// - Repairs `focused_leaf` so it always points to an existing leaf or floating group.
    pub fn sanitize(&mut self) {
        sanitize_node(&mut self.root);
        prune_node(&mut self.root);

        self.floating.retain(|g| !g.tabs.is_empty());
        for group in &mut self.floating {
            if group.active >= group.tabs.len() {
                group.active = group.tabs.len() - 1;
            }
            let (pos, size) = sanitize_floating_geometry(group.pos, group.size);
            group.pos = pos;
            group.size = size;
        }

        let max_root = max_leaf_id_in(&self.root);
        let max_floating = self.floating.iter().map(|g| g.id.0).max().unwrap_or(0);
        let max_existing = max_root.max(max_floating);
        self.next_leaf_id = self.next_leaf_id.max(max_existing.saturating_add(1)).max(1);

        self.flyout_width_left = sanitize_flyout_width(self.flyout_width_left);
        self.flyout_width_right = sanitize_flyout_width(self.flyout_width_right);
        self.repair_collapsed();
        self.repair_focus();
    }

    /// Sets the active tab index of `leaf_id` and marks it focused.
    pub fn set_active_tab(&mut self, leaf_id: LeafId, index: usize) -> bool {
        if set_active_in(&mut self.root, leaf_id, index) {
            self.focused_leaf = Some(leaf_id);
            return true;
        }
        if let Some(group) = self.floating.iter_mut().find(|g| g.id == leaf_id)
            && index < group.tabs.len()
        {
            group.active = index;
            self.focused_leaf = Some(leaf_id);
            return true;
        }
        false
    }

    /// Collapses or expands the outer left side column.
    pub fn set_collapsed_left(&mut self, collapsed: bool) {
        if collapsed {
            if self.has_collapsible_left() {
                self.collapsed_left = true;
                if self.collapsed_right && !self.has_distinct_center() {
                    self.collapsed_right = false;
                }
                if self
                    .focused_leaf
                    .is_some_and(|id| self.leaf_in_left_branch(id))
                {
                    self.focused_leaf = self
                        .first_visible_leaf_id()
                        .or_else(|| self.floating.first().map(|g| g.id));
                }
            }
        } else {
            self.collapsed_left = false;
        }
    }

    /// Collapses or expands the outer right side column.
    pub fn set_collapsed_right(&mut self, collapsed: bool) {
        if collapsed {
            if self.has_collapsible_right() {
                self.collapsed_right = true;
                if self.collapsed_left && !self.has_distinct_center() {
                    self.collapsed_left = false;
                }
                if self
                    .focused_leaf
                    .is_some_and(|id| self.leaf_in_right_branch(id))
                {
                    self.focused_leaf = self
                        .first_visible_leaf_id()
                        .or_else(|| self.floating.first().map(|g| g.id));
                }
            }
        } else {
            self.collapsed_right = false;
        }
    }

    /// Sets whether floating group `id` is hosted in a native OS window (`true`) or an in-app
    /// floating area (`false`).
    ///
    /// Returns `true` if the floating group exists and its `native` flag changed.
    pub fn set_floating_native(&mut self, id: LeafId, native: bool) -> bool {
        if let Some(group) = self.floating.iter_mut().find(|g| g.id == id)
            && group.native != native
        {
            group.native = native;
            return true;
        }
        false
    }

    /// Snapshots each split's current `fraction` as its `default_fraction` so
    /// double-clicking a splitter resets to this saved baseline.
    pub fn snapshot_default_fractions(&mut self) {
        snapshot_default_fractions_in(&mut self.root);
    }

    pub(crate) fn top_leaf_in_left_branch(&self) -> Option<LeafId> {
        let (node, is_narrow) = left_branch(&self.root)?;
        is_collapsible_side_node(node, is_narrow)
            .then(|| first_leaf_id_in(node))
            .flatten()
    }

    pub(crate) fn top_leaf_in_right_branch(&self) -> Option<LeafId> {
        let (node, is_narrow) = right_branch(&self.root)?;
        is_collapsible_side_node(node, is_narrow)
            .then(|| first_leaf_id_in(node))
            .flatten()
    }
}

impl<K: PartialEq> DockWorkspace<K> {
    /// Re-docks an entire group (typically a [`FloatingGroup`]) into an empty `root`, preserving
    /// all tabs in order and its active tab.
    ///
    /// Returns `false` if `root` is not [`DockNode::Empty`] or `source_leaf` is not a non-empty group.
    pub fn dock_group_to_empty_root(&mut self, source_leaf: LeafId) -> bool {
        if !matches!(self.root, DockNode::Empty) || !self.group_exists_and_non_empty(source_leaf) {
            return false;
        }
        let Some((tabs, active)) = self.take_group(source_leaf) else {
            return false;
        };
        if tabs.is_empty() {
            self.repair_focus();
            return false;
        }
        let active = active.min(tabs.len() - 1);
        let id = self.alloc_leaf_id();
        self.root = DockNode::Leaf { id, tabs, active };
        self.focused_leaf = Some(id);
        true
    }

    /// Re-docks an open tab (typically from a floating group) into an empty `root`,
    /// creating a new root leaf.
    ///
    /// Returns `false` if `root` is not [`DockNode::Empty`] or `tab` is not open.
    pub fn dock_to_empty_root(&mut self, tab: K) -> bool {
        if !matches!(self.root, DockNode::Empty) || !self.is_panel_open(&tab) {
            return false;
        }
        let _ = self.remove_tab(&tab);
        let id = self.alloc_leaf_id();
        self.root = DockNode::Leaf {
            id,
            tabs: vec![tab],
            active: 0,
        };
        self.focused_leaf = Some(id);
        true
    }

    /// Finds the first docked leaf containing any tab from `candidates`.
    #[must_use]
    pub fn find_first_leaf_with_any(&self, candidates: &[K]) -> Option<LeafId> {
        find_leaf_with_any_in(&self.root, candidates)
    }

    fn find_leaf_or_floating_mut(&mut self, target: LeafId) -> Option<(&mut Vec<K>, &mut usize)> {
        if let Some(leaf) = find_leaf_mut(&mut self.root, target) {
            return Some(leaf);
        }
        self.floating
            .iter_mut()
            .find(|g| g.id == target)
            .map(|g| (&mut g.tabs, &mut g.active))
    }

    /// Floats an entire docked leaf (`source_leaf`) as a single [`FloatingGroup`], preserving all
    /// tabs in order and its active tab.
    ///
    /// Returns `None` if `source_leaf` is not a non-empty docked leaf (e.g. already floating).
    pub fn float_group(
        &mut self,
        source_leaf: LeafId,
        pos: [f32; 2],
        size: [f32; 2],
    ) -> Option<LeafId> {
        if !leaf_non_empty(&self.root, source_leaf) {
            return None;
        }
        let (tabs, active) = take_leaf_in(&mut self.root, source_leaf)?;
        prune_node(&mut self.root);
        self.repair_collapsed();
        if tabs.is_empty() {
            self.repair_focus();
            return None;
        }
        let active = active.min(tabs.len() - 1);
        let (pos, size) = sanitize_floating_geometry(pos, size);
        let id = self.alloc_leaf_id();
        self.floating.push(FloatingGroup {
            id,
            tabs,
            active,
            pos,
            size,
            native: false,
        });
        self.focused_leaf = Some(id);
        Some(id)
    }

    /// Focuses `tab` if already open anywhere in the workspace, or opens it in the focused (or first) leaf.
    ///
    /// Returns `true` if `tab` was newly inserted, or `false` if it was already open and merely focused.
    pub fn focus_or_open(&mut self, tab: K) -> bool {
        let target = self.focused_leaf.or_else(|| self.first_leaf_id());
        self.focus_or_open_in_leaf(tab, target)
    }

    /// Focuses `tab` if already open anywhere, or opens it in `target_leaf` (falling back to first leaf or new root).
    ///
    /// Returns `true` if `tab` was newly inserted, or `false` if it was already open and merely focused.
    pub fn focus_or_open_in_leaf(&mut self, tab: K, target_leaf: Option<LeafId>) -> bool {
        if let Some(found_leaf) = focus_existing_in(&mut self.root, &tab) {
            self.focused_leaf = Some(found_leaf);
            if self.collapsed_left && self.leaf_in_left_branch(found_leaf) {
                self.collapsed_left = false;
            }
            if self.collapsed_right && self.leaf_in_right_branch(found_leaf) {
                self.collapsed_right = false;
            }
            return false;
        }
        for group in &mut self.floating {
            if let Some(idx) = group.tabs.iter().position(|t| t == &tab) {
                group.active = idx;
                self.focused_leaf = Some(group.id);
                return false;
            }
        }

        let chosen = target_leaf
            .filter(|id| contains_leaf(&self.root, *id))
            .or_else(|| self.first_leaf_id());

        if let Some(leaf_id) = chosen {
            let _ = append_tabs_to_leaf(&mut self.root, leaf_id, vec![tab]);
            self.focused_leaf = Some(leaf_id);
            if self.collapsed_left && self.leaf_in_left_branch(leaf_id) {
                self.collapsed_left = false;
            }
            if self.collapsed_right && self.leaf_in_right_branch(leaf_id) {
                self.collapsed_right = false;
            }
        } else {
            let id = self.alloc_leaf_id();
            self.root = DockNode::Leaf {
                id,
                tabs: vec![tab],
                active: 0,
            };
            self.focused_leaf = Some(id);
        }
        true
    }

    fn group_exists_and_non_empty(&self, target: LeafId) -> bool {
        leaf_non_empty(&self.root, target)
            || self
                .floating
                .iter()
                .any(|g| g.id == target && !g.tabs.is_empty())
    }

    /// Moves all tabs from `source_leaf` (docked or floating) into `target_leaf` (docked or floating)
    /// at `insert_idx`, preserving tab order and activating `source_leaf`'s active tab.
    ///
    /// Returns `false` as a safe no-op if `source_leaf == target_leaf` or either group does not exist.
    pub fn insert_group_at(
        &mut self,
        source_leaf: LeafId,
        target_leaf: LeafId,
        insert_idx: usize,
    ) -> bool {
        let target_exists = contains_leaf(&self.root, target_leaf)
            || self.floating.iter().any(|g| g.id == target_leaf);
        if source_leaf == target_leaf
            || !target_exists
            || !self.group_exists_and_non_empty(source_leaf)
        {
            return false;
        }
        let Some((src_tabs, src_active)) = self.take_group(source_leaf) else {
            return false;
        };
        if src_tabs.is_empty() {
            self.repair_focus();
            return false;
        }
        let clamped_pref = src_active.min(src_tabs.len() - 1);
        if let Some((tabs, active)) = self.find_leaf_or_floating_mut(target_leaf) {
            let mut cursor = insert_idx.min(tabs.len());
            let mut chosen_active: Option<usize> = None;
            for (i, t) in src_tabs.into_iter().enumerate() {
                let final_idx = tabs
                    .iter()
                    .position(|existing| existing == &t)
                    .unwrap_or_else(|| {
                        tabs.insert(cursor, t);
                        let inserted_at = cursor;
                        cursor += 1;
                        if let Some(ref mut idx) = chosen_active
                            && inserted_at <= *idx
                        {
                            *idx += 1;
                        }
                        inserted_at
                    });
                if i == clamped_pref {
                    chosen_active = Some(final_idx);
                }
            }
            if let Some(idx) = chosen_active {
                *active = idx;
            }
            self.focused_leaf = Some(target_leaf);
            self.repair_collapsed();
            true
        } else {
            self.repair_collapsed();
            self.repair_focus();
            false
        }
    }

    /// Reorders `tab` within `target_leaf` or moves `tab` from another docked leaf or floating group
    /// into `target_leaf` at `insert_idx`.
    ///
    /// - **Same-leaf reordering:** adjusts `insert_idx` when `old_idx < insert_idx`, clamps to
    ///   `tabs.len() - 1`, and returns `false` if `tab` would remain in the same slot.
    /// - **Cross-leaf / floating↔docked insertion:** removes `tab` from its source (pruning empty
    ///   leaves/groups), inserts at `insert_idx.min(tabs.len())`, activates the inserted tab, and
    ///   focuses `target_leaf`.
    pub fn insert_tab_at(&mut self, tab: K, target_leaf: LeafId, insert_idx: usize) -> bool {
        let target_exists = contains_leaf(&self.root, target_leaf)
            || self.floating.iter().any(|g| g.id == target_leaf);
        if !target_exists || !self.is_panel_open(&tab) {
            return false;
        }

        // Same-leaf reorder (docked or floating).
        if let Some((tabs, active)) = self.find_leaf_or_floating_mut(target_leaf)
            && let Some(old_idx) = tabs.iter().position(|t| t == &tab)
        {
            let adjusted = if old_idx < insert_idx {
                insert_idx.saturating_sub(1)
            } else {
                insert_idx
            };
            let target_idx = adjusted.min(tabs.len().saturating_sub(1));
            if target_idx == old_idx {
                return false;
            }
            let moved = tabs.remove(old_idx);
            tabs.insert(target_idx, moved);
            *active = target_idx;
            self.focused_leaf = Some(target_leaf);
            return true;
        }

        // Cross-leaf or floating↔docked insertion.
        let _ = self.remove_tab(&tab);
        if let Some((tabs, active)) = self.find_leaf_or_floating_mut(target_leaf) {
            let idx = insert_idx.min(tabs.len());
            tabs.insert(idx, tab);
            *active = idx;
            self.focused_leaf = Some(target_leaf);
        } else {
            let _ = self.focus_or_open(tab);
        }
        true
    }

    /// Returns `true` if `tab` is currently the active tab of its leaf or floating group.
    #[must_use]
    pub fn is_panel_active(&self, tab: &K) -> bool {
        is_active_tab_in(&self.root, tab)
            || self
                .floating
                .iter()
                .any(|g| g.tabs.get(g.active).is_some_and(|t| t == tab))
    }

    /// Returns `true` if `tab` is open in any docked leaf or floating group.
    #[must_use]
    pub fn is_panel_open(&self, tab: &K) -> bool {
        contains_tab_in(&self.root, tab)
            || self
                .floating
                .iter()
                .any(|g| g.tabs.iter().any(|t| t == tab))
    }

    /// Moves an entire docked leaf or floating group (`source_leaf`) to a docked `target_leaf` at `zone`.
    ///
    /// - `Left` / `Right` / `Top` / `Bottom`: splits `target_leaf` with all tabs from `source_leaf`
    ///   in their original order, preserving `source_leaf`'s active tab.
    /// - `Center`: merges all tabs from `source_leaf` into `target_leaf`, activating `source_leaf`'s
    ///   active tab.
    /// - Returns `false` as a safe no-op if `source_leaf == target_leaf`, `source_leaf` is missing/empty,
    ///   or `target_leaf` is not a docked leaf.
    pub fn move_group(&mut self, source_leaf: LeafId, target_leaf: LeafId, zone: DropZone) -> bool {
        if source_leaf == target_leaf
            || !contains_leaf(&self.root, target_leaf)
            || !self.group_exists_and_non_empty(source_leaf)
        {
            return false;
        }
        let Some((tabs, active)) = self.take_group(source_leaf) else {
            return false;
        };
        if tabs.is_empty() {
            self.repair_focus();
            return false;
        }
        let active = active.min(tabs.len() - 1);
        let moved = match zone {
            DropZone::Center => {
                if append_tabs_to_leaf_with_active(&mut self.root, target_leaf, tabs, active) {
                    self.focused_leaf = Some(target_leaf);
                    true
                } else {
                    self.repair_focus();
                    false
                }
            }
            DropZone::Left | DropZone::Right | DropZone::Top | DropZone::Bottom => self
                .split_leaf_with_active(target_leaf, zone, 0.5, tabs, active)
                .is_some(),
        };
        self.repair_collapsed();
        moved
    }

    /// Moves `tab` to `target_leaf` at `zone` (`Center` merges as tab; edges split `target_leaf`).
    ///
    /// Returns `false` as a safe no-op if `tab` is the sole tab in `target_leaf` or `target_leaf` does not exist.
    pub fn move_tab(&mut self, tab: K, target_leaf: LeafId, zone: DropZone) -> bool {
        if !contains_leaf(&self.root, target_leaf) {
            return false;
        }

        // Guard: dragging the sole tab of a leaf onto its own leaf is a no-op.
        if is_sole_tab_of_leaf(&self.root, target_leaf, &tab) {
            return false;
        }

        // Guard: dragging a tab onto the center of its own leaf just focuses it.
        if zone == DropZone::Center && leaf_contains_tab(&self.root, target_leaf, &tab) {
            if let Some(found) = focus_existing_in(&mut self.root, &tab) {
                self.focused_leaf = Some(found);
            }
            return false;
        }

        if !self.is_panel_open(&tab) {
            return false;
        }

        let _ = self.remove_tab(&tab);

        // If removing `tab` collapsed `target_leaf` (only possible if target_leaf became empty,
        // which the sole-tab guard above prevented), fall back safely.
        if !contains_leaf(&self.root, target_leaf) {
            let _ = self.focus_or_open(tab);
            return true;
        }

        match zone {
            DropZone::Center => {
                let _ = append_tabs_to_leaf(&mut self.root, target_leaf, vec![tab]);
                self.focused_leaf = Some(target_leaf);
                true
            }
            DropZone::Left | DropZone::Right | DropZone::Top | DropZone::Bottom => {
                self.split_leaf(target_leaf, zone, 0.5, vec![tab]).is_some()
            }
        }
    }

    /// Re-docks a [`FloatingGroup`] back into the docked tree (e.g. on grip double-click).
    ///
    /// If `root` is empty, creates a new root leaf with all tabs; otherwise splits the focused
    /// (or first) docked leaf on the right, preserving all tabs and active tab.
    pub fn redock_floating_group(&mut self, floating_id: LeafId) -> bool {
        if !self
            .floating
            .iter()
            .any(|g| g.id == floating_id && !g.tabs.is_empty())
        {
            return false;
        }
        if matches!(self.root, DockNode::Empty) {
            return self.dock_group_to_empty_root(floating_id);
        }
        let target = self
            .focused_leaf
            .filter(|id| contains_leaf(&self.root, *id))
            .or_else(|| self.first_leaf_id());
        match target {
            Some(target_leaf) => self.move_group(floating_id, target_leaf, DropZone::Right),
            None => self.dock_group_to_empty_root(floating_id),
        }
    }

    /// Removes `tab` from whichever docked leaf or floating group owns it.
    ///
    /// Automatically prunes empty leaves and collapses single-child splits.
    pub fn remove_tab(&mut self, tab: &K) -> bool {
        let mut removed = remove_tab_in(&mut self.root, tab);
        if removed {
            prune_node(&mut self.root);
        } else {
            for group in &mut self.floating {
                if let Some(idx) = group.tabs.iter().position(|t| t == tab) {
                    group.tabs.remove(idx);
                    if group.active >= group.tabs.len() && !group.tabs.is_empty() {
                        group.active = group.tabs.len() - 1;
                    }
                    removed = true;
                    break;
                }
            }
            self.floating.retain(|g| !g.tabs.is_empty());
        }

        if removed {
            self.repair_collapsed();
            self.repair_focus();
        }
        removed
    }

    /// Splits `leaf_id` along `direction` with clamped `fraction`, inserting `new_tabs`.
    ///
    /// - `Left` / `Right` creates a [`SplitAxis::Horizontal`] split.
    /// - `Top` / `Bottom` creates a [`SplitAxis::Vertical`] split.
    /// - `Center` appends non-duplicate `new_tabs` into `leaf_id` and returns `Some(leaf_id)`.
    pub fn split_leaf(
        &mut self,
        leaf_id: LeafId,
        direction: DropZone,
        fraction: f32,
        new_tabs: Vec<K>,
    ) -> Option<LeafId> {
        self.split_leaf_with_active(leaf_id, direction, fraction, new_tabs, 0)
    }

    fn split_leaf_with_active(
        &mut self,
        leaf_id: LeafId,
        direction: DropZone,
        fraction: f32,
        new_tabs: Vec<K>,
        active: usize,
    ) -> Option<LeafId> {
        if new_tabs.is_empty() {
            return None;
        }

        if direction == DropZone::Center {
            if append_tabs_to_leaf_with_active(&mut self.root, leaf_id, new_tabs, active) {
                self.focused_leaf = Some(leaf_id);
                return Some(leaf_id);
            }
            return None;
        }

        if !contains_leaf(&self.root, leaf_id) {
            return None;
        }

        let new_id = self.alloc_leaf_id();
        let clamped = clamp_fraction(fraction);
        let (axis, new_first) = match direction {
            DropZone::Left => (SplitAxis::Horizontal, true),
            DropZone::Right => (SplitAxis::Horizontal, false),
            DropZone::Top => (SplitAxis::Vertical, true),
            DropZone::Bottom => (SplitAxis::Vertical, false),
            DropZone::Center => unreachable!(),
        };

        let clamped_active = active.min(new_tabs.len() - 1);
        let new_leaf = DockNode::Leaf {
            id: new_id,
            tabs: new_tabs,
            active: clamped_active,
        };

        if split_node(&mut self.root, leaf_id, axis, clamped, new_first, new_leaf) {
            self.focused_leaf = Some(new_id);
            self.repair_collapsed();
            Some(new_id)
        } else {
            None
        }
    }

    fn take_group(&mut self, target: LeafId) -> Option<(Vec<K>, usize)> {
        if let Some(taken) = take_leaf_in(&mut self.root, target) {
            prune_node(&mut self.root);
            self.repair_collapsed();
            return Some(taken);
        }
        let idx = self.floating.iter().position(|g| g.id == target)?;
        let group = self.floating.remove(idx);
        Some((group.tabs, group.active))
    }

    /// Tears `tab` out of its current leaf into a new floating window group.
    ///
    /// Returns `None` if `tab` is not open or is already the sole tab in a floating group.
    pub fn tear_off_tab(&mut self, tab: K, pos: [f32; 2], size: [f32; 2]) -> Option<LeafId> {
        if !self.is_panel_open(&tab) {
            return None;
        }
        // Avoid duplicating if already the sole tab of an existing floating group.
        if self
            .floating
            .iter()
            .any(|g| g.tabs.len() == 1 && g.tabs[0] == tab)
        {
            return None;
        }
        let _ = self.remove_tab(&tab);
        let id = self.alloc_leaf_id();
        self.floating.push(FloatingGroup {
            id,
            tabs: vec![tab],
            active: 0,
            pos,
            size,
            native: false,
        });
        self.focused_leaf = Some(id);
        Some(id)
    }
}

impl<K: Hash> DockWorkspace<K> {
    /// Computes a fast, deterministic 64-bit FNV-1a structural and fraction fingerprint
    /// for dirty-save detection.
    #[must_use]
    pub fn fingerprint(&self) -> u64 {
        let mut h = Fnv1aHasher::new();
        hash_node(&self.root, &mut h);
        self.focused_leaf.hash(&mut h);
        self.floating.len().hash(&mut h);
        for g in &self.floating {
            g.id.hash(&mut h);
            g.active.hash(&mut h);
            g.native.hash(&mut h);
            g.tabs.len().hash(&mut h);
            for t in &g.tabs {
                t.hash(&mut h);
            }
            // Quantize floating geometry to 0.5 px buckets so jitter doesn't spam saves.
            ((g.pos[0] * 2.0).round() as i32).hash(&mut h);
            ((g.pos[1] * 2.0).round() as i32).hash(&mut h);
            ((g.size[0] * 2.0).round() as i32).hash(&mut h);
            ((g.size[1] * 2.0).round() as i32).hash(&mut h);
        }
        self.collapsed_left.hash(&mut h);
        self.collapsed_right.hash(&mut h);
        self.flyout_width_left
            .map(|w| (w * 2.0).round() as i32)
            .hash(&mut h);
        self.flyout_width_right
            .map(|w| (w * 2.0).round() as i32)
            .hash(&mut h);
        h.finish()
    }
}

impl<K> Default for DockWorkspace<K> {
    fn default() -> Self {
        Self::new()
    }
}

impl Fnv1aHasher {
    const fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
}

impl Hasher for Fnv1aHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
        }
    }
}
