//! Non-movable proportional layout primitives for `luracs-egui`.
//!
//! All internal panes compute deterministic rectangles from the current frame's
//! available space without draggable splitters or persisted pixel heights.

use std::collections::hash_map::DefaultHasher;
use std::fmt;
use std::hash::{Hash, Hasher};

use eframe::egui;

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

impl UiMetrics {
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

    /// Scales `n` by the current body `em` height.
    #[must_use]
    pub const fn em(&self, n: f32) -> f32 {
        self.em * n
    }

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
}

/// Size specification for a single pane along a [`Split`] axis.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SizeSpec {
    /// Exact size in logical points.
    Fixed(f32),
    /// Proportional share of usable axis space, clamped between `min` and optional `max`.
    Fraction {
        ratio: f32,
        min: f32,
        max: Option<f32>,
    },
    /// Distributes remaining usable space evenly across `Fill` panes, floored at `min`.
    Fill { min: f32 },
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

const fn sanitize_non_neg(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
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
#[must_use]
pub fn solve_axis(available: f32, gap: f32, specs: &[SizeSpec]) -> Vec<f32> {
    if specs.is_empty() {
        return Vec::new();
    }
    if !available.is_finite() || available <= 0.0 {
        return vec![0.0; specs.len()];
    }

    let gap = sanitize_non_neg(gap);
    let total_gap = gap * specs.len().saturating_sub(1) as f32;
    let usable = (available - total_gap).max(0.0);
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
            let current_total: f32 = sizes.iter().sum();
            if current_total > 0.0 {
                let scale = usable / current_total;
                for size in &mut sizes {
                    *size *= scale;
                }
            }
        }
    }

    sizes
}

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

fn hash_id(id: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    id.hash(&mut hasher);
    hasher.finish()
}

/// Non-movable proportional split container along a horizontal or vertical axis.
pub struct Split<'a> {
    id_hash: u64,
    axis: Axis,
    gap: Option<f32>,
    panes: Vec<Pane<'a>>,
}

impl fmt::Debug for Split<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Split")
            .field("id_hash", &self.id_hash)
            .field("axis", &self.axis)
            .field("gap", &self.gap)
            .field("pane_count", &self.panes.len())
            .finish()
    }
}

impl<'a> Split<'a> {
    /// Creates a left-to-right horizontal split.
    #[must_use]
    pub fn horizontal(id: impl Hash) -> Self {
        Self {
            id_hash: hash_id(id),
            axis: Axis::Horizontal,
            gap: None,
            panes: Vec::new(),
        }
    }

    /// Creates a top-to-bottom vertical split.
    #[must_use]
    pub fn vertical(id: impl Hash) -> Self {
        Self {
            id_hash: hash_id(id),
            axis: Axis::Vertical,
            gap: None,
            panes: Vec::new(),
        }
    }

    /// Overrides the spacing between adjacent panes along the split axis.
    #[must_use]
    pub const fn gap(mut self, gap: f32) -> Self {
        self.gap = Some(gap);
        self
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

    /// Allocates and renders all panes inside `ui.available_rect_before_wrap()`.
    pub fn show(self, ui: &mut egui::Ui) {
        if self.panes.is_empty() {
            return;
        }

        let avail_rect = ui.available_rect_before_wrap();
        let default_gap = match self.axis {
            Axis::Horizontal => ui.spacing().item_spacing.x,
            Axis::Vertical => ui.spacing().item_spacing.y,
        };
        let gap = sanitize_non_neg(self.gap.unwrap_or(default_gap));
        let available = match self.axis {
            Axis::Horizontal => avail_rect.width(),
            Axis::Vertical => avail_rect.height(),
        };

        let specs: Vec<SizeSpec> = self.panes.iter().map(|pane| pane.spec).collect();
        let total_gap = gap * self.panes.len().saturating_sub(1) as f32;
        let effective_gap = if available.is_finite() && available > total_gap {
            gap
        } else {
            0.0
        };
        let sizes = solve_axis(available, gap, &specs);
        let parent_clip = ui.clip_rect();

        let (axis_min, axis_max) = match self.axis {
            Axis::Horizontal => (avail_rect.min.x, avail_rect.max.x.max(avail_rect.min.x)),
            Axis::Vertical => (avail_rect.min.y, avail_rect.max.y.max(avail_rect.min.y)),
        };
        let mut cursor = axis_min;

        for (idx, (pane, size)) in self.panes.into_iter().zip(sizes).enumerate() {
            let start = cursor.clamp(axis_min, axis_max);
            let end = (start + size).clamp(start, axis_max);
            let pane_rect = match self.axis {
                Axis::Horizontal => egui::Rect::from_min_max(
                    egui::pos2(start, avail_rect.min.y),
                    egui::pos2(end, avail_rect.max.y.max(avail_rect.min.y)),
                ),
                Axis::Vertical => egui::Rect::from_min_max(
                    egui::pos2(avail_rect.min.x, start),
                    egui::pos2(avail_rect.max.x.max(avail_rect.min.x), end),
                ),
            };
            cursor = (end + effective_gap).min(axis_max);

            let builder = egui::UiBuilder::new()
                .id_salt((self.id_hash, idx))
                .max_rect(pane_rect)
                .layout(egui::Layout::top_down(egui::Align::LEFT));

            ui.scope_builder(builder, |ui| {
                ui.set_clip_rect(pane_rect.intersect(parent_clip));
                match pane.scroll {
                    ScrollMode::None => (pane.body)(ui),
                    ScrollMode::Vertical => {
                        egui::ScrollArea::vertical()
                            .id_salt((self.id_hash, "scroll", idx))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                (pane.body)(ui);
                            });
                    }
                    ScrollMode::Both => {
                        egui::ScrollArea::both()
                            .id_salt((self.id_hash, "scroll", idx))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                (pane.body)(ui);
                            });
                    }
                }
            });
        }

        ui.advance_cursor_after_rect(avail_rect);
    }
}

/// Renders an equal 2x2 proportional grid built on nested [`Split`] containers.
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
        .pane(SizeSpec::Fill { min: 0.0 }, ScrollMode::None, |ui| {
            Split::horizontal((base_id, "row_top"))
                .pane(SizeSpec::Fill { min: 0.0 }, ScrollMode::None, top_left)
                .pane(SizeSpec::Fill { min: 0.0 }, ScrollMode::None, top_right)
                .show(ui);
        })
        .pane(SizeSpec::Fill { min: 0.0 }, ScrollMode::None, |ui| {
            Split::horizontal((base_id, "row_bottom"))
                .pane(SizeSpec::Fill { min: 0.0 }, ScrollMode::None, bottom_left)
                .pane(SizeSpec::Fill { min: 0.0 }, ScrollMode::None, bottom_right)
                .show(ui);
        })
        .show(ui);
}

/// Renders a wrapping horizontal toolbar with standard item spacing.
pub fn toolbar(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) -> egui::Response {
    ui.horizontal_wrapped(add_contents).response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx_eq(a: f32, b: f32) -> bool {
        (a - b).abs() <= 1e-3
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

    #[test]
    fn split_clamps_panes_within_avail_rect_when_available_leq_total_gap_and_clamp_em_sanitizes_nan() {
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
}
