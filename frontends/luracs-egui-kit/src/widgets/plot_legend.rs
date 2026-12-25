//! Compact, theme-aware in-plot legend overlay for `rsplot` 1D plots.

use std::sync::Arc;

use eframe::egui::{self, Color32, Pos2, Rect, Stroke, Vec2};

use super::plot_bounds::{f32_to_usize_saturating, usize_to_f32};

/// A single series entry rendered in a plot legend overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegendEntry {
    /// Swatch stroke color matching the plotted trace.
    pub color: Color32,
    /// Draws a dashed swatch when `true`, or a solid swatch when `false`.
    pub dashed: bool,
    /// Series display name shown beside the line swatch.
    pub label: String,
}

impl LegendEntry {
    /// Creates a dashed-line legend entry.
    pub fn dashed<S: Into<String>>(label: S, color: Color32) -> Self {
        Self {
            color,
            dashed: true,
            label: label.into(),
        }
    }

    /// Creates a solid-line legend entry.
    pub fn solid<S: Into<String>>(label: S, color: Color32) -> Self {
        Self {
            color,
            dashed: false,
            label: label.into(),
        }
    }
}

/// Places a legend box of `size` inside the top-right corner of `plot_area` with `margin`.
fn compute_legend_rect(plot_area: Rect, size: Vec2, margin: f32) -> Rect {
    // INVARIANT: Clamp effective margin to half the shortest plot dimension and
    // intersect with `plot_area` so the legend never overflows narrow plots.
    let eff_margin = margin
        .max(0.0_f32)
        .min(0.5_f32 * plot_area.width().min(plot_area.height()).max(0.0_f32));
    let min_x = plot_area.left() + eff_margin;
    let max_x = (plot_area.right() - eff_margin - size.x).max(min_x);
    let min_y = plot_area.top() + eff_margin;
    let max_y = (plot_area.bottom() - eff_margin - size.y).max(min_y);
    Rect::from_min_size(Pos2::new(max_x, min_y.min(max_y)), size).intersect(plot_area)
}

/// Paints a compact, semi-transparent legend box in the top-right corner of `plot_area`.
///
/// No-ops when `entries` is empty or `plot_area` is too small to hold a readable badge.
pub fn draw_plot_legend(ui: &egui::Ui, plot_area: Rect, entries: &[LegendEntry]) {
    const MARGIN: f32 = 8.0;
    const PAD_X: f32 = 8.0;
    const PAD_Y: f32 = 5.0;
    const SWATCH_W: f32 = 14.0;
    const SWATCH_GAP: f32 = 6.0;
    const ROW_GAP: f32 = 3.0;

    if entries.is_empty() || plot_area.width() < 48.0_f32 || plot_area.height() < 24.0_f32 {
        return;
    }

    let painter = ui.painter_at(plot_area);
    let font = egui::TextStyle::Body.resolve(ui.style());
    let text_color = ui.visuals().text_color();

    let max_box_w = 2.0_f32.mul_add(-MARGIN, plot_area.width()).max(32.0_f32);
    let max_label_w = (2.0_f32.mul_add(-PAD_X, max_box_w) - SWATCH_W - SWATCH_GAP).max(16.0_f32);

    let galleys: Vec<_> = entries
        .iter()
        .map(|entry| {
            let mut job = egui::text::LayoutJob::simple_singleline(
                entry.label.clone(),
                font.clone(),
                text_color,
            );
            job.wrap = egui::text::TextWrapping {
                max_width: max_label_w,
                max_rows: 1,
                break_anywhere: true,
                overflow_character: Some('…'),
            };
            painter.layout_job(job)
        })
        .collect();

    let max_text_w = galleys
        .iter()
        .map(|galley| galley.size().x)
        .fold(0.0_f32, f32::max)
        .min(max_label_w);
    let row_h = galleys
        .iter()
        .map(|galley| galley.size().y)
        .fold(font.size, f32::max);

    let max_box_h = 2.0_f32
        .mul_add(-MARGIN, plot_area.height())
        .max(2.0_f32.mul_add(PAD_Y, row_h));
    let row_step = row_h + ROW_GAP;
    let visible_rows = f32_to_usize_saturating(
        ((2.0_f32.mul_add(-PAD_Y, max_box_h) + ROW_GAP) / row_step).floor(),
    )
    .max(1_usize)
    .min(entries.len());

    let box_w = (2.0_f32.mul_add(PAD_X, SWATCH_W) + SWATCH_GAP + max_text_w).min(max_box_w);
    let box_h = usize_to_f32(visible_rows.saturating_sub(1_usize))
        .mul_add(
            ROW_GAP,
            usize_to_f32(visible_rows).mul_add(row_h, 2.0_f32 * PAD_Y),
        )
        .min(max_box_h);

    let rect = compute_legend_rect(plot_area, Vec2::new(box_w, box_h), MARGIN);

    painter.rect(
        rect,
        4.0_f32,
        ui.visuals().window_fill,
        ui.visuals().window_stroke(),
        egui::StrokeKind::Inside,
    );

    let swatch_x0 = rect.left() + PAD_X;
    let swatch_x1 = swatch_x0 + SWATCH_W;
    let text_x = swatch_x1 + SWATCH_GAP;

    for (idx, (entry, galley)) in entries
        .iter()
        .zip(galleys.iter())
        .take(visible_rows)
        .enumerate()
    {
        let row_top = usize_to_f32(idx).mul_add(row_step, rect.top() + PAD_Y);
        let mid_y = 0.5_f32.mul_add(row_h, row_top);
        let stroke = Stroke::new(2.0_f32, entry.color);

        if entry.dashed {
            let dash = 4.0_f32;
            let stride = 7.0_f32;
            let n_dashes = f32_to_usize_saturating(((swatch_x1 - swatch_x0) / stride).ceil());
            for dash_idx in 0..n_dashes {
                let start_x = usize_to_f32(dash_idx).mul_add(stride, swatch_x0);
                if start_x >= swatch_x1 {
                    break;
                }
                let end_x = (start_x + dash).min(swatch_x1);
                painter.line_segment([Pos2::new(start_x, mid_y), Pos2::new(end_x, mid_y)], stroke);
            }
        } else {
            painter.line_segment(
                [Pos2::new(swatch_x0, mid_y), Pos2::new(swatch_x1, mid_y)],
                stroke,
            );
        }

        let text_y = (row_h - galley.size().y).mul_add(0.5_f32, row_top);
        painter.galley(Pos2::new(text_x, text_y), Arc::clone(galley), text_color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod prop_tests {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn prop_compute_legend_rect_always_stays_inside_plot_area(
                left in -500.0_f32..500.0_f32,
                top in -500.0_f32..500.0_f32,
                plot_w in 10.0_f32..1000.0_f32,
                plot_h in 10.0_f32..1000.0_f32,
                box_w in 1.0_f32..400.0_f32,
                box_h in 1.0_f32..400.0_f32,
                margin in 0.0_f32..20.0_f32,
            ) {
                let plot = Rect::from_min_size(Pos2::new(left, top), Vec2::new(plot_w, plot_h));
                let rect = compute_legend_rect(plot, Vec2::new(box_w, box_h), margin);
                prop_assert!(plot.contains_rect(rect));
            }
        }
    }

    #[test]
    fn compute_legend_rect_anchors_top_right_inside_plot_area() {
        let plot = Rect::from_min_max(
            Pos2::new(20.0_f32, 10.0_f32),
            Pos2::new(420.0_f32, 210.0_f32),
        );
        let rect = compute_legend_rect(plot, Vec2::new(100.0_f32, 40.0_f32), 8.0_f32);
        assert!(plot.contains_rect(rect));
        assert!((rect.right() - (plot.right() - 8.0_f32)).abs() < 1e-3_f32);
        assert!((rect.top() - (plot.top() + 8.0_f32)).abs() < 1e-3_f32);
    }

    #[test]
    fn compute_legend_rect_clamps_when_plot_is_narrow() {
        let plot = Rect::from_min_max(Pos2::new(0.0_f32, 0.0_f32), Pos2::new(60.0_f32, 30.0_f32));
        let rect = compute_legend_rect(plot, Vec2::new(120.0_f32, 50.0_f32), 8.0_f32);
        assert!(plot.contains_rect(rect));
    }

    #[test]
    fn draw_plot_legend_renders_without_panicking() {
        let entries = vec![
            LegendEntry::solid("DetX_Th_Cyklotron", Color32::from_rgb(230, 120, 40)),
            LegendEntry::dashed("DetX_Th_Cyklotron (bkg)", Color32::from_rgb(100, 180, 255)),
        ];
        let ctx = egui::Context::default();
        crate::theme_egui::install_ui_fonts(&ctx, crate::theme_egui::UiFont::Inter);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let area =
                Rect::from_min_size(Pos2::new(0.0_f32, 0.0_f32), Vec2::new(320.0_f32, 180.0_f32));
            draw_plot_legend(ui, area, &[]);
            draw_plot_legend(ui, area, &entries);
        });
        output.textures_delta.clear();
    }
}
