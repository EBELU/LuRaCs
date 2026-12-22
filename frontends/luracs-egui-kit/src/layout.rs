//! Proportional layout primitives for `luracs-egui` with opt-in, session-only resizable splits.
//!
//! All internal panes compute deterministic rectangles from the current frame's
//! available space. By default [`Split`] dividers are fixed; calling
//! `.resizable(true)` enables session-only draggable proportional splitters
//! stored in egui temporary memory (double-click resets to defaults).

use std::collections::hash_map::DefaultHasher;
use std::fmt;
use std::hash::{Hash, Hasher as _};

use eframe::egui;

const MIN_RESIZABLE_GAP: f32 = 6.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Axis {
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, Copy)]
enum DividerAction {
    Drag(f32),
    None,
    Reset,
}

struct Pane<'split> {
    body: Box<dyn FnOnce(&mut egui::Ui) + 'split>,
    scroll: ScrollMode,
    spec: SizeSpec,
}

struct ResizerGeometry {
    avail_rect: egui::Rect,
    available: f32,
    axis: Axis,
    axis_max: f32,
    axis_min: f32,
    cross_max: f32,
    cross_min: f32,
    effective_gap: f32,
    gap: f32,
    parent_clip: egui::Rect,
    split_id: egui::Id,
}

/// Scrolling behavior inside a [`Split`] pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScrollMode {
    /// Wraps pane contents in a bidirectional `ScrollArea` with `auto_shrink([false, false])`.
    Both,
    /// No scroll area wrapper.
    #[default]
    None,
    /// Wraps pane contents in a vertical `ScrollArea` with `auto_shrink([false, false])`.
    Vertical,
}

/// Size specification for a single pane along a [`Split`] axis.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SizeSpec {
    /// Distributes remaining usable space evenly across `Fill` panes, floored at `min`.
    Fill {
        /// Minimum pane size in logical points.
        min: f32,
    },
    /// Exact size in logical points.
    Fixed(f32),
    /// Proportional share of usable axis space, clamped between `min` and optional `max`.
    Fraction {
        /// Optional maximum pane size in logical points.
        max: Option<f32>,
        /// Minimum pane size in logical points.
        min: f32,
        /// Desired share of usable axis space in `[0.0, 1.0]`.
        ratio: f32,
    },
}

/// Proportional split container along a horizontal or vertical axis.
///
/// Dividers are non-movable by default; call [`Split::resizable`] to enable
/// session-only draggable splitters.
pub struct Split<'split> {
    axis: Axis,
    gap: Option<f32>,
    id_hash: u64,
    panes: Vec<Pane<'split>>,
    resizable: bool,
}

/// Font-relative layout metrics derived per frame from an [`egui::Ui`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UiMetrics {
    /// Body text height in logical points, floored at `10.0`.
    pub em: f32,
    /// Standard item spacing (`ui.spacing().item_spacing`).
    pub gap: egui::Vec2,
    /// Standard interactive control row height (`ui.spacing().interact_size.y`).
    pub row_h: f32,
}

impl<'split> Split<'split> {
    /// Overrides the spacing between adjacent panes along the split axis.
    #[must_use]
    pub const fn gap(mut self, gap: f32) -> Self {
        self.gap = Some(gap);
        self
    }

    /// Creates a left-to-right horizontal split.
    #[must_use]
    pub fn horizontal<Id: Hash>(id: Id) -> Self {
        Self {
            axis: Axis::Horizontal,
            gap: None,
            id_hash: hash_id(id),
            panes: Vec::new(),
            resizable: false,
        }
    }

    /// Appends a pane with the given sizing spec, scroll behavior, and body closure.
    #[must_use]
    pub fn pane<F: FnOnce(&mut egui::Ui) + 'split>(
        mut self,
        spec: SizeSpec,
        scroll: ScrollMode,
        body: F,
    ) -> Self {
        self.panes.push(Pane {
            body: Box::new(body),
            scroll,
            spec,
        });
        self
    }

    /// Enables or disables session-only draggable dividers between panes.
    #[must_use]
    pub const fn resizable(mut self, resizable: bool) -> Self {
        self.resizable = resizable;
        self
    }

    /// Allocates and renders all panes inside `ui.available_rect_before_wrap()`.
    pub fn show(self, ui: &mut egui::Ui) {
        if self.panes.is_empty() {
            return;
        }

        let pane_count = self.panes.len();
        let is_resizable = self.resizable && pane_count >= 2;
        let split_id = ui.scope_id().with(("luracs_split", self.id_hash));

        let avail_rect = ui.available_rect_before_wrap();
        let default_gap = match self.axis {
            Axis::Horizontal => ui.spacing().item_spacing.x,
            Axis::Vertical => ui.spacing().item_spacing.y,
        };
        let raw_gap = match self.gap {
            Some(explicit) => explicit,
            None if is_resizable => default_gap.max(MIN_RESIZABLE_GAP),
            None => default_gap,
        };
        let gap = sanitize_non_neg(raw_gap);
        let available = match self.axis {
            Axis::Horizontal => avail_rect.width(),
            Axis::Vertical => avail_rect.height(),
        };

        let specs: Vec<SizeSpec> = self.panes.iter().map(|pane| pane.spec).collect();
        let total_gap = gap * usize_to_f32(pane_count.saturating_sub(1));
        let effective_gap = if available.is_finite() && available > total_gap {
            gap
        } else {
            0.0
        };

        let stored_ratios = if is_resizable {
            match ui.ctx().data(|data| data.get_temp::<Vec<f32>>(split_id)) {
                Some(ratios) if valid_ratios(&ratios, specs.len()).is_some() => Some(ratios),
                Some(_) => {
                    ui.ctx()
                        .data_mut(|data| data.remove_temp::<Vec<f32>>(split_id));
                    None
                }
                None => None,
            }
        } else {
            None
        };

        let sizes = stored_ratios.as_ref().map_or_else(
            || solve_axis(available, gap, &specs),
            |ratios| solve_ratios(available, gap, &specs, ratios),
        );
        let parent_clip = ui.clip_rect();

        let (axis_min, axis_max, cross_min, cross_max) = match self.axis {
            Axis::Horizontal => (
                avail_rect.min.x,
                avail_rect.max.x.max(avail_rect.min.x),
                avail_rect.min.y,
                avail_rect.max.y.max(avail_rect.min.y),
            ),
            Axis::Vertical => (
                avail_rect.min.y,
                avail_rect.max.y.max(avail_rect.min.y),
                avail_rect.min.x,
                avail_rect.max.x.max(avail_rect.min.x),
            ),
        };

        let axis = self.axis;
        let geom = ResizerGeometry {
            avail_rect,
            available,
            axis,
            axis_max,
            axis_min,
            cross_max,
            cross_min,
            effective_gap,
            gap,
            parent_clip,
            split_id,
        };
        let divider_centers =
            paint_split_panes(ui, self.panes, &sizes, self.id_hash, is_resizable, &geom);

        if is_resizable && axis_max > axis_min && cross_max > cross_min {
            handle_resizers(
                ui,
                &geom,
                &specs,
                &sizes,
                stored_ratios.as_deref(),
                &divider_centers,
            );
        }

        ui.advance_cursor_after_rect(avail_rect);
    }

    /// Creates a top-to-bottom vertical split.
    #[must_use]
    pub fn vertical<Id: Hash>(id: Id) -> Self {
        Self {
            axis: Axis::Vertical,
            gap: None,
            id_hash: hash_id(id),
            panes: Vec::new(),
            resizable: false,
        }
    }
}

impl fmt::Debug for Split<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Split")
            .field("id_hash", &self.id_hash)
            .field("axis", &self.axis)
            .field("gap", &self.gap)
            .field("resizable", &self.resizable)
            .field("pane_count", &self.panes.len())
            .finish()
    }
}

impl UiMetrics {
    /// Scales `factor` by the current body `em` height and clamps to `[min_px, max_px]`.
    #[must_use]
    pub fn clamp_em(&self, factor: f32, min_px: f32, max_px: f32) -> f32 {
        let min_px = sanitize_non_neg(min_px);
        let max_px = sanitize_non_neg(max_px);
        let lo = min_px.min(max_px);
        let hi = min_px.max(max_px);
        let scaled = self.em * factor;
        if scaled.is_finite() {
            scaled.clamp(lo, hi)
        } else if scaled.is_sign_positive() && scaled.is_infinite() {
            hi
        } else {
            lo
        }
    }

    /// Scales `factor` by the current body `em` height.
    #[must_use]
    pub const fn em(&self, factor: f32) -> f32 {
        self.em * factor
    }

    /// Extracts font-relative metrics from `ui`.
    #[must_use]
    pub fn from_ui(ui: &egui::Ui) -> Self {
        let em = ui.text_style_height(&egui::TextStyle::Body).max(10.0);
        let spacing = ui.spacing();
        Self {
            em,
            gap: spacing.item_spacing,
            row_h: spacing.interact_size.y,
        }
    }
}

/// Applies a pixel drag delta to the adjacent pane pair `(divider_idx, divider_idx + 1)`.
///
/// Clamps each pane in the pair to its minimum floor (`Fixed` panes may shrink to
/// `(px * 0.5).clamp(80.0.min(px), px)`), preserves the total ratio sum of `1.0`,
/// and returns `true` if the ratios changed.
pub fn apply_drag_delta(
    ratios: &mut [f32],
    specs: &[SizeSpec],
    available: f32,
    gap: f32,
    divider_idx: usize,
    delta_px: f32,
) -> bool {
    if ratios.len() != specs.len()
        || divider_idx >= ratios.len().saturating_sub(1)
        || !delta_px.is_finite()
        || delta_px == 0.0
    {
        return false;
    }
    let Some(ratio_sum) = valid_ratios(ratios, specs.len()) else {
        return false;
    };
    let usable = compute_usable(available, gap, specs.len());
    if usable <= 0.0 {
        return false;
    }

    let left_idx = divider_idx;
    let Some(right_idx) = divider_idx.checked_add(1) else {
        return false;
    };
    let (Some(&ratio_left), Some(&ratio_right)) = (ratios.get(left_idx), ratios.get(right_idx))
    else {
        return false;
    };
    let (Some(&spec_left), Some(&spec_right)) = (specs.get(left_idx), specs.get(right_idx)) else {
        return false;
    };

    let left_px = (ratio_left / ratio_sum) * usable;
    let right_px = (ratio_right / ratio_sum) * usable;
    let pair_px = left_px + right_px;
    if !pair_px.is_finite() || pair_px <= 0.0 {
        return false;
    }

    let min_left = min_floor_for_spec(spec_left);
    let min_right = min_floor_for_spec(spec_right);
    let min_sum = min_left + min_right;
    let new_left_px = if pair_px >= min_sum {
        let max_left = (pair_px - min_right).max(min_left);
        (left_px + delta_px).clamp(min_left, max_left)
    } else if min_sum > 0.0 {
        pair_px * (min_left / min_sum)
    } else {
        pair_px * 0.5
    };

    if (new_left_px - left_px).abs() <= 1e-5 {
        return false;
    }

    let new_right_px = (pair_px - new_left_px).max(0.0);
    // INVARIANT: Renormalize both before and after updating the dragged pair so
    // floating-point drift never causes stored ratios to diverge from sum == 1.0.
    for ratio in ratios.iter_mut() {
        *ratio /= ratio_sum;
    }
    if let Some(slot) = ratios.get_mut(left_idx) {
        *slot = new_left_px / usable;
    }
    if let Some(slot) = ratios.get_mut(right_idx) {
        *slot = new_right_px / usable;
    }
    let final_sum: f32 = ratios.iter().sum();
    if final_sum.is_finite() && final_sum > 0.0 {
        for ratio in ratios.iter_mut() {
            *ratio /= final_sum;
        }
    }

    true
}

fn commit_drag_event(
    ui: &egui::Ui,
    geom: &ResizerGeometry,
    specs: &[SizeSpec],
    sizes: &[f32],
    stored_ratios: Option<&[f32]>,
    drag: (usize, f32),
) {
    let (idx, delta_px) = drag;
    let total: f32 = sizes.iter().sum();
    let mut next_ratios = if total.is_finite() && total > 0.0 {
        sizes.iter().map(|&size| size / total).collect()
    } else {
        stored_ratios.map_or_else(
            || vec![1.0 / usize_to_f32(specs.len()); specs.len()],
            ToOwned::to_owned,
        )
    };
    if apply_drag_delta(
        &mut next_ratios,
        specs,
        geom.available,
        geom.gap,
        idx,
        delta_px,
    ) {
        ui.ctx()
            .data_mut(|data| data.insert_temp(geom.split_id, next_ratios));
        ui.ctx().request_repaint();
    }
}

fn compute_usable(available: f32, gap: f32, pane_count: usize) -> f32 {
    if !available.is_finite() || available <= 0.0 || pane_count == 0 {
        return 0.0;
    }
    let gap = sanitize_non_neg(gap);
    let total_gap = gap * usize_to_f32(pane_count.saturating_sub(1));
    (available - total_gap).max(0.0)
}

fn fit_axis_sizes_to_usable(sizes: &mut [f32], specs: &[SizeSpec], usable: f32) {
    let total: f32 = sizes.iter().sum();
    if total <= usable {
        return;
    }

    let mut deficit = shrink_above_floor(sizes, specs, total - usable, |spec| match spec {
        SizeSpec::Fill { min } => Some(sanitize_non_neg(min)),
        SizeSpec::Fixed(_) | SizeSpec::Fraction { .. } => None,
    });

    if deficit > 1e-6 {
        deficit = shrink_above_floor(sizes, specs, deficit, |spec| match spec {
            SizeSpec::Fraction { min, .. } => Some(sanitize_non_neg(min)),
            SizeSpec::Fixed(_) | SizeSpec::Fill { .. } => None,
        });
    }

    if deficit > 1e-6 {
        scale_to_usable(sizes, usable);
    }
}

/// Renders an equal 2x2 proportional grid built on nested resizable [`Split`] containers.
pub fn grid_2x2<
    Id: Hash,
    TL: FnOnce(&mut egui::Ui),
    TR: FnOnce(&mut egui::Ui),
    BL: FnOnce(&mut egui::Ui),
    BR: FnOnce(&mut egui::Ui),
>(
    ui: &mut egui::Ui,
    id: Id,
    top_left: TL,
    top_right: TR,
    bottom_left: BL,
    bottom_right: BR,
) {
    let base_id = hash_id(id);
    Split::vertical((base_id, "rows"))
        .resizable(true)
        .pane(SizeSpec::Fill { min: 0.0 }, ScrollMode::None, |row_ui| {
            Split::horizontal((base_id, "row_top"))
                .resizable(true)
                .pane(SizeSpec::Fill { min: 0.0 }, ScrollMode::None, top_left)
                .pane(SizeSpec::Fill { min: 0.0 }, ScrollMode::None, top_right)
                .show(row_ui);
        })
        .pane(SizeSpec::Fill { min: 0.0 }, ScrollMode::None, |row_ui| {
            Split::horizontal((base_id, "row_bottom"))
                .resizable(true)
                .pane(SizeSpec::Fill { min: 0.0 }, ScrollMode::None, bottom_left)
                .pane(SizeSpec::Fill { min: 0.0 }, ScrollMode::None, bottom_right)
                .show(row_ui);
        })
        .show(ui);
}

fn handle_resizers(
    ui: &egui::Ui,
    geom: &ResizerGeometry,
    specs: &[SizeSpec],
    sizes: &[f32],
    stored_ratios: Option<&[f32]>,
    divider_centers: &[f32],
) {
    let painter = ui.painter_at(geom.avail_rect.intersect(geom.parent_clip));

    let mut reset_requested = false;
    let mut drag_event: Option<(usize, f32)> = None;

    for (idx, &center) in divider_centers.iter().enumerate() {
        match interact_divider(ui, &painter, geom, idx, center) {
            DividerAction::Reset => reset_requested = true,
            DividerAction::Drag(delta_px) => drag_event = Some((idx, delta_px)),
            DividerAction::None => {}
        }
    }

    if reset_requested {
        ui.ctx()
            .data_mut(|data| data.remove_temp::<Vec<f32>>(geom.split_id));
        ui.ctx().request_repaint();
    } else if let Some(drag) = drag_event {
        commit_drag_event(ui, geom, specs, sizes, stored_ratios, drag);
    }
}

fn hash_id<Id: Hash>(id: Id) -> u64 {
    let mut hasher = DefaultHasher::new();
    id.hash(&mut hasher);
    hasher.finish()
}

fn initial_pane_size(spec: SizeSpec, usable: f32) -> Option<f32> {
    match spec {
        SizeSpec::Fixed(px) => Some(sanitize_non_neg(px)),
        SizeSpec::Fraction { ratio, min, max } => {
            let ratio = sanitize_non_neg(ratio);
            let min = sanitize_non_neg(min);
            let mut size = (usable * ratio).max(min);
            if let Some(max_px) = max {
                let max_px = sanitize_non_neg(max_px).max(min);
                size = size.min(max_px);
            }
            Some(size)
        }
        SizeSpec::Fill { .. } => None,
    }
}

fn interact_divider(
    ui: &egui::Ui,
    painter: &egui::Painter,
    geom: &ResizerGeometry,
    idx: usize,
    center: f32,
) -> DividerAction {
    let half_thickness = 0.5 * geom.effective_gap.max(MIN_RESIZABLE_GAP);
    let h_min = (center - half_thickness).max(geom.axis_min);
    let h_max = (center + half_thickness).min(geom.axis_max).max(h_min);
    let (handle_rect, cursor_icon, line) = match geom.axis {
        Axis::Horizontal => (
            egui::Rect::from_min_max(
                egui::pos2(h_min, geom.cross_min),
                egui::pos2(h_max, geom.cross_max),
            ),
            egui::CursorIcon::ResizeHorizontal,
            [
                egui::pos2(center, geom.cross_min),
                egui::pos2(center, geom.cross_max),
            ],
        ),
        Axis::Vertical => (
            egui::Rect::from_min_max(
                egui::pos2(geom.cross_min, h_min),
                egui::pos2(geom.cross_max, h_max),
            ),
            egui::CursorIcon::ResizeVertical,
            [
                egui::pos2(geom.cross_min, center),
                egui::pos2(geom.cross_max, center),
            ],
        ),
    };

    let response = ui.interact(
        handle_rect,
        geom.split_id.with(("divider", idx)),
        egui::Sense::click_and_drag(),
    );
    if response.hovered() || response.dragged() {
        ui.ctx().set_cursor_icon(cursor_icon);
    }

    let stroke_color = if response.dragged() {
        Some(ui.visuals().widgets.active.bg_stroke.color)
    } else if response.hovered() {
        Some(ui.visuals().widgets.hovered.bg_stroke.color)
    } else {
        None
    };
    if let Some(color) = stroke_color {
        painter.line_segment(line, egui::Stroke::new(2.0, color));
    }

    if response.double_clicked() {
        return DividerAction::Reset;
    }
    if response.dragged() {
        let delta_vec = response.drag_delta();
        let axis_delta = match geom.axis {
            Axis::Horizontal => delta_vec.x,
            Axis::Vertical => delta_vec.y,
        };
        if axis_delta.is_finite() && axis_delta != 0.0 {
            return DividerAction::Drag(axis_delta);
        }
    }
    DividerAction::None
}

const fn min_floor_for_spec(spec: SizeSpec) -> f32 {
    match spec {
        SizeSpec::Fill { min } | SizeSpec::Fraction { min, .. } => sanitize_non_neg(min),
        SizeSpec::Fixed(px) => {
            let px = sanitize_non_neg(px);
            (px * 0.5).clamp(80.0_f32.min(px), px)
        }
    }
}

fn paint_split_panes(
    ui: &mut egui::Ui,
    panes: Vec<Pane<'_>>,
    sizes: &[f32],
    id_hash: u64,
    is_resizable: bool,
    geom: &ResizerGeometry,
) -> Vec<f32> {
    let pane_count = panes.len();
    let mut cursor = geom.axis_min;
    let mut divider_centers = if is_resizable {
        Vec::with_capacity(pane_count.saturating_sub(1))
    } else {
        Vec::new()
    };

    for (idx, (pane, size)) in panes.into_iter().zip(sizes.iter().copied()).enumerate() {
        let start = cursor.clamp(geom.axis_min, geom.axis_max);
        let end = (start + size).clamp(start, geom.axis_max);
        let pane_rect = match geom.axis {
            Axis::Horizontal => egui::Rect::from_min_max(
                egui::pos2(start, geom.cross_min),
                egui::pos2(end, geom.cross_max),
            ),
            Axis::Vertical => egui::Rect::from_min_max(
                egui::pos2(geom.cross_min, start),
                egui::pos2(geom.cross_max, end),
            ),
        };
        let next_cursor = (end + geom.effective_gap).min(geom.axis_max);
        if is_resizable && idx.saturating_add(1) < pane_count {
            divider_centers.push(f32::midpoint(end, next_cursor));
        }
        cursor = next_cursor;

        let builder = egui::UiBuilder::new()
            .id_salt((id_hash, idx))
            .max_rect(pane_rect)
            .layout(egui::Layout::top_down(egui::Align::LEFT));

        ui.scope_builder(builder, |pane_ui| {
            pane_ui.set_clip_rect(pane_rect.intersect(geom.parent_clip));
            match pane.scroll {
                ScrollMode::None => (pane.body)(pane_ui),
                ScrollMode::Vertical => {
                    egui::ScrollArea::vertical()
                        .id_salt((id_hash, "scroll", idx))
                        .auto_shrink([false, false])
                        .show(pane_ui, |scroll_ui| {
                            (pane.body)(scroll_ui);
                        });
                }
                ScrollMode::Both => {
                    egui::ScrollArea::both()
                        .id_salt((id_hash, "scroll", idx))
                        .auto_shrink([false, false])
                        .show(pane_ui, |scroll_ui| {
                            (pane.body)(scroll_ui);
                        });
                }
            }
        });
    }

    divider_centers
}

const fn sanitize_non_neg(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

fn scale_to_usable(sizes: &mut [f32], usable: f32) {
    let current_total: f32 = sizes.iter().sum();
    if current_total > 0.0 {
        let scale = usable / current_total;
        for size in sizes {
            *size *= scale;
        }
    }
}

fn shrink_above_floor<F: Fn(SizeSpec) -> Option<f32>>(
    sizes: &mut [f32],
    specs: &[SizeSpec],
    deficit: f32,
    floor_of: F,
) -> f32 {
    let total_slack: f32 = sizes
        .iter()
        .zip(specs.iter())
        .filter_map(|(&size, &spec)| floor_of(spec).map(|floor| (size - floor).max(0.0)))
        .sum();

    if total_slack <= 0.0 {
        return deficit;
    }

    let take = deficit.min(total_slack);
    let ratio = take / total_slack;
    for (size, &spec) in sizes.iter_mut().zip(specs.iter()) {
        if let Some(floor) = floor_of(spec) {
            let slack = (*size - floor).max(0.0);
            if slack > 0.0 {
                *size = (-slack).mul_add(ratio, *size).max(floor);
            }
        }
    }

    (deficit - take).max(0.0)
}

/// Computes deterministic pane sizes along a single axis.
///
/// Deducts `(specs.len() - 1) * gap` (clamped at `0.0`) from `available`, resolves
/// `Fixed` and clamped `Fraction` panes first, distributes remaining space evenly
/// across `Fill` panes floored at `min`, and when total exceeds usable space shrinks
/// flexible panes (`Fill`, then `Fraction` above `min`) before proportionally scaling
/// all panes to fit.
///
/// # Examples
///
/// ```
/// use luracs_egui_kit::layout::{SizeSpec, solve_axis};
///
/// let sizes = solve_axis(
///     1006.0,
///     6.0,
///     &[SizeSpec::Fixed(200.0), SizeSpec::Fill { min: 100.0 }],
/// );
/// assert_eq!(sizes, vec![200.0, 800.0]);
/// ```
#[must_use]
pub fn solve_axis(available: f32, gap: f32, specs: &[SizeSpec]) -> Vec<f32> {
    if specs.is_empty() {
        return Vec::new();
    }
    let usable = compute_usable(available, gap, specs.len());
    if usable <= 0.0 {
        return vec![0.0; specs.len()];
    }

    let mut sizes = vec![0.0_f32; specs.len()];
    let mut fill_count = 0_usize;
    let mut non_fill_sum = 0.0_f32;

    for (slot, &spec) in sizes.iter_mut().zip(specs.iter()) {
        if let Some(size) = initial_pane_size(spec, usable) {
            *slot = size;
            non_fill_sum += size;
        } else {
            fill_count = fill_count.saturating_add(1);
        }
    }

    if fill_count > 0 {
        let remaining = (usable - non_fill_sum).max(0.0);
        let share = remaining / usize_to_f32(fill_count);
        for (slot, &spec) in sizes.iter_mut().zip(specs.iter()) {
            if let SizeSpec::Fill { min } = spec {
                *slot = share.max(sanitize_non_neg(min));
            }
        }
    }

    fit_axis_sizes_to_usable(&mut sizes, specs, usable);

    sizes
}

/// Computes pane sizes from normalized session ratios, clamping each pane to its
/// minimum floor while fitting within `available` minus inter-pane gaps.
///
/// Falls back to [`solve_axis`] when `ratios` length mismatches `specs` or contains
/// non-finite, negative, or non-positive-sum entries.
#[must_use]
pub fn solve_ratios(available: f32, gap: f32, specs: &[SizeSpec], ratios: &[f32]) -> Vec<f32> {
    let Some(ratio_sum) = valid_ratios(ratios, specs.len()) else {
        return solve_axis(available, gap, specs);
    };
    let usable = compute_usable(available, gap, specs.len());
    if usable <= 0.0 {
        return vec![0.0; specs.len()];
    }

    let mut sizes: Vec<f32> = specs
        .iter()
        .zip(ratios.iter())
        .map(|(&spec, &ratio)| (usable * (ratio / ratio_sum)).max(min_floor_for_spec(spec)))
        .collect();

    let total: f32 = sizes.iter().sum();
    if total > usable {
        let deficit = shrink_above_floor(&mut sizes, specs, total - usable, |spec| {
            Some(min_floor_for_spec(spec))
        });
        if deficit > 1e-6 {
            scale_to_usable(&mut sizes, usable);
        }
    }

    sizes
}

/// Renders a wrapping horizontal toolbar whose controls share the Craft control height.
pub fn toolbar<F: FnOnce(&mut egui::Ui)>(ui: &mut egui::Ui, add_contents: F) -> egui::Response {
    // INVARIANT: Use `horizontal_wrapped` (never unbounded `left_to_right(Align::Center)`,
    // which expands to `ui.available_height()` and pushes the row to the vertical middle of
    // the pane), and match `interact_size.y` to Craft's control height so `egui::Button`s
    // align evenly with `CraftSelect` and `IconButton` controls.
    let ctrl_h = crate::theme_egui::tokens_from_ctx(ui.ctx())
        .size
        .control_height;
    ui.horizontal_wrapped(|bar_ui| {
        bar_ui.spacing_mut().interact_size.y = bar_ui.spacing().interact_size.y.max(ctrl_h);
        add_contents(bar_ui);
    })
    .response
}

fn usize_to_f32(val: usize) -> f32 {
    f32::from(u16::try_from(val).unwrap_or(u16::MAX))
}

fn valid_ratios(ratios: &[f32], expected_len: usize) -> Option<f32> {
    if ratios.len() != expected_len || expected_len == 0 {
        return None;
    }
    if !ratios
        .iter()
        .all(|ratio| ratio.is_finite() && *ratio >= 0.0)
    {
        return None;
    }
    // INVARIANT: Also check `(1.0 / sum).is_finite()` to reject subnormal sums
    // whose reciprocal would overflow to `inf` and produce `NaN` during normalization.
    let sum: f32 = ratios.iter().sum();
    (sum.is_finite() && sum > 0.0 && (1.0 / sum).is_finite()).then_some(sum)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TwoPaneHarness {
        ctx: egui::Context,
        gap_override: Option<f32>,
        specs: [SizeSpec; 2],
        split_name: &'static str,
    }

    impl TwoPaneHarness {
        fn double_click_divider(
            &self,
            start_time: f64,
            width: f32,
            pos: egui::Pos2,
        ) -> (egui::Rect, egui::Rect, egui::Rect) {
            double_click_split_point(
                |time, events| self.frame(time, width, events),
                start_time,
                pos,
            )
        }

        fn drag_divider(
            &self,
            start_time: f64,
            width: f32,
            start: egui::Pos2,
            delta: egui::Vec2,
        ) -> (egui::Rect, egui::Rect, egui::Rect) {
            drag_split_point(
                |time, events| self.frame(time, width, events),
                start_time,
                start,
                delta,
            )
        }

        fn frame(
            &self,
            time: f64,
            width: f32,
            events: Vec<egui::Event>,
        ) -> (egui::Rect, egui::Rect, egui::Rect) {
            run_two_pane_frame(
                &self.ctx,
                self.split_name,
                self.gap_override,
                &self.specs,
                time,
                width,
                events,
            )
        }

        fn new(split_name: &'static str, gap_override: Option<f32>, specs: [SizeSpec; 2]) -> Self {
            Self {
                ctx: egui::Context::default(),
                gap_override,
                specs,
                split_name,
            }
        }
    }

    #[test]
    fn apply_drag_delta_clamps_to_min_floors_and_preserves_sum() {
        let specs = [SizeSpec::Fixed(200.0), SizeSpec::Fill { min: 200.0 }];
        let mut ratios = [0.4, 0.6];
        let changed_left = apply_drag_delta(&mut ratios, &specs, 1006.0, 6.0, 0, -500.0);
        assert!(changed_left);
        assert!(approx_eq(ratios[0], 0.10), "got {ratios:?}");
        assert!(approx_eq(ratios[1], 0.90), "got {ratios:?}");
        assert!(approx_eq(ratios.iter().sum(), 1.0), "got {ratios:?}");

        let changed_right = apply_drag_delta(&mut ratios, &specs, 1006.0, 6.0, 0, 2000.0);
        assert!(changed_right);
        assert!(approx_eq(ratios[0], 0.80), "got {ratios:?}");
        assert!(approx_eq(ratios[1], 0.20), "got {ratios:?}");
        assert!(approx_eq(ratios.iter().sum(), 1.0), "got {ratios:?}");

        // Out-of-bounds divider_idx including usize::MAX must return false without overflow.
        assert!(!apply_drag_delta(
            &mut ratios,
            &specs,
            1006.0,
            6.0,
            usize::MAX,
            10.0
        ));

        // Subnormal ratio sum (1.0 / sum == Inf) must be rejected without producing NaN.
        let mut subnormal = [0.0_f32, 1e-40];
        assert!(!apply_drag_delta(
            &mut subnormal,
            &specs,
            1006.0,
            6.0,
            0,
            10.0
        ));
        assert!(subnormal.iter().all(|ratio| ratio.is_finite()));
        let fallback = solve_ratios(1006.0, 6.0, &specs, &[0.0, 1e-40]);
        assert!(fallback.iter().all(|size| size.is_finite()));
        assert_eq!(fallback, solve_axis(1006.0, 6.0, &specs));
    }

    fn approx_eq(lhs: f32, rhs: f32) -> bool {
        (lhs - rhs).abs() <= 1e-3
    }

    fn double_click_split_point<R>(
        mut step: impl FnMut(f64, Vec<egui::Event>) -> R,
        start_time: f64,
        pos: egui::Pos2,
    ) -> R {
        for (offset, pressed) in [
            (0.0_f64, true),
            (0.02_f64, false),
            (0.04_f64, true),
            (0.06_f64, false),
        ] {
            step(
                start_time + offset,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        step(start_time + 0.08_f64, Vec::new())
    }

    fn drag_split_point<R>(
        mut step: impl FnMut(f64, Vec<egui::Event>) -> R,
        start_time: f64,
        start: egui::Pos2,
        delta: egui::Vec2,
    ) -> R {
        step(
            start_time,
            vec![
                egui::Event::PointerMoved(start),
                egui::Event::PointerButton {
                    pos: start,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let dragged_pos = egui::pos2(start.x + delta.x, start.y + delta.y);
        step(
            start_time + 0.02_f64,
            vec![egui::Event::PointerMoved(dragged_pos)],
        );
        step(
            start_time + 0.04_f64,
            vec![egui::Event::PointerButton {
                pos: dragged_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        )
    }

    #[test]
    fn grid_2x2_inner_split_drag_and_double_click_reset_are_isolated() {
        let ctx = egui::Context::default();
        let mut step = |time: f64, events: Vec<egui::Event>| run_2x2_frame(&ctx, time, events);

        // 1. Initial equal 2x2 layout: [tl, tr, bl, br].
        let [init_tl, init_tr, init_bl, init_br] = step(0.0_f64, Vec::new());
        assert_grid_2x2_step(&init_tl, &init_tr, &init_bl, &init_br);

        // 2. Drag the outer vertical divider down by +50.0 px so we can also verify
        // double-clicking an inner divider preserves outer split state.
        let outer_div = egui::pos2(
            init_tl.center().x,
            f32::midpoint(init_tl.max.y, init_bl.min.y),
        );
        let [outer_tl, outer_tr, outer_bl, _outer_br] =
            drag_split_point(&mut step, 0.02_f64, outer_div, egui::vec2(0.0, 50.0));
        assert!(approx_eq(outer_tl.height(), init_tl.height() + 50.0));
        assert!(approx_eq(outer_bl.height(), init_bl.height() - 50.0));

        // 3. Drag the top row's inner horizontal divider +80.0 px right:
        // only top row columns move; bottom row columns and outer vertical heights stay unchanged.
        let top_div = egui::pos2(
            f32::midpoint(outer_tl.max.x, outer_tr.min.x),
            outer_tl.center().y,
        );
        let [top_tl, top_tr, top_bl, top_br] =
            drag_split_point(&mut step, 0.08_f64, top_div, egui::vec2(80.0, 0.0));
        assert!(approx_eq(top_tl.width(), init_tl.width() + 80.0));
        assert!(approx_eq(top_tr.width(), init_tr.width() - 80.0));
        assert!(approx_eq(top_bl.width(), init_bl.width()));
        assert!(approx_eq(top_br.width(), init_br.width()));
        assert!(approx_eq(top_tl.height(), outer_tl.height()));
        assert!(approx_eq(top_bl.height(), outer_bl.height()));

        // 4. Double-click the top row's inner horizontal divider:
        // resets only the top row split while preserving the outer vertical split.
        let top_div_moved =
            egui::pos2(f32::midpoint(top_tl.max.x, top_tr.min.x), top_tl.center().y);
        let [reset_tl, reset_tr, reset_bl, reset_br] =
            double_click_split_point(&mut step, 0.14_f64, top_div_moved);
        assert!(approx_eq(reset_tl.width(), init_tl.width()));
        assert!(approx_eq(reset_tr.width(), init_tr.width()));
        assert!(approx_eq(reset_bl.width(), init_bl.width()));
        assert!(approx_eq(reset_br.width(), init_br.width()));
        assert!(approx_eq(reset_tl.height(), outer_tl.height()));
        assert!(approx_eq(reset_bl.height(), outer_bl.height()));
    }

    fn assert_grid_2x2_step(tl: &egui::Rect, tr: &egui::Rect, bl: &egui::Rect, br: &egui::Rect) {
        assert!(approx_eq(tl.width(), tr.width()));
        assert!(approx_eq(tl.width(), bl.width()));
        assert!(approx_eq(tl.width(), br.width()));
        assert!(approx_eq(tl.height(), bl.height()));
    }

    #[test]
    fn resizable_split_discards_mismatched_or_non_finite_temp_ratios() {
        let specs = [
            SizeSpec::Fraction {
                max: Some(250.0),
                min: 100.0,
                ratio: 0.30,
            },
            SizeSpec::Fill { min: 100.0 },
        ];
        let [spec0, spec1] = specs;

        for bad_ratios in [vec![f32::NAN, 0.5], vec![0.5], vec![0.0, 1e-40]] {
            let ctx = egui::Context::default();
            let mut avail = egui::Rect::NOTHING;
            let mut r0 = egui::Rect::NOTHING;
            let mut r1 = egui::Rect::NOTHING;
            let raw_input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    egui::vec2(800.0, 400.0),
                )),
                ..Default::default()
            };
            let mut output = ctx.run_ui(raw_input, |root_ui| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(root_ui, |panel_ui| {
                        avail = panel_ui.available_rect_before_wrap();
                        let split_id = panel_ui
                            .scope_id()
                            .with(("luracs_split", hash_id("bad_temp_split")));
                        panel_ui
                            .ctx()
                            .data_mut(|data| data.insert_temp(split_id, bad_ratios.clone()));
                        Split::horizontal("bad_temp_split")
                            .resizable(true)
                            .pane(spec0, ScrollMode::None, |pane_ui| {
                                r0 = pane_ui.max_rect();
                            })
                            .pane(spec1, ScrollMode::None, |pane_ui| {
                                r1 = pane_ui.max_rect();
                            })
                            .show(panel_ui);
                    });
            });
            output.textures_delta.clear();

            let gap = (r1.min.x - r0.max.x).max(MIN_RESIZABLE_GAP);
            let expected = solve_axis(avail.width(), gap, &specs);
            let exp0 = expected.first().copied().unwrap_or_default();
            let exp1 = expected.get(1).copied().unwrap_or_default();
            assert!(r0.is_positive() && r1.is_positive(), "rects={r0:?}, {r1:?}");
            assert!(
                approx_eq(r0.width(), exp0),
                "bad_ratios={bad_ratios:?}: r0={}, expected={exp0}",
                r0.width(),
            );
            assert!(
                approx_eq(r1.width(), exp1),
                "bad_ratios={bad_ratios:?}: r1={}, expected={exp1}",
                r1.width(),
            );
        }
    }

    fn divider_midpoint(avail: egui::Rect, r0: egui::Rect, r1: egui::Rect) -> egui::Pos2 {
        egui::pos2(f32::midpoint(r0.max.x, r1.min.x), avail.center().y)
    }

    fn assert_rects_within_bounds(avail: egui::Rect, rects: [egui::Rect; 2]) {
        for rect in rects {
            assert!(
                rect.min.x >= avail.min.x && rect.max.x <= avail.max.x,
                "cramped rect {rect:?} escaped {avail:?}"
            );
            assert!(
                rect.min.x <= rect.max.x && rect.min.y <= rect.max.y,
                "cramped rect {rect:?} inverted"
            );
        }
    }

    #[test]
    fn resizable_split_drag_after_clamped_shrink_has_no_deadzone() {
        let specs = [SizeSpec::Fill { min: 100.0 }, SizeSpec::Fill { min: 100.0 }];
        let gap = 6.0;
        let harness = TwoPaneHarness::new("clamped_shrink_drag_test", Some(gap), specs);

        // 1. Wide viewport (usable = 2000.0): drag pane 0 all the way left to min = 100.0 (ratio = 0.05).
        let (avail_wide, r0_init, r1_init) = harness.frame(0.0_f64, 2006.0, Vec::new());
        assert!(approx_eq(avail_wide.width() - gap, 2000.0));
        let div_wide = divider_midpoint(avail_wide, r0_init, r1_init);
        let (_, r0_wide_min, _) =
            harness.drag_divider(0.02_f64, 2006.0, div_wide, egui::vec2(-1000.0, 0.0));
        assert!(
            approx_eq(r0_wide_min.width(), 100.0),
            "pane 0 should clamp to 100.0 at wide viewport, got {}",
            r0_wide_min.width()
        );

        // 2. Shrink to usable = 500.0 (non-drag resize frame): pane 0 clamps up to 100.0,
        // and temp memory ratios remain untouched (verified by resizing back up and down).
        let (avail_narrow, r0_narrow, _r1_narrow) = harness.frame(0.08_f64, 506.0, Vec::new());
        assert!(approx_eq(avail_narrow.width() - gap, 500.0));
        assert!(
            approx_eq(r0_narrow.width(), 100.0),
            "pane 0 should clamp up to 100.0 at narrow viewport, got {}",
            r0_narrow.width()
        );

        let (_, r0_reexpanded, _) = harness.frame(0.10_f64, 2006.0, Vec::new());
        assert!(
            approx_eq(r0_reexpanded.width(), 100.0),
            "non-drag shrink must leave stored_ratios (0.05) untouched, got {}",
            r0_reexpanded.width()
        );

        let (_, r0_narrow_again, r1_narrow_again) = harness.frame(0.12_f64, 506.0, Vec::new());
        assert!(approx_eq(r0_narrow_again.width(), 100.0));

        // 3. Drag +20.0 px right at usable = 500.0: must immediately move pane 0 to ~120.0 px with no deadzone.
        let div_narrow = divider_midpoint(avail_narrow, r0_narrow_again, r1_narrow_again);
        let (_, r0_after_drag, r1_after_drag) =
            harness.drag_divider(0.14_f64, 506.0, div_narrow, egui::vec2(20.0, 0.0));
        assert!(
            approx_eq(r0_after_drag.width(), 120.0),
            "expected ~120.0 with no deadzone, got {}",
            r0_after_drag.width()
        );
        assert!(
            approx_eq(r1_after_drag.width(), 380.0),
            "expected ~380.0 for pane 1, got {}",
            r1_after_drag.width()
        );
    }

    #[test]
    fn resizable_split_drag_scales_proportionally_and_double_click_resets() {
        let specs = [
            SizeSpec::Fraction {
                max: Some(250.0),
                min: 100.0,
                ratio: 0.30,
            },
            SizeSpec::Fill { min: 100.0 },
        ];
        let harness = TwoPaneHarness::new("drag_test", None, specs);

        // Frame 1 (untouched): pane 0 matches default solve_axis width.
        let (avail_800, r0_init, r1_init) = harness.frame(0.0_f64, 800.0, Vec::new());
        let gap = (r1_init.min.x - r0_init.max.x).max(MIN_RESIZABLE_GAP);
        let default_sizes_800 = solve_axis(avail_800.width(), gap, &specs);
        let expected_800 = default_sizes_800.first().copied().unwrap_or_default();
        assert!(
            approx_eq(r0_init.width(), expected_800),
            "init r0={:?}, expected={expected_800}",
            r0_init.width(),
        );

        // Simulate pointer press + drag +120.0 px + release on the divider midpoint.
        let div_mid = divider_midpoint(avail_800, r0_init, r1_init);
        let (_, r0_dragged, r1_dragged) =
            harness.drag_divider(0.02_f64, 800.0, div_mid, egui::vec2(120.0, 0.0));
        assert!(
            r0_dragged.width() > 250.0,
            "dragged pane 0 should exceed Fraction::max(250.0), got {}",
            r0_dragged.width()
        );
        assert!(
            approx_eq(r0_dragged.width(), r0_init.width() + 120.0),
            "expected {}, got {}",
            r0_init.width() + 120.0,
            r0_dragged.width()
        );
        assert!(
            approx_eq(r1_dragged.width(), r1_init.width() - 120.0),
            "expected {}, got {}",
            r1_init.width() - 120.0,
            r1_dragged.width()
        );
        let dragged_ratio = r0_dragged.width() / (avail_800.width() - gap);

        // Resize screen_rect to 1200x400: pane 0 / usable matches dragged ratio proportionally.
        let (avail_1200, r0_1200, _) = harness.frame(0.08_f64, 1200.0, Vec::new());
        let ratio_1200 = r0_1200.width() / (avail_1200.width() - gap);
        assert!(
            (ratio_1200 - dragged_ratio).abs() < 1e-3,
            "ratio_1200={ratio_1200}, dragged_ratio={dragged_ratio}"
        );

        // Shrink screen_rect to 120x400 (cramped) and then back to 1200x400.
        let (avail_cramped, r0_cramped, r1_cramped) = harness.frame(0.10_f64, 120.0, Vec::new());
        assert_rects_within_bounds(avail_cramped, [r0_cramped, r1_cramped]);

        let (_, r0_restored_wide, r1_restored_wide) = harness.frame(0.12_f64, 1200.0, Vec::new());
        assert!(
            approx_eq(r0_restored_wide.width(), r0_1200.width()),
            "expanded back should preserve dragged ratio: got {}, expected {}",
            r0_restored_wide.width(),
            r0_1200.width()
        );

        // Double-click on the divider midpoint at 1200x400: next frame restores default untouched width.
        let div_mid_1200 = divider_midpoint(avail_1200, r0_restored_wide, r1_restored_wide);
        let (_, r0_reset, _) = harness.double_click_divider(0.14_f64, 1200.0, div_mid_1200);
        let default_sizes_1200 = solve_axis(avail_1200.width(), gap, &specs);
        let expected_1200 = default_sizes_1200.first().copied().unwrap_or_default();
        assert!(
            approx_eq(r0_reset.width(), expected_1200),
            "double-click should reset to default {expected_1200}, got {}",
            r0_reset.width()
        );
    }

    fn run_2x2_frame(ctx: &egui::Context, time: f64, events: Vec<egui::Event>) -> [egui::Rect; 4] {
        let mut tl = egui::Rect::NOTHING;
        let mut tr = egui::Rect::NOTHING;
        let mut bl = egui::Rect::NOTHING;
        let mut br = egui::Rect::NOTHING;
        let raw_input = egui::RawInput {
            events,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(800.0, 600.0),
            )),
            time: Some(time),
            ..Default::default()
        };
        let mut output = ctx.run_ui(raw_input, |root_ui| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(root_ui, |panel_ui| {
                    grid_2x2(
                        panel_ui,
                        "isolation_grid",
                        |cell_ui| tl = cell_ui.max_rect(),
                        |cell_ui| tr = cell_ui.max_rect(),
                        |cell_ui| bl = cell_ui.max_rect(),
                        |cell_ui| br = cell_ui.max_rect(),
                    );
                });
        });
        output.textures_delta.clear();
        [tl, tr, bl, br]
    }

    fn run_two_pane_frame(
        ctx: &egui::Context,
        split_name: &str,
        gap_override: Option<f32>,
        specs: &[SizeSpec; 2],
        time: f64,
        width: f32,
        events: Vec<egui::Event>,
    ) -> (egui::Rect, egui::Rect, egui::Rect) {
        let [spec0, spec1] = *specs;
        let mut avail = egui::Rect::NOTHING;
        let mut r0 = egui::Rect::NOTHING;
        let mut r1 = egui::Rect::NOTHING;
        let raw_input = egui::RawInput {
            events,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(width, 400.0),
            )),
            time: Some(time),
            ..Default::default()
        };
        let mut output = ctx.run_ui(raw_input, |root_ui| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(root_ui, |panel_ui| {
                    avail = panel_ui.available_rect_before_wrap();
                    let mut split = Split::horizontal(split_name)
                        .resizable(true)
                        .pane(spec0, ScrollMode::None, |pane_ui| {
                            r0 = pane_ui.max_rect();
                        })
                        .pane(spec1, ScrollMode::None, |pane_ui| {
                            r1 = pane_ui.max_rect();
                        });
                    if let Some(gap) = gap_override {
                        split = split.gap(gap);
                    }
                    split.show(panel_ui);
                });
        });
        output.textures_delta.clear();
        (avail, r0, r1)
    }

    #[test]
    fn solve_axis_clamps_fraction_min_and_max() {
        let specs = [
            SizeSpec::Fraction {
                max: Some(220.0),
                min: 100.0,
                ratio: 0.22,
            },
            SizeSpec::Fill { min: 100.0 },
        ];

        let large = solve_axis(2000.0, 8.0, &specs);
        assert!(
            approx_eq(large.first().copied().unwrap_or_default(), 220.0),
            "got {large:?}"
        );

        let small = solve_axis(400.0, 8.0, &specs);
        assert!(
            approx_eq(small.first().copied().unwrap_or_default(), 100.0),
            "got {small:?}"
        );
    }

    #[test]
    fn solve_axis_deficit_never_collapses_or_overflows() {
        let specs = [
            SizeSpec::Fixed(200.0),
            SizeSpec::Fraction {
                max: None,
                min: 180.0,
                ratio: 0.3,
            },
            SizeSpec::Fill { min: 160.0 },
        ];
        let sizes = solve_axis(300.0, 8.0, &specs);
        assert_eq!(sizes.len(), 3);
        for &size in &sizes {
            assert!(size.is_finite() && size > 0.0, "got {sizes:?}");
        }
        let sum: f32 = sizes.iter().sum();
        let total_gap = 16.0;
        assert!(
            sum + total_gap <= 300.0 + 1e-3,
            "overflowed: sum + gaps = {} (sizes = {sizes:?})",
            sum + total_gap
        );
    }

    #[test]
    fn solve_axis_fixed_fraction_fill() {
        let specs = [
            SizeSpec::Fixed(200.0),
            SizeSpec::Fraction {
                max: Some(220.0),
                min: 100.0,
                ratio: 0.22,
            },
            SizeSpec::Fill { min: 160.0 },
        ];
        let sizes = solve_axis(1000.0, 8.0, &specs);
        assert_eq!(sizes.len(), 3);
        assert!(
            approx_eq(sizes.first().copied().unwrap_or_default(), 200.0),
            "got {sizes:?}"
        );
        assert!(
            approx_eq(sizes.get(1).copied().unwrap_or_default(), 216.48),
            "got {sizes:?}"
        );
        assert!(
            approx_eq(sizes.get(2).copied().unwrap_or_default(), 567.52),
            "got {sizes:?}"
        );
        let sum: f32 = sizes.iter().sum();
        assert!(approx_eq(sum + 16.0, 1000.0), "sum + gaps = {}", sum + 16.0);
    }

    #[test]
    fn solve_axis_shrinks_flexible_panes_before_proportional_scaling() {
        // usable = 500 - 16 = 484.
        // Fixed = 200, Fraction(0.5, min 100) = 242, Fill(min 160) -> remaining = 42, floored to 160.
        // Total = 602 > 484 (deficit = 118). Fill has 0 slack; Fraction has 142 slack -> shrinks by 118 to 124.
        let specs = [
            SizeSpec::Fixed(200.0),
            SizeSpec::Fraction {
                max: None,
                min: 100.0,
                ratio: 0.5,
            },
            SizeSpec::Fill { min: 160.0 },
        ];
        let sizes = solve_axis(500.0, 8.0, &specs);
        assert_eq!(sizes.len(), 3);
        assert!(
            approx_eq(sizes.first().copied().unwrap_or_default(), 200.0),
            "got {sizes:?}"
        );
        assert!(
            approx_eq(sizes.get(1).copied().unwrap_or_default(), 124.0),
            "got {sizes:?}"
        );
        assert!(
            approx_eq(sizes.get(2).copied().unwrap_or_default(), 160.0),
            "got {sizes:?}"
        );
    }

    #[test]
    fn solve_axis_zero_available_is_safe() {
        let specs = [
            SizeSpec::Fixed(200.0),
            SizeSpec::Fraction {
                max: Some(200.0),
                min: 100.0,
                ratio: 0.3,
            },
            SizeSpec::Fill { min: 160.0 },
        ];
        let sizes = solve_axis(0.0, 8.0, &specs);
        assert_eq!(sizes, vec![0.0, 0.0, 0.0]);
    }

    #[test]
    fn solve_ratios_proportional_scaling_and_min_floor_clamping() {
        let specs = [SizeSpec::Fill { min: 100.0 }, SizeSpec::Fill { min: 100.0 }];
        let ratios = [0.25, 0.75];
        let gap = 6.0;

        let s_1000 = solve_ratios(1006.0, gap, &specs, &ratios);
        assert_eq!(s_1000.len(), 2);
        assert!(
            approx_eq(s_1000.first().copied().unwrap_or_default(), 250.0),
            "got {s_1000:?}"
        );
        assert!(
            approx_eq(s_1000.get(1).copied().unwrap_or_default(), 750.0),
            "got {s_1000:?}"
        );

        let s_500 = solve_ratios(506.0, gap, &specs, &ratios);
        assert!(
            approx_eq(s_500.first().copied().unwrap_or_default(), 125.0),
            "got {s_500:?}"
        );
        assert!(
            approx_eq(s_500.get(1).copied().unwrap_or_default(), 375.0),
            "got {s_500:?}"
        );

        let s_240 = solve_ratios(246.0, gap, &specs, &ratios);
        assert!(
            approx_eq(s_240.first().copied().unwrap_or_default(), 100.0),
            "got {s_240:?}"
        );
        assert!(
            approx_eq(s_240.get(1).copied().unwrap_or_default(), 140.0),
            "got {s_240:?}"
        );

        let s_100 = solve_ratios(106.0, gap, &specs, &ratios);
        assert!(
            approx_eq(s_100.first().copied().unwrap_or_default(), 50.0),
            "got {s_100:?}"
        );
        assert!(
            approx_eq(s_100.get(1).copied().unwrap_or_default(), 50.0),
            "got {s_100:?}"
        );
    }

    #[test]
    fn split_clamps_panes_within_avail_rect_when_available_leq_total_gap_and_clamp_em_sanitizes_nan()
     {
        let metrics = UiMetrics {
            em: 14.0,
            gap: egui::vec2(8.0, 6.0),
            row_h: 20.0,
        };
        let nan_bounds = metrics.clamp_em(2.0, f32::NAN, f32::NAN);
        assert!(nan_bounds.is_finite() && approx_eq(nan_bounds, 0.0));
        let nan_min = metrics.clamp_em(2.0, f32::NAN, 200.0);
        assert!(nan_min.is_finite() && approx_eq(nan_min, 28.0));
        let nan_n = metrics.clamp_em(f32::NAN, 100.0, 200.0);
        assert!(nan_n.is_finite() && approx_eq(nan_n, 100.0));
        let inf_n = metrics.clamp_em(f32::INFINITY, 100.0, 200.0);
        assert!(inf_n.is_finite() && approx_eq(inf_n, 200.0));

        let ctx = egui::Context::default();
        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(12.0, 12.0),
            )),
            ..Default::default()
        };

        let mut avail = egui::Rect::NOTHING;
        let mut r0 = egui::Rect::NOTHING;
        let mut r1 = egui::Rect::NOTHING;
        let mut r2 = egui::Rect::NOTHING;
        let mut output = ctx.run_ui(raw_input, |root_ui| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(root_ui, |panel_ui| {
                    avail = panel_ui.available_rect_before_wrap();
                    // 3 panes with gap=10 -> total_gap=20 >= available=12
                    Split::horizontal("cramped_split")
                        .gap(10.0)
                        .pane(SizeSpec::Fixed(50.0), ScrollMode::None, |pane_ui| {
                            r0 = pane_ui.max_rect();
                        })
                        .pane(SizeSpec::Fill { min: 40.0 }, ScrollMode::None, |pane_ui| {
                            r1 = pane_ui.max_rect();
                        })
                        .pane(SizeSpec::Fixed(50.0), ScrollMode::None, |pane_ui| {
                            r2 = pane_ui.max_rect();
                        })
                        .show(panel_ui);
                });
        });
        output.textures_delta.clear();

        for (idx, rect) in [r0, r1, r2].iter().enumerate() {
            assert!(
                rect.min.x >= avail.min.x && rect.max.x <= avail.max.x,
                "pane {idx} ({rect:?}) escaped avail_rect ({avail:?})"
            );
            assert!(
                rect.min.x <= rect.max.x && approx_eq(rect.width(), 0.0),
                "pane {idx} must be non-inverted and zero-width when available <= total_gap, got {rect:?}"
            );
        }
    }

    #[test]
    fn split_grid_toolbar_and_metrics_render_cleanly() {
        let ctx = egui::Context::default();
        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(800.0, 600.0),
            )),
            ..Default::default()
        };

        let mut left_rect = egui::Rect::NOTHING;
        let mut right_rect = egui::Rect::NOTHING;
        let mut tl_rect = egui::Rect::NOTHING;
        let mut tr_rect = egui::Rect::NOTHING;
        let mut bl_rect = egui::Rect::NOTHING;
        let mut br_rect = egui::Rect::NOTHING;
        let mut metrics_em = 0.0;

        let mut output = ctx.run_ui(raw_input, |root_ui| {
            egui::CentralPanel::default().show(root_ui, |panel_ui| {
                let metrics = UiMetrics::from_ui(panel_ui);
                metrics_em = metrics.em;
                assert!(approx_eq(metrics.em(2.0), metrics.em * 2.0));
                assert!(metrics.clamp_em(1.0, 100.0, 200.0) >= 100.0);

                toolbar(panel_ui, |bar_ui| {
                    bar_ui.label("Tool A");
                    bar_ui.label("Tool B");
                });

                Split::horizontal("test_split")
                    .gap(8.0)
                    .pane(SizeSpec::Fixed(200.0), ScrollMode::Vertical, |left_ui| {
                        left_rect = left_ui.max_rect();
                        left_ui.label("Left");
                    })
                    .pane(
                        SizeSpec::Fill { min: 100.0 },
                        ScrollMode::Both,
                        |right_ui| {
                            right_rect = right_ui.max_rect();
                            grid_2x2(
                                right_ui,
                                "test_grid",
                                |cell_ui| tl_rect = cell_ui.max_rect(),
                                |cell_ui| tr_rect = cell_ui.max_rect(),
                                |cell_ui| bl_rect = cell_ui.max_rect(),
                                |cell_ui| br_rect = cell_ui.max_rect(),
                            );
                        },
                    )
                    .show(panel_ui);
            });
        });
        output.textures_delta.clear();

        assert!(metrics_em >= 10.0);
        assert!(approx_eq(left_rect.width(), 200.0));
        assert!(right_rect.min.x >= left_rect.max.x + 8.0 - 1e-2);
        assert!(tl_rect.width() > 0.0 && tl_rect.height() > 0.0);
        assert!(tr_rect.min.x >= tl_rect.max.x);
        assert!(bl_rect.min.y >= tl_rect.max.y);
        assert!(br_rect.min.x >= bl_rect.max.x && br_rect.min.y >= tr_rect.max.y);
    }
}
