//! Proportional layout primitives for `luracs-egui` with opt-in, session-only resizable splits.
//!
//! All internal panes compute deterministic rectangles from the current frame's
//! available space. By default [`Split`] dividers are fixed; calling
//! `.resizable(true)` enables session-only draggable proportional splitters
//! stored in egui temporary memory (double-click resets to defaults).

use std::collections::hash_map::DefaultHasher;
use std::fmt;
use std::hash::{Hash, Hasher};

use eframe::egui;

const MIN_RESIZABLE_GAP: f32 = 6.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Axis {
    Horizontal,
    Vertical,
}

struct Pane<'a> {
    spec: SizeSpec,
    scroll: ScrollMode,
    body: Box<dyn FnOnce(&mut egui::Ui) + 'a>,
}

struct ResizerGeometry {
    split_id: egui::Id,
    axis: Axis,
    avail_rect: egui::Rect,
    parent_clip: egui::Rect,
    axis_min: f32,
    axis_max: f32,
    cross_min: f32,
    cross_max: f32,
    effective_gap: f32,
    gap: f32,
    available: f32,
}

/// Scrolling behavior inside a [`Split`] pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScrollMode {
    /// No scroll area wrapper.
    #[default]
    None,
    /// Wraps pane contents in a vertical `ScrollArea` with `auto_shrink([false, false])`.
    Vertical,
    /// Wraps pane contents in a bidirectional `ScrollArea` with `auto_shrink([false, false])`.
    Both,
}

/// Size specification for a single pane along a [`Split`] axis.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SizeSpec {
    /// Exact size in logical points.
    Fixed(f32),
    /// Proportional share of usable axis space, clamped between `min` and optional `max`.
    Fraction {
        /// Desired share of usable axis space in `[0.0, 1.0]`.
        ratio: f32,
        /// Minimum pane size in logical points.
        min: f32,
        /// Optional maximum pane size in logical points.
        max: Option<f32>,
    },
    /// Distributes remaining usable space evenly across `Fill` panes, floored at `min`.
    Fill {
        /// Minimum pane size in logical points.
        min: f32,
    },
}

/// Proportional split container along a horizontal or vertical axis.
///
/// Dividers are non-movable by default; call [`Split::resizable`] to enable
/// session-only draggable splitters.
pub struct Split<'a> {
    id_hash: u64,
    axis: Axis,
    gap: Option<f32>,
    resizable: bool,
    panes: Vec<Pane<'a>>,
}

/// Font-relative layout metrics derived per frame from an [`egui::Ui`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UiMetrics {
    /// Body text height in logical points, floored at `10.0`.
    pub em: f32,
    /// Standard interactive control row height (`ui.spacing().interact_size.y`).
    pub row_h: f32,
    /// Standard item spacing (`ui.spacing().item_spacing`).
    pub gap: egui::Vec2,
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

    let a = divider_idx;
    let b = divider_idx + 1;
    let a_px = (ratios[a] / ratio_sum) * usable;
    let b_px = (ratios[b] / ratio_sum) * usable;
    let pair_px = a_px + b_px;
    if !pair_px.is_finite() || pair_px <= 0.0 {
        return false;
    }

    let min_a = min_floor_for_spec(specs[a]);
    let min_b = min_floor_for_spec(specs[b]);
    let min_sum = min_a + min_b;
    let new_a_px = if pair_px >= min_sum {
        let max_a = (pair_px - min_b).max(min_a);
        (a_px + delta_px).clamp(min_a, max_a)
    } else if min_sum > 0.0 {
        pair_px * (min_a / min_sum)
    } else {
        pair_px * 0.5
    };

    if (new_a_px - a_px).abs() <= 1e-5 {
        return false;
    }

    let new_b_px = (pair_px - new_a_px).max(0.0);
    // INVARIANT: Renormalize both before and after updating the dragged pair so
    // floating-point drift never causes stored ratios to diverge from sum == 1.0.
    for ratio in ratios.iter_mut() {
        *ratio /= ratio_sum;
    }
    ratios[a] = new_a_px / usable;
    ratios[b] = new_b_px / usable;
    let final_sum: f32 = ratios.iter().sum();
    if final_sum.is_finite() && final_sum > 0.0 {
        for ratio in ratios.iter_mut() {
            *ratio /= final_sum;
        }
    }

    true
}

fn compute_usable(available: f32, gap: f32, pane_count: usize) -> f32 {
    if !available.is_finite() || available <= 0.0 || pane_count == 0 {
        return 0.0;
    }
    let gap = sanitize_non_neg(gap);
    let total_gap = gap * pane_count.saturating_sub(1) as f32;
    (available - total_gap).max(0.0)
}

/// Renders an equal 2x2 proportional grid built on nested resizable [`Split`] containers.
pub fn grid_2x2(
    ui: &mut egui::Ui,
    id: impl Hash,
    top_left: impl FnOnce(&mut egui::Ui),
    top_right: impl FnOnce(&mut egui::Ui),
    bottom_left: impl FnOnce(&mut egui::Ui),
    bottom_right: impl FnOnce(&mut egui::Ui),
) {
    let base_id = hash_id(id);
    Split::vertical((base_id, "rows"))
        .resizable(true)
        .pane(SizeSpec::Fill { min: 0.0 }, ScrollMode::None, |ui| {
            Split::horizontal((base_id, "row_top"))
                .resizable(true)
                .pane(SizeSpec::Fill { min: 0.0 }, ScrollMode::None, top_left)
                .pane(SizeSpec::Fill { min: 0.0 }, ScrollMode::None, top_right)
                .show(ui);
        })
        .pane(SizeSpec::Fill { min: 0.0 }, ScrollMode::None, |ui| {
            Split::horizontal((base_id, "row_bottom"))
                .resizable(true)
                .pane(SizeSpec::Fill { min: 0.0 }, ScrollMode::None, bottom_left)
                .pane(SizeSpec::Fill { min: 0.0 }, ScrollMode::None, bottom_right)
                .show(ui);
        })
        .show(ui);
}

fn handle_resizers(
    ui: &egui::Ui,
    geom: ResizerGeometry,
    specs: &[SizeSpec],
    sizes: &[f32],
    stored_ratios: Option<Vec<f32>>,
    divider_centers: &[f32],
) {
    let handle_thickness = geom.effective_gap.max(MIN_RESIZABLE_GAP);
    let half_thickness = 0.5 * handle_thickness;
    let cursor_icon = match geom.axis {
        Axis::Horizontal => egui::CursorIcon::ResizeHorizontal,
        Axis::Vertical => egui::CursorIcon::ResizeVertical,
    };
    let painter = ui.painter_at(geom.avail_rect.intersect(geom.parent_clip));

    let mut reset_requested = false;
    let mut drag_event: Option<(usize, f32)> = None;

    for (idx, &center) in divider_centers.iter().enumerate() {
        let h_min = (center - half_thickness).max(geom.axis_min);
        let h_max = (center + half_thickness).min(geom.axis_max).max(h_min);
        let handle_rect = match geom.axis {
            Axis::Horizontal => egui::Rect::from_min_max(
                egui::pos2(h_min, geom.cross_min),
                egui::pos2(h_max, geom.cross_max),
            ),
            Axis::Vertical => egui::Rect::from_min_max(
                egui::pos2(geom.cross_min, h_min),
                egui::pos2(geom.cross_max, h_max),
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
            let line = match geom.axis {
                Axis::Horizontal => [
                    egui::pos2(center, geom.cross_min),
                    egui::pos2(center, geom.cross_max),
                ],
                Axis::Vertical => [
                    egui::pos2(geom.cross_min, center),
                    egui::pos2(geom.cross_max, center),
                ],
            };
            painter.line_segment(line, egui::Stroke::new(2.0, color));
        }

        if response.double_clicked() {
            reset_requested = true;
        } else if response.dragged() {
            let delta_vec = response.drag_delta();
            let axis_delta = match geom.axis {
                Axis::Horizontal => delta_vec.x,
                Axis::Vertical => delta_vec.y,
            };
            if axis_delta.is_finite() && axis_delta != 0.0 {
                drag_event = Some((idx, axis_delta));
            }
        }
    }

    if reset_requested {
        ui.ctx()
            .data_mut(|d| d.remove_temp::<Vec<f32>>(geom.split_id));
        ui.ctx().request_repaint();
    } else if let Some((idx, delta_px)) = drag_event {
        let total: f32 = sizes.iter().sum();
        let mut next_ratios = if total.is_finite() && total > 0.0 {
            sizes.iter().map(|&s| s / total).collect()
        } else {
            stored_ratios.unwrap_or_else(|| vec![1.0 / specs.len() as f32; specs.len()])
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
                .data_mut(|d| d.insert_temp(geom.split_id, next_ratios));
            ui.ctx().request_repaint();
        }
    }
}

fn hash_id(id: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    id.hash(&mut hasher);
    hasher.finish()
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

fn shrink_above_floor(
    sizes: &mut [f32],
    specs: &[SizeSpec],
    deficit: f32,
    floor_of: impl Fn(SizeSpec) -> Option<f32>,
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
/// use luracs_egui::gui::layout::{SizeSpec, solve_axis};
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
    let mut fill_count = 0usize;
    let mut non_fill_sum = 0.0_f32;

    for (idx, &spec) in specs.iter().enumerate() {
        match spec {
            SizeSpec::Fixed(px) => {
                let size = sanitize_non_neg(px);
                sizes[idx] = size;
                non_fill_sum += size;
            }
            SizeSpec::Fraction { ratio, min, max } => {
                let ratio = sanitize_non_neg(ratio);
                let min = sanitize_non_neg(min);
                let mut size = (usable * ratio).max(min);
                if let Some(max_px) = max {
                    let max_px = sanitize_non_neg(max_px).max(min);
                    size = size.min(max_px);
                }
                sizes[idx] = size;
                non_fill_sum += size;
            }
            SizeSpec::Fill { .. } => {
                fill_count += 1;
            }
        }
    }

    if fill_count > 0 {
        let remaining = (usable - non_fill_sum).max(0.0);
        let share = remaining / fill_count as f32;
        for (idx, &spec) in specs.iter().enumerate() {
            if let SizeSpec::Fill { min } = spec {
                sizes[idx] = share.max(sanitize_non_neg(min));
            }
        }
    }

    let total: f32 = sizes.iter().sum();
    if total > usable {
        let mut deficit = total - usable;

        deficit = shrink_above_floor(&mut sizes, specs, deficit, |spec| match spec {
            SizeSpec::Fill { min } => Some(sanitize_non_neg(min)),
            SizeSpec::Fixed(_) | SizeSpec::Fraction { .. } => None,
        });

        if deficit > 1e-6 {
            deficit = shrink_above_floor(&mut sizes, specs, deficit, |spec| match spec {
                SizeSpec::Fraction { min, .. } => Some(sanitize_non_neg(min)),
                SizeSpec::Fixed(_) | SizeSpec::Fill { .. } => None,
            });
        }

        if deficit > 1e-6 {
            scale_to_usable(&mut sizes, usable);
        }
    }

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
pub fn toolbar(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) -> egui::Response {
    // INVARIANT: Use `horizontal_wrapped` (never unbounded `left_to_right(Align::Center)`,
    // which expands to `ui.available_height()` and pushes the row to the vertical middle of
    // the pane), and match `interact_size.y` to Craft's control height so `egui::Button`s
    // align evenly with `CraftSelect` and `IconButton` controls.
    let ctrl_h = crate::theme_egui::tokens_from_ctx(ui.ctx()).size.control_height;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().interact_size.y = ui.spacing().interact_size.y.max(ctrl_h);
        add_contents(ui);
    })
    .response
}

fn valid_ratios(ratios: &[f32], expected_len: usize) -> Option<f32> {
    if ratios.len() != expected_len || expected_len == 0 {
        return None;
    }
    if !ratios.iter().all(|r| r.is_finite() && *r >= 0.0) {
        return None;
    }
    // INVARIANT: Also check `(1.0 / sum).is_finite()` to reject subnormal sums
    // whose reciprocal would overflow to `inf` and produce `NaN` during normalization.
    let sum: f32 = ratios.iter().sum();
    (sum.is_finite() && sum > 0.0 && (1.0 / sum).is_finite()).then_some(sum)
}

impl<'a> Split<'a> {
    /// Overrides the spacing between adjacent panes along the split axis.
    #[must_use]
    pub const fn gap(mut self, gap: f32) -> Self {
        self.gap = Some(gap);
        self
    }

    /// Creates a left-to-right horizontal split.
    #[must_use]
    pub fn horizontal(id: impl Hash) -> Self {
        Self {
            id_hash: hash_id(id),
            axis: Axis::Horizontal,
            gap: None,
            resizable: false,
            panes: Vec::new(),
        }
    }

    /// Appends a pane with the given sizing spec, scroll behavior, and body closure.
    #[must_use]
    pub fn pane(
        mut self,
        spec: SizeSpec,
        scroll: ScrollMode,
        body: impl FnOnce(&mut egui::Ui) + 'a,
    ) -> Self {
        self.panes.push(Pane {
            spec,
            scroll,
            body: Box::new(body),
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
        let total_gap = gap * pane_count.saturating_sub(1) as f32;
        let effective_gap = if available.is_finite() && available > total_gap {
            gap
        } else {
            0.0
        };

        let stored_ratios = if is_resizable {
            match ui.ctx().data(|d| d.get_temp::<Vec<f32>>(split_id)) {
                Some(ratios) if valid_ratios(&ratios, specs.len()).is_some() => Some(ratios),
                Some(_) => {
                    ui.ctx().data_mut(|d| d.remove_temp::<Vec<f32>>(split_id));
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
        let mut cursor = axis_min;
        let mut divider_centers = if is_resizable {
            Vec::with_capacity(pane_count - 1)
        } else {
            Vec::new()
        };

        let id_hash = self.id_hash;
        let axis = self.axis;
        for (idx, (pane, size)) in self
            .panes
            .into_iter()
            .zip(sizes.iter().copied())
            .enumerate()
        {
            let start = cursor.clamp(axis_min, axis_max);
            let end = (start + size).clamp(start, axis_max);
            let pane_rect = match self.axis {
                Axis::Horizontal => egui::Rect::from_min_max(
                    egui::pos2(start, cross_min),
                    egui::pos2(end, cross_max),
                ),
                Axis::Vertical => egui::Rect::from_min_max(
                    egui::pos2(cross_min, start),
                    egui::pos2(cross_max, end),
                ),
            };
            let next_cursor = (end + effective_gap).min(axis_max);
            if is_resizable && idx + 1 < pane_count {
                divider_centers.push(0.5 * (end + next_cursor));
            }
            cursor = next_cursor;

            let builder = egui::UiBuilder::new()
                .id_salt((id_hash, idx))
                .max_rect(pane_rect)
                .layout(egui::Layout::top_down(egui::Align::LEFT));

            ui.scope_builder(builder, |ui| {
                ui.set_clip_rect(pane_rect.intersect(parent_clip));
                match pane.scroll {
                    ScrollMode::None => (pane.body)(ui),
                    ScrollMode::Vertical => {
                        egui::ScrollArea::vertical()
                            .id_salt((id_hash, "scroll", idx))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                (pane.body)(ui);
                            });
                    }
                    ScrollMode::Both => {
                        egui::ScrollArea::both()
                            .id_salt((id_hash, "scroll", idx))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                (pane.body)(ui);
                            });
                    }
                }
            });
        }

        if is_resizable && axis_max > axis_min && cross_max > cross_min {
            handle_resizers(
                ui,
                ResizerGeometry {
                    split_id,
                    axis,
                    avail_rect,
                    parent_clip,
                    axis_min,
                    axis_max,
                    cross_min,
                    cross_max,
                    effective_gap,
                    gap,
                    available,
                },
                &specs,
                &sizes,
                stored_ratios,
                &divider_centers,
            );
        }

        ui.advance_cursor_after_rect(avail_rect);
    }

    /// Creates a top-to-bottom vertical split.
    #[must_use]
    pub fn vertical(id: impl Hash) -> Self {
        Self {
            id_hash: hash_id(id),
            axis: Axis::Vertical,
            gap: None,
            resizable: false,
            panes: Vec::new(),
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
    /// Scales `n` by the current body `em` height and clamps to `[min_px, max_px]`.
    #[must_use]
    pub fn clamp_em(&self, n: f32, min_px: f32, max_px: f32) -> f32 {
        let min_px = sanitize_non_neg(min_px);
        let max_px = sanitize_non_neg(max_px);
        let lo = min_px.min(max_px);
        let hi = min_px.max(max_px);
        let scaled = self.em * n;
        if scaled.is_finite() {
            scaled.clamp(lo, hi)
        } else if scaled.is_sign_positive() && scaled.is_infinite() {
            hi
        } else {
            lo
        }
    }

    /// Scales `n` by the current body `em` height.
    #[must_use]
    pub const fn em(&self, n: f32) -> f32 {
        self.em * n
    }

    /// Extracts font-relative metrics from `ui`.
    #[must_use]
    pub fn from_ui(ui: &egui::Ui) -> Self {
        let em = ui.text_style_height(&egui::TextStyle::Body).max(10.0);
        let spacing = ui.spacing();
        Self {
            em,
            row_h: spacing.interact_size.y,
            gap: spacing.item_spacing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(subnormal.iter().all(|r| r.is_finite()));
        let fallback = solve_ratios(1006.0, 6.0, &specs, &[0.0, 1e-40]);
        assert!(fallback.iter().all(|s| s.is_finite()));
        assert_eq!(fallback, solve_axis(1006.0, 6.0, &specs));
    }

    fn approx_eq(a: f32, b: f32) -> bool {
        (a - b).abs() <= 1e-3
    }

    #[test]
    fn grid_2x2_inner_split_drag_and_double_click_reset_are_isolated() {
        let ctx = egui::Context::default();

        let run_frame = |time: f64, events: Vec<egui::Event>| -> [egui::Rect; 4] {
            let mut tl = egui::Rect::NOTHING;
            let mut tr = egui::Rect::NOTHING;
            let mut bl = egui::Rect::NOTHING;
            let mut br = egui::Rect::NOTHING;
            let raw_input = egui::RawInput {
                time: Some(time),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    egui::vec2(800.0, 600.0),
                )),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(raw_input, |ui| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ui, |ui| {
                        grid_2x2(
                            ui,
                            "isolation_grid",
                            |ui| tl = ui.max_rect(),
                            |ui| tr = ui.max_rect(),
                            |ui| bl = ui.max_rect(),
                            |ui| br = ui.max_rect(),
                        );
                    });
            });
            output.textures_delta.clear();
            [tl, tr, bl, br]
        };

        // 1. Initial equal 2x2 layout: [tl, tr, bl, br].
        let init = run_frame(0.0, Vec::new());
        assert!(approx_eq(init[0].width(), init[1].width()));
        assert!(approx_eq(init[0].width(), init[2].width()));
        assert!(approx_eq(init[0].width(), init[3].width()));
        assert!(approx_eq(init[0].height(), init[2].height()));

        // 2. Drag the outer vertical divider down by +50.0 px so we can also verify
        // double-clicking an inner divider preserves outer split state.
        let outer_div = egui::pos2(init[0].center().x, 0.5 * (init[0].max.y + init[2].min.y));
        run_frame(
            0.02,
            vec![
                egui::Event::PointerMoved(outer_div),
                egui::Event::PointerButton {
                    pos: outer_div,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let outer_dragged_pos = outer_div + egui::vec2(0.0, 50.0);
        run_frame(0.04, vec![egui::Event::PointerMoved(outer_dragged_pos)]);
        let after_outer = run_frame(
            0.06,
            vec![egui::Event::PointerButton {
                pos: outer_dragged_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(approx_eq(after_outer[0].height(), init[0].height() + 50.0));
        assert!(approx_eq(after_outer[2].height(), init[2].height() - 50.0));

        // 3. Drag the top row's inner horizontal divider +80.0 px right:
        // only top row columns move; bottom row columns and outer vertical heights stay unchanged.
        let top_div = egui::pos2(
            0.5 * (after_outer[0].max.x + after_outer[1].min.x),
            after_outer[0].center().y,
        );
        run_frame(
            0.08,
            vec![
                egui::Event::PointerMoved(top_div),
                egui::Event::PointerButton {
                    pos: top_div,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let top_dragged_pos = top_div + egui::vec2(80.0, 0.0);
        run_frame(0.10, vec![egui::Event::PointerMoved(top_dragged_pos)]);
        let after_top = run_frame(
            0.12,
            vec![egui::Event::PointerButton {
                pos: top_dragged_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(
            approx_eq(after_top[0].width(), init[0].width() + 80.0),
            "top-left width expected {}, got {}",
            init[0].width() + 80.0,
            after_top[0].width()
        );
        assert!(approx_eq(after_top[1].width(), init[1].width() - 80.0));
        assert!(
            approx_eq(after_top[2].width(), init[2].width()),
            "bottom-left width should stay unchanged"
        );
        assert!(
            approx_eq(after_top[3].width(), init[3].width()),
            "bottom-right width should stay unchanged"
        );
        assert!(approx_eq(after_top[0].height(), after_outer[0].height()));
        assert!(approx_eq(after_top[2].height(), after_outer[2].height()));

        // 4. Double-click the top row's inner horizontal divider:
        // resets only the top row split while preserving the outer vertical split.
        let top_div_moved = egui::pos2(
            0.5 * (after_top[0].max.x + after_top[1].min.x),
            after_top[0].center().y,
        );
        for (t, pressed) in [(0.14, true), (0.16, false), (0.18, true), (0.20, false)] {
            run_frame(
                t,
                vec![
                    egui::Event::PointerMoved(top_div_moved),
                    egui::Event::PointerButton {
                        pos: top_div_moved,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        let after_reset = run_frame(0.22, Vec::new());
        assert!(
            approx_eq(after_reset[0].width(), init[0].width()),
            "top-left width should reset to {}, got {}",
            init[0].width(),
            after_reset[0].width()
        );
        assert!(approx_eq(after_reset[1].width(), init[1].width()));
        assert!(approx_eq(after_reset[2].width(), init[2].width()));
        assert!(approx_eq(after_reset[3].width(), init[3].width()));
        assert!(
            approx_eq(after_reset[0].height(), after_outer[0].height()),
            "outer vertical split height should remain preserved"
        );
        assert!(approx_eq(after_reset[2].height(), after_outer[2].height()));
    }

    #[test]
    fn resizable_split_discards_mismatched_or_non_finite_temp_ratios() {
        let specs = [
            SizeSpec::Fraction {
                ratio: 0.30,
                min: 100.0,
                max: Some(250.0),
            },
            SizeSpec::Fill { min: 100.0 },
        ];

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
            let mut output = ctx.run_ui(raw_input, |ui| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ui, |ui| {
                        avail = ui.available_rect_before_wrap();
                        let split_id = ui
                            .scope_id()
                            .with(("luracs_split", hash_id("bad_temp_split")));
                        ui.ctx()
                            .data_mut(|d| d.insert_temp(split_id, bad_ratios.clone()));
                        Split::horizontal("bad_temp_split")
                            .resizable(true)
                            .pane(specs[0], ScrollMode::None, |ui| {
                                r0 = ui.max_rect();
                            })
                            .pane(specs[1], ScrollMode::None, |ui| {
                                r1 = ui.max_rect();
                            })
                            .show(ui);
                    });
            });
            output.textures_delta.clear();

            let gap = (r1.min.x - r0.max.x).max(MIN_RESIZABLE_GAP);
            let expected = solve_axis(avail.width(), gap, &specs);
            assert!(r0.is_positive() && r1.is_positive(), "rects={r0:?}, {r1:?}");
            assert!(
                approx_eq(r0.width(), expected[0]),
                "bad_ratios={bad_ratios:?}: r0={}, expected={}",
                r0.width(),
                expected[0]
            );
            assert!(
                approx_eq(r1.width(), expected[1]),
                "bad_ratios={bad_ratios:?}: r1={}, expected={}",
                r1.width(),
                expected[1]
            );
        }
    }

    #[test]
    fn resizable_split_drag_after_clamped_shrink_has_no_deadzone() {
        let ctx = egui::Context::default();
        let specs = [SizeSpec::Fill { min: 100.0 }, SizeSpec::Fill { min: 100.0 }];
        let gap = 6.0;

        let run_frame = |time: f64,
                         width: f32,
                         events: Vec<egui::Event>|
         -> (egui::Rect, egui::Rect, egui::Rect) {
            let mut avail = egui::Rect::NOTHING;
            let mut r0 = egui::Rect::NOTHING;
            let mut r1 = egui::Rect::NOTHING;
            let raw_input = egui::RawInput {
                time: Some(time),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    egui::vec2(width, 400.0),
                )),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(raw_input, |ui| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ui, |ui| {
                        avail = ui.available_rect_before_wrap();
                        Split::horizontal("clamped_shrink_drag_test")
                            .gap(gap)
                            .resizable(true)
                            .pane(specs[0], ScrollMode::None, |ui| {
                                r0 = ui.max_rect();
                            })
                            .pane(specs[1], ScrollMode::None, |ui| {
                                r1 = ui.max_rect();
                            })
                            .show(ui);
                    });
            });
            output.textures_delta.clear();
            (avail, r0, r1)
        };

        // 1. Wide viewport (usable = 2000.0): drag pane 0 all the way left to min = 100.0 (ratio = 0.05).
        let (avail_wide, r0_init, r1_init) = run_frame(0.0, 2006.0, Vec::new());
        assert!(approx_eq(avail_wide.width() - gap, 2000.0));
        let div_wide = egui::pos2(0.5 * (r0_init.max.x + r1_init.min.x), avail_wide.center().y);
        run_frame(
            0.02,
            2006.0,
            vec![
                egui::Event::PointerMoved(div_wide),
                egui::Event::PointerButton {
                    pos: div_wide,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let dragged_left = div_wide + egui::vec2(-1000.0, 0.0);
        run_frame(0.04, 2006.0, vec![egui::Event::PointerMoved(dragged_left)]);
        let (_, r0_wide_min, _) = run_frame(
            0.06,
            2006.0,
            vec![egui::Event::PointerButton {
                pos: dragged_left,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(
            approx_eq(r0_wide_min.width(), 100.0),
            "pane 0 should clamp to 100.0 at wide viewport, got {}",
            r0_wide_min.width()
        );

        // 2. Shrink to usable = 500.0 (non-drag resize frame): pane 0 clamps up to 100.0,
        // and temp memory ratios remain untouched (verified by resizing back up and down).
        let (avail_narrow, r0_narrow, _r1_narrow) = run_frame(0.08, 506.0, Vec::new());
        assert!(approx_eq(avail_narrow.width() - gap, 500.0));
        assert!(
            approx_eq(r0_narrow.width(), 100.0),
            "pane 0 should clamp up to 100.0 at narrow viewport, got {}",
            r0_narrow.width()
        );

        let (_, r0_reexpanded, _) = run_frame(0.10, 2006.0, Vec::new());
        assert!(
            approx_eq(r0_reexpanded.width(), 100.0),
            "non-drag shrink must leave stored_ratios (0.05) untouched, got {}",
            r0_reexpanded.width()
        );

        let (_, r0_narrow, r1_narrow) = run_frame(0.12, 506.0, Vec::new());
        assert!(approx_eq(r0_narrow.width(), 100.0));

        // 3. Drag +20.0 px right at usable = 500.0: must immediately move pane 0 to ~120.0 px with no deadzone.
        let div_narrow = egui::pos2(
            0.5 * (r0_narrow.max.x + r1_narrow.min.x),
            avail_narrow.center().y,
        );
        run_frame(
            0.14,
            506.0,
            vec![
                egui::Event::PointerMoved(div_narrow),
                egui::Event::PointerButton {
                    pos: div_narrow,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let dragged_right = div_narrow + egui::vec2(20.0, 0.0);
        run_frame(0.16, 506.0, vec![egui::Event::PointerMoved(dragged_right)]);
        let (_, r0_after_drag, r1_after_drag) = run_frame(
            0.18,
            506.0,
            vec![egui::Event::PointerButton {
                pos: dragged_right,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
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
        let ctx = egui::Context::default();
        let specs = [
            SizeSpec::Fraction {
                ratio: 0.30,
                min: 100.0,
                max: Some(250.0),
            },
            SizeSpec::Fill { min: 100.0 },
        ];

        let run_frame = |time: f64,
                         width: f32,
                         events: Vec<egui::Event>|
         -> (egui::Rect, egui::Rect, egui::Rect) {
            let mut avail = egui::Rect::NOTHING;
            let mut r0 = egui::Rect::NOTHING;
            let mut r1 = egui::Rect::NOTHING;
            let raw_input = egui::RawInput {
                time: Some(time),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    egui::vec2(width, 400.0),
                )),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(raw_input, |ui| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ui, |ui| {
                        avail = ui.available_rect_before_wrap();
                        Split::horizontal("drag_test")
                            .resizable(true)
                            .pane(specs[0], ScrollMode::None, |ui| {
                                r0 = ui.max_rect();
                            })
                            .pane(specs[1], ScrollMode::None, |ui| {
                                r1 = ui.max_rect();
                            })
                            .show(ui);
                    });
            });
            output.textures_delta.clear();
            (avail, r0, r1)
        };

        // Frame 1 (untouched): pane 0 matches default solve_axis width.
        let (avail_800, r0_init, r1_init) = run_frame(0.0, 800.0, Vec::new());
        let gap = (r1_init.min.x - r0_init.max.x).max(MIN_RESIZABLE_GAP);
        let default_sizes_800 = solve_axis(avail_800.width(), gap, &specs);
        assert!(
            approx_eq(r0_init.width(), default_sizes_800[0]),
            "init r0={:?}, expected={}",
            r0_init.width(),
            default_sizes_800[0]
        );

        // Simulate pointer press + drag +120.0 px + release on the divider midpoint.
        let div_mid = egui::pos2(0.5 * (r0_init.max.x + r1_init.min.x), avail_800.center().y);
        run_frame(
            0.02,
            800.0,
            vec![
                egui::Event::PointerMoved(div_mid),
                egui::Event::PointerButton {
                    pos: div_mid,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let dragged_pos = div_mid + egui::vec2(120.0, 0.0);
        run_frame(0.04, 800.0, vec![egui::Event::PointerMoved(dragged_pos)]);
        let (_, r0_dragged, r1_dragged) = run_frame(
            0.06,
            800.0,
            vec![egui::Event::PointerButton {
                pos: dragged_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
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
        let (avail_1200, r0_1200, _) = run_frame(0.08, 1200.0, Vec::new());
        let ratio_1200 = r0_1200.width() / (avail_1200.width() - gap);
        assert!(
            (ratio_1200 - dragged_ratio).abs() < 1e-3,
            "ratio_1200={ratio_1200}, dragged_ratio={dragged_ratio}"
        );

        // Shrink screen_rect to 120x400 (cramped) and then back to 1200x400.
        let (avail_cramped, r0_cramped, r1_cramped) = run_frame(0.10, 120.0, Vec::new());
        for rect in [r0_cramped, r1_cramped] {
            assert!(
                rect.min.x >= avail_cramped.min.x && rect.max.x <= avail_cramped.max.x,
                "cramped rect {rect:?} escaped {avail_cramped:?}"
            );
            assert!(
                rect.min.x <= rect.max.x && rect.min.y <= rect.max.y,
                "cramped rect {rect:?} inverted"
            );
        }

        let (_, r0_restored_wide, r1_restored_wide) = run_frame(0.12, 1200.0, Vec::new());
        assert!(
            approx_eq(r0_restored_wide.width(), r0_1200.width()),
            "expanded back should preserve dragged ratio: got {}, expected {}",
            r0_restored_wide.width(),
            r0_1200.width()
        );

        // Double-click on the divider midpoint at 1200x400: next frame restores default untouched width.
        let div_mid_1200 = egui::pos2(
            0.5 * (r0_restored_wide.max.x + r1_restored_wide.min.x),
            avail_1200.center().y,
        );
        for (t, pressed) in [(0.14, true), (0.16, false), (0.18, true), (0.20, false)] {
            run_frame(
                t,
                1200.0,
                vec![
                    egui::Event::PointerMoved(div_mid_1200),
                    egui::Event::PointerButton {
                        pos: div_mid_1200,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        let (_, r0_reset, _) = run_frame(0.22, 1200.0, Vec::new());
        let default_sizes_1200 = solve_axis(avail_1200.width(), gap, &specs);
        assert!(
            approx_eq(r0_reset.width(), default_sizes_1200[0]),
            "double-click should reset to default {}, got {}",
            default_sizes_1200[0],
            r0_reset.width()
        );
    }

    #[test]
    fn solve_axis_clamps_fraction_min_and_max() {
        let specs = [
            SizeSpec::Fraction {
                ratio: 0.22,
                min: 100.0,
                max: Some(220.0),
            },
            SizeSpec::Fill { min: 100.0 },
        ];

        let large = solve_axis(2000.0, 8.0, &specs);
        assert!(approx_eq(large[0], 220.0), "got {large:?}");

        let small = solve_axis(400.0, 8.0, &specs);
        assert!(approx_eq(small[0], 100.0), "got {small:?}");
    }

    #[test]
    fn solve_axis_deficit_never_collapses_or_overflows() {
        let specs = [
            SizeSpec::Fixed(200.0),
            SizeSpec::Fraction {
                ratio: 0.3,
                min: 180.0,
                max: None,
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
                ratio: 0.22,
                min: 100.0,
                max: Some(220.0),
            },
            SizeSpec::Fill { min: 160.0 },
        ];
        let sizes = solve_axis(1000.0, 8.0, &specs);
        assert_eq!(sizes.len(), 3);
        assert!(approx_eq(sizes[0], 200.0), "got {sizes:?}");
        assert!(approx_eq(sizes[1], 216.48), "got {sizes:?}");
        assert!(approx_eq(sizes[2], 567.52), "got {sizes:?}");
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
                ratio: 0.5,
                min: 100.0,
                max: None,
            },
            SizeSpec::Fill { min: 160.0 },
        ];
        let sizes = solve_axis(500.0, 8.0, &specs);
        assert!(approx_eq(sizes[0], 200.0), "got {sizes:?}");
        assert!(approx_eq(sizes[1], 124.0), "got {sizes:?}");
        assert!(approx_eq(sizes[2], 160.0), "got {sizes:?}");
    }

    #[test]
    fn solve_axis_zero_available_is_safe() {
        let specs = [
            SizeSpec::Fixed(200.0),
            SizeSpec::Fraction {
                ratio: 0.3,
                min: 100.0,
                max: Some(200.0),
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
        assert!(approx_eq(s_1000[0], 250.0), "got {s_1000:?}");
        assert!(approx_eq(s_1000[1], 750.0), "got {s_1000:?}");

        let s_500 = solve_ratios(506.0, gap, &specs, &ratios);
        assert!(approx_eq(s_500[0], 125.0), "got {s_500:?}");
        assert!(approx_eq(s_500[1], 375.0), "got {s_500:?}");

        let s_240 = solve_ratios(246.0, gap, &specs, &ratios);
        assert!(approx_eq(s_240[0], 100.0), "got {s_240:?}");
        assert!(approx_eq(s_240[1], 140.0), "got {s_240:?}");

        let s_100 = solve_ratios(106.0, gap, &specs, &ratios);
        assert!(approx_eq(s_100[0], 50.0), "got {s_100:?}");
        assert!(approx_eq(s_100[1], 50.0), "got {s_100:?}");
    }

    #[test]
    fn split_clamps_panes_within_avail_rect_when_available_leq_total_gap_and_clamp_em_sanitizes_nan()
     {
        let metrics = UiMetrics {
            em: 14.0,
            row_h: 20.0,
            gap: egui::vec2(8.0, 6.0),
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
        let mut output = ctx.run_ui(raw_input, |ui| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| {
                    avail = ui.available_rect_before_wrap();
                    // 3 panes with gap=10 -> total_gap=20 >= available=12
                    Split::horizontal("cramped_split")
                        .gap(10.0)
                        .pane(SizeSpec::Fixed(50.0), ScrollMode::None, |ui| {
                            r0 = ui.max_rect();
                        })
                        .pane(SizeSpec::Fill { min: 40.0 }, ScrollMode::None, |ui| {
                            r1 = ui.max_rect();
                        })
                        .pane(SizeSpec::Fixed(50.0), ScrollMode::None, |ui| {
                            r2 = ui.max_rect();
                        })
                        .show(ui);
                });
        });
        output.textures_delta.clear();

        for (i, rect) in [r0, r1, r2].iter().enumerate() {
            assert!(
                rect.min.x >= avail.min.x && rect.max.x <= avail.max.x,
                "pane {i} ({rect:?}) escaped avail_rect ({avail:?})"
            );
            assert!(
                rect.min.x <= rect.max.x && approx_eq(rect.width(), 0.0),
                "pane {i} must be non-inverted and zero-width when available <= total_gap, got {rect:?}"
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

        let mut output = ctx.run_ui(raw_input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let metrics = UiMetrics::from_ui(ui);
                metrics_em = metrics.em;
                assert!(approx_eq(metrics.em(2.0), metrics.em * 2.0));
                assert!(metrics.clamp_em(1.0, 100.0, 200.0) >= 100.0);

                toolbar(ui, |ui| {
                    ui.label("Tool A");
                    ui.label("Tool B");
                });

                Split::horizontal("test_split")
                    .gap(8.0)
                    .pane(SizeSpec::Fixed(200.0), ScrollMode::Vertical, |ui| {
                        left_rect = ui.max_rect();
                        ui.label("Left");
                    })
                    .pane(SizeSpec::Fill { min: 100.0 }, ScrollMode::None, |ui| {
                        right_rect = ui.max_rect();
                        grid_2x2(
                            ui,
                            "test_grid",
                            |ui| tl_rect = ui.max_rect(),
                            |ui| tr_rect = ui.max_rect(),
                            |ui| bl_rect = ui.max_rect(),
                            |ui| br_rect = ui.max_rect(),
                        );
                    })
                    .show(ui);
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
