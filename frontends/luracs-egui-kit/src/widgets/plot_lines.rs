//! Shared vertical-line drawing helper for `rsplot::Plot1D`.

use eframe::egui::Color32;
use rsplot::{CurveSpec, LineStyle, Marker, Plot1D};

/// Vertical line specification for `rsplot::Plot1D`.
#[derive(Debug, Clone)]
pub struct VLine {
    /// Line stroke color.
    pub color: Color32,
    /// Stroke dash pattern (`Solid`, `Dashed`, etc.).
    pub style: LineStyle,
    /// Line thickness in logical pixels.
    pub width: f32,
    /// X-axis coordinate in data units (typically energy in `keV`).
    pub x: f64,
    /// `None` draws a full-height `Marker::vline`; `Some((y_lo, y_hi))` draws a bounded 2-point curve.
    pub y_span: Option<(f64, f64)>,
}

impl VLine {
    /// Creates a full-height dashed vertical line at `x`.
    #[must_use]
    pub const fn dashed(x: f64, color: Color32, width: f32) -> Self {
        Self::new(x, color, LineStyle::Dashed, width)
    }

    /// Creates a full-height vertical line at `x` with an explicit [`LineStyle`].
    #[must_use]
    pub const fn new(x: f64, color: Color32, style: LineStyle, width: f32) -> Self {
        Self {
            color,
            style,
            width,
            x,
            y_span: None,
        }
    }

    /// Creates a full-height solid vertical line at `x`.
    #[must_use]
    pub const fn solid(x: f64, color: Color32, width: f32) -> Self {
        Self::new(x, color, LineStyle::Solid, width)
    }

    /// Restricts the vertical line to the finite Y-axis span `[y_lo, y_hi]`.
    #[must_use]
    pub const fn with_y_span(mut self, y_lo: f64, y_hi: f64) -> Self {
        self.y_span = Some((y_lo, y_hi));
        self
    }
}

/// Draws a vertical line on `plot` as either a full-height `Marker::vline` or a bounded curve.
pub fn add_vline(plot: &mut Plot1D, line: VLine) {
    if let Some(y_span) = line.y_span {
        let xs = [line.x, line.x];
        let ys: [f64; 2] = y_span.into();
        let handle = plot.add_curve(&xs, &ys, line.color);
        let mut spec = CurveSpec::new(&xs, &ys, line.color);
        spec.line_style = line.style;
        spec.line_width = line.width;
        plot.update_curve_spec(handle, spec);
    } else {
        let mut marker = Marker::vline(line.x)
            .with_line_style(line.style)
            .with_line_width(line.width)
            .with_draggable(false);
        marker.color = line.color;
        plot.add_marker_data(&marker);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vline_builders_set_expected_fields() {
        let solid = VLine::solid(661.7, Color32::YELLOW, 2.0);
        assert!((solid.x - 661.7_f64).abs() < f64::EPSILON);
        assert_eq!(solid.color, Color32::YELLOW);
        assert!((solid.width - 2.0_f32).abs() < f32::EPSILON);
        assert!(solid.y_span.is_none());

        let bounded = VLine::dashed(511.0, Color32::RED, 1.5).with_y_span(0.0, 100.0);
        assert_eq!(bounded.y_span, Some((0.0_f64, 100.0_f64)));
    }
}
