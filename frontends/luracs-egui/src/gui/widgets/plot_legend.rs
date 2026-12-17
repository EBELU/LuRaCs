//! Compact, theme-aware in-plot legend overlay for `rsplot` 1D plots.

use eframe::egui::{self, Color32, Pos2, Rect, Stroke, Vec2};

/// A single series entry rendered in a plot legend overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegendEntry {
    /// Series display name shown beside the line swatch.
    pub label: String,
    /// Swatch stroke color matching the plotted trace.
    pub color: Color32,
    /// Draws a dashed swatch when `true`, or a solid swatch when `false`.
    pub dashed: bool,
}

impl LegendEntry {
    /// Creates a solid-line legend entry.
    pub fn solid(label: impl Into<String>, color: Color32) -> Self {
        Self {
            label: label.into(),
            color,
            dashed: false,
        }
    }

    /// Creates a dashed-line legend entry.
    pub fn dashed(label: impl Into<String>, color: Color32) -> Self {
        Self {
            label: label.into(),
            color,
            dashed: true,
        }
    }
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

    if entries.is_empty() || plot_area.width() < 48.0 || plot_area.height() < 24.0 {
        return;
    }

    let painter = ui.painter_at(plot_area);
    let font = egui::TextStyle::Body.resolve(ui.style());
    let text_color = ui.visuals().text_color();

    let max_box_w = 2.0_f32.mul_add(-MARGIN, plot_area.width()).max(32.0);
    let max_label_w = (2.0_f32.mul_add(-PAD_X, max_box_w) - SWATCH_W - SWATCH_GAP).max(16.0);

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
        .map(|g| g.size().x)
        .fold(0.0_f32, f32::max)
        .min(max_label_w);
    let row_h = galleys
        .iter()
        .map(|g| g.size().y)
        .fold(font.size, f32::max);

    let max_box_h = 2.0_f32
        .mul_add(-MARGIN, plot_area.height())
        .max(2.0_f32.mul_add(PAD_Y, row_h));
    let row_step = row_h + ROW_GAP;
    let visible_rows =
        (((2.0_f32.mul_add(-PAD_Y, max_box_h) + ROW_GAP) / row_step).floor() as usize)
            .max(1)
            .min(entries.len());

    let box_w = (2.0_f32.mul_add(PAD_X, SWATCH_W) + SWATCH_GAP + max_text_w).min(max_box_w);
    let box_h = ((visible_rows.saturating_sub(1)) as f32)
        .mul_add(ROW_GAP, (visible_rows as f32).mul_add(row_h, 2.0 * PAD_Y))
        .min(max_box_h);

    let rect = compute_legend_rect(plot_area, Vec2::new(box_w, box_h), MARGIN);

    painter.rect(
        rect,
        4.0,
        ui.visuals().window_fill.gamma_multiply(0.88),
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
        let row_top = (idx as f32).mul_add(row_step, rect.top() + PAD_Y);
        let mid_y = 0.5_f32.mul_add(row_h, row_top);
        let stroke = Stroke::new(2.0, entry.color);

        if entry.dashed {
            let dash = 4.0_f32;
            let stride = 7.0_f32;
            let n_dashes = ((swatch_x1 - swatch_x0) / stride).ceil() as usize;
            for d in 0..n_dashes {
                let x = (d as f32).mul_add(stride, swatch_x0);
                if x >= swatch_x1 {
                    break;
                }
                let end = (x + dash).min(swatch_x1);
                painter.line_segment([Pos2::new(x, mid_y), Pos2::new(end, mid_y)], stroke);
            }
        } else {
            painter.line_segment(
                [Pos2::new(swatch_x0, mid_y), Pos2::new(swatch_x1, mid_y)],
                stroke,
            );
        }

        let text_y = (row_h - galley.size().y).mul_add(0.5, row_top);
        painter.galley(Pos2::new(text_x, text_y), galley.clone(), text_color);
    }
}

/// Places a legend box of `size` inside the top-right corner of `plot_area` with `margin`.
fn compute_legend_rect(plot_area: Rect, size: Vec2, margin: f32) -> Rect {
    // INVARIANT: Clamp effective margin to half the shortest plot dimension and
    // intersect with `plot_area` so the legend never overflows narrow plots.
    let eff_margin = margin
        .max(0.0)
        .min(0.5 * plot_area.width().min(plot_area.height()).max(0.0));
    let min_x = plot_area.left() + eff_margin;
    let max_x = (plot_area.right() - eff_margin - size.x).max(min_x);
    let min_y = plot_area.top() + eff_margin;
    let max_y = (plot_area.bottom() - eff_margin - size.y).max(min_y);
    Rect::from_min_size(Pos2::new(max_x, min_y.min(max_y)), size).intersect(plot_area)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_legend_rect_anchors_top_right_inside_plot_area() {
        let plot = Rect::from_min_max(Pos2::new(20.0, 10.0), Pos2::new(420.0, 210.0));
        let rect = compute_legend_rect(plot, Vec2::new(100.0, 40.0), 8.0);
        assert!(plot.contains_rect(rect));
        assert!((rect.right() - (plot.right() - 8.0)).abs() < 1e-3);
        assert!((rect.top() - (plot.top() + 8.0)).abs() < 1e-3);
    }

    #[test]
    fn compute_legend_rect_clamps_when_plot_is_narrow() {
        let plot = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(60.0, 30.0));
        let rect = compute_legend_rect(plot, Vec2::new(120.0, 50.0), 8.0);
        assert!(plot.contains_rect(rect));
    }

    #[test]
    fn draw_plot_legend_renders_without_panicking() {
        let entries = vec![
            LegendEntry::solid("DetX_Th_Cyklotron", Color32::from_rgb(230, 120, 40)),
            LegendEntry::dashed("DetX_Th_Cyklotron (bkg)", Color32::from_rgb(100, 180, 255)),
        ];
        let mut harness = egui_kittest::Harness::new_ui(|ui| {
            let area = Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(320.0, 180.0));
            draw_plot_legend(ui, area, &[]);
            draw_plot_legend(ui, area, &entries);
        });
        harness.run();
    }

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
}
